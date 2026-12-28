mod assets;
mod auth;
mod config;
mod discovery;
mod git;
mod inbox;
mod pages;
mod share;

use askama::Template;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};

use crate::auth::AuthConfig;
use crate::git::GitAutoCommit;
use crate::index::PageIndex;
use crate::templates::{ErrorTemplate, NavContext};
use crate::tree;
use crate::wiki::Wiki;

pub use assets::{
    static_apple_touch_icon, static_css, static_favicon, static_icon, static_js, static_manifest,
};
pub use auth::{LoginForm, LoginQuery, login_get, login_post, logout_post};
pub use config::{InterwikiForm, TopBarForm, interwiki_get, interwiki_post, topbar_get, topbar_post};
pub use discovery::{
    SearchQuery, all_get, categories_index_get, categories_tag_get, lint_get, orphans_get,
    random_get, recent_get, search_get, wanted_get,
};
pub use git::{HistoryQuery, SyncForm, history_global_get, history_path_get, sync_get, sync_post};
pub use inbox::{MAX_CREATE_BYTES, inbox_options, inbox_post};
pub use pages::{
    DeleteAttachmentForm, EditForm, EditQuery, MoveForm, NewPageQuery, ToggleTodoForm,
    delete_attachment_post, delete_post, edit_get, edit_post, move_path_post, new_page_get,
    raw_get, today_get, toggle_todo_post, upload_post, view_inbox, view_path, view_root,
};
pub use share::{
    ShareCreateForm, ShareRevokeForm, share_asset_get, share_create_post, share_revoke_post,
    share_view_get, shared_manage_get,
};

#[derive(Clone)]
pub struct AppState {
    pub wiki: Wiki,
    pub index: PageIndex,
    pub git: GitAutoCommit,
    pub auth: AuthConfig,
    pub journal_dir: String,
    pub inbox_page: String,
}

pub(super) fn render_html<T: Template>(status: StatusCode, tmpl: T) -> Response {
    match tmpl.render() {
        Ok(body) => (status, Html(body)).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Template error: {e}"),
        )
            .into_response(),
    }
}

pub(super) fn build_nav(
    state: &AppState,
    all_pages: &[String],
    current_page: &str,
    search_query: String,
    edit_shortcut_url: Option<String>,
) -> NavContext {
    NavContext {
        tree_html: tree::render_html(all_pages, current_page),
        topbar_links: state.index.topbar(&state.wiki),
        current_page: current_page.to_string(),
        search_query,
        auth_enabled: state.auth.is_enabled(),
        edit_shortcut_url,
    }
}

pub(super) fn error_page(
    state: &AppState,
    status: StatusCode,
    message: impl Into<String>,
) -> Response {
    let pages = state.index.get(&state.wiki).unwrap_or_default();
    let nav = build_nav(state, &pages, "", String::new(), None);
    render_html(
        status,
        ErrorTemplate {
            status_code: status.as_u16(),
            message: message.into(),
            nav,
        },
    )
}
