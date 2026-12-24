use std::net::SocketAddr;
use std::time::Duration;

use axum::extract::{ConnectInfo, Form, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::auth;
use crate::templates::{LoginTemplate, asset_version};

use super::{AppState, render_html};

#[derive(Deserialize)]
pub struct LoginQuery {
    #[serde(default)]
    pub next: String,
}

#[derive(Deserialize)]
pub struct LoginForm {
    pub password: String,
    #[serde(default)]
    pub next: String,
}

pub async fn login_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<LoginQuery>,
) -> Response {
    let next = auth::sanitize_next(&q.next).to_string();
    if !state.auth.is_enabled() || state.auth.is_authenticated(&headers) {
        return Redirect::to(&next).into_response();
    }
    render_html(
        StatusCode::OK,
        LoginTemplate {
            next,
            error: None,
            asset_v: asset_version(),
        },
    )
}

pub async fn login_post(
    State(state): State<AppState>,
    extensions: Extensions,
    headers: HeaderMap,
    Form(form): Form<LoginForm>,
) -> Response {
    let next = auth::sanitize_next(&form.next).to_string();
    if !state.auth.is_enabled() {
        return Redirect::to(&next).into_response();
    }

    let ip = auth::client_ip_from_connect_info(extensions.get::<ConnectInfo<SocketAddr>>());
    if let Err(retry_after) = state.auth.login_limiter().check(ip) {
        let mut resp = render_html(
            StatusCode::TOO_MANY_REQUESTS,
            LoginTemplate {
                next,
                error: Some("Too many failed login attempts. Please try again later.".to_string()),
                asset_v: asset_version(),
            },
        );
        if let Ok(val) = HeaderValue::from_str(&retry_after.to_string()) {
            resp.headers_mut().insert(header::RETRY_AFTER, val);
        }
        return resp;
    }

    if state.auth.verify_password(&form.password) {
        state.auth.login_limiter().record_success(ip);
        let token = state.auth.issue_token();
        let cookie = state.auth.set_cookie_header(&headers, &token);
        let mut resp = Redirect::to(&next).into_response();
        if let Ok(val) = HeaderValue::from_str(&cookie) {
            resp.headers_mut().append(header::SET_COOKIE, val);
        }
        return resp;
    }

    state.auth.login_limiter().record_failure(ip);
    tokio::time::sleep(Duration::from_millis(500)).await;
    render_html(
        StatusCode::UNAUTHORIZED,
        LoginTemplate {
            next,
            error: Some("Incorrect password.".to_string()),
            asset_v: asset_version(),
        },
    )
}

pub async fn logout_post(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let cookie = state.auth.clear_cookie_header(&headers);
    let mut resp = Redirect::to("/_/login").into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().append(header::SET_COOKIE, val);
    }
    resp
}
