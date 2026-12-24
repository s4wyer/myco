use axum::extract::{Form, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::interwiki::{self, InterwikiTable};
use crate::templates::{InterwikiTemplate, TopBarTemplate};
use crate::topbar::{self, TopBarLink};
use crate::wiki::page_url;

use super::{AppState, build_nav, render_html};

#[derive(Deserialize)]
pub struct TopBarForm {
    pub action: String,
    #[serde(default)]
    pub index: Option<usize>,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub raw: String,
}

#[derive(Deserialize)]
pub struct InterwikiForm {
    pub action: String,
    #[serde(default)]
    pub prefix: String,
    #[serde(default)]
    pub template: String,
    #[serde(default)]
    pub raw: String,
}

pub async fn topbar_get(State(state): State<AppState>) -> Response {
    render_topbar(&state, None)
}

pub async fn topbar_post(State(state): State<AppState>, Form(form): Form<TopBarForm>) -> Response {
    let mut links = topbar::load(&state.wiki);
    let commit_msg = match form.action.as_str() {
        "add" => {
            let Some(entry) = topbar::normalize_entry(&form.label, &form.target) else {
                return render_topbar(&state, Some("Invalid page path or URL.".to_string()));
            };
            links.push(entry);
            Some("config: update top bar")
        }
        "remove" => form
            .index
            .filter(|&i| i < links.len())
            .map(|i| {
                links.remove(i);
                "config: update top bar"
            }),
        "up" => form
            .index
            .filter(|&i| i > 0 && i < links.len())
            .map(|i| {
                links.swap(i - 1, i);
                "config: reorder top bar"
            }),
        "down" => form
            .index
            .filter(|&i| i + 1 < links.len())
            .map(|i| {
                links.swap(i, i + 1);
                "config: reorder top bar"
            }),
        "save_raw" => {
            links = topbar::parse(&form.raw);
            Some("config: update top bar")
        }
        "reset" => {
            if let Err(e) = topbar::reset(&state.wiki) {
                return render_topbar(&state, Some(e.to_string()));
            }
            state
                .git
                .commit_in_background("config: reset top bar to defaults".to_string());
            state.index.clear_config();
            return Redirect::to("/_/topbar").into_response();
        }
        _ => None,
    };

    if let Some(msg) = commit_msg {
        if let Err(e) = topbar::save(&state.wiki, &links) {
            return render_topbar(&state, Some(e.to_string()));
        }
        state.git.commit_in_background(msg.to_string());
    }

    state.index.clear_config();
    Redirect::to("/_/topbar").into_response()
}

fn render_topbar(state: &AppState, error: Option<String>) -> Response {
    let all_pages = state.index.get(&state.wiki).unwrap_or_default();
    let links = topbar::load(&state.wiki);
    let raw_text = topbar::serialize(&links);
    let is_custom = topbar::has_custom_config(&state.wiki);

    let mut suggestions = topbar::builtin_routes();
    for page in all_pages.iter() {
        if page.is_empty() {
            continue;
        }
        suggestions.push(TopBarLink {
            label: page.clone(),
            url: page_url(page),
        });
    }

    let quick_add: Vec<TopBarLink> = suggestions
        .iter()
        .filter(|cand| !links.iter().any(|cur| cur.url == cand.url))
        .take(24)
        .cloned()
        .collect();

    let nav = build_nav(state, &all_pages, "", String::new(), None);
    render_html(
        StatusCode::OK,
        TopBarTemplate {
            links,
            raw_text,
            is_custom,
            suggestions,
            quick_add,
            error,
            nav,
        },
    )
}

pub async fn interwiki_get(State(state): State<AppState>) -> Response {
    render_interwiki(&state, None)
}

pub async fn interwiki_post(
    State(state): State<AppState>,
    Form(form): Form<InterwikiForm>,
) -> Response {
    let mut custom = InterwikiTable::load(&state.wiki).custom_entries().clone();

    let commit_msg = match form.action.as_str() {
        "add" => {
            let prefix = form.prefix.trim().to_ascii_lowercase();
            let tpl = form.template.trim();
            if !interwiki::is_valid_prefix(&prefix) {
                return render_interwiki(
                    &state,
                    Some("Invalid prefix (use letters, digits, - or _).".to_string()),
                );
            }
            if !interwiki::is_safe_template(tpl) {
                return render_interwiki(
                    &state,
                    Some(
                        "Template must start with https://, http://, gemini://, gopher://, or mailto:."
                            .to_string(),
                    ),
                );
            }
            custom.insert(prefix, tpl.to_string());
            Some("config: update interwiki prefixes")
        }
        "remove" => custom
            .remove(&form.prefix.trim().to_ascii_lowercase())
            .map(|_| "config: remove interwiki override"),
        "save_raw" => {
            custom = interwiki::parse_custom(&form.raw);
            Some("config: update interwiki prefixes")
        }
        "reset" => {
            custom.clear();
            Some("config: reset interwiki overrides")
        }
        _ => None,
    };

    if let Some(msg) = commit_msg {
        if let Err(e) = interwiki::save_custom(&state.wiki, &custom) {
            return render_interwiki(&state, Some(e.to_string()));
        }
        state.git.commit_in_background(msg.to_string());
    }

    state.index.clear_config();
    Redirect::to("/_/interwiki").into_response()
}

fn render_interwiki(state: &AppState, error: Option<String>) -> Response {
    let all_pages = state.index.get(&state.wiki).unwrap_or_default();
    let tbl = InterwikiTable::load(&state.wiki);
    let entries = tbl.all_entries();
    let raw_custom = interwiki::serialize_custom(tbl.custom_entries());
    let has_custom = tbl.has_custom();
    let nav = build_nav(state, &all_pages, "", String::new(), None);
    render_html(
        StatusCode::OK,
        InterwikiTemplate {
            entries,
            raw_custom,
            has_custom,
            error,
            nav,
        },
    )
}
