use std::sync::{Arc, OnceLock};

use askama::Template;
use sha2::{Digest, Sha256};

use crate::categories::{CategoryCount, CategoryPage};
use crate::git::{CommitFile, CommitInfo, DiffLine, GlobalCommit, SyncSnapshot};
use crate::interwiki::InterwikiEntry;
use crate::links::{Backlink, OrphanPage, WantedPage};
use crate::lint::LintReport;
use crate::mycomarkup::TocEntry;
use crate::share::ShareRecord;
use crate::topbar::TopBarLink;
use crate::wiki::{AttachmentEntry, ChildEntry, RecentEntry, SearchHit, page_url};

pub struct StaticAsset {
    pub raw: &'static [u8],
    pub gzip: &'static [u8],
    pub brotli: &'static [u8],
}

pub const STYLE_CSS: &str = include_str!(concat!(env!("OUT_DIR"), "/style.css"));
pub const APP_JS: &str = include_str!(concat!(env!("OUT_DIR"), "/app.js"));
pub const FAVICON_SVG: &str = include_str!("../static/favicon.svg");
pub const APPLE_TOUCH_ICON_PNG: &[u8] = include_bytes!("../static/apple-touch-icon.png");
pub const MANIFEST_WEBMANIFEST: &str = include_str!("../static/manifest.webmanifest");

pub const STYLE_CSS_ASSET: StaticAsset = StaticAsset {
    raw: STYLE_CSS.as_bytes(),
    gzip: include_bytes!(concat!(env!("OUT_DIR"), "/style.css.gz")),
    brotli: include_bytes!(concat!(env!("OUT_DIR"), "/style.css.br")),
};

pub const APP_JS_ASSET: StaticAsset = StaticAsset {
    raw: APP_JS.as_bytes(),
    gzip: include_bytes!(concat!(env!("OUT_DIR"), "/app.js.gz")),
    brotli: include_bytes!(concat!(env!("OUT_DIR"), "/app.js.br")),
};

pub const ICON_HTTP_SVG: &str = include_str!("../static/icons/http-proto.svg");
pub const ICON_MAILTO_SVG: &str = include_str!("../static/icons/mailto-proto.svg");
pub const ICON_TEL_SVG: &str = include_str!("../static/icons/tel-proto.svg");
pub const ICON_GOPHER_SVG: &str = include_str!("../static/icons/gopher-proto.svg");
pub const ICON_GEMINI_SVG: &str = include_str!("../static/icons/gemini-proto.svg");

pub fn protocol_icon_svg(name: &str) -> Option<&'static str> {
    match name {
        "http-proto.svg" => Some(ICON_HTTP_SVG),
        "mailto-proto.svg" => Some(ICON_MAILTO_SVG),
        "tel-proto.svg" => Some(ICON_TEL_SVG),
        "gopher-proto.svg" => Some(ICON_GOPHER_SVG),
        "gemini-proto.svg" => Some(ICON_GEMINI_SVG),
        _ => None,
    }
}

pub fn asset_version() -> &'static str {
    static VER: OnceLock<String> = OnceLock::new();
    VER.get_or_init(|| {
        let mut h = Sha256::new();
        h.update(STYLE_CSS.as_bytes());
        h.update(APP_JS.as_bytes());
        h.update(FAVICON_SVG.as_bytes());
        h.update(APPLE_TOUCH_ICON_PNG);
        h.update(MANIFEST_WEBMANIFEST.as_bytes());
        let digest = h.finalize();
        format!(
            "{:02x}{:02x}{:02x}{:02x}",
            digest[0], digest[1], digest[2], digest[3]
        )
    })
}

#[derive(Debug, Clone)]
pub struct Breadcrumb {
    pub label: String,
    pub url: String,
    pub is_current: bool,
}

#[derive(Debug, Clone)]
pub struct PageListItem {
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone)]
pub struct TagLink {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone)]
pub struct NavContext {
    pub tree_html: String,
    pub topbar_links: Arc<Vec<TopBarLink>>,
    pub current_page: String,
    pub search_query: String,
    pub auth_enabled: bool,
    pub edit_shortcut_url: Option<String>,
}

impl NavContext {
    pub fn render_tree_html(&self) -> &str {
        &self.tree_html
    }

    pub fn asset_v(&self) -> &'static str {
        asset_version()
    }

    pub fn render_time(&self) -> String {
        let Some(d) = crate::current_request_elapsed() else {
            return String::new();
        };
        format_render_time(d)
    }
}

fn format_render_time(d: std::time::Duration) -> String {
    let us = d.as_micros();
    if us < 100 {
        format!("{us}µs")
    } else if us < 1_000 {
        let tenths = us / 100;
        format!("0.{tenths}ms")
    } else if us < 10_000 {
        format!("{:.1}ms", us as f64 / 1000.0)
    } else if us < 1_000_000 {
        format!("{}ms", d.as_millis())
    } else {
        format!("{:.2}s", d.as_secs_f64())
    }
}

pub fn build_breadcrumbs(page: &str) -> Vec<Breadcrumb> {
    if page.is_empty() {
        return vec![Breadcrumb {
            label: "Home".to_string(),
            url: "/".to_string(),
            is_current: true,
        }];
    }

    let mut crumbs = vec![Breadcrumb {
        label: "Home".to_string(),
        url: "/".to_string(),
        is_current: false,
    }];

    let parts: Vec<&str> = page.split('/').collect();
    let mut acc = String::with_capacity(page.len());
    for (idx, part) in parts.iter().enumerate() {
        if !acc.is_empty() {
            acc.push('/');
        }
        acc.push_str(part);
        crumbs.push(Breadcrumb {
            label: (*part).to_string(),
            url: page_url(&acc),
            is_current: idx + 1 == parts.len(),
        });
    }
    crumbs
}

#[derive(Template)]
#[template(path = "view.html")]
pub struct ViewTemplate {
    pub title: String,
    pub page_path: String,
    pub current_url: String,
    pub breadcrumbs: Vec<Breadcrumb>,
    pub tags: Vec<TagLink>,
    pub content_html: String,
    pub is_empty_content: bool,
    pub page_media_html: Option<String>,
    pub toc: Vec<TocEntry>,
    pub children: Vec<ChildEntry>,
    pub backlinks: Vec<Backlink>,
    pub prev_page: Option<PageListItem>,
    pub next_page: Option<PageListItem>,
    pub attachments: Vec<AttachmentEntry>,
    pub active_shares: Vec<ShareRecord>,
    pub edit_url: String,
    pub raw_url: String,
    pub history_url: Option<String>,
    pub move_url: String,
    pub delete_url: String,
    pub is_root: bool,
    pub nav: NavContext,
}

#[derive(Template)]
#[template(path = "missing.html")]
pub struct MissingTemplate {
    pub title: String,
    pub breadcrumbs: Vec<Breadcrumb>,
    pub edit_url: String,
    pub page_media_html: Option<String>,
    pub children: Vec<ChildEntry>,
    pub backlinks: Vec<Backlink>,
    pub nav: NavContext,
}

#[derive(Template)]
#[template(path = "edit.html")]
pub struct EditTemplate {
    pub title: String,
    pub breadcrumbs: Vec<Breadcrumb>,
    pub content: String,
    pub expected_version: String,
    pub conflict_disk_content: Option<String>,
    pub restored_rev: Option<String>,
    pub save_url: String,
    pub cancel_url: String,
    pub upload_url: String,
    pub exists: bool,
    pub nav: NavContext,
}

#[derive(Template)]
#[template(path = "search.html")]
pub struct SearchTemplate {
    pub query: String,
    pub hits: Vec<SearchHit>,
    pub nav: NavContext,
}

#[derive(Template)]
#[template(path = "recent.html")]
pub struct RecentTemplate {
    pub entries: Vec<RecentEntry>,
    pub nav: NavContext,
}

#[derive(Template)]
#[template(path = "all.html")]
pub struct AllTemplate {
    pub pages: Vec<PageListItem>,
    pub nav: NavContext,
}

#[derive(Template)]
#[template(path = "categories.html")]
pub struct CategoriesTemplate {
    pub categories: Vec<CategoryCount>,
    pub active_tag: Option<String>,
    pub pages: Vec<CategoryPage>,
    pub nav: NavContext,
}

#[derive(Template)]
#[template(path = "interwiki.html")]
pub struct InterwikiTemplate {
    pub entries: Vec<InterwikiEntry>,
    pub raw_custom: String,
    pub has_custom: bool,
    pub error: Option<String>,
    pub nav: NavContext,
}

#[derive(Template)]
#[template(path = "shared_manage.html")]
pub struct SharedManageTemplate {
    pub shares: Vec<ShareRecord>,
    pub all_pages: Vec<PageListItem>,
    pub auth_enabled: bool,
    pub error: Option<String>,
    pub nav: NavContext,
}

#[derive(Template)]
#[template(path = "shared_view.html")]
pub struct SharedViewTemplate {
    pub title: String,
    pub page_media_html: Option<String>,
    pub toc: Vec<TocEntry>,
    pub content_html: String,
    pub is_empty_content: bool,
    pub expires_label: String,
    pub asset_v: &'static str,
}

#[derive(Template)]
#[template(path = "sync.html")]
pub struct SyncTemplate {
    pub status: SyncSnapshot,
    pub notice: Option<String>,
    pub is_error: bool,
    pub nav: NavContext,
}

#[derive(Template)]
#[template(path = "orphans.html")]
pub struct OrphansTemplate {
    pub orphans: Vec<OrphanPage>,
    pub nav: NavContext,
}

#[derive(Template)]
#[template(path = "wanted.html")]
pub struct WantedTemplate {
    pub wanted: Vec<WantedPage>,
    pub nav: NavContext,
}

#[derive(Template)]
#[template(path = "lint.html")]
pub struct LintTemplate {
    pub report: LintReport,
    pub nav: NavContext,
}

#[derive(Template)]
#[template(path = "history.html")]
pub struct HistoryTemplate {
    pub title: String,
    pub page_url: String,
    pub edit_base_url: String,
    pub history_base_url: String,
    pub breadcrumbs: Vec<Breadcrumb>,
    pub git_enabled: bool,
    pub commits: Vec<CommitInfo>,
    pub selected_commit: Option<CommitInfo>,
    pub view_mode: String,
    pub diff_lines: Vec<DiffLine>,
    pub rendered_html: Option<String>,
    pub raw_source: Option<String>,
    pub nav: NavContext,
}

#[derive(Template)]
#[template(path = "history_global.html")]
pub struct GlobalHistoryTemplate {
    pub git_enabled: bool,
    pub commits: Vec<GlobalCommit>,
    pub selected_commit: Option<CommitInfo>,
    pub selected_files: Vec<CommitFile>,
    pub diff_lines: Vec<DiffLine>,
    pub nav: NavContext,
}

#[derive(Template)]
#[template(path = "new.html")]
pub struct NewPageTemplate {
    pub initial_path: String,
    pub error: Option<String>,
    pub nav: NavContext,
}

#[derive(Template)]
#[template(path = "topbar.html")]
pub struct TopBarTemplate {
    pub links: Vec<TopBarLink>,
    pub raw_text: String,
    pub is_custom: bool,
    pub suggestions: Vec<TopBarLink>,
    pub quick_add: Vec<TopBarLink>,
    pub error: Option<String>,
    pub nav: NavContext,
}

#[derive(Template)]
#[template(path = "login.html")]
pub struct LoginTemplate {
    pub next: String,
    pub error: Option<String>,
    pub asset_v: &'static str,
}

#[derive(Template)]
#[template(path = "error.html")]
pub struct ErrorTemplate {
    pub status_code: u16,
    pub message: String,
    pub nav: NavContext,
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::format_render_time;

    #[test]
    fn formats_render_time_across_units() {
        assert_eq!(format_render_time(Duration::from_micros(0)), "0µs");
        assert_eq!(format_render_time(Duration::from_micros(42)), "42µs");
        assert_eq!(format_render_time(Duration::from_micros(99)), "99µs");
        assert_eq!(format_render_time(Duration::from_micros(100)), "0.1ms");
        assert_eq!(format_render_time(Duration::from_micros(950)), "0.9ms");
        assert_eq!(format_render_time(Duration::from_micros(1_500)), "1.5ms");
        assert_eq!(format_render_time(Duration::from_millis(25)), "25ms");
        assert_eq!(format_render_time(Duration::from_millis(1_250)), "1.25s");
    }
}
