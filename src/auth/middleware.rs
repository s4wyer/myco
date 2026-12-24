use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

use crate::handlers::AppState;

/// Prevent open redirects (including `//host` and `/\host`) and non-ASCII `HeaderValue` panics
/// on `?next=...` / `return_to` redirects.
pub fn sanitize_next(next: &str) -> &str {
    let trimmed = next.trim();
    if trimmed.starts_with('/')
        && !trimmed.starts_with("//")
        && !trimmed.contains('\\')
        && trimmed.bytes().all(|b| (0x21..=0x7E).contains(&b))
        && HeaderValue::from_str(trimmed).is_ok()
    {
        trimmed
    } else {
        "/"
    }
}

pub fn client_ip_from_connect_info(ci: Option<&ConnectInfo<SocketAddr>>) -> IpAddr {
    ci.map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |c| c.0.ip())
}

pub async fn require_auth(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let is_inbox_capture = path == "/inbox" || path == "/_/inbox";

    if is_inbox_capture && req.method() == Method::OPTIONS {
        return next.run(req).await;
    }

    if is_inbox_capture && req.method() == Method::POST {
        let ip = client_ip_from_connect_info(req.extensions().get::<ConnectInfo<SocketAddr>>());
        let has_session = state.auth.is_enabled() && state.auth.is_authenticated(req.headers());

        if state.auth.has_inbox_token() && !has_session {
            if let Err(retry_after) = state.auth.inbox_limiter().check(ip) {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    [(header::RETRY_AFTER, retry_after.to_string())],
                    "Too many failed inbox authentication attempts",
                )
                    .into_response();
            }
            // Explicit Bearer token bypasses cookie auth and CSRF (safe for Shortcuts / bookmarklets).
            if state.auth.verify_inbox_bearer(req.headers()) {
                state.auth.inbox_limiter().record_success(ip);
                return next.run(req).await;
            }
            state.auth.inbox_limiter().record_failure(ip);
            return (
                StatusCode::UNAUTHORIZED,
                [(header::WWW_AUTHENTICATE, "Bearer")],
                "Bearer token required",
            )
                .into_response();
        } else if state.auth.verify_inbox_bearer(req.headers()) {
            state.auth.inbox_limiter().record_success(ip);
            return next.run(req).await;
        }
    }

    // Enforced even when password auth is disabled to protect localhost against cross-site POSTs.
    if !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS)
        && !is_same_origin_request(req.headers())
    {
        return (StatusCode::FORBIDDEN, "Cross-site request blocked").into_response();
    }

    if !state.auth.is_enabled() {
        return next.run(req).await;
    }

    if path == "/_/login"
        || path.starts_with("/_/static/")
        || ((req.method() == Method::GET || req.method() == Method::HEAD)
            && path.starts_with("/_/share/"))
    {
        return next.run(req).await;
    }

    if state.auth.is_authenticated(req.headers()) {
        return next.run(req).await;
    }

    if req.method() == Method::GET || req.method() == Method::HEAD {
        let pq = req.uri().path_and_query().map_or("/", |p| p.as_str());
        let encoded = utf8_percent_encode(pq, NON_ALPHANUMERIC).to_string();
        Redirect::to(&format!("/_/login?next={encoded}")).into_response()
    } else {
        (StatusCode::UNAUTHORIZED, "Authentication required").into_response()
    }
}

// Non-browser clients (e.g. `curl`) omit both `Sec-Fetch-Site` and `Origin` and are allowed.
pub fn is_same_origin_request(headers: &HeaderMap) -> bool {
    if let Some(sfs) = headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        && !sfs.eq_ignore_ascii_case("same-origin")
        && !sfs.eq_ignore_ascii_case("none")
    {
        return false;
    }

    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
            return false;
        };
        let origin_host = origin
            .strip_prefix("https://")
            .or_else(|| origin.strip_prefix("http://"))
            .unwrap_or("")
            .trim_end_matches('/');
        if !origin_host.eq_ignore_ascii_case(host) {
            return false;
        }
    }

    true
}

pub(crate) fn extract_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    for val in headers.get_all(header::COOKIE) {
        let Ok(raw) = val.to_str() else {
            continue;
        };
        for pair in raw.split(';') {
            let pair = pair.trim();
            if let Some((k, v)) = pair.split_once('=')
                && k.trim() == name
            {
                return Some(v.trim());
            }
        }
    }
    None
}
