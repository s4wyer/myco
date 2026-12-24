use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use crate::timeutil;
use crate::wiki::{page_display_path, page_history_url, page_url};

#[derive(Debug, Clone)]
pub struct CommitInfo {
    pub hash: String,
    pub short_hash: String,
    pub subject: String,
    pub timestamp_utc: String,
    pub timestamp_rel: String,
}

#[derive(Debug, Clone)]
pub struct CommitFile {
    pub rel_path: String,
    pub label: String,
    pub page_url: Option<String>,
    pub render_rev_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct GlobalCommit {
    pub info: CommitInfo,
    pub files: Vec<CommitFile>,
}

#[derive(Debug, Clone)]
pub struct DiffLine {
    pub kind: &'static str,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub struct SyncSnapshot {
    pub enabled: bool,
    pub configured_remote: Option<String>,
    pub effective_remote: Option<String>,
    pub sync_interval_secs: u64,
    pub branch: String,
    pub remotes: Vec<String>,
    pub last_sync_utc: Option<String>,
    pub last_sync_rel: Option<String>,
    pub last_ok: Option<bool>,
    pub last_message: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct SyncRecord {
    last_unix: Option<u64>,
    last_ok: Option<bool>,
    last_message: Option<String>,
}

/// Serializes git writes via `lock` so concurrent saves/syncs never hit `.git/index.lock`.
#[derive(Clone)]
pub struct GitAutoCommit {
    repo_dir: PathBuf,
    enabled: bool,
    remote: Option<String>,
    sync_interval_secs: u64,
    lock: Arc<Mutex<()>>,
    sync_state: Arc<Mutex<SyncRecord>>,
    in_flight: Arc<(Mutex<usize>, Condvar)>,
}

struct InFlightGuard(Arc<(Mutex<usize>, Condvar)>);

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.0;
        let mut count = lock.lock().unwrap_or_else(PoisonError::into_inner);
        *count = count.saturating_sub(1);
        if *count == 0 {
            cvar.notify_all();
        }
    }
}

impl GitAutoCommit {
    pub fn detect(repo_dir: &Path) -> Self {
        #[cfg(windows)]
        let repo_dir = strip_windows_verbatim(repo_dir);
        #[cfg(not(windows))]
        let repo_dir = repo_dir.to_path_buf();

        let enabled = git_cmd(&repo_dir)
            .args(["rev-parse", "--is-inside-work-tree"])
            .output()
            .is_ok_and(|o| o.status.success());

        Self {
            repo_dir,
            enabled,
            remote: None,
            sync_interval_secs: 0,
            lock: Arc::new(Mutex::new(())),
            sync_state: Arc::new(Mutex::new(SyncRecord::default())),
            in_flight: Arc::new((Mutex::new(0), Condvar::new())),
        }
    }

    pub fn with_remote(mut self, remote: Option<String>, sync_interval_secs: u64) -> Self {
        self.remote = remote
            .map(|r| r.trim().to_string())
            .filter(|r| is_valid_remote_name(r));
        self.sync_interval_secs = sync_interval_secs;
        self
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn configured_remote(&self) -> Option<&str> {
        self.remote.as_deref()
    }

    pub fn sync_interval_secs(&self) -> u64 {
        self.sync_interval_secs
    }

    /// Drains in-flight commits/pushes on shutdown so restarts never orphan `.git/index.lock` or drop commits.
    pub fn wait_idle(&self) {
        if !self.enabled {
            return;
        }
        let (lock, cvar) = &*self.in_flight;
        let mut count = lock.lock().unwrap_or_else(PoisonError::into_inner);
        while *count > 0 {
            count = cvar
                .wait(count)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    pub fn commit_in_background(&self, message: String) {
        if !self.enabled {
            return;
        }
        {
            let mut count = self
                .in_flight
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *count += 1;
        }
        let guard = InFlightGuard(Arc::clone(&self.in_flight));
        let repo_dir = self.repo_dir.clone();
        let remote = self.remote.clone();
        let lock = Arc::clone(&self.lock);
        let sync_state = Arc::clone(&self.sync_state);

        let _ = std::thread::Builder::new()
            .name("myco-git".to_string())
            .stack_size(512 * 1024)
            .spawn(move || {
                let _in_flight = guard;
                let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
                if let Err(err) = run_git_commit(&repo_dir, &message) {
                    eprintln!("myco git auto-commit failed: {err}");
                    return;
                }
                if let Some(ref rem) = remote {
                    let remotes = list_remotes_in(&repo_dir);
                    let res = if is_valid_remote_name(rem) && remotes.iter().any(|r| r == rem) {
                        run_git_sync(&repo_dir, rem)
                    } else {
                        Err(format!(
                            "Configured git remote '{rem}' is not valid or does not exist."
                        ))
                    };
                    if let Err(ref err) = res {
                        eprintln!("myco git auto-sync ({rem}) failed: {err}");
                    }
                    record_sync_result(&sync_state, &res);
                }
            });
    }

    pub fn sync_now(&self, explicit_remote: Option<&str>) -> Result<(bool, String), String> {
        if !self.enabled {
            return Err("Git is not initialized in this wiki directory.".to_string());
        }
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);

        let configured_remotes = self.list_remotes();
        let remote_name = if let Some(explicit) = explicit_remote
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !is_valid_remote_name(explicit)
                || !configured_remotes.iter().any(|r| r == explicit)
            {
                return Err("Invalid or unconfigured git remote.".to_string());
            }
            explicit.to_string()
        } else if let Some(ref cfg) = self.remote {
            if !is_valid_remote_name(cfg) || !configured_remotes.iter().any(|r| r == cfg) {
                return Err("Configured git remote does not exist.".to_string());
            }
            cfg.clone()
        } else {
            configured_remotes
                .into_iter()
                .find(|r| is_valid_remote_name(r))
                .ok_or_else(|| "No git remote configured.".to_string())?
        };

        let _ = run_git_commit(&self.repo_dir, "sync: local changes");

        let res = run_git_sync(&self.repo_dir, &remote_name);
        record_sync_result(&self.sync_state, &res);
        res
    }

    pub fn sync_snapshot(&self) -> SyncSnapshot {
        let now = timeutil::now_unix();
        let remotes = if self.enabled {
            self.list_remotes()
        } else {
            Vec::new()
        };
        let branch = if self.enabled {
            current_branch(&self.repo_dir).unwrap_or_else(|| "HEAD".to_string())
        } else {
            String::new()
        };
        let effective_remote = self.remote.clone().or_else(|| remotes.first().cloned());

        let rec = self
            .sync_state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();

        SyncSnapshot {
            enabled: self.enabled,
            configured_remote: self.remote.clone(),
            effective_remote,
            sync_interval_secs: self.sync_interval_secs,
            branch,
            remotes,
            last_sync_utc: rec.last_unix.map(timeutil::format_utc),
            last_sync_rel: rec.last_unix.map(|ts| timeutil::format_relative(ts, now)),
            last_ok: rec.last_ok,
            last_message: rec.last_message,
        }
    }

    fn list_remotes(&self) -> Vec<String> {
        list_remotes_in(&self.repo_dir)
    }

    fn run_utf8(&self, args: &[&str]) -> Option<String> {
        if !self.enabled {
            return None;
        }
        let out = git_cmd_utf8(&self.repo_dir).args(args).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn log_for_file(&self, rel_file: Option<&str>, limit: usize) -> Vec<CommitInfo> {
        let limit_arg = format!("-n{limit}");
        let mut args = vec!["log", "--no-color", &limit_arg, "--format=%H%x1f%h%x1f%ct%x1f%s"];
        if let Some(file) = rel_file {
            args.extend(["--follow", "--", file]);
        }
        let Some(stdout) = self.run_utf8(&args) else {
            return Vec::new();
        };
        let now = timeutil::now_unix();
        stdout
            .lines()
            .filter_map(|line| parse_commit_line(line, now))
            .collect()
    }

    pub fn log_global(&self, limit: usize) -> Vec<GlobalCommit> {
        let limit_arg = format!("-n{limit}");
        let Some(stdout) = self.run_utf8(&[
            "log",
            "--no-color",
            &limit_arg,
            "--name-only",
            "--format=%x1e%H%x1f%h%x1f%ct%x1f%s",
        ]) else {
            return Vec::new();
        };

        let now = timeutil::now_unix();
        let mut commits = Vec::new();
        for chunk in stdout.split('\x1e') {
            let trimmed = chunk.trim();
            if trimmed.is_empty() {
                continue;
            }
            let mut lines = trimmed.lines();
            let Some(header) = lines.next() else {
                continue;
            };
            let Some(info) = parse_commit_line(header, now) else {
                continue;
            };
            let files = lines
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|rel| commit_file_entry(rel, &info.hash))
                .collect();
            commits.push(GlobalCommit { info, files });
        }
        commits
    }

    pub fn files_in_commit(&self, rev: &str) -> Vec<CommitFile> {
        if !is_valid_hash(rev) {
            return Vec::new();
        }
        let Some(stdout) = self.run_utf8(&["show", "--no-color", "--name-only", "--format=", rev])
        else {
            return Vec::new();
        };
        stdout
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|rel| commit_file_entry(rel, rev))
            .collect()
    }

    pub fn show_diff(&self, rev: &str, rel_file: Option<&str>) -> Option<(CommitInfo, Vec<DiffLine>)> {
        if !self.enabled || !is_valid_hash(rev) {
            return None;
        }
        let info = self.commit_info(rev)?;

        let resolved_file = rel_file.map(|f| self.resolve_path_at_rev(rev, f));
        let mut args = vec!["show", "--no-color", "--format=", "--unified=3", rev];
        if let Some(ref file) = resolved_file {
            args.extend(["--", file.as_str()]);
        }
        let Some(raw) = self.run_utf8(&args) else {
            return Some((info, Vec::new()));
        };

        let lines = raw
            .lines()
            .map(|line| {
                let kind = if line.starts_with("+++")
                    || line.starts_with("---")
                    || line.starts_with("diff ")
                    || line.starts_with("index ")
                {
                    "meta"
                } else if line.starts_with("@@") {
                    "hunk"
                } else if line.starts_with('+') {
                    "add"
                } else if line.starts_with('-') {
                    "del"
                } else {
                    "ctx"
                };
                DiffLine {
                    kind,
                    text: line.to_string(),
                }
            })
            .collect();

        Some((info, lines))
    }

    pub fn commit_info(&self, rev: &str) -> Option<CommitInfo> {
        if !is_valid_hash(rev) {
            return None;
        }
        let line = self.run_utf8(&["show", "-s", "--format=%H%x1f%h%x1f%ct%x1f%s", rev])?;
        parse_commit_line(line.trim_end(), timeutil::now_unix())
    }

    pub fn file_at_rev(&self, rev: &str, rel_file: &str) -> Option<String> {
        if !self.enabled || !is_valid_hash(rev) {
            return None;
        }
        let historical_path = self.resolve_path_at_rev(rev, rel_file);
        let spec = format!("{rev}:{historical_path}");
        let out = git_cmd_utf8(&self.repo_dir).args(["show", &spec]).output().ok()?;
        out.status.success().then(|| String::from_utf8(out.stdout).ok()).flatten()
    }

    fn resolve_path_at_rev(&self, rev: &str, current_rel_file: &str) -> String {
        let Some(stdout) = self.run_utf8(&[
            "log",
            "--follow",
            "--name-only",
            "--format=%H",
            "--",
            current_rel_file,
        ]) else {
            return current_rel_file.to_string();
        };
        let mut waiting_path = false;
        for line in stdout.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if waiting_path {
                return trimmed.to_string();
            }
            if trimmed.starts_with(rev) || rev.starts_with(trimmed) {
                waiting_path = true;
            }
        }
        current_rel_file.to_string()
    }
}

#[cfg(any(windows, test))]
fn strip_windows_verbatim(path: &Path) -> PathBuf {
    if let Some(s) = path.to_str() {
        if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

fn git_cmd(repo_dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(repo_dir);
    cmd
}

fn git_cmd_utf8(repo_dir: &Path) -> Command {
    let mut cmd = git_cmd(repo_dir);
    cmd.args(["-c", "core.quotepath=false"]);
    cmd
}

fn record_sync_result(sync_state: &Mutex<SyncRecord>, res: &Result<(bool, String), String>) {
    let mut st = sync_state.lock().unwrap_or_else(PoisonError::into_inner);
    st.last_unix = Some(timeutil::now_unix());
    match res {
        Ok((_, msg)) => {
            st.last_ok = Some(true);
            st.last_message = Some(msg.clone());
        }
        Err(err) => {
            st.last_ok = Some(false);
            st.last_message = Some(err.clone());
        }
    }
}

fn parse_commit_line(line: &str, now: u64) -> Option<CommitInfo> {
    let mut parts = line.splitn(4, '\x1f');
    let hash = parts.next()?.to_string();
    let short_hash = parts.next()?.to_string();
    let ts = parts.next()?.parse::<u64>().ok()?;
    let subject = parts.next()?.to_string();
    Some(CommitInfo {
        hash,
        short_hash,
        subject,
        timestamp_utc: timeutil::format_utc(ts),
        timestamp_rel: timeutil::format_relative(ts, now),
    })
}

fn commit_file_entry(rel: &str, hash: &str) -> CommitFile {
    if let Some(stem) = rel
        .strip_suffix(".myco")
        .or_else(|| rel.strip_suffix(".MYCO"))
    {
        let page = if stem.eq_ignore_ascii_case("index") {
            ""
        } else {
            stem
        };
        let history_base = page_history_url(page);
        CommitFile {
            rel_path: rel.to_string(),
            label: page_display_path(page).to_string(),
            page_url: Some(page_url(page)),
            render_rev_url: Some(format!("{history_base}?rev={hash}&view=render")),
        }
    } else {
        CommitFile {
            rel_path: rel.to_string(),
            label: rel.to_string(),
            page_url: None,
            render_rev_url: None,
        }
    }
}

fn is_valid_hash(s: &str) -> bool {
    (7..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn git_stdout(repo_dir: &Path, args: &[&str]) -> Option<String> {
    let out = git_cmd(repo_dir).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn current_branch(repo_dir: &Path) -> Option<String> {
    let name = git_stdout(repo_dir, &["symbolic-ref", "--short", "HEAD"])?
        .trim()
        .to_string();
    (!name.is_empty()).then_some(name)
}

fn head_hash(repo_dir: &Path) -> Option<String> {
    Some(git_stdout(repo_dir, &["rev-parse", "HEAD"])?.trim().to_string())
}

fn run_git_commit(repo_dir: &Path, message: &str) -> Result<(), String> {
    let add = git_cmd(repo_dir)
        .args([
            "add",
            "-A",
            "--",
            ".",
            ":!.myco-shares",
            ":!.myco-shares-tmp-*",
            ":!.myco-secret",
            ":!.myco-secret-tmp-*",
        ])
        .output()
        .map_err(|e| format!("failed to run git add: {e}"))?;

    if !add.status.success() {
        return Err(String::from_utf8_lossy(&add.stderr).trim().to_string());
    }

    let diff = git_cmd(repo_dir)
        .args(["diff", "--cached", "--quiet"])
        .status()
        .map_err(|e| format!("failed to run git diff: {e}"))?;

    if diff.success() {
        return Ok(());
    }

    let commit = git_cmd(repo_dir)
        .args(["commit", "-m", message])
        .output()
        .map_err(|e| format!("failed to run git commit: {e}"))?;

    if commit.status.success() {
        return Ok(());
    }

    let retry = git_cmd(repo_dir)
        .args([
            "-c",
            "user.name=myco",
            "-c",
            "user.email=myco@localhost",
            "commit",
            "-m",
            message,
        ])
        .output()
        .map_err(|e| format!("failed to run git commit fallback: {e}"))?;

    if retry.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&retry.stderr).trim().to_string())
    }
}

pub fn is_valid_remote_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn list_remotes_in(repo_dir: &Path) -> Vec<String> {
    git_stdout(repo_dir, &["remote"])
        .map(|s| {
            s.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn run_git_sync(repo_dir: &Path, remote: &str) -> Result<(bool, String), String> {
    if !is_valid_remote_name(remote) {
        return Err("Invalid git remote name.".to_string());
    }
    let branch = current_branch(repo_dir)
        .ok_or_else(|| "Detached HEAD: cannot sync without a branch.".to_string())?;
    if branch.starts_with('-') {
        return Err("Invalid git branch name.".to_string());
    }
    let before = head_hash(repo_dir);

    // Skip `pull --rebase` if the remote does not have this branch yet.
    let ls = git_cmd(repo_dir)
        .args(["ls-remote", "--heads", "--", remote, &branch])
        .output()
        .map_err(|e| format!("failed to run git ls-remote: {e}"))?;
    if !ls.status.success() {
        return Err(String::from_utf8_lossy(&ls.stderr).trim().to_string());
    }
    let remote_has_branch = !String::from_utf8_lossy(&ls.stdout).trim().is_empty();

    if remote_has_branch {
        let pull = git_cmd(repo_dir)
            .args(["pull", "--rebase", "--autostash", "--", remote, &branch])
            .output()
            .map_err(|e| format!("failed to run git pull: {e}"))?;
        if !pull.status.success() {
            // Abort a half-finished rebase so the working tree stays clean.
            let _ = git_cmd(repo_dir).args(["rebase", "--abort"]).output();
            let err = String::from_utf8_lossy(&pull.stderr).trim().to_string();
            let out = String::from_utf8_lossy(&pull.stdout).trim().to_string();
            return Err(if err.is_empty() { out } else { err });
        }
    }

    if head_hash(repo_dir).is_none() {
        return Ok((false, format!("Synced {remote}/{branch} (no commits yet)")));
    }

    let push = git_cmd(repo_dir)
        .args(["push", "-u", "--", remote, &branch])
        .output()
        .map_err(|e| format!("failed to run git push: {e}"))?;
    if !push.status.success() {
        let err = String::from_utf8_lossy(&push.stderr).trim().to_string();
        return Err(err);
    }

    let after = head_hash(repo_dir);
    let head_changed = before != after;
    Ok((head_changed, format!("Synced {remote}/{branch}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_windows_verbatim_prefixes() {
        assert_eq!(
            strip_windows_verbatim(Path::new(r"\\?\C:\Users\me\wiki")),
            PathBuf::from(r"C:\Users\me\wiki")
        );
        assert_eq!(
            strip_windows_verbatim(Path::new(r"\\?\UNC\server\share\wiki")),
            PathBuf::from(r"\\server\share\wiki")
        );
        assert_eq!(
            strip_windows_verbatim(Path::new("/home/me/wiki")),
            PathBuf::from("/home/me/wiki")
        );
    }
}
