use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::categories;
use crate::links;
use crate::lint;
use crate::search;
use crate::templates::{
    AllTemplate, CategoriesTemplate, LintTemplate, OrphansTemplate, PageListItem, RecentTemplate,
    SearchTemplate, WantedTemplate,
};
use crate::wiki::{page_display_path, page_url};

use super::{AppState, build_nav, error_page, render_html};

static RANDOM_COUNTER: AtomicUsize = AtomicUsize::new(1);

#[derive(Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub format: String,
}

pub async fn categories_index_get(State(state): State<AppState>) -> Response {
    let all_pages = state.index.get(&state.wiki).unwrap_or_default();
    let cats = categories::list_all(&state.wiki, &all_pages);
    let nav = build_nav(&state, &all_pages, "", String::new(), None);
    render_html(
        StatusCode::OK,
        CategoriesTemplate {
            categories: cats,
            active_tag: None,
            pages: Vec::new(),
            nav,
        },
    )
}

pub async fn categories_tag_get(
    State(state): State<AppState>,
    Path(raw_tag): Path<String>,
) -> Response {
    let Some(tag) = categories::validate_tag(&raw_tag) else {
        return error_page(&state, StatusCode::BAD_REQUEST, "Invalid category tag.");
    };
    let all_pages = state.index.get(&state.wiki).unwrap_or_default();
    let (cats, pages) = categories::list_all_with_tag(&state.wiki, &all_pages, Some(&tag));
    let nav = build_nav(&state, &all_pages, "", String::new(), None);
    render_html(
        StatusCode::OK,
        CategoriesTemplate {
            categories: cats,
            active_tag: Some(tag),
            pages,
            nav,
        },
    )
}

pub async fn lint_get(State(state): State<AppState>) -> Response {
    let all_pages = state.index.get(&state.wiki).unwrap_or_default();
    let report = lint::scan(&state.wiki, &all_pages, &state.inbox_page);
    let nav = build_nav(&state, &all_pages, "", String::new(), None);
    render_html(StatusCode::OK, LintTemplate { report, nav })
}

pub async fn search_get(State(state): State<AppState>, Query(q): Query<SearchQuery>) -> Response {
    let all_pages = state.index.get(&state.wiki).unwrap_or_default();
    if q.format.eq_ignore_ascii_case("json") {
        let hits = search::search_pages(&state.wiki, &all_pages, &q.q, 10).unwrap_or_default();
        let mut body = String::from("[");
        for (i, hit) in hits.iter().enumerate() {
            if i > 0 {
                body.push(',');
            }
            body.push_str("{\"path\":");
            push_json_string(&mut body, &hit.path);
            body.push_str(",\"title\":");
            push_json_string(&mut body, &hit.title);
            body.push_str(",\"url\":");
            push_json_string(&mut body, &hit.url);
            body.push('}');
        }
        body.push(']');
        return (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/json; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            body,
        )
            .into_response();
    }
    let hits = search::search_pages(&state.wiki, &all_pages, &q.q, 100).unwrap_or_default();
    let nav = build_nav(&state, &all_pages, "", q.q.clone(), None);
    render_html(
        StatusCode::OK,
        SearchTemplate {
            query: q.q,
            hits,
            nav,
        },
    )
}

fn push_json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

pub async fn recent_get(State(state): State<AppState>) -> Response {
    let (all_pages, entries) = state.wiki.list_pages_and_recent(200).unwrap_or_default();
    let nav = build_nav(&state, &all_pages, "", String::new(), None);
    render_html(StatusCode::OK, RecentTemplate { entries, nav })
}

pub async fn all_get(State(state): State<AppState>) -> Response {
    let all_pages = state.index.get(&state.wiki).unwrap_or_default();
    let pages = all_pages
        .iter()
        .map(|p| PageListItem {
            title: page_display_path(p).to_string(),
            url: page_url(p),
        })
        .collect();
    let nav = build_nav(&state, &all_pages, "", String::new(), None);
    render_html(StatusCode::OK, AllTemplate { pages, nav })
}

pub async fn random_get(State(state): State<AppState>) -> Response {
    let all_pages = state.index.get(&state.wiki).unwrap_or_default();
    if all_pages.is_empty() {
        return Redirect::to("/").into_response();
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos() as usize;
    let salt = RANDOM_COUNTER
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_mul(2654435761);
    let idx = (nanos ^ salt) % all_pages.len();
    Redirect::to(&page_url(&all_pages[idx])).into_response()
}

pub async fn orphans_get(State(state): State<AppState>) -> Response {
    let all_pages = state.index.get(&state.wiki).unwrap_or_default();
    let orphans = links::orphans_only(&state.wiki, &all_pages);
    let nav = build_nav(&state, &all_pages, "", String::new(), None);
    render_html(StatusCode::OK, OrphansTemplate { orphans, nav })
}

pub async fn wanted_get(State(state): State<AppState>) -> Response {
    let all_pages = state.index.get(&state.wiki).unwrap_or_default();
    let wanted = links::wanted_only(&state.wiki, &all_pages);
    let nav = build_nav(&state, &all_pages, "", String::new(), None);
    render_html(StatusCode::OK, WantedTemplate { wanted, nav })
}
