use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use tower::ServiceExt;

use myco::auth::AuthConfig;
use myco::git::GitAutoCommit;
use myco::handlers::AppState;
use myco::index::PageIndex;
use myco::wiki::Wiki;

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

struct TestWiki {
    dir: PathBuf,
    app: Router,
}

impl TestWiki {
    fn new(password: Option<&str>, init_git: bool) -> Self {
        Self::with_inbox_token(password, None, init_git)
    }

    fn with_inbox_token(
        password: Option<&str>,
        inbox_token: Option<&str>,
        init_git: bool,
    ) -> Self {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("myco-itest-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        if init_git {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(&dir)
                    .arg("init")
                    .arg("-q")
                    .status()
                    .unwrap()
                    .success()
            );
        }

        let wiki = Wiki::open(&dir, 5 * 1024 * 1024).unwrap();
        let git = GitAutoCommit::detect(wiki.root());
        let auth = AuthConfig::new(password.map(str::to_string), false)
            .with_inbox_token(inbox_token.map(str::to_string));
        let state = AppState {
            wiki,
            index: PageIndex::new(),
            git,
            auth,
            journal_dir: "journal".to_string(),
            inbox_page: "inbox".to_string(),
        };
        let app = myco::build_router(state);
        Self { dir, app }
    }

    async fn get(&self, uri: &str) -> (StatusCode, String) {
        let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn post_form(&self, uri: &str, body: &str) -> (StatusCode, axum::http::HeaderMap, String) {
        let req = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, headers, String::from_utf8_lossy(&bytes).into_owned())
    }
}

impl Drop for TestWiki {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn csrf_blocks_cross_site_posts_even_without_password() {
    rt().block_on(async {
        let tw = TestWiki::new(None, false);

        let req = Request::builder()
            .method(Method::POST)
            .uri("/_/edit/hacked")
            .header("sec-fetch-site", "cross-site")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("content=pwned"))
            .unwrap();
        let resp = tw.app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert!(!tw.dir.join("hacked.myco").exists());

        let req_origin = Request::builder()
            .method(Method::POST)
            .uri("/_/edit/hacked")
            .header(header::HOST, "127.0.0.1:3000")
            .header(header::ORIGIN, "https://evil.example")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("content=pwned"))
            .unwrap();
        let resp2 = tw.app.clone().oneshot(req_origin).await.unwrap();
        assert_eq!(resp2.status(), StatusCode::FORBIDDEN);
    });
}

#[test]
fn auth_cookie_90d_flow() {
    rt().block_on(async {
        let tw = TestWiki::new(Some("topsecret"), false);

        let (st, _) = tw.get("/projects/wiki").await;
        assert_eq!(st, StatusCode::SEE_OTHER);

        let (st_bad, _, _) = tw.post_form("/_/login", "password=nope&next=/").await;
        assert_eq!(st_bad, StatusCode::UNAUTHORIZED);

        let (st_ok, headers, _) = tw.post_form("/_/login", "password=topsecret&next=/").await;
        assert_eq!(st_ok, StatusCode::SEE_OTHER);
        let cookie = headers
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(cookie.contains("Max-Age=7776000"));
        assert!(cookie.contains("HttpOnly"));

        let cookie_pair = cookie.split(';').next().unwrap();
        let req = Request::builder()
            .uri("/_/all")
            .header(header::COOKIE, cookie_pair)
            .body(Body::empty())
            .unwrap();
        let resp = tw.app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    });
}

#[test]
fn media_first_hyphae_and_inline_players() {
    rt().block_on(async {
        let tw = TestWiki::new(None, false);

        fs::create_dir_all(tw.dir.join("media")).unwrap();
        fs::write(tw.dir.join("media/song.mp3"), b"FAKE-MP3").unwrap();
        fs::write(tw.dir.join("media/clip.mp4"), b"FAKE-MP4").unwrap();
        fs::write(tw.dir.join("media/doc.pdf"), b"%PDF-1.4").unwrap();

        let (st, html) = tw.get("/media/song").await;
        assert_eq!(st, StatusCode::OK);
        assert!(html.contains("<audio controls preload=\"metadata\" src=\"/media/song.mp3\"></audio>"));
        assert!(html.contains("Add notes"));

        let req = Request::builder().uri("/media/song.mp3").body(Body::empty()).unwrap();
        let resp = tw.app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers().get(header::CONTENT_TYPE).unwrap(), "audio/mpeg");

        let (st_save, _, _) = tw
            .post_form(
                "/_/edit/media/showcase",
                "content=img+%7B%0A++clip.mp4+%7B+Demo+%7D%0A++doc.pdf+%7B+Spec+%7D%0A%7D",
            )
            .await;
        assert_eq!(st_save, StatusCode::SEE_OTHER);

        let (st_view, view_html) = tw.get("/media/showcase").await;
        assert_eq!(st_view, StatusCode::OK);
        assert!(view_html.contains("<video controls preload=\"metadata\" src=\"/media/clip.mp4\"></video>"));
        assert!(view_html.contains("<object data=\"/media/doc.pdf\" type=\"application/pdf\""));
    });
}

#[test]
fn move_migrates_attachments_rewrites_links_and_preserves_git_history() {
    rt().block_on(async {
        let tw = TestWiki::new(None, true);

        let (st, _, _) = tw
            .post_form(
                "/_/edit/projects/alpha",
                "content=%3D+Alpha+v1%0A%0Aimg+%7B%0A++shot.png%0A%7D",
            )
            .await;
        assert_eq!(st, StatusCode::SEE_OTHER);
        fs::write(tw.dir.join("projects/shot.png"), b"\x89PNGFAKE").unwrap();

        let (st2, _, _) = tw
            .post_form(
                "/_/edit/home-ref",
                "content=See+%5B%5Balpha%5D%5D+and+%5B%5Bprojects%2Falpha%7CProject+Alpha%5D%5D.%0A%0A%3D%3E+projects%2Falpha+%7C+Go%0A%3C%3D+projects%2Falpha+%7C+full",
            )
            .await;
        assert_eq!(st2, StatusCode::SEE_OTHER);

        tokio::time::sleep(Duration::from_millis(250)).await;

        let (st_mv, _, _) = tw
            .post_form(
                "/_/move/projects/alpha",
                "destination=archive/beta&move_children=1&update_links=1",
            )
            .await;
        assert_eq!(st_mv, StatusCode::SEE_OTHER);

        assert!(!tw.dir.join("projects/alpha.myco").exists());
        assert!(tw.dir.join("archive/beta.myco").exists());
        assert!(!tw.dir.join("projects/shot.png").exists());
        assert!(tw.dir.join("archive/shot.png").exists());

        let (st_raw, raw) = tw.get("/_/raw/home-ref").await;
        assert_eq!(st_raw, StatusCode::OK);
        assert!(raw.contains("[[beta]]"));
        assert!(raw.contains("[[archive/beta|Project Alpha]]"));
        assert!(raw.contains("=> archive/beta | Go"));
        assert!(raw.contains("<= archive/beta | full"));

        tokio::time::sleep(Duration::from_millis(350)).await;
        let pre_rename_rev = String::from_utf8(
            Command::new("git")
                .arg("-C")
                .arg(&tw.dir)
                .args(["log", "--follow", "--format=%H", "--", "archive/beta.myco"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .lines()
        .last()
        .unwrap()
        .to_string();

        let (st_diff, diff_html) = tw
            .get(&format!("/_/history/archive/beta?rev={pre_rename_rev}"))
            .await;
        assert_eq!(st_diff, StatusCode::OK);
        assert!(diff_html.contains("Alpha v1"));

        let (st_ed, ed_html) = tw
            .get(&format!("/_/edit/archive/beta?rev={pre_rename_rev}"))
            .await;
        assert_eq!(st_ed, StatusCode::OK);
        assert!(ed_html.contains("= Alpha v1"));
        assert!(ed_html.contains("Loaded revision"));
        assert!(ed_html.contains("data-skip-draft-restore=\"1\""));
        assert!(ed_html.contains("id=\"revert-btn\""));
    });
}

#[test]
fn edit_conflict_multiword_search_backlinks_and_utility_routes() {
    rt().block_on(async {
        let tw = TestWiki::new(None, false);

        tw.post_form("/_/edit/docs/rust-guide", "content=Rust+wiki+footnotes+guide%0A%0A%5B%5Bwanted-topic%5D%5D")
            .await;
        tw.post_form("/_/edit/orphan-note", "content=Unlinked+page")
            .await;

        let (st_conf, _, conf_html) = tw
            .post_form(
                "/_/edit/orphan-note",
                "content=stale&expected_version=0:0",
            )
            .await;
        assert_eq!(st_conf, StatusCode::CONFLICT);
        assert!(conf_html.contains("Edit conflict"));
        assert_eq!(
            fs::read_to_string(tw.dir.join("orphan-note.myco")).unwrap(),
            "Unlinked page"
        );

        let (st_s, s_html) = tw.get("/_/search?q=rust+footnotes").await;
        assert_eq!(st_s, StatusCode::OK);
        assert!(s_html.contains("docs/rust-guide"));
        assert!(s_html.contains("<mark>"));

        let (st_all, all_html) = tw.get("/_/all").await;
        assert_eq!(st_all, StatusCode::OK);
        assert!(all_html.contains("<ul class=\"index-list\">"));
        assert!(all_html.contains("docs/rust-guide"));

        let (st_rec, rec_html) = tw.get("/_/recent").await;
        assert_eq!(st_rec, StatusCode::OK);
        assert!(rec_html.contains("<ul class=\"index-list\">"));
        assert!(!rec_html.contains("recent-list"));
        assert!(rec_html.contains("docs/rust-guide"));
        assert!(rec_html.contains("class=\"recent-time\""));

        let (_, orph) = tw.get("/_/orphans").await;
        assert!(orph.contains("orphan-note"));
        let (_, want) = tw.get("/_/wanted").await;
        assert!(want.contains("wanted-topic"));

        let (st_today, _) = tw.get("/_/today").await;
        assert_eq!(st_today, StatusCode::SEE_OTHER);
        let (st_new, _) = tw.get("/_/new?path=a/b/c").await;
        assert_eq!(st_new, StatusCode::SEE_OTHER);
    });
}

#[test]
fn topbar_ui_add_reorder_remove_and_reset() {
    rt().block_on(async {
        let tw = TestWiki::new(None, false);
        tw.post_form("/_/edit/guide", "content=Guide+content").await;

        let (st, html) = tw.get("/").await;
        assert_eq!(st, StatusCode::OK);
        let tb_start = html.find("class=\"top-bar-links\"").unwrap();
        let tb_end = tb_start + html[tb_start..].find("</ul>").unwrap();
        let topbar_html = &html[tb_start..tb_end];
        assert!(topbar_html.contains("Recent changes"));
        assert!(!topbar_html.contains("href=\"/guide\""));

        let (st_add, _, _) = tw
            .post_form("/_/topbar", "action=add&target=projects%2Fnotes&label=My+Notes")
            .await;
        assert_eq!(st_add, StatusCode::SEE_OTHER);
        assert!(tw.dir.join(".myco-topbar").is_file());

        let (_, html2) = tw.get("/").await;
        assert!(html2.contains("href=\"/projects/notes\">My Notes</a>"));

        let (st_reset, _, _) = tw.post_form("/_/topbar", "action=reset").await;
        assert_eq!(st_reset, StatusCode::SEE_OTHER);
        assert!(!tw.dir.join(".myco-topbar").exists());
    });
}

#[test]
fn inbox_capture_bearer_auth_cors_and_formats() {
    rt().block_on(async {
        let tw = TestWiki::with_inbox_token(Some("pw"), Some("cap-tok-123"), false);

        let req_noauth = Request::builder()
            .method(Method::POST)
            .uri("/inbox")
            .body(Body::from("Sneaky note"))
            .unwrap();
        let resp_noauth = tw.app.clone().oneshot(req_noauth).await.unwrap();
        assert_eq!(resp_noauth.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            resp_noauth.headers().get(header::WWW_AUTHENTICATE).unwrap(),
            "Bearer"
        );

        let req_bad = Request::builder()
            .method(Method::POST)
            .uri("/inbox")
            .header(header::AUTHORIZATION, "Bearer wrong-token")
            .body(Body::from("Bad token"))
            .unwrap();
        let resp_bad = tw.app.clone().oneshot(req_bad).await.unwrap();
        assert_eq!(resp_bad.status(), StatusCode::UNAUTHORIZED);

        let req_opt = Request::builder()
            .method(Method::OPTIONS)
            .uri("/inbox")
            .body(Body::empty())
            .unwrap();
        let resp_opt = tw.app.clone().oneshot(req_opt).await.unwrap();
        assert_eq!(resp_opt.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            resp_opt
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .unwrap(),
            "*"
        );

        let req_plain = Request::builder()
            .method(Method::POST)
            .uri("/inbox")
            .header(header::AUTHORIZATION, "Bearer cap-tok-123")
            .header(header::ORIGIN, "https://example.org")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("Read Raft paper"))
            .unwrap();
        let resp_plain = tw.app.clone().oneshot(req_plain).await.unwrap();
        assert_eq!(resp_plain.status(), StatusCode::CREATED);
        assert_eq!(
            resp_plain
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .unwrap(),
            "*"
        );

        let req_bm = Request::builder()
            .method(Method::POST)
            .uri("/inbox")
            .header(header::AUTHORIZATION, "Bearer cap-tok-123")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(
                "title=Mycorrhiza&url=https%3A%2F%2Fmycorrhiza.wiki&text=great+wiki",
            ))
            .unwrap();
        let resp_bm = tw.app.clone().oneshot(req_bm).await.unwrap();
        assert_eq!(resp_bm.status(), StatusCode::CREATED);

        let disk = fs::read_to_string(tw.dir.join("inbox.myco")).unwrap();
        assert!(disk.contains("= Inbox"));
        assert!(disk.contains(": Read Raft paper"));
        assert!(disk.contains(": [[https://mycorrhiza.wiki|Mycorrhiza]]: great wiki"));
    });
}

#[test]
fn lint_reports_broken_links_ambiguous_orphans_and_unused_files() {
    rt().block_on(async {
        let tw = TestWiki::new(None, false);

        tw.post_form(
            "/_/edit",
            "content=See+%5B%5Bmissing-target%5D%5D+and+%5B%5Bdup%5D%5D.%0A%0Aimg+%7B%0A++used.png%0A++gone.png%0A%7D",
        )
        .await;
        tw.post_form("/_/edit/a/dup", "content=A+dup").await;
        tw.post_form("/_/edit/b/dup", "content=B+dup").await;
        tw.post_form("/_/edit/lonely-orphan", "content=Nobody+links+here")
            .await;

        fs::write(tw.dir.join("used.png"), b"\x89PNGUSED").unwrap();
        fs::write(tw.dir.join("unused-photo.png"), b"\x89PNGUNUSED").unwrap();

        let (st, html) = tw.get("/_/lint").await;
        assert_eq!(st, StatusCode::OK);
        assert!(html.contains("missing-target"));
        assert!(html.contains("[[dup]]"));
        assert!(html.contains("gone.png"));
        assert!(html.contains("lonely-orphan"));
        assert!(html.contains("unused-photo.png"));
        assert!(!html.contains("used.png"));

        let (st_del, _, _) = tw
            .post_form("/_/delete-attachment/unused-photo.png", "return_to=/_/lint")
            .await;
        assert_eq!(st_del, StatusCode::SEE_OTHER);
        assert!(!tw.dir.join("unused-photo.png").exists());

        let (_, html2) = tw.get("/_/lint").await;
        assert!(!html2.contains("unused-photo.png"));
    });
}

#[test]
fn categories_interwiki_and_interactive_todo_toggle() {
    rt().block_on(async {
        let tw = TestWiki::new(None, false);

        let body = "= Rust Notes\n\nTags: #Rust #self-hosted `#ignored`\n\nSee [[lobsters>t/rust]], [[lob>xyz123|Story]], [[gh>rust-lang/rust|Rust Repo]].\n\n=> lobsters>t/rust | **Lobsters** | Rust stories\n\n*x First task\n*v Done task\n";
        let (st, _, _) = tw
            .post_form(
                "/_/edit/notes/rust",
                &format!("content={}", percent_encode_form(body)),
            )
            .await;
        assert_eq!(st, StatusCode::SEE_OTHER);

        let (st_v, html) = tw.get("/notes/rust").await;
        assert_eq!(st_v, StatusCode::OK);
        assert!(html.contains("href=\"/_/categories/rust\""));
        assert!(html.contains("href=\"/_/categories/self-hosted\""));
        assert!(!html.contains("href=\"/_/categories/ignored\""));
        assert!(html.contains("href=\"https://lobste.rs/t/rust\""));
        assert!(html.contains("href=\"https://lobste.rs/s/xyz123\""));
        assert!(html.contains("href=\"https://github.com/rust-lang/rust\""));
        assert!(html.contains("class=\"rocket-desc\""));
        assert!(html.contains("Rust stories"));
        assert!(html.contains("action=\"/_/toggle-todo/notes/rust\""));

        let (st_cat, cat_html) = tw.get("/_/categories").await;
        assert_eq!(st_cat, StatusCode::OK);
        assert!(cat_html.contains("#rust"));
        assert!(cat_html.contains("#self-hosted"));

        let (st_tag, tag_html) = tw.get("/_/categories/rust").await;
        assert_eq!(st_tag, StatusCode::OK);
        assert!(tag_html.contains("notes/rust"));

        let (_, lint_html) = tw.get("/_/lint").await;
        assert!(!lint_html.contains("lobsters&gt;"));
        assert!(!lint_html.contains("gh&gt;"));

        let (st_iw, _, _) = tw
            .post_form(
                "/_/interwiki",
                "action=add&prefix=custom&template=https%3A%2F%2Fexample.org%2F%7BNAME%7D",
            )
            .await;
        assert_eq!(st_iw, StatusCode::SEE_OTHER);
        let (_, iw_html) = tw.get("/_/interwiki").await;
        assert!(iw_html.contains("custom&gt;"));
        assert!(iw_html.contains("lobsters&gt;"));

        let req_fetch = Request::builder()
            .method(Method::POST)
            .uri("/_/toggle-todo/notes/rust")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("x-requested-with", "fetch")
            .body(Body::from("index=0"))
            .unwrap();
        let resp_fetch = tw.app.clone().oneshot(req_fetch).await.unwrap();
        assert_eq!(resp_fetch.status(), StatusCode::OK);

        let disk = fs::read_to_string(tw.dir.join("notes/rust.myco")).unwrap();
        assert!(disk.contains("*v First task"));
        assert!(disk.contains("*v Done task"));

        let (st_tog2, _, _) = tw.post_form("/_/toggle-todo/notes/rust", "index=1").await;
        assert_eq!(st_tog2, StatusCode::SEE_OTHER);
        let disk2 = fs::read_to_string(tw.dir.join("notes/rust.myco")).unwrap();
        assert!(disk2.contains("*x Done task"));
    });
}

#[test]
fn signed_share_links_readonly_asset_isolation_and_revocation() {
    rt().block_on(async {
        let tw = TestWiki::new(Some("secretpw"), true);

        let (st_login, headers, _) = tw.post_form("/_/login", "password=secretpw&next=/").await;
        assert_eq!(st_login, StatusCode::SEE_OTHER);
        let cookie_pair = headers
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();

        fs::write(tw.dir.join("public-pic.png"), b"\x89PNGPUB").unwrap();
        fs::write(tw.dir.join("private-secret.png"), b"\x89PNGPRIV").unwrap();

        let req_save = Request::builder()
            .method(Method::POST)
            .uri("/_/edit/shared-doc")
            .header(header::COOKIE, &cookie_pair)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(
                "content=%3D+Public+Note%0A%0ASee+%5B%5Bprivate-page%5D%5D+and+%5B%5Blobsters%3Et%2Frust%7CRust%5D%5D.%0A%0Aimg+%7B%0A++public-pic.png%0A%7D",
            ))
            .unwrap();
        assert_eq!(
            tw.app.clone().oneshot(req_save).await.unwrap().status(),
            StatusCode::SEE_OTHER
        );

        let req_create = Request::builder()
            .method(Method::POST)
            .uri("/_/shared")
            .header(header::COOKIE, &cookie_pair)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("page=shared-doc&ttl=7d"))
            .unwrap();
        assert_eq!(
            tw.app.clone().oneshot(req_create).await.unwrap().status(),
            StatusCode::SEE_OTHER
        );

        let req_list = Request::builder()
            .uri("/_/shared")
            .header(header::COOKIE, &cookie_pair)
            .body(Body::empty())
            .unwrap();
        let resp_list = tw.app.clone().oneshot(req_list).await.unwrap();
        assert_eq!(resp_list.status(), StatusCode::OK);
        let list_html = String::from_utf8_lossy(
            &resp_list.into_body().collect().await.unwrap().to_bytes(),
        )
        .into_owned();
        assert!(list_html.contains("Active links (1)"));

        let share_prefix = "/_/share/";
        let start = list_html.find(share_prefix).expect("share path present");
        let after = &list_html[start..];
        let end = after.find('"').unwrap();
        let share_path = after[..end].to_string();
        let token = share_path.strip_prefix(share_prefix).unwrap().to_string();

        let (st_priv, _) = tw.get("/shared-doc").await;
        assert_eq!(st_priv, StatusCode::SEE_OTHER);

        let (st_sh, sh_html) = tw.get(&share_path).await;
        assert_eq!(st_sh, StatusCode::OK);
        assert!(sh_html.contains("Public Note"));
        assert!(sh_html.contains("Shared read-only"));
        assert!(sh_html.contains("https://lobste.rs/t/rust"));
        assert!(sh_html.contains(&format!("/_/share/{token}/asset/public-pic.png")));
        assert!(!sh_html.contains("/_/edit"));
        assert!(!sh_html.contains("href=\"/private-page\""));

        let (st_ok_asset, _) = tw
            .get(&format!("/_/share/{token}/asset/public-pic.png"))
            .await;
        assert_eq!(st_ok_asset, StatusCode::OK);
        let (st_deny_asset, _) = tw
            .get(&format!("/_/share/{token}/asset/private-secret.png"))
            .await;
        assert_eq!(st_deny_asset, StatusCode::FORBIDDEN);

        tokio::time::sleep(Duration::from_millis(250)).await;
        let ls_files = String::from_utf8(
            Command::new("git")
                .arg("-C")
                .arg(&tw.dir)
                .args(["ls-files"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert!(!ls_files.contains(".myco-shares"));

        let req_rev = Request::builder()
            .method(Method::POST)
            .uri("/_/share/revoke")
            .header(header::COOKIE, &cookie_pair)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("token={token}&return_to=/_/shared")))
            .unwrap();
        assert_eq!(
            tw.app.clone().oneshot(req_rev).await.unwrap().status(),
            StatusCode::SEE_OTHER
        );
        let (st_after, _) = tw.get(&share_path).await;
        assert_eq!(st_after, StatusCode::NOT_FOUND);
    });
}

#[test]
fn global_history_rendered_revisions_and_git_remote_sync() {
    rt().block_on(async {
        let tw = TestWiki::new(None, true);

        let bare_dir = std::env::temp_dir().join(format!(
            "myco-bare-{}-{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&bare_dir);
        fs::create_dir_all(&bare_dir).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "--bare", "-q"])
                .arg(&bare_dir)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(&tw.dir)
                .args(["remote", "add", "origin"])
                .arg(&bare_dir)
                .status()
                .unwrap()
                .success()
        );

        tw.post_form("/_/edit/doc", "content=%3D+Doc+V1%0A%0A**Hello+v1**")
            .await;
        tokio::time::sleep(Duration::from_millis(250)).await;
        tw.post_form("/_/edit/doc", "content=%3D+Doc+V2%0A%0AUpdated+body")
            .await;
        tokio::time::sleep(Duration::from_millis(250)).await;

        let (st_g, g_html) = tw.get("/_/history").await;
        assert_eq!(st_g, StatusCode::OK);
        assert!(g_html.contains("Wiki history"));
        assert!(g_html.contains("create: doc"));
        assert!(g_html.contains("edit: doc"));
        assert!(g_html.contains("view=render"));

        let v1_hash = String::from_utf8(
            Command::new("git")
                .arg("-C")
                .arg(&tw.dir)
                .args(["log", "--format=%H", "--", "doc.myco"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .lines()
        .last()
        .unwrap()
        .to_string();

        let (st_ren, ren_html) = tw
            .get(&format!("/_/history/doc?rev={v1_hash}&view=render"))
            .await;
        assert_eq!(st_ren, StatusCode::OK);
        assert!(ren_html.contains("<strong>Hello v1</strong>"));
        assert!(!ren_html.contains("Updated body"));

        let (st_sync, _, sync_html) = tw.post_form("/_/sync", "remote=origin").await;
        assert_eq!(st_sync, StatusCode::OK);
        assert!(sync_html.contains("Synced origin/"));

        let bare_log = String::from_utf8(
            Command::new("git")
                .arg("-C")
                .arg(&bare_dir)
                .args(["log", "--all", "--oneline"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert!(bare_log.contains("edit: doc"));

        let _ = fs::remove_dir_all(&bare_dir);
    });
}

fn percent_encode_form(s: &str) -> String {
    use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
    utf8_percent_encode(s, NON_ALPHANUMERIC).to_string()
}

#[test]
fn git_sync_rejects_unconfigured_and_option_injection_remotes() {
    rt().block_on(async {
        let tw = TestWiki::new(None, true);

        // Create a `main` and `master` directory to ensure `--upload-pack` cannot target them.
        tw.post_form("/_/edit/main/x", "content=hi").await;
        tw.post_form("/_/edit/master/x", "content=hi").await;
        tokio::time::sleep(Duration::from_millis(200)).await;

        let marker = tw.dir.join("rce-marker");
        let payload = format!("--upload-pack=touch {}", marker.display());
        let (st1, _, html1) = tw
            .post_form("/_/sync", &format!("remote={}", percent_encode_form(&payload)))
            .await;
        assert_eq!(st1, StatusCode::OK);
        assert!(html1.contains("Invalid or unconfigured git remote"));
        assert!(!marker.exists());

        let (st2, _, html2) = tw
            .post_form(
                "/_/sync",
                &format!("remote={}", percent_encode_form("https://evil.example/repo.git")),
            )
            .await;
        assert_eq!(st2, StatusCode::OK);
        assert!(html2.contains("Invalid or unconfigured git remote"));

        let (st3, _, html3) = tw.post_form("/_/sync", "remote=notconfigured").await;
        assert_eq!(st3, StatusCode::OK);
        assert!(html3.contains("Invalid or unconfigured git remote"));
    });
}

#[test]
fn share_tokens_decoupled_from_password_and_secret_excluded_from_git() {
    rt().block_on(async {
        let tw = TestWiki::new(Some("old-password"), true);
        let (_, headers, _) = tw.post_form("/_/login", "password=old-password&next=/").await;
        let cookie_pair = headers
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();

        let req_save = Request::builder()
            .method(Method::POST)
            .uri("/_/edit/shared-note")
            .header(header::COOKIE, &cookie_pair)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("content=Hello+world"))
            .unwrap();
        assert_eq!(
            tw.app.clone().oneshot(req_save).await.unwrap().status(),
            StatusCode::SEE_OTHER
        );

        let req_share = Request::builder()
            .method(Method::POST)
            .uri("/_/shared")
            .header(header::COOKIE, &cookie_pair)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("page=shared-note"))
            .unwrap();
        assert_eq!(
            tw.app.clone().oneshot(req_share).await.unwrap().status(),
            StatusCode::SEE_OTHER
        );

        let secret_file = tw.dir.join(".myco-secret");
        assert!(secret_file.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&secret_file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            let shares_mode =
                fs::metadata(tw.dir.join(".myco-shares")).unwrap().permissions().mode() & 0o777;
            assert_eq!(shares_mode, 0o600);
        }

        let req_save2 = Request::builder()
            .method(Method::POST)
            .uri("/_/edit/other")
            .header(header::COOKIE, &cookie_pair)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("content=Trigger+commit"))
            .unwrap();
        tw.app.clone().oneshot(req_save2).await.unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        let ls_files = String::from_utf8(
            Command::new("git")
                .arg("-C")
                .arg(&tw.dir)
                .args(["ls-files"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert!(!ls_files.contains(".myco-secret"));
        assert!(!ls_files.contains(".myco-shares"));

        // Verify share token survives rotating `MYCO_PASSWORD` (decoupled signing key).
        let wiki = Wiki::open(&tw.dir, 5 * 1024 * 1024).unwrap();
        let active = myco::share::list_active(&wiki);
        assert_eq!(active.len(), 1);
        let token = active[0].token.clone();

        let rotated_state = AppState {
            wiki,
            index: PageIndex::new(),
            git: GitAutoCommit::detect(&tw.dir),
            auth: AuthConfig::new(Some("brand-new-password".to_string()), false),
            journal_dir: "journal".to_string(),
            inbox_page: "inbox".to_string(),
        };
        let rotated_app = myco::build_router(rotated_state);
        let resp = rotated_app
            .oneshot(
                Request::builder()
                    .uri(format!("/_/share/{token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    });
}

#[test]
fn no_inline_onsubmit_xss_and_encoded_delete_urls() {
    rt().block_on(async {
        let tw = TestWiki::new(None, false);

        let dir_seg = "x');alert(1);('";
        let page_url_enc = format!("/_/edit/{}/note", percent_encode_form(dir_seg));
        let (st_save, _, _) = tw.post_form(&page_url_enc, "content=Hello").await;
        assert_eq!(st_save, StatusCode::SEE_OTHER);
        fs::write(tw.dir.join(dir_seg).join("pic.png"), b"\x89PNG").unwrap();

        let (st_lint, lint_html) = tw.get("/_/lint").await;
        assert_eq!(st_lint, StatusCode::OK);
        assert!(!lint_html.contains("onsubmit="));
        assert!(lint_html.contains("data-confirm="));

        let (st_view, view_html) = tw
            .get(&format!("/{}/note", percent_encode_form(dir_seg)))
            .await;
        assert_eq!(st_view, StatusCode::OK);
        assert!(!view_html.contains("onsubmit="));
        assert!(view_html.contains("data-confirm="));
    });
}

#[test]
fn non_ascii_svg_preserves_attachment_disposition_and_sandbox_csp() {
    rt().block_on(async {
        let tw = TestWiki::new(None, false);
        fs::write(
            tw.dir.join("café.svg"),
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>",
        )
        .unwrap();

        let req = Request::builder()
            .uri("/caf%C3%A9.svg")
            .body(Body::empty())
            .unwrap();
        let resp = tw.app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/svg+xml"
        );
        let disp = resp
            .headers()
            .get(header::CONTENT_DISPOSITION)
            .expect("Content-Disposition must never be dropped on non-ASCII filenames")
            .to_str()
            .unwrap();
        assert!(disp.starts_with("attachment; filename="));
        assert!(disp.contains("filename*=UTF-8''"));
        assert_eq!(
            resp.headers().get("x-content-type-options").unwrap(),
            "nosniff"
        );
        let csp = resp
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(csp.contains("sandbox"));
    });
}

#[cfg(unix)]
#[test]
fn symlinks_blocked_for_pages_uploads_and_dotfile_assets() {
    use std::os::unix::fs::symlink;

    rt().block_on(async {
        let tw = TestWiki::new(None, true);

        let outside_dir = std::env::temp_dir().join(format!(
            "myco-outside-{}-{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&outside_dir);
        fs::create_dir_all(&outside_dir).unwrap();
        let outside_secret = outside_dir.join("secret.txt");
        fs::write(&outside_secret, "TOP_SECRET_OUTSIDE").unwrap();

        symlink(&outside_secret, tw.dir.join("escaped.myco")).unwrap();
        let (st_page, body_page) = tw.get("/escaped").await;
        assert_ne!(st_page, StatusCode::OK);
        assert!(!body_page.contains("TOP_SECRET_OUTSIDE"));
        let (st_raw, body_raw) = tw.get("/_/raw/escaped").await;
        assert_ne!(st_raw, StatusCode::OK);
        assert!(!body_raw.contains("TOP_SECRET_OUTSIDE"));

        symlink(&outside_dir, tw.dir.join("escape_dir")).unwrap();
        let (st_write, _, _) = tw
            .post_form("/_/edit/escape_dir/pwn", "content=pwned")
            .await;
        assert_ne!(st_write, StatusCode::SEE_OTHER);
        assert!(!outside_dir.join("pwn.myco").exists());

        let req_up = Request::builder()
            .method(Method::POST)
            .uri("/_/upload/escape_dir/pwn")
            .header("x-filename", "evil.txt")
            .body(Body::from("evil"))
            .unwrap();
        let resp_up = tw.app.clone().oneshot(req_up).await.unwrap();
        assert_eq!(resp_up.status(), StatusCode::BAD_REQUEST);
        assert!(!outside_dir.join("evil.txt").exists());

        fs::write(tw.dir.join(".myco-shares"), "deadbeefdeadbeef | secret | 1 | 0\n").unwrap();
        symlink(tw.dir.join(".myco-shares"), tw.dir.join("leak-shares.txt")).unwrap();
        symlink(tw.dir.join(".git/config"), tw.dir.join("leak-git.txt")).unwrap();

        let (st_s, body_s) = tw.get("/leak-shares.txt").await;
        assert_eq!(st_s, StatusCode::NOT_FOUND);
        assert!(!body_s.contains("deadbeefdeadbeef"));

        let (st_g, body_g) = tw.get("/leak-git.txt").await;
        assert_eq!(st_g, StatusCode::NOT_FOUND);
        assert!(!body_g.contains("[core]"));

        let _ = fs::remove_dir_all(&outside_dir);
    });
}

#[test]
fn redirects_block_non_ascii_crash_and_open_redirects_and_error_param_removed() {
    rt().block_on(async {
        let tw = TestWiki::new(None, false);

        // Non-ASCII `next` must NOT panic `Redirect::to`, and must redirect safely to `/`.
        let req_utf8 = Request::builder()
            .uri("/_/login?next=/caf%C3%A9")
            .body(Body::empty())
            .unwrap();
        let resp_utf8 = tw.app.clone().oneshot(req_utf8).await.unwrap();
        assert_eq!(resp_utf8.status(), StatusCode::SEE_OTHER);
        assert_eq!(resp_utf8.headers().get(header::LOCATION).unwrap(), "/");

        let req_bs = Request::builder()
            .uri("/_/login?next=/%5Cevil.example")
            .body(Body::empty())
            .unwrap();
        let resp_bs = tw.app.clone().oneshot(req_bs).await.unwrap();
        assert_eq!(resp_bs.status(), StatusCode::SEE_OTHER);
        assert_eq!(resp_bs.headers().get(header::LOCATION).unwrap(), "/");

        let req_proto = Request::builder()
            .uri("//evil.example/")
            .body(Body::empty())
            .unwrap();
        let resp_proto = tw.app.clone().oneshot(req_proto).await.unwrap();
        assert_eq!(resp_proto.status(), StatusCode::BAD_REQUEST);
        assert!(resp_proto.headers().get(header::LOCATION).is_none());

        tw.post_form("/_/edit", "content=Home+page").await;
        let (st_home, home_html) = tw.get("/?error=Spoofed+Security+Warning").await;
        assert_eq!(st_home, StatusCode::OK);
        assert!(!home_html.contains("Spoofed Security Warning"));
    });
}

#[test]
fn rate_limiting_enforces_per_ip_and_global_buckets_on_inbox_and_login() {
    use axum::extract::ConnectInfo;
    use std::net::SocketAddr;

    rt().block_on(async {
        let tw = TestWiki::with_inbox_token(Some("secret"), Some("good-token"), false);

        let send_bad_inbox = |ip: &str| {
            let addr: SocketAddr = format!("{ip}:12345").parse().unwrap();
            let mut req = Request::builder()
                .method(Method::POST)
                .uri("/inbox")
                .header(header::AUTHORIZATION, "Bearer wrong-token")
                .body(Body::from("note"))
                .unwrap();
            req.extensions_mut().insert(ConnectInfo(addr));
            tw.app.clone().oneshot(req)
        };

        for _ in 0..10 {
            let resp = send_bad_inbox("198.51.100.1").await.unwrap();
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        }
        let blocked_ip1 = send_bad_inbox("198.51.100.1").await.unwrap();
        assert_eq!(blocked_ip1.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(blocked_ip1.headers().get(header::RETRY_AFTER).is_some());

        for ip in ["198.51.100.2", "198.51.100.3"] {
            for _ in 0..10 {
                let resp = send_bad_inbox(ip).await.unwrap();
                assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
            }
        }

        let blocked_global = send_bad_inbox("198.51.100.4").await.unwrap();
        assert_eq!(blocked_global.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(blocked_global.headers().get(header::RETRY_AFTER).is_some());

        let addr_ok: SocketAddr = "198.51.100.9:5555".parse().unwrap();
        let mut login_req = Request::builder()
            .method(Method::POST)
            .uri("/_/login")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("password=secret&next=/"))
            .unwrap();
        login_req.extensions_mut().insert(ConnectInfo(addr_ok));
        let login_resp = tw.app.clone().oneshot(login_req).await.unwrap();
        assert_eq!(login_resp.status(), StatusCode::SEE_OTHER);
    });
}

#[test]
fn moving_shared_page_revokes_stale_share_links() {
    rt().block_on(async {
        let tw = TestWiki::new(Some("pw"), false);
        let (_, headers, _) = tw.post_form("/_/login", "password=pw&next=/").await;
        let cookie_pair = headers
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();

        for (uri, body) in [
            ("/_/edit/secret", "content=Old+shared+parent"),
            ("/_/edit/secret/child", "content=Old+shared+child"),
            ("/_/shared", "page=secret"),
            ("/_/shared", "page=secret/child"),
        ] {
            let req = Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header(header::COOKIE, &cookie_pair)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap();
            assert_eq!(
                tw.app.clone().oneshot(req).await.unwrap().status(),
                StatusCode::SEE_OTHER
            );
        }

        let wiki = Wiki::open(&tw.dir, 5 * 1024 * 1024).unwrap();
        let shares = myco::share::list_active(&wiki);
        assert_eq!(shares.len(), 2);
        let paths: Vec<String> = shares.into_iter().map(|s| s.share_path).collect();

        for sp in &paths {
            let (st, _) = tw.get(sp).await;
            assert_eq!(st, StatusCode::OK);
        }

        let req_mv = Request::builder()
            .method(Method::POST)
            .uri("/_/move/secret")
            .header(header::COOKIE, &cookie_pair)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("destination=archive/secret&move_children=1"))
            .unwrap();
        assert_eq!(
            tw.app.clone().oneshot(req_mv).await.unwrap().status(),
            StatusCode::SEE_OTHER
        );

        for (uri, body) in [
            ("/_/edit/secret", "content=NEW_PRIVATE_PARENT"),
            ("/_/edit/secret/child", "content=NEW_PRIVATE_CHILD"),
        ] {
            let req = Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header(header::COOKIE, &cookie_pair)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap();
            assert_eq!(
                tw.app.clone().oneshot(req).await.unwrap().status(),
                StatusCode::SEE_OTHER
            );
        }

        for sp in &paths {
            let (st, html) = tw.get(sp).await;
            assert_eq!(st, StatusCode::NOT_FOUND);
            assert!(!html.contains("NEW_PRIVATE"));
        }
    });
}

#[test]
fn sidebar_tree_expansion_and_contextual_new_subpage_input() {
    rt().block_on(async {
        let tw = TestWiki::new(None, false);
        tw.post_form("/_/edit/docs", "content=Docs").await;
        tw.post_form("/_/edit/docs/guide", "content=Guide").await;
        tw.post_form("/_/edit/docs/guide/deep", "content=Deep").await;

        for uri in ["/", "/_/lint"] {
            let (st, html) = tw.get(uri).await;
            assert_eq!(st, StatusCode::OK);
            assert!(html.contains("placeholder=\"New page…\""));
            assert!(!html.contains("name=\"parent\""));
        }

        let (st_mid, html_mid) = tw.get("/docs/guide").await;
        assert_eq!(st_mid, StatusCode::OK);
        assert!(html_mid.contains("placeholder=\"New subpage…\""));
        assert!(html_mid.contains("name=\"parent\" value=\"docs/guide\""));
        assert!(html_mid.contains("<details class=\"tree-folder\" open><summary><a href=\"/docs\" class=\"tree-link\">docs</a></summary>"));
        assert!(html_mid.contains("<details class=\"tree-folder\"><summary><a href=\"/docs/guide\" class=\"tree-link current\">guide</a></summary>"));

        let (st_deep, html_deep) = tw.get("/docs/guide/deep").await;
        assert_eq!(st_deep, StatusCode::OK);
        assert!(html_deep.contains("placeholder=\"New subpage…\""));
        assert!(html_deep.contains("name=\"parent\" value=\"docs/guide/deep\""));
        assert!(html_deep.contains("<details class=\"tree-folder\" open><summary><a href=\"/docs\" class=\"tree-link\">docs</a></summary>"));
        assert!(html_deep.contains("<details class=\"tree-folder\" open><summary><a href=\"/docs/guide\" class=\"tree-link\">guide</a></summary>"));

        let req_sub = Request::builder()
            .uri("/_/new?parent=docs%2Fguide&path=next")
            .body(Body::empty())
            .unwrap();
        let resp_sub = tw.app.clone().oneshot(req_sub).await.unwrap();
        assert_eq!(resp_sub.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            resp_sub.headers().get(header::LOCATION).unwrap(),
            "/_/edit/docs/guide/next"
        );

        let req_root = Request::builder()
            .uri("/_/new?path=example-main-page%2Fnew-example-subpage")
            .body(Body::empty())
            .unwrap();
        let resp_root = tw.app.clone().oneshot(req_root).await.unwrap();
        assert_eq!(resp_root.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            resp_root.headers().get(header::LOCATION).unwrap(),
            "/_/edit/example-main-page/new-example-subpage"
        );
    });
}

#[test]
fn static_assets_bundled_and_precompressed_negotiation() {
    use std::io::Read;

    rt().block_on(async {
        let tw = TestWiki::new(None, false);

        for (uri, expected_ct, expected_snippets) in [
            (
                "/_/static/style.css",
                "text/css; charset=utf-8",
                vec![":root {", ".top-bar {", ".prose {", "@media print {"],
            ),
            (
                "/_/static/app.js",
                "application/javascript; charset=utf-8",
                vec![
                    "myco:draft:",
                    "uploadFile",
                    "data-confirm",
                    "todo-toggle-form",
                    "copy-share-btn",
                    "interwiki-favicon",
                    "shortcuts-dialog",
                    "myco:navigate",
                ],
            ),
        ] {
            let req_raw = Request::builder().uri(uri).body(Body::empty()).unwrap();
            let resp_raw = tw.app.clone().oneshot(req_raw).await.unwrap();
            assert_eq!(resp_raw.status(), StatusCode::OK);
            assert_eq!(resp_raw.headers().get(header::CONTENT_TYPE).unwrap(), expected_ct);
            assert_eq!(
                resp_raw.headers().get(header::VARY).unwrap(),
                "Accept-Encoding"
            );
            assert!(resp_raw.headers().get(header::CONTENT_ENCODING).is_none());
            let raw_bytes = resp_raw.into_body().collect().await.unwrap().to_bytes();
            let raw_text = std::str::from_utf8(&raw_bytes).unwrap();
            for snippet in expected_snippets {
                assert!(
                    raw_text.contains(snippet),
                    "{uri} missing expected snippet: {snippet}"
                );
            }

            let req_br = Request::builder()
                .uri(uri)
                .header(header::ACCEPT_ENCODING, "gzip, deflate, br, zstd")
                .body(Body::empty())
                .unwrap();
            let resp_br = tw.app.clone().oneshot(req_br).await.unwrap();
            assert_eq!(resp_br.status(), StatusCode::OK);
            assert_eq!(resp_br.headers().get(header::CONTENT_ENCODING).unwrap(), "br");
            assert_eq!(resp_br.headers().get(header::VARY).unwrap(), "Accept-Encoding");
            let br_bytes = resp_br.into_body().collect().await.unwrap().to_bytes();
            assert!(br_bytes.len() < raw_bytes.len());
            let mut br_decoded = Vec::new();
            brotli::Decompressor::new(&br_bytes[..], 4096)
                .read_to_end(&mut br_decoded)
                .unwrap();
            assert_eq!(br_decoded, &raw_bytes[..]);

            for ae in ["gzip, deflate", "br;q=0, gzip", "br;q=0.5, gzip;q=1.0"] {
                let req_gz = Request::builder()
                    .uri(uri)
                    .header(header::ACCEPT_ENCODING, ae)
                    .body(Body::empty())
                    .unwrap();
                let resp_gz = tw.app.clone().oneshot(req_gz).await.unwrap();
                assert_eq!(resp_gz.status(), StatusCode::OK);
                assert_eq!(
                    resp_gz.headers().get(header::CONTENT_ENCODING).unwrap(),
                    "gzip",
                    "expected gzip for Accept-Encoding: {ae}"
                );
                let gz_bytes = resp_gz.into_body().collect().await.unwrap().to_bytes();
                assert!(gz_bytes.len() < raw_bytes.len());
                let mut gz_decoded = Vec::new();
                flate2::read::GzDecoder::new(&gz_bytes[..])
                    .read_to_end(&mut gz_decoded)
                    .unwrap();
                assert_eq!(gz_decoded, &raw_bytes[..]);
            }

            let req_none = Request::builder()
                .uri(uri)
                .header(header::ACCEPT_ENCODING, "br;q=0, gzip;q=0")
                .body(Body::empty())
                .unwrap();
            let resp_none = tw.app.clone().oneshot(req_none).await.unwrap();
            assert_eq!(resp_none.status(), StatusCode::OK);
            assert!(resp_none.headers().get(header::CONTENT_ENCODING).is_none());
            let none_bytes = resp_none.into_body().collect().await.unwrap().to_bytes();
            assert_eq!(&none_bytes[..], &raw_bytes[..]);
        }

        let (st_root, html_root) = tw.get("/").await;
        assert_eq!(st_root, StatusCode::OK);
        assert!(html_root.contains("viewport-fit=cover"));
        assert!(html_root.contains("<meta name=\"apple-mobile-web-app-capable\" content=\"yes\">"));
        assert!(!html_root.contains("black-translucent"));
        assert!(html_root.contains("<div class=\"ios-status-bar\" aria-hidden=\"true\"></div>"));
        assert!(html_root.contains(
            "<link rel=\"manifest\" href=\"/_/static/manifest.webmanifest?v="
        ));
        assert!(html_root.contains(
            "<link rel=\"apple-touch-icon\" sizes=\"180x180\" href=\"/_/static/apple-touch-icon.png?v="
        ));
        assert!(html_root.contains("<meta name=\"apple-mobile-web-app-title\" content=\"myco\">"));

        let req_manifest = Request::builder()
            .uri("/_/static/manifest.webmanifest")
            .body(Body::empty())
            .unwrap();
        let resp_manifest = tw.app.clone().oneshot(req_manifest).await.unwrap();
        assert_eq!(resp_manifest.status(), StatusCode::OK);
        assert_eq!(
            resp_manifest.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/manifest+json; charset=utf-8"
        );
        let manifest_bytes = resp_manifest.into_body().collect().await.unwrap().to_bytes();
        let manifest_text = std::str::from_utf8(&manifest_bytes).unwrap();
        assert!(manifest_text.contains("\"display\": \"standalone\""));
        assert!(manifest_text.contains("\"background_color\": \"#222222\""));

        let req_icon = Request::builder()
            .uri("/_/static/apple-touch-icon.png")
            .body(Body::empty())
            .unwrap();
        let resp_icon = tw.app.clone().oneshot(req_icon).await.unwrap();
        assert_eq!(resp_icon.status(), StatusCode::OK);
        assert_eq!(
            resp_icon.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/png"
        );
        let icon_bytes = resp_icon.into_body().collect().await.unwrap().to_bytes();
        assert!(icon_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    });
}

#[test]
fn attachments_support_byte_ranges_and_etag_304() {
    rt().block_on(async {
        let tw = TestWiki::new(None, false);
        let payload = b"0123456789abcdefghijklmnopqrstuvwxyz";
        fs::write(tw.dir.join("clip.mp4"), payload).unwrap();

        let req = Request::builder()
            .uri("/clip.mp4")
            .body(Body::empty())
            .unwrap();
        let resp = tw.app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers().get(header::ACCEPT_RANGES).unwrap(), "bytes");
        let etag = resp
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let full = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&full[..], payload);

        let req_304 = Request::builder()
            .uri("/clip.mp4")
            .header(header::IF_NONE_MATCH, &etag)
            .body(Body::empty())
            .unwrap();
        let resp_304 = tw.app.clone().oneshot(req_304).await.unwrap();
        assert_eq!(resp_304.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(resp_304.headers().get(header::ETAG).unwrap(), &etag);
        assert!(resp_304.into_body().collect().await.unwrap().to_bytes().is_empty());

        let req_part = Request::builder()
            .uri("/clip.mp4")
            .header(header::RANGE, "bytes=10-15")
            .body(Body::empty())
            .unwrap();
        let resp_part = tw.app.clone().oneshot(req_part).await.unwrap();
        assert_eq!(resp_part.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            resp_part.headers().get(header::CONTENT_RANGE).unwrap(),
            format!("bytes 10-15/{}", payload.len()).as_str()
        );
        assert_eq!(resp_part.headers().get(header::CONTENT_LENGTH).unwrap(), "6");
        let slice = resp_part.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&slice[..], b"abcdef");

        let req_suffix = Request::builder()
            .uri("/clip.mp4")
            .header(header::RANGE, "bytes=-4")
            .body(Body::empty())
            .unwrap();
        let resp_suffix = tw.app.clone().oneshot(req_suffix).await.unwrap();
        assert_eq!(resp_suffix.status(), StatusCode::PARTIAL_CONTENT);
        let tail = resp_suffix.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&tail[..], b"wxyz");

        let req_416 = Request::builder()
            .uri("/clip.mp4")
            .header(header::RANGE, "bytes=999-1000")
            .body(Body::empty())
            .unwrap();
        let resp_416 = tw.app.clone().oneshot(req_416).await.unwrap();
        assert_eq!(resp_416.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(
            resp_416.headers().get(header::CONTENT_RANGE).unwrap(),
            format!("bytes */{}", payload.len()).as_str()
        );
    });
}

#[test]
fn case_insensitive_page_urls_redirect_permanently_to_canonical_path() {
    rt().block_on(async {
        let tw = TestWiki::new(None, false);
        fs::create_dir_all(tw.dir.join("projects")).unwrap();
        fs::write(tw.dir.join("projects/wiki.myco"), "= Wiki\nHello!").unwrap();

        let req = Request::builder()
            .uri("/Projects/WIKI")
            .body(Body::empty())
            .unwrap();
        let resp = tw.app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(
            resp.headers().get(header::LOCATION).unwrap(),
            "/projects/wiki"
        );
    });
}

#[test]
fn git_wait_idle_drains_background_commit() {
    let dir = std::env::temp_dir().join(format!("myco-git-drain-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );
    fs::write(dir.join("hello.myco"), "= Hello\n").unwrap();

    let git = GitAutoCommit::detect(&dir);
    assert!(git.is_enabled());
    git.commit_in_background("create: hello".to_string());
    git.wait_idle();

    let log = git.log_for_file(Some("hello.myco"), 5);
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].subject, "create: hello");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn richer_search_operators_work_over_http() {
    rt().block_on(async {
        let tw = TestWiki::new(None, false);

        tw.post_form(
            "/_/edit/recipes/sourdough",
            "content=Feed+the+sourdough+starter+daily.%0A%23baking",
        )
        .await;
        tw.post_form(
            "/_/edit/recipes/pancakes",
            "content=Sourdough+discard+pancakes.%0A%23baking+%23quick",
        )
        .await;
        tw.post_form(
            "/_/edit/journal/2026-12-24",
            "content=Baked+sourdough+today.%0A%23journal",
        )
        .await;

        let results_slice = |html: &str| -> String {
            let start = html.find("class=\"search-results\"").unwrap();
            let end = start + html[start..].find("</ul>").unwrap();
            html[start..end].to_string()
        };

        let (st, html) = tw
            .get("/_/search?q=%22sourdough+starter%22+tag%3Abaking+path%3Arecipes")
            .await;
        assert_eq!(st, StatusCode::OK);
        assert!(html.contains("class=\"hint-line\""));
        let res = results_slice(&html);
        assert!(res.contains("recipes/sourdough"));
        assert!(!res.contains("recipes/pancakes"));
        assert!(!res.contains("journal/2026-12-24"));
        assert!(res.contains("<mark>sourdough starter</mark>"));

        let (st_or, html_or) = tw
            .get("/_/search?q=title%3Apancakes+OR+path%3Ajournal+-tag%3Aquick")
            .await;
        assert_eq!(st_or, StatusCode::OK);
        let res_or = results_slice(&html_or);
        assert!(res_or.contains("journal/2026-12-24"));
        assert!(!res_or.contains("recipes/pancakes"));
        assert!(!res_or.contains("recipes/sourdough"));
    });
}

#[test]
fn search_json_requires_session_and_returns_compact_hits() {
    rt().block_on(async {
        let tw = TestWiki::new(Some("hunter2"), false);

        // Unauthenticated JSON search redirects to login instead of leaking results.
        let unauth = Request::builder()
            .uri("/_/search?q=rust&format=json")
            .body(Body::empty())
            .unwrap();
        let resp = tw.app.clone().oneshot(unauth).await.unwrap();
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);

        // Log in to obtain session cookie.
        let (login_status, login_headers, _) = tw.post_form("/_/login", "password=hunter2").await;
        assert_eq!(login_status, StatusCode::SEE_OTHER);
        let cookie = login_headers
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();

        // Create a page with special characters in content/title.
        let create = Request::builder()
            .method(Method::POST)
            .uri("/_/edit/notes/rust")
            .header(header::COOKIE, &cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("content=%3D+Rust+%22Notes%22%0A%0AAwesome+ownership+notes."))
            .unwrap();
        let c_resp = tw.app.clone().oneshot(create).await.unwrap();
        assert_eq!(c_resp.status(), StatusCode::SEE_OTHER);

        let search_req = Request::builder()
            .uri("/_/search?q=ownership&format=json")
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
            .unwrap();
        let s_resp = tw.app.clone().oneshot(search_req).await.unwrap();
        assert_eq!(s_resp.status(), StatusCode::OK);
        assert_eq!(
            s_resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/json; charset=utf-8"
        );
        assert_eq!(
            s_resp.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        assert!(
            s_resp
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none()
        );

        let bytes = s_resp.into_body().collect().await.unwrap().to_bytes();
        let body = String::from_utf8(bytes.to_vec()).unwrap();
        assert_eq!(
            body,
            "[{\"path\":\"notes/rust\",\"title\":\"notes/rust\",\"url\":\"/notes/rust\"}]"
        );
    });
}

#[test]
fn inbox_supports_target_page_today_and_create_mode() {
    rt().block_on(async {
        let tw = TestWiki::with_inbox_token(Some("pw"), Some("tok123"), false);

        // Append to today's journal page.
        let req_today = Request::builder()
            .method(Method::POST)
            .uri("/inbox?page=today")
            .header(header::AUTHORIZATION, "Bearer tok123")
            .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .body(Body::from("Daily thought"))
            .unwrap();
        let r_today = tw.app.clone().oneshot(req_today).await.unwrap();
        assert_eq!(r_today.status(), StatusCode::CREATED);
        let today_body = String::from_utf8(
            r_today
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        assert!(today_body.starts_with("Captured to /journal/"), "{today_body}");

        // Create a standalone page above Axum's 2 MB default body limit (up to 3 MB).
        let big = format!("= Clipped Essay\n\n{}", "word ".repeat(440_000));
        assert!(big.len() > 2 * 1024 * 1024 && big.len() < 3 * 1024 * 1024);
        let req_create = Request::builder()
            .method(Method::POST)
            .uri("/inbox?page=clips/essay&mode=create")
            .header(header::AUTHORIZATION, "Bearer tok123")
            .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .body(Body::from(big.clone()))
            .unwrap();
        let r_create = tw.app.clone().oneshot(req_create).await.unwrap();
        assert_eq!(r_create.status(), StatusCode::CREATED);
        let create_body = String::from_utf8(
            r_create
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        assert_eq!(create_body, "Created /clips/essay\n");
        let on_disk = fs::read_to_string(tw.dir.join("clips/essay.myco")).unwrap();
        assert!(on_disk.starts_with("= Clipped Essay\n\n"));

        // Creating the same page again returns 409 Conflict without overwriting.
        let req_dup = Request::builder()
            .method(Method::POST)
            .uri("/inbox?page=clips/essay&mode=create")
            .header(header::AUTHORIZATION, "Bearer tok123")
            .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .body(Body::from("overwrite attempt"))
            .unwrap();
        let r_dup = tw.app.clone().oneshot(req_dup).await.unwrap();
        assert_eq!(r_dup.status(), StatusCode::CONFLICT);
        assert_eq!(
            fs::read_to_string(tw.dir.join("clips/essay.myco")).unwrap(),
            on_disk
        );

        // Invalid paths and missing page on mode=create are rejected with 400.
        for bad_uri in [
            "/inbox?mode=create",
            "/inbox?page=index&mode=create",
            "/inbox?page=../escape&mode=create",
            "/inbox?page=clips/a&mode=bogus",
        ] {
            let req = Request::builder()
                .method(Method::POST)
                .uri(bad_uri)
                .header(header::AUTHORIZATION, "Bearer tok123")
                .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                .body(Body::from("x"))
                .unwrap();
            let r = tw.app.clone().oneshot(req).await.unwrap();
            assert_eq!(r.status(), StatusCode::BAD_REQUEST, "uri={bad_uri}");
        }
    });
}
