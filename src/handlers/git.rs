use axum::extract::{Form, Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde::Deserialize;

use crate::mycomarkup;
use crate::templates::{
    GlobalHistoryTemplate, HistoryTemplate, SyncTemplate, build_breadcrumbs,
};
use crate::wiki::{Wiki, action_url, page_history_url, page_title, page_url, validate_page_path};

use super::{AppState, build_nav, error_page, render_html};

#[derive(Deserialize)]
pub struct HistoryQuery {
    #[serde(default)]
    pub rev: Option<String>,
    #[serde(default)]
    pub view: Option<String>,
}

#[derive(Deserialize)]
pub struct SyncForm {
    #[serde(default)]
    pub remote: String,
}

pub async fn sync_get(State(state): State<AppState>) -> Response {
    render_sync(&state, None, false)
}

pub async fn sync_post(State(state): State<AppState>, Form(form): Form<SyncForm>) -> Response {
    let explicit = (!form.remote.trim().is_empty()).then(|| form.remote.trim().to_string());
    let git = state.git.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();

    let spawn_res = std::thread::Builder::new()
        .name("myco-sync".to_string())
        .stack_size(512 * 1024)
        .spawn(move || {
            let result = git.sync_now(explicit.as_deref());
            let _ = tx.send(result);
        });

    let sync_result = match spawn_res {
        Ok(_) => rx
            .await
            .unwrap_or_else(|_| Err("Git sync worker terminated unexpectedly.".to_string())),
        Err(e) => Err(format!("Failed to start git sync worker: {e}")),
    };

    match sync_result {
        Ok((changed, msg)) => {
            if changed {
                state.index.clear();
                state.index.refresh_backlinks_in_background(&state.wiki);
            }
            render_sync(&state, Some(msg), false)
        }
        Err(err) => render_sync(&state, Some(err), true),
    }
}

fn render_sync(state: &AppState, notice: Option<String>, is_error: bool) -> Response {
    let all_pages = state.index.get(&state.wiki).unwrap_or_default();
    let status = state.git.sync_snapshot();
    let nav = build_nav(state, &all_pages, "", String::new(), None);
    render_html(
        StatusCode::OK,
        SyncTemplate {
            status,
            notice,
            is_error,
            nav,
        },
    )
}

pub async fn history_global_get(
    State(state): State<AppState>,
    Query(q): Query<HistoryQuery>,
) -> Response {
    let all_pages = state.index.get(&state.wiki).unwrap_or_default();
    let nav = build_nav(&state, &all_pages, "", String::new(), None);
    let commits = state.git.log_global(100);
    let (selected_commit, selected_files, diff_lines) = match q.rev.as_deref() {
        Some(hash) => match state.git.show_diff(hash, None) {
            Some((info, lines)) => {
                let files = state.git.files_in_commit(hash);
                (Some(info), files, lines)
            }
            None => (None, Vec::new(), Vec::new()),
        },
        None => (None, Vec::new(), Vec::new()),
    };

    render_html(
        StatusCode::OK,
        GlobalHistoryTemplate {
            git_enabled: state.git.is_enabled(),
            commits,
            selected_commit,
            selected_files,
            diff_lines,
            nav,
        },
    )
}

pub async fn history_path_get(
    State(state): State<AppState>,
    Path(raw_path): Path<String>,
    Query(q): Query<HistoryQuery>,
) -> Response {
    let page = match validate_page_path(&raw_path) {
        Ok(p) => p,
        Err(e) => return error_page(&state, StatusCode::BAD_REQUEST, e.to_string()),
    };
    render_history(&state, &page, q.rev.as_deref(), q.view.as_deref())
}

fn render_history(
    state: &AppState,
    page: &str,
    rev: Option<&str>,
    view: Option<&str>,
) -> Response {
    let all_pages = state.index.get(&state.wiki).unwrap_or_default();
    let nav = build_nav(state, &all_pages, page, String::new(), None);
    let rel_file = Wiki::page_rel_file(page);
    let commits = state.git.log_for_file(Some(&rel_file), 100);
    let view_mode = match view {
        Some("render") => "render".to_string(),
        Some("raw") => "raw".to_string(),
        _ => "diff".to_string(),
    };

    let (selected_commit, diff_lines, rendered_html, raw_source) = match rev {
        Some(hash) => {
            let find_info = || {
                commits
                    .iter()
                    .find(|c| c.hash.starts_with(hash) || hash.starts_with(&c.hash))
                    .cloned()
                    .or_else(|| state.git.commit_info(hash))
            };
            match view_mode.as_str() {
                "render" => match find_info() {
                    Some(info) => {
                        let html = state.git.file_at_rev(hash, &rel_file).map(|s| {
                            let iw = state.index.interwiki(&state.wiki);
                            mycomarkup::render_read_only(&s, &state.wiki, &all_pages, page, &iw).html
                        });
                        (Some(info), Vec::new(), html, None)
                    }
                    None => (None, Vec::new(), None, None),
                },
                "raw" => match find_info() {
                    Some(info) => {
                        let src = state.git.file_at_rev(hash, &rel_file);
                        (Some(info), Vec::new(), None, src)
                    }
                    None => (None, Vec::new(), None, None),
                },
                _ => match state.git.show_diff(hash, Some(&rel_file)) {
                    Some((info, lines)) => (Some(info), lines, None, None),
                    None => (None, Vec::new(), None, None),
                },
            }
        }
        None => (None, Vec::new(), None, None),
    };

    let history_base_url = page_history_url(page);

    render_html(
        StatusCode::OK,
        HistoryTemplate {
            title: page_title(page).to_string(),
            page_url: page_url(page),
            edit_base_url: action_url("/_/edit", page),
            history_base_url,
            breadcrumbs: build_breadcrumbs(page),
            git_enabled: state.git.is_enabled(),
            commits,
            selected_commit,
            view_mode,
            diff_lines,
            rendered_html,
            raw_source,
            nav,
        },
    )
}
