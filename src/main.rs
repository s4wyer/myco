use std::env;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process;
use std::time::Duration;

use tokio::net::TcpListener;

use myco::auth::AuthConfig;
use myco::git::{self, GitAutoCommit};
use myco::handlers::AppState;
use myco::index::PageIndex;
use myco::wiki::{self, Wiki};

struct Config {
    dir: PathBuf,
    addr: String,
    password: Option<String>,
    inbox_token: Option<String>,
    inbox_page: String,
    max_upload_mb: u64,
    secure_cookie: bool,
    journal_dir: String,
    git_remote: Option<String>,
    git_sync_interval: u64,
}

fn env_nonempty(key: &str) -> Option<String> {
    env::var(key).ok().filter(|s| !s.is_empty())
}

fn next_arg(args: &mut impl Iterator<Item = String>, flag: &str) -> String {
    args.next()
        .unwrap_or_else(|| fatal(&format!("{flag} requires a value")))
}

fn parse_config() -> Config {
    let mut dir = env::var("MYCO_DIR").map_or_else(|_| PathBuf::from("wiki"), PathBuf::from);
    let mut addr = env::var("MYCO_ADDR").unwrap_or_else(|_| "127.0.0.1:6926".to_string());
    let mut password = env_nonempty("MYCO_PASSWORD");
    let mut inbox_token = env_nonempty("MYCO_INBOX_TOKEN");
    let mut inbox_page = env::var("MYCO_INBOX_PAGE").unwrap_or_else(|_| "inbox".to_string());
    let mut max_upload_mb = env_nonempty("MYCO_MAX_UPLOAD_MB")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(50);
    let mut secure_cookie = env_nonempty("MYCO_SECURE_COOKIE")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let mut journal_dir = env::var("MYCO_JOURNAL_DIR").unwrap_or_else(|_| "journal".to_string());
    let mut git_remote = env_nonempty("MYCO_GIT_REMOTE");
    let mut git_sync_interval = env_nonempty("MYCO_GIT_SYNC_INTERVAL")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_help();
                process::exit(0);
            }
            "-d" | "--dir" => dir = PathBuf::from(next_arg(&mut args, "--dir")),
            "-a" | "--addr" => addr = next_arg(&mut args, "--addr"),
            "-p" | "--password" => password = Some(next_arg(&mut args, "--password")),
            "--inbox-token" => inbox_token = Some(next_arg(&mut args, "--inbox-token")),
            "--inbox-page" => inbox_page = next_arg(&mut args, "--inbox-page"),
            "--max-upload-mb" => {
                max_upload_mb = next_arg(&mut args, "--max-upload-mb")
                    .parse()
                    .unwrap_or_else(|_| fatal("--max-upload-mb must be a positive integer"));
            }
            "--secure-cookie" => secure_cookie = true,
            "--journal-dir" => journal_dir = next_arg(&mut args, "--journal-dir"),
            "--git-remote" => git_remote = Some(next_arg(&mut args, "--git-remote")),
            "--git-sync-interval" => {
                git_sync_interval = next_arg(&mut args, "--git-sync-interval")
                    .parse()
                    .unwrap_or_else(|_| fatal("--git-sync-interval must be a non-negative integer"));
            }
            other => fatal(&format!("unknown argument: {other} (try --help)")),
        }
    }

    let clean_journal = wiki::validate_page_path(&journal_dir)
        .unwrap_or_else(|e| fatal(&format!("invalid --journal-dir '{journal_dir}': {e}")));
    let clean_inbox = wiki::validate_page_path(&inbox_page)
        .unwrap_or_else(|e| fatal(&format!("invalid --inbox-page '{inbox_page}': {e}")));
    if let Some(ref rem) = git_remote
        && !git::is_valid_remote_name(rem.trim())
    {
        fatal(&format!("invalid --git-remote '{rem}'"));
    }

    Config {
        dir,
        addr,
        password,
        inbox_token,
        inbox_page: if clean_inbox.is_empty() {
            "inbox".to_string()
        } else {
            clean_inbox
        },
        max_upload_mb: max_upload_mb.max(1),
        secure_cookie,
        journal_dir: clean_journal,
        git_remote,
        git_sync_interval,
    }
}

fn print_help() {
    println!(
        "myco: filesystem-backed personal Mycomarkup wiki (AGPL-3.0-or-later)\n\
         \n\
         USAGE:\n\
           myco [OPTIONS]\n\
         \n\
         OPTIONS:\n\
           -d, --dir <PATH>                Wiki data directory [env: MYCO_DIR, default: ./wiki]\n\
           -a, --addr <HOST:PORT>          Bind address [env: MYCO_ADDR, default: 127.0.0.1:6926]\n\
           -p, --password <PASS>           Enable single-password 90-day cookie auth [env: MYCO_PASSWORD]\n\
               --inbox-token <TOKEN>       Bearer token for POST /inbox capture [env: MYCO_INBOX_TOKEN]\n\
               --inbox-page <PATH>         Target page for POST /inbox [env: MYCO_INBOX_PAGE, default: inbox]\n\
               --max-upload-mb <MB>        Max attachment upload size in MB [env: MYCO_MAX_UPLOAD_MB, default: 50]\n\
               --journal-dir <DIR>         Daily notes folder for /_/today [env: MYCO_JOURNAL_DIR, default: journal]\n\
               --git-remote <NAME>         Git remote for auto pull/push sync [env: MYCO_GIT_REMOTE]\n\
               --git-sync-interval <SECS>  Periodic background git sync seconds [env: MYCO_GIT_SYNC_INTERVAL, default: 0]\n\
               --secure-cookie             Always set Secure cookie attribute [env: MYCO_SECURE_COOKIE=1]\n\
           -h, --help                      Show this help"
    );
}

fn fatal(msg: &str) -> ! {
    eprintln!("myco: {msg}");
    process::exit(1);
}

fn main() {
    let cfg = parse_config();
    let max_upload_bytes = cfg.max_upload_mb.saturating_mul(1024 * 1024);

    let wiki = Wiki::open(&cfg.dir, max_upload_bytes)
        .unwrap_or_else(|e| fatal(&format!("failed to open wiki dir {:?}: {e}", cfg.dir)));
    let git = GitAutoCommit::detect(wiki.root())
        .with_remote(cfg.git_remote, cfg.git_sync_interval);
    if wiki.seed_default_home_if_empty().unwrap_or(false) {
        git.commit_in_background("init: default home page".to_string());
    }
    let auth = AuthConfig::new(cfg.password, cfg.secure_cookie).with_inbox_token(cfg.inbox_token);

    let state = AppState {
        wiki,
        index: PageIndex::new(),
        git,
        auth,
        journal_dir: cfg.journal_dir,
        inbox_page: cfg.inbox_page,
    };

    // Single-threaded Tokio runtime: 1 OS thread, zero worker thread stacks.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|e| fatal(&format!("failed to start runtime: {e}")));

    rt.block_on(async move {
        let sock_addr: SocketAddr = cfg
            .addr
            .parse()
            .unwrap_or_else(|e| fatal(&format!("invalid bind address '{}': {e}", cfg.addr)));

        let listener = TcpListener::bind(sock_addr)
            .await
            .unwrap_or_else(|e| fatal(&format!("failed to bind {sock_addr}: {e}")));

        if state.git.is_enabled() && state.git.sync_interval_secs() > 0 {
            let sync_git = state.git.clone();
            let sync_index = state.index.clone();
            let interval_secs = state.git.sync_interval_secs();
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(interval_secs));
                ticker.tick().await; // skip immediate tick on boot
                loop {
                    ticker.tick().await;
                    let g = sync_git.clone();
                    let idx = sync_index.clone();
                    let _ = std::thread::Builder::new()
                        .name("myco-sync".to_string())
                        .stack_size(512 * 1024)
                        .spawn(move || {
                            match g.sync_now(None) {
                                Ok((true, _)) => idx.clear(),
                                Ok((false, _)) => {}
                                Err(e) => eprintln!("myco periodic git sync failed: {e}"),
                            }
                        });
                }
            });
        }

        eprintln!(
            "myco listening on http://{sock_addr} | dir={} | git={} | git-remote={} | auth={} | inbox-token={}",
            state.wiki.root().display(),
            if state.git.is_enabled() { "on" } else { "off" },
            state.git.configured_remote().unwrap_or("off"),
            if state.auth.is_enabled() { "on (90d cookie)" } else { "off" },
            if state.auth.has_inbox_token() { "on" } else { "off" },
        );

        let shutdown_git = state.git.clone();
        let app = myco::build_router(state);

        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
            .with_graceful_shutdown(shutdown_signal())
            .await
            .unwrap_or_else(|e| fatal(&format!("server error: {e}")));

        shutdown_git.wait_idle();
    });
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
