use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::auth;
use crate::mycomarkup;
use crate::share;
use crate::templates::{PageListItem, SharedManageTemplate, SharedViewTemplate, asset_version};
use crate::wiki::{page_display_path, page_title, validate_page_path};

use super::assets::serve_file_stream;
use super::{AppState, build_nav, render_html};

#[derive(Deserialize)]
pub struct ShareCreateForm {
    #[serde(default)]
    pub page: String,
    #[serde(default)]
    pub ttl: String,
    #[serde(default)]
    pub return_to: String,
}

#[derive(Deserialize)]
pub struct ShareRevokeForm {
    pub token: String,
    #[serde(default)]
    pub return_to: String,
}

pub async fn shared_manage_get(State(state): State<AppState>) -> Response {
    render_shared_manage(&state, None)
}

pub async fn share_create_post(
    State(state): State<AppState>,
    Form(form): Form<ShareCreateForm>,
) -> Response {
    let page = match validate_page_path(&form.page) {
        Ok(p) => p,
        Err(e) => return render_shared_manage(&state, Some(e.to_string())),
    };
    if !state.wiki.page_file(&page).is_file() && state.wiki.find_page_media(&page).is_none() {
        return render_shared_manage(&state, Some("Page does not exist.".to_string()));
    }
    let ttl_secs = match form.ttl.trim() {
        "24h" => Some(24 * 60 * 60),
        "7d" => Some(7 * 24 * 60 * 60),
        "30d" => Some(30 * 24 * 60 * 60),
        _ => None,
    };
    if let Err(e) = share::create(&state.wiki, &page, ttl_secs) {
        return render_shared_manage(&state, Some(e.to_string()));
    }
    state.index.clear_shares();
    let back = if form.return_to.trim().is_empty() {
        "/_/shared".to_string()
    } else {
        auth::sanitize_next(&form.return_to).to_string()
    };
    Redirect::to(&back).into_response()
}

pub async fn share_revoke_post(
    State(state): State<AppState>,
    Form(form): Form<ShareRevokeForm>,
) -> Response {
    let _ = share::revoke(&state.wiki, &form.token);
    state.index.clear_shares();
    let back = if form.return_to.trim().is_empty() {
        "/_/shared".to_string()
    } else {
        auth::sanitize_next(&form.return_to).to_string()
    };
    Redirect::to(&back).into_response()
}

fn render_shared_manage(state: &AppState, error: Option<String>) -> Response {
    let all_pages = state.index.get(&state.wiki).unwrap_or_default();
    let shares = share::list_active(&state.wiki);
    let page_items = all_pages
        .iter()
        .map(|p| PageListItem {
            title: page_display_path(p).to_string(),
            url: if p.is_empty() {
                "/".to_string()
            } else {
                p.clone()
            },
        })
        .collect();
    let nav = build_nav(state, &all_pages, "", String::new(), None);
    render_html(
        StatusCode::OK,
        SharedManageTemplate {
            shares,
            all_pages: page_items,
            auth_enabled: state.auth.is_enabled(),
            error,
            nav,
        },
    )
}

pub async fn share_view_get(
    State(state): State<AppState>,
    Path(token): Path<String>,
) -> Response {
    let Some(rec) = share::verify(&state.wiki, &token) else {
        return (StatusCode::NOT_FOUND, "Share link not found or expired.").into_response();
    };
    let all_pages = state.index.get(&state.wiki).unwrap_or_default();
    let asset_prefix = format!("/_/share/{}/asset", rec.token);
    let page_media_html = state
        .wiki
        .find_page_media(&rec.page)
        .map(|m| mycomarkup::render_page_media_html(&m, Some(&asset_prefix)));

    let doc = match state.wiki.read_page(&rec.page) {
        Ok(Some(d)) => d,
        Ok(None) if page_media_html.is_some() => String::new(),
        Ok(None) => return (StatusCode::NOT_FOUND, "Shared page no longer exists.").into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    let iw = state.index.interwiki(&state.wiki);
    let rendered = mycomarkup::render_shared(
        &doc,
        &state.wiki,
        &all_pages,
        &rec.page,
        &iw,
        &asset_prefix,
    );

    render_html(
        StatusCode::OK,
        SharedViewTemplate {
            title: page_title(&rec.page).to_string(),
            page_media_html,
            toc: rendered.toc,
            content_html: rendered.html,
            is_empty_content: doc.trim().is_empty(),
            expires_label: rec.expires_label,
            asset_v: asset_version(),
        },
    )
}

pub async fn share_asset_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((token, raw_rel)): Path<(String, String)>,
) -> Response {
    let Some(rec) = share::verify(&state.wiki, &token) else {
        return (StatusCode::NOT_FOUND, "Share link not found or expired.").into_response();
    };
    let Some(asset_path) = state.wiki.resolve_asset(&raw_rel) else {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    };
    let Some(rel_str) = state.wiki.asset_rel_path(&asset_path) else {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    };

    let all_pages = state.index.get(&state.wiki).unwrap_or_default();
    let allowed = share::allowed_assets_for_page(&state.wiki, &all_pages, &rec.page);
    if !allowed.contains(&rel_str) {
        return (StatusCode::FORBIDDEN, "Asset not shared").into_response();
    }

    serve_file_stream(&asset_path, &headers)
}
