use std::fs;
use std::io::Write;
use std::path::PathBuf;

use axum::body::Body;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Redirect, Response};
use http_body_util::BodyExt;
use percent_encoding::percent_decode_str;
use serde::Deserialize;

use crate::auth;
use crate::categories;
use crate::links;
use crate::mycomarkup;
use crate::share;
use crate::templates::{
    EditTemplate, MissingTemplate, NewPageTemplate, PageListItem, TagLink, ViewTemplate,
    build_breadcrumbs,
};
use crate::text::eq_ignore_case;
use crate::timeutil;
use crate::wiki::{
    Wiki, WikiError, action_url, page_history_url, page_parent, page_title, page_url,
    validate_page_path,
};

use super::assets::serve_file_stream;
use super::{AppState, build_nav, error_page, render_html};

#[derive(Deserialize)]
pub struct EditQuery {
    #[serde(default)]
    pub rev: Option<String>,
}

#[derive(Deserialize)]
pub struct NewPageQuery {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub parent: String,
}

#[derive(Deserialize)]
pub struct EditForm {
    pub content: String,
    #[serde(default)]
    pub expected_version: Option<String>,
    #[serde(default)]
    pub force_save: Option<String>,
}

#[derive(Deserialize)]
pub struct MoveForm {
    pub destination: String,
    #[serde(default)]
    pub move_children: Option<String>,
    #[serde(default)]
    pub update_links: Option<String>,
}

#[derive(Deserialize)]
pub struct DeleteAttachmentForm {
    #[serde(default)]
    pub return_to: String,
}

#[derive(Deserialize)]
pub struct ToggleTodoForm {
    pub index: usize,
}

pub async fn view_root(State(state): State<AppState>) -> Response {
    render_page(&state, "")
}

pub async fn view_inbox(State(state): State<AppState>) -> Response {
    render_page(&state, "inbox")
}

pub async fn view_path(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
    Path(raw_path): Path<String>,
) -> Response {
    // Reject protocol-relative (`//host/...`) or backslash paths before any redirect.
    let uri_path = uri.path();
    if uri_path.starts_with("//") || uri_path.contains('\\') {
        return error_page(&state, StatusCode::BAD_REQUEST, "invalid path");
    }

    if uri_path.len() > 1 && uri_path.ends_with('/') {
        let stripped = uri_path.trim_end_matches('/');
        let target = auth::sanitize_next(if stripped.is_empty() { "/" } else { stripped });
        return Redirect::permanent(target).into_response();
    }

    if raw_path.eq_ignore_ascii_case("index") || raw_path.eq_ignore_ascii_case("index.myco") {
        return Redirect::permanent("/").into_response();
    }
    if let Some(stripped) = raw_path
        .strip_suffix(".myco")
        .or_else(|| raw_path.strip_suffix(".MYCO"))
        && let Ok(valid) = validate_page_path(stripped)
    {
        return Redirect::permanent(&page_url(&valid)).into_response();
    }

    if let Some(asset_path) = state.wiki.resolve_asset(&raw_path) {
        return serve_file_stream(&asset_path, &headers);
    }

    let page = match validate_page_path(&raw_path) {
        Ok(p) => p,
        Err(e) => return error_page(&state, StatusCode::BAD_REQUEST, e.to_string()),
    };

    render_page(&state, &page)
}

fn render_page(state: &AppState, page: &str) -> Response {
    let all_pages = match state.index.get(&state.wiki) {
        Ok(p) => p,
        Err(e) => return error_page(state, StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let children = Wiki::children_from_pages(&all_pages, page);
    let backlinks = state.index.backlinks_for(&state.wiki, page);
    let (page_media, attachments) = state.index.page_media_and_attachments(&state.wiki, page);
    let page_media_html = page_media
        .as_ref()
        .map(|m| mycomarkup::render_page_media_html(m, None));
    let edit_url = action_url("/_/edit", page);
    let breadcrumbs = build_breadcrumbs(page);
    let title = page_title(page).to_string();
    let nav = build_nav(state, &all_pages, page, String::new(), Some(edit_url.clone()));

    let (prev_page, next_page) = adjacent_pages(&all_pages, page);

    match state.wiki.read_page(page) {
        Ok(Some(doc)) => {
            let is_empty_content = doc.trim().is_empty();
            let iw = state.index.interwiki(&state.wiki);
            let rendered = mycomarkup::render_with_wiki(&doc, &state.wiki, &all_pages, page, &iw);
            let tags: Vec<TagLink> = rendered
                .tags
                .into_iter()
                .map(|name| TagLink {
                    url: categories::category_url(&name),
                    name,
                })
                .collect();
            let active_shares = state.index.shares_for_page(&state.wiki, page);
            let history_url = state.git.is_enabled().then(|| page_history_url(page));

            render_html(
                StatusCode::OK,
                ViewTemplate {
                    title,
                    page_path: page.to_string(),
                    current_url: page_url(page),
                    breadcrumbs,
                    tags,
                    content_html: rendered.html,
                    is_empty_content,
                    page_media_html,
                    toc: rendered.toc,
                    children,
                    backlinks,
                    prev_page,
                    next_page,
                    attachments,
                    active_shares,
                    edit_url,
                    raw_url: action_url("/_/raw", page),
                    history_url,
                    move_url: action_url("/_/move", page),
                    delete_url: action_url("/_/delete", page),
                    is_root: page.is_empty(),
                    nav,
                },
            )
        }
        Ok(None) => {
            if !page.is_empty()
                && let Some(canon) = all_pages.iter().find(|p| eq_ignore_case(p, page))
            {
                return Redirect::permanent(&page_url(canon)).into_response();
            }
            let status = if children.is_empty() && page_media_html.is_none() && !page.is_empty() {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::OK
            };
            render_html(
                status,
                MissingTemplate {
                    title,
                    breadcrumbs,
                    edit_url,
                    page_media_html,
                    children,
                    backlinks,
                    nav,
                },
            )
        }
        Err(e) => error_page(state, StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn adjacent_pages(
    all_pages: &[String],
    current: &str,
) -> (Option<PageListItem>, Option<PageListItem>) {
    let Some(pos) = all_pages.iter().position(|p| p == current) else {
        return (None, None);
    };
    let to_item = |p: &String| PageListItem {
        title: page_title(p).to_string(),
        url: page_url(p),
    };
    let prev = pos.checked_sub(1).and_then(|i| all_pages.get(i)).map(to_item);
    let next = all_pages.get(pos + 1).map(to_item);
    (prev, next)
}

fn resolve_optional_page(path: Option<Path<String>>) -> Result<String, WikiError> {
    match path {
        Some(Path(raw)) => validate_page_path(&raw),
        None => Ok(String::new()),
    }
}

pub async fn edit_get(
    State(state): State<AppState>,
    path: Option<Path<String>>,
    Query(q): Query<EditQuery>,
) -> Response {
    let page = match resolve_optional_page(path) {
        Ok(p) => p,
        Err(e) => return error_page(&state, StatusCode::BAD_REQUEST, e.to_string()),
    };
    if let Some(hash) = q.rev.as_deref() {
        let rel_file = Wiki::page_rel_file(&page);
        if let Some(hist_content) = state.git.file_at_rev(hash, &rel_file) {
            let short = hash.chars().take(7).collect::<String>();
            return render_edit(&state, &page, Some(hist_content), None, Some(short));
        }
    }
    render_edit(&state, &page, None, None, None)
}

fn render_edit(
    state: &AppState,
    page: &str,
    draft_override: Option<String>,
    conflict_disk_content: Option<String>,
    restored_rev: Option<String>,
) -> Response {
    let all_pages = state.index.get(&state.wiki).unwrap_or_default();
    let nav = build_nav(state, &all_pages, page, String::new(), None);
    let expected_version = state.wiki.page_version(page);
    let (exists, disk_content) = match state.wiki.read_page(page) {
        Ok(Some(c)) => (true, c),
        Ok(None) => (false, String::new()),
        Err(e) => return error_page(state, StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };

    let status = if conflict_disk_content.is_some() {
        StatusCode::CONFLICT
    } else {
        StatusCode::OK
    };
    let content = draft_override.unwrap_or(disk_content);

    render_html(
        status,
        EditTemplate {
            title: page_title(page).to_string(),
            breadcrumbs: build_breadcrumbs(page),
            content,
            expected_version,
            conflict_disk_content,
            restored_rev,
            save_url: action_url("/_/edit", page),
            cancel_url: page_url(page),
            upload_url: action_url("/_/upload", page),
            exists,
            nav,
        },
    )
}

pub async fn edit_post(
    State(state): State<AppState>,
    path: Option<Path<String>>,
    Form(form): Form<EditForm>,
) -> Response {
    let page = match resolve_optional_page(path) {
        Ok(p) => p,
        Err(e) => return error_page(&state, StatusCode::BAD_REQUEST, e.to_string()),
    };
    let force = form.force_save.is_some();
    if !force
        && let Some(ref expected) = form.expected_version
    {
        let current_version = state.wiki.page_version(&page);
        if &current_version != expected {
            let disk_content = state.wiki.read_page(&page).ok().flatten().unwrap_or_default();
            return render_edit(&state, &page, Some(form.content), Some(disk_content), None);
        }
    }

    let existed = state.wiki.page_file(&page).is_file();
    if let Err(e) = state.wiki.write_page(&page, &form.content) {
        return error_page(&state, StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    if !existed {
        state.index.clear();
    }
    state.index.refresh_backlinks_in_background(&state.wiki);
    let label = if page.is_empty() { "index" } else { &page };
    let verb = if existed { "edit" } else { "create" };
    state.git.commit_in_background(format!("{verb}: {label}"));

    Redirect::to(&page_url(&page)).into_response()
}

pub async fn move_path_post(
    State(state): State<AppState>,
    Path(raw_path): Path<String>,
    Form(form): Form<MoveForm>,
) -> Response {
    let from = match validate_page_path(&raw_path) {
        Ok(p) => p,
        Err(e) => return error_page(&state, StatusCode::BAD_REQUEST, e.to_string()),
    };
    let move_children = form.move_children.is_some();
    let update_links = form.update_links.is_some();
    let old_pages = if update_links {
        state.wiki.list_pages().unwrap_or_default()
    } else {
        Vec::new()
    };

    match state.wiki.move_page(&from, &form.destination, move_children) {
        Ok((to, _)) => {
            if from != to {
                state.index.clear();
                let _ = share::revoke_for_page_tree(&state.wiki, &from, move_children);
                state.index.clear_shares();
                let updated = if update_links {
                    let new_pages = state.wiki.list_pages().unwrap_or_default();
                    links::rewrite_moved_links(
                        &state.wiki,
                        &old_pages,
                        &new_pages,
                        &from,
                        &to,
                        move_children,
                    )
                } else {
                    0
                };
                state.index.refresh_backlinks_in_background(&state.wiki);
                let msg = if updated > 0 {
                    format!("move: {from} -> {to} (updated {updated} pages)")
                } else {
                    format!("move: {from} -> {to}")
                };
                state.git.commit_in_background(msg);
            }
            Redirect::to(&page_url(&to)).into_response()
        }
        Err(e) => {
            let status = match e {
                WikiError::InvalidPath(_) | WikiError::AlreadyExists => StatusCode::BAD_REQUEST,
                WikiError::NotFound => StatusCode::NOT_FOUND,
                WikiError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
            };
            error_page(&state, status, e.to_string())
        }
    }
}

pub async fn delete_post(
    State(state): State<AppState>,
    path: Option<Path<String>>,
) -> Response {
    let page = match resolve_optional_page(path) {
        Ok(p) => p,
        Err(e) => return error_page(&state, StatusCode::BAD_REQUEST, e.to_string()),
    };
    match state.wiki.delete_page(&page) {
        Ok(Some(_)) => {
            state.index.clear();
            state.index.refresh_backlinks_in_background(&state.wiki);
            let _ = share::revoke_for_page(&state.wiki, &page);
            state.index.clear_shares();
            let label = if page.is_empty() { "index" } else { &page };
            state.git.commit_in_background(format!("delete: {label}"));
            let parent = page_parent(&page);
            Redirect::to(&page_url(parent)).into_response()
        }
        Ok(None) => Redirect::to(&page_url(&page)).into_response(),
        Err(e) => error_page(&state, StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn toggle_todo_post(
    State(state): State<AppState>,
    path: Option<Path<String>>,
    headers: HeaderMap,
    Form(form): Form<ToggleTodoForm>,
) -> Response {
    let page = match resolve_optional_page(path) {
        Ok(p) => p,
        Err(e) => return error_page(&state, StatusCode::BAD_REQUEST, e.to_string()),
    };
    let todo_index = form.index;
    let is_fetch = headers
        .get("x-requested-with")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("fetch"));

    let Ok(Some(doc)) = state.wiki.read_page(&page) else {
        return (StatusCode::NOT_FOUND, "Page not found").into_response();
    };
    let Some(updated) = mycomarkup::toggle_todo_in_source(&doc, todo_index) else {
        return (StatusCode::BAD_REQUEST, "Todo item not found").into_response();
    };
    if let Err(e) = state.wiki.write_page(&page, &updated) {
        return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    let label = if page.is_empty() { "index" } else { &page };
    state
        .git
        .commit_in_background(format!("todo: toggle #{todo_index} on {label}"));

    if is_fetch {
        (StatusCode::OK, "ok").into_response()
    } else {
        Redirect::to(&page_url(&page)).into_response()
    }
}

pub async fn delete_attachment_post(
    State(state): State<AppState>,
    Path(raw_rel): Path<String>,
    Form(form): Form<DeleteAttachmentForm>,
) -> Response {
    let back = auth::sanitize_next(&form.return_to).to_string();
    match state.wiki.delete_attachment(&raw_rel) {
        Ok(Some(rel)) => {
            state.index.clear_paths();
            state
                .git
                .commit_in_background(format!("delete attachment: {rel}"));
            Redirect::to(&back).into_response()
        }
        Ok(None) => Redirect::to(&back).into_response(),
        Err(e) => error_page(&state, StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn upload_post(
    State(state): State<AppState>,
    path: Option<Path<String>>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let page = match resolve_optional_page(path) {
        Ok(p) => p,
        Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    handle_upload(&state, &page, headers, body).await
}

struct UploadTempGuard {
    path: Option<PathBuf>,
}

impl UploadTempGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn persist(&mut self) {
        self.path = None;
    }
}

impl Drop for UploadTempGuard {
    fn drop(&mut self) {
        if let Some(ref p) = self.path {
            let _ = fs::remove_file(p);
        }
    }
}

async fn handle_upload(
    state: &AppState,
    page: &str,
    headers: HeaderMap,
    mut body: Body,
) -> Response {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    let raw_filename = headers
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| percent_decode_str(s).decode_utf8().ok())
        .map(|s| s.into_owned());

    let (mut file, dest_path, filename, is_image) = match state.wiki.create_upload_file(
        page,
        raw_filename.as_deref(),
        content_type.as_deref(),
    ) {
        Ok(v) => v,
        Err(WikiError::Io(e)) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to create attachment: {e}"),
            )
                .into_response();
        }
        Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    let mut guard = UploadTempGuard::new(dest_path);

    let mut total: u64 = 0;
    let max_bytes = state.wiki.max_upload_bytes;

    while let Some(frame_res) = body.frame().await {
        let frame = match frame_res {
            Ok(f) => f,
            Err(e) => {
                drop(file);
                return (StatusCode::BAD_REQUEST, format!("upload read error: {e}")).into_response();
            }
        };
        if let Some(chunk) = frame.data_ref() {
            total = total.saturating_add(chunk.len() as u64);
            if total > max_bytes {
                drop(file);
                return (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    format!(
                        "file exceeds maximum upload size ({} MB)",
                        max_bytes / (1024 * 1024)
                    ),
                )
                    .into_response();
            }
            if let Err(e) = file.write_all(chunk) {
                drop(file);
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to write attachment: {e}"),
                )
                    .into_response();
            }
        }
    }

    if total == 0 {
        drop(file);
        return (StatusCode::BAD_REQUEST, "empty upload").into_response();
    }

    if let Err(e) = file.flush() {
        drop(file);
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("failed to flush attachment: {e}"),
        )
            .into_response();
    }
    drop(file);
    guard.persist();
    state.index.clear_paths();

    let page_label = if page.is_empty() { "index" } else { page };
    state
        .git
        .commit_in_background(format!("attach: {filename} ({page_label})"));

    let kind = if is_image { "media" } else { "file" };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::HeaderName::from_static("x-attachment-kind"), kind),
        ],
        filename,
    )
        .into_response()
}

pub async fn new_page_get(State(state): State<AppState>, Query(q): Query<NewPageQuery>) -> Response {
    let trimmed = q.path.trim();
    if trimmed.is_empty() {
        let all_pages = state.index.get(&state.wiki).unwrap_or_default();
        let nav = build_nav(&state, &all_pages, "", String::new(), None);
        return render_html(
            StatusCode::OK,
            NewPageTemplate {
                initial_path: String::new(),
                error: None,
                nav,
            },
        );
    }

    let parent_trimmed = q.parent.trim();
    let candidate = if parent_trimmed.is_empty() || trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        match validate_page_path(parent_trimmed) {
            Ok(parent) if !parent.is_empty() => format!("{parent}/{trimmed}"),
            Ok(_) => trimmed.to_string(),
            Err(e) => {
                let all_pages = state.index.get(&state.wiki).unwrap_or_default();
                let nav = build_nav(&state, &all_pages, "", String::new(), None);
                return render_html(
                    StatusCode::BAD_REQUEST,
                    NewPageTemplate {
                        initial_path: trimmed.to_string(),
                        error: Some(e.to_string()),
                        nav,
                    },
                );
            }
        }
    };

    match validate_page_path(&candidate) {
        Ok(page) => Redirect::to(&action_url("/_/edit", &page)).into_response(),
        Err(e) => {
            let all_pages = state.index.get(&state.wiki).unwrap_or_default();
            let nav = build_nav(&state, &all_pages, "", String::new(), None);
            render_html(
                StatusCode::BAD_REQUEST,
                NewPageTemplate {
                    initial_path: candidate,
                    error: Some(e.to_string()),
                    nav,
                },
            )
        }
    }
}

pub async fn today_get(State(state): State<AppState>) -> Response {
    let date = timeutil::today_local_date();
    let page = if state.journal_dir.is_empty() {
        date
    } else {
        format!("{}/{date}", state.journal_dir)
    };
    if state.wiki.page_file(&page).is_file() {
        Redirect::to(&page_url(&page)).into_response()
    } else {
        Redirect::to(&action_url("/_/edit", &page)).into_response()
    }
}

pub async fn raw_get(
    State(state): State<AppState>,
    path: Option<Path<String>>,
) -> Response {
    let page = match resolve_optional_page(path) {
        Ok(p) => p,
        Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    match state.wiki.read_page(&page) {
        Ok(Some(md)) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            md,
        )
            .into_response(),
        Ok(None) => (StatusCode::NOT_FOUND, "Page not found").into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}
