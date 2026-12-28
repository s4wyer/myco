use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use percent_encoding::percent_decode_str;
use serde::Deserialize;

use crate::timeutil;
use crate::wiki::{page_url, validate_page_path};

use super::AppState;

const MAX_INBOX_BYTES: usize = 128 * 1024;
pub const MAX_CREATE_BYTES: usize = 3 * 1024 * 1024;

#[derive(Deserialize)]
pub struct InboxQuery {
    #[serde(default)]
    pub page: String,
    #[serde(default)]
    pub mode: String,
}

pub async fn inbox_options(State(state): State<AppState>) -> Response {
    if state.auth.has_inbox_token() {
        (
            StatusCode::NO_CONTENT,
            [
                (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
                (header::ACCESS_CONTROL_ALLOW_METHODS, "POST, OPTIONS"),
                (
                    header::ACCESS_CONTROL_ALLOW_HEADERS,
                    "Authorization, Content-Type, X-Inbox-Token",
                ),
                (header::ACCESS_CONTROL_MAX_AGE, "86400"),
            ],
        )
            .into_response()
    } else {
        StatusCode::NO_CONTENT.into_response()
    }
}

pub async fn inbox_post(
    State(state): State<AppState>,
    Query(q): Query<InboxQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let create_mode = match q.mode.trim().to_ascii_lowercase().as_str() {
        "" | "append" => false,
        "create" => true,
        _ => return (StatusCode::BAD_REQUEST, "Invalid inbox mode").into_response(),
    };

    let max_bytes = if create_mode {
        MAX_CREATE_BYTES
    } else {
        MAX_INBOX_BYTES
    };
    if body.len() > max_bytes {
        let msg = if create_mode {
            "Page content too large (max 3 MB)"
        } else {
            "Inbox entry too large (max 128 KB)"
        };
        return (StatusCode::PAYLOAD_TOO_LARGE, msg).into_response();
    }

    let Ok(raw_text) = std::str::from_utf8(&body) else {
        return (StatusCode::BAD_REQUEST, "Inbox body must be UTF-8 text").into_response();
    };

    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    let Some(entry_text) = parse_inbox_payload(content_type, raw_text) else {
        return (StatusCode::BAD_REQUEST, "Empty inbox entry").into_response();
    };

    let target_page = match resolve_target_page(&state, &q.page, create_mode) {
        Ok(p) => p,
        Err(msg) => return (StatusCode::BAD_REQUEST, msg).into_response(),
    };

    let (created, commit_msg, response_msg) = if create_mode {
        match state.wiki.read_page(&target_page) {
            Ok(Some(_)) => {
                return (StatusCode::CONFLICT, "Page already exists").into_response();
            }
            Ok(None) => {}
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        }
        let mut content = entry_text;
        if !content.ends_with('\n') {
            content.push('\n');
        }
        if let Err(e) = state.wiki.write_page(&target_page, &content) {
            return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
        }
        (
            true,
            format!("inbox: create ({target_page})"),
            format!("Created {}\n", page_url(&target_page)),
        )
    } else {
        let ts = timeutil::now_local_timestamp();
        let created = match state.wiki.append_inbox(&target_page, &entry_text, &ts) {
            Ok(c) => c,
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        };
        (
            created,
            format!("inbox: capture ({target_page})"),
            format!("Captured to {}\n", page_url(&target_page)),
        )
    };

    if created {
        state.index.clear();
    }
    state.index.refresh_backlinks_in_background(&state.wiki);
    state.git.commit_in_background(commit_msg);

    let mut resp = (
        StatusCode::CREATED,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        response_msg,
    )
        .into_response();

    if state.auth.verify_inbox_bearer(&headers) {
        resp.headers_mut().insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        );
    }
    resp
}

fn resolve_target_page(
    state: &AppState,
    raw_page: &str,
    create_mode: bool,
) -> Result<String, &'static str> {
    let trimmed = raw_page.trim();
    if trimmed.is_empty() {
        if create_mode {
            return Err("Target page path is required for mode=create");
        }
        return Ok(state.inbox_page.clone());
    }
    if trimmed.eq_ignore_ascii_case("today") {
        let date = timeutil::today_local_date();
        let path = if state.journal_dir.is_empty() {
            date
        } else {
            format!("{}/{date}", state.journal_dir)
        };
        return Ok(path);
    }
    let validated = validate_page_path(trimmed).map_err(|_| "Invalid target page path")?;
    if create_mode && validated.is_empty() {
        return Err("Target page path cannot be root for mode=create");
    }
    Ok(validated)
}

fn parse_inbox_payload(content_type: &str, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let is_form = content_type
        .to_ascii_lowercase()
        .starts_with("application/x-www-form-urlencoded");

    if is_form && trimmed.contains('=') {
        let mut text = String::new();
        let mut url = String::new();
        let mut title = String::new();
        let mut recognized = false;

        for pair in trimmed.split('&') {
            let Some((k, v)) = pair.split_once('=') else {
                continue;
            };
            let key = decode_form_part(k);
            let val = decode_form_part(v);
            match key.as_str() {
                "text" | "content" | "note" | "body" => {
                    recognized = true;
                    text = val;
                }
                "url" | "link" => {
                    recognized = true;
                    url = val;
                }
                "title" => {
                    recognized = true;
                    title = val;
                }
                _ => {}
            }
        }

        if recognized {
            let text = text.trim();
            let url = url.trim();
            let title = title.trim();
            let combined = match (!title.is_empty(), !url.is_empty(), !text.is_empty()) {
                (true, true, true) => format!("[[{url}|{title}]]: {text}"),
                (true, true, false) => format!("[[{url}|{title}]]"),
                (false, true, true) => format!("{url}: {text}"),
                (false, true, false) => url.to_string(),
                (true, false, true) => format!("**{title}**: {text}"),
                (true, false, false) => title.to_string(),
                (false, false, true) => text.to_string(),
                (false, false, false) => String::new(),
            };
            let combined = combined.trim();
            return (!combined.is_empty()).then(|| combined.to_string());
        }
    }

    // Plain text fallback (works seamlessly with `curl -d "Buy milk"` and `text/plain`).
    Some(trimmed.to_string())
}

fn decode_form_part(s: &str) -> String {
    if s.contains('+') {
        let replaced = s.replace('+', " ");
        percent_decode_str(&replaced)
            .decode_utf8_lossy()
            .into_owned()
    } else {
        percent_decode_str(s).decode_utf8_lossy().into_owned()
    }
}
