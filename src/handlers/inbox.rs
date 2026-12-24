use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use percent_encoding::percent_decode_str;

use crate::timeutil;
use crate::wiki::page_url;

use super::AppState;

const MAX_INBOX_BYTES: usize = 64 * 1024;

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
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if body.len() > MAX_INBOX_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            "Inbox entry too large (max 64 KB)",
        )
            .into_response();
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

    let ts = timeutil::now_local_timestamp();
    let created = match state.wiki.append_inbox(&state.inbox_page, &entry_text, &ts) {
        Ok(c) => c,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    if created {
        state.index.clear();
    }
    state.index.refresh_backlinks_in_background(&state.wiki);
    state
        .git
        .commit_in_background(format!("inbox: capture ({})", state.inbox_page));

    let msg = format!("Captured to {}\n", page_url(&state.inbox_page));
    let mut resp = (
        StatusCode::CREATED,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        msg,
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
