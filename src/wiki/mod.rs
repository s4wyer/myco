mod defaults;
mod media;
mod path;

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::mycomarkup;
use crate::text::{cmp_ignore_case, cmp_path_ignore_case, eq_ignore_case};
use crate::timeutil;

pub use defaults::DEFAULT_HOME_MYCO;
pub use media::{
    AttachmentEntry, MediaKind, PageMedia, content_type_for_path, media_kind_for_ext,
    media_kind_for_url,
};
pub use path::{
    action_url, format_bytes, normalize_local_path, page_display_path, page_history_url,
    page_parent, page_title, page_url, validate_page_path,
};

static TMP_WRITE_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) fn atomic_write_file(
    dest: &Path,
    bytes: &[u8],
    tmp_prefix: &str,
    private_mode: bool,
) -> io::Result<()> {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let seq = TMP_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!("{tmp_prefix}-{}-{seq}", std::process::id()));

    let write_res = (|| -> io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if private_mode {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = private_mode;

        let mut f = opts.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, dest)?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    write_res
}

pub(crate) fn remove_file_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn is_same_existing_path(a: &Path, b: &Path) -> bool {
    matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(ca), Ok(cb)) if ca == cb)
}

fn rename_path(from: &Path, to: &Path, case_only_same_entry: bool) -> io::Result<()> {
    if !case_only_same_entry {
        return fs::rename(from, to);
    }
    // Two-step hop via a sibling temp name ensures case-insensitive filesystems (APFS/NTFS)
    // reliably update the on-disk casing for both files and directories.
    let parent = to.parent().unwrap_or_else(|| Path::new("."));
    let seq = TMP_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let hop = parent.join(format!(".myco-rename-{}-{seq}", std::process::id()));
    fs::rename(from, &hop)?;
    if let Err(err) = fs::rename(&hop, to) {
        let _ = fs::rename(&hop, from);
        return Err(err);
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Wiki {
    pub(crate) root: PathBuf,
    pub max_upload_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct ChildEntry {
    pub name: String,
    pub url: String,
    pub exists: bool,
    pub has_children: bool,
}

#[derive(Debug, Clone)]
pub struct RecentEntry {
    pub title: String,
    pub url: String,
    pub mtime_utc: String,
    pub mtime_rel: String,
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub path: String,
    pub title: String,
    pub url: String,
    pub snippet_html: String,
    pub title_match: bool,
}

#[derive(Debug)]
pub enum WikiError {
    InvalidPath(&'static str),
    AlreadyExists,
    NotFound,
    Io(io::Error),
}

impl std::fmt::Display for WikiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WikiError::InvalidPath(msg) => write!(f, "invalid path: {msg}"),
            WikiError::AlreadyExists => write!(f, "target page already exists"),
            WikiError::NotFound => write!(f, "page not found"),
            WikiError::Io(e) => write!(f, "filesystem error: {e}"),
        }
    }
}

impl std::error::Error for WikiError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            WikiError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for WikiError {
    fn from(e: io::Error) -> Self {
        WikiError::Io(e)
    }
}

impl Wiki {
    pub fn open(root: impl AsRef<Path>, max_upload_bytes: u64) -> io::Result<Self> {
        let root_ref = root.as_ref();
        fs::create_dir_all(root_ref)?;
        let root = fs::canonicalize(root_ref)?;
        Ok(Self {
            root,
            max_upload_bytes,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn seed_default_home_if_empty(&self) -> io::Result<bool> {
        let pages = self.list_pages()?;
        if !pages.is_empty() {
            return Ok(false);
        }
        fs::write(self.page_file(""), DEFAULT_HOME_MYCO)?;
        Ok(true)
    }

    pub fn page_rel_file(page: &str) -> String {
        if page.is_empty() {
            "index.myco".to_string()
        } else {
            format!("{page}.myco")
        }
    }

    pub fn page_file(&self, page: &str) -> PathBuf {
        if page.is_empty() {
            self.root.join("index.myco")
        } else {
            self.root.join(format!("{page}.myco"))
        }
    }

    pub(crate) fn ensure_no_symlinks_under_root(&self, rel: &str) -> Result<(), WikiError> {
        let mut cur = self.root.clone();
        for seg in rel.split('/').filter(|s| !s.is_empty()) {
            cur.push(seg);
            match fs::symlink_metadata(&cur) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(WikiError::InvalidPath("symlinks are not allowed"));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                Err(e) => return Err(WikiError::Io(e)),
            }
        }
        Ok(())
    }

    fn safe_page_file(&self, page: &str) -> Result<PathBuf, WikiError> {
        let rel = Self::page_rel_file(page);
        self.ensure_no_symlinks_under_root(&rel)?;
        Ok(self.root.join(rel))
    }

    pub fn page_version(&self, page: &str) -> String {
        let Ok(file) = self.safe_page_file(page) else {
            return "new".to_string();
        };
        let Ok(meta) = fs::metadata(file) else {
            return "new".to_string();
        };
        let nanos = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        format!("{nanos}:{}", meta.len())
    }

    pub fn page_dir(&self, page: &str) -> PathBuf {
        if page.is_empty() {
            self.root.clone()
        } else {
            self.root.join(page)
        }
    }

    pub fn asset_dir_for_page(&self, page: &str) -> PathBuf {
        match page.rsplit_once('/') {
            Some((parent, _)) => self.root.join(parent),
            None => self.root.clone(),
        }
    }

    pub fn read_page(&self, page: &str) -> io::Result<Option<String>> {
        let path = self.safe_page_file(page).map_err(|e| match e {
            WikiError::Io(ioe) => ioe,
            other => io::Error::new(io::ErrorKind::PermissionDenied, other.to_string()),
        })?;
        match fs::read_to_string(path) {
            Ok(s) => Ok(Some(s)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn write_page(&self, page: &str, content: &str) -> Result<PathBuf, WikiError> {
        let file = self.safe_page_file(page)?;
        let parent = file.parent().unwrap_or(&self.root);
        fs::create_dir_all(parent)?;
        let canonical_parent = fs::canonicalize(parent)?;
        if !canonical_parent.starts_with(&self.root) {
            return Err(WikiError::InvalidPath("target directory escapes wiki root"));
        }

        let normalized = content.replace("\r\n", "\n");
        atomic_write_file(&file, normalized.as_bytes(), ".myco-tmp", false)?;
        Ok(file)
    }

    pub fn append_inbox(
        &self,
        inbox_page: &str,
        entry_text: &str,
        timestamp: &str,
    ) -> Result<bool, WikiError> {
        let cleaned = entry_text.replace("\r\n", "\n");
        let trimmed = cleaned.trim();
        let bullet = if trimmed.contains('\n') {
            format!("* {{ **{timestamp}**:\n{trimmed}\n}}\n")
        } else {
            format!("* **{timestamp}**: {trimmed}\n")
        };

        let existed = self.page_file(inbox_page).is_file();
        let mut content = match self.read_page(inbox_page)? {
            Some(existing) if !existing.trim().is_empty() => existing,
            _ if inbox_page.eq_ignore_ascii_case("inbox") => "= Inbox\n\n".to_string(),
            _ => format!("= {}\n\n", page_title(inbox_page)),
        };
        if !content.ends_with('\n') {
            content.push('\n');
        }
        content.push_str(&bullet);
        self.write_page(inbox_page, &content)?;
        Ok(!existed)
    }

    pub fn delete_page(&self, page: &str) -> Result<Option<PathBuf>, WikiError> {
        let file = self.safe_page_file(page)?;
        match fs::remove_file(&file) {
            Ok(()) => {
                if let Some(parent) = file.parent() {
                    self.prune_empty_parents(parent);
                }
                Ok(Some(file))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(WikiError::Io(e)),
        }
    }

    pub fn move_page(
        &self,
        from: &str,
        to_raw: &str,
        move_children: bool,
    ) -> Result<(String, Vec<PathBuf>), WikiError> {
        if from.is_empty() {
            return Err(WikiError::InvalidPath("cannot move root page"));
        }
        let to = validate_page_path(to_raw)?;
        if to.is_empty() {
            return Err(WikiError::InvalidPath("cannot move onto root page"));
        }
        if from == to {
            return Ok((to, Vec::new()));
        }

        let from_file = self.safe_page_file(from)?;
        let to_file = self.safe_page_file(&to)?;
        if !from_file.is_file() {
            return Err(WikiError::NotFound);
        }
        let same_file_case_rename =
            to_file.exists() && is_same_existing_path(&from_file, &to_file);
        if to_file.exists() && !same_file_case_rename {
            return Err(WikiError::AlreadyExists);
        }

        let from_dir = self.page_dir(from);
        let to_dir = self.page_dir(&to);
        let has_children_dir = move_children && from_dir.is_dir();

        let mut same_dir_case_rename = false;
        if has_children_dir {
            self.ensure_no_symlinks_under_root(from)?;
            self.ensure_no_symlinks_under_root(&to)?;
            let into_own_subpath = to.len() > from.len()
                && to.as_bytes().get(from.len()) == Some(&b'/')
                && eq_ignore_case(&to[..from.len()], from);
            if into_own_subpath {
                return Err(WikiError::InvalidPath(
                    "cannot move a page with children into its own subpath",
                ));
            }
            same_dir_case_rename = to_dir.exists() && is_same_existing_path(&from_dir, &to_dir);
            if to_dir.exists() && !same_dir_case_rename {
                return Err(WikiError::AlreadyExists);
            }
        }

        let from_asset_dir = self.asset_dir_for_page(from);
        let to_asset_dir = self.asset_dir_for_page(&to);
        let referenced_attachments = if from_asset_dir != to_asset_dir {
            fs::read_to_string(&from_file)
                .map_or_default(|src| extract_relative_sibling_assets(&src))
        } else {
            Vec::new()
        };

        if let Some(parent) = to_file.parent() {
            fs::create_dir_all(parent)?;
        }
        rename_path(&from_file, &to_file, same_file_case_rename)?;

        let mut touched = vec![from_file.clone(), to_file];
        if has_children_dir {
            if let Some(parent) = to_dir.parent() {
                fs::create_dir_all(parent)?;
            }
            rename_path(&from_dir, &to_dir, same_dir_case_rename)?;
            touched.push(from_dir);
            touched.push(to_dir);
        }

        if let Some(media) = self.find_page_media(from)
            && let Some((_, ext)) = media.name.rsplit_once('.')
        {
            let old_media_path = from_asset_dir.join(&media.name);
            let new_stem = to.rsplit('/').next().unwrap_or(&to);
            let new_media_path = to_asset_dir.join(format!("{new_stem}.{ext}"));
            let same_media_case_rename = new_media_path.exists()
                && is_same_existing_path(&old_media_path, &new_media_path);
            if !old_media_path.is_symlink()
                && old_media_path.is_file()
                && (!new_media_path.exists() || same_media_case_rename)
                && !new_media_path.is_symlink()
            {
                let _ = fs::create_dir_all(&to_asset_dir);
                if rename_path(&old_media_path, &new_media_path, same_media_case_rename).is_ok() {
                    touched.push(old_media_path);
                    touched.push(new_media_path);
                }
            }
        }

        if !referenced_attachments.is_empty() && from_asset_dir != to_asset_dir {
            let _ = fs::create_dir_all(&to_asset_dir);
            for fname in referenced_attachments {
                let src = from_asset_dir.join(&fname);
                let dst = to_asset_dir.join(&fname);
                if !src.is_symlink()
                    && src.is_file()
                    && !dst.exists()
                    && !dst.is_symlink()
                    && !sibling_pages_reference(&from_asset_dir, &fname)
                    && fs::rename(&src, &dst).is_ok()
                {
                    touched.push(src);
                    touched.push(dst);
                }
            }
        }

        if let Some(parent) = from_file.parent() {
            self.prune_empty_parents(parent);
        }

        Ok((to, touched))
    }

    pub(crate) fn prune_empty_parents(&self, start: &Path) {
        let mut current = start.to_path_buf();
        while current != self.root && current.starts_with(&self.root) {
            match fs::read_dir(&current) {
                Ok(mut entries) => {
                    if entries.next().is_none() {
                        let _ = fs::remove_dir(&current);
                    } else {
                        break;
                    }
                }
                Err(_) => break,
            }
            if !current.pop() {
                break;
            }
        }
    }

    pub fn list_pages(&self) -> io::Result<Vec<String>> {
        let mut pages = Vec::new();
        let mut prefix = String::new();
        self.walk_pages(&self.root, &mut prefix, &mut |page, _path| {
            pages.push(page);
        })?;
        pages.sort_by(|a, b| cmp_path_ignore_case(a, b));
        Ok(pages)
    }

    pub fn children_from_pages(all_pages: &[String], page: &str) -> Vec<ChildEntry> {
        let mut map: BTreeMap<&str, (bool, bool)> = BTreeMap::new();
        let prefix = if page.is_empty() {
            String::new()
        } else {
            format!("{page}/")
        };

        for p in all_pages {
            if p.is_empty() {
                continue;
            }
            let rest = if prefix.is_empty() {
                p.as_str()
            } else if let Some(r) = p.strip_prefix(&prefix) {
                r
            } else {
                continue;
            };
            if rest.is_empty() {
                continue;
            }
            match rest.split_once('/') {
                None => {
                    map.entry(rest).or_insert((false, false)).0 = true;
                }
                Some((seg, _)) => {
                    map.entry(seg).or_insert((false, false)).1 = true;
                }
            }
        }

        let mut out: Vec<ChildEntry> = map
            .into_iter()
            .map(|(seg, (exists, has_children))| {
                let child_path = if page.is_empty() {
                    seg.to_string()
                } else {
                    format!("{page}/{seg}")
                };
                ChildEntry {
                    name: seg.to_string(),
                    url: page_url(&child_path),
                    exists,
                    has_children,
                }
            })
            .collect();

        out.sort_by(|a, b| cmp_ignore_case(&a.name, &b.name));
        out
    }

    pub fn list_pages_and_recent(
        &self,
        limit: usize,
    ) -> io::Result<(Vec<String>, Vec<RecentEntry>)> {
        let now = timeutil::now_unix();
        let mut pages = Vec::new();
        let mut entries: Vec<(String, u64)> = Vec::new();
        let mut prefix = String::new();
        self.walk_pages(&self.root, &mut prefix, &mut |page, path| {
            if let Ok(meta) = fs::metadata(path)
                && let Ok(modified) = meta.modified()
            {
                entries.push((page.clone(), timeutil::system_time_to_unix(modified)));
            }
            pages.push(page);
        })?;

        pages.sort_by(|a, b| cmp_path_ignore_case(a, b));
        entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        entries.truncate(limit);

        let recent = entries
            .into_iter()
            .map(|(path, mtime)| RecentEntry {
                url: page_url(&path),
                title: page_display_path(&path).to_string(),
                mtime_utc: timeutil::format_utc(mtime),
                mtime_rel: timeutil::format_relative(mtime, now),
            })
            .collect();

        Ok((pages, recent))
    }

    fn walk_pages(
        &self,
        dir: &Path,
        prefix: &mut String,
        visit: &mut impl FnMut(String, &Path),
    ) -> io::Result<()> {
        let rd = match fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };

        for entry in rd.flatten() {
            let name_os = entry.file_name();
            let Some(name) = name_os.to_str() else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            if prefix.is_empty() && name == "_" {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if ft.is_dir() {
                let prev_len = prefix.len();
                if prev_len > 0 {
                    prefix.push('/');
                }
                prefix.push_str(name);
                let _ = self.walk_pages(&path, prefix, visit);
                prefix.truncate(prev_len);
            } else if ft.is_file()
                && let Some(stem) = name.strip_suffix(".myco")
            {
                if stem.is_empty() || stem.starts_with('.') {
                    continue;
                }
                let page_path = if prefix.is_empty() {
                    if stem.eq_ignore_ascii_case("index") {
                        String::new()
                    } else {
                        stem.to_string()
                    }
                } else {
                    let mut p = String::with_capacity(prefix.len() + 1 + stem.len());
                    p.push_str(prefix);
                    p.push('/');
                    p.push_str(stem);
                    p
                };
                visit(page_path, &path);
            }
        }
        Ok(())
    }
}

fn extract_relative_sibling_assets(src: &str) -> Vec<String> {
    let mut names = Vec::new();
    for r in mycomarkup::extract_refs(src) {
        let raw = r.target.split(['?', '#']).next().unwrap_or("").trim();
        let raw = raw.strip_prefix("./").unwrap_or(raw);
        if raw.is_empty()
            || raw.contains('/')
            || raw.contains('\\')
            || raw.contains(':')
            || raw.starts_with('.')
            || raw.to_ascii_lowercase().ends_with(".myco")
        {
            continue;
        }
        let decoded = percent_encoding::percent_decode_str(raw)
            .decode_utf8_lossy()
            .into_owned();
        if !decoded.contains('/') && !decoded.starts_with('.') && !names.contains(&decoded) {
            names.push(decoded);
        }
    }
    names
}

fn sibling_pages_reference(dir: &Path, filename: &str) -> bool {
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    for entry in rd.flatten() {
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        if !name.to_ascii_lowercase().ends_with(".myco") {
            continue;
        }
        if let Ok(content) = fs::read_to_string(entry.path())
            && content.contains(filename)
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_and_remove_if_exists_work_cleanly() {
        let dir = std::env::temp_dir().join(format!("myco-atomic-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("config.txt");

        atomic_write_file(&target, b"first", ".tmp-test", true).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "first");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        atomic_write_file(&target, b"second", ".tmp-test", false).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "second");

        remove_file_if_exists(&target).unwrap();
        assert!(!target.exists());
        remove_file_if_exists(&target).unwrap();

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wiki_error_implements_std_error() {
        let err: Box<dyn std::error::Error> = Box::new(WikiError::NotFound);
        assert_eq!(err.to_string(), "page not found");
        assert!(err.source().is_none());

        let io_err = WikiError::from(io::Error::new(io::ErrorKind::NotFound, "missing"));
        assert!(std::error::Error::source(&io_err).is_some());
    }

    #[test]
    fn create_upload_file_atomically_disambiguates_collisions() {
        let dir = std::env::temp_dir().join(format!("myco-upload-atomic-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wiki = Wiki::open(&dir, 1024 * 1024).unwrap();

        let (f1, p1, n1, e1) = wiki
            .create_upload_file("notes", Some("shot.png"), Some("image/png"))
            .unwrap();
        drop(f1);
        assert_eq!(n1, "shot.png");
        assert!(e1);
        assert!(p1.is_file());

        let (f2, p2, n2, _) = wiki
            .create_upload_file("notes", Some("shot.png"), Some("image/png"))
            .unwrap();
        drop(f2);
        assert_eq!(n2, "shot-2.png");
        assert_ne!(p1, p2);
        assert!(p2.is_file());

        let _ = fs::remove_dir_all(&dir);
    }
}
