use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{DefaultBodyLimit, Request};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};

use crate::auth;
use crate::handlers::{self, AppState};

tokio::task_local! {
    static REQUEST_START: Instant;
}

pub fn current_request_elapsed() -> Option<Duration> {
    REQUEST_START.try_with(|t| t.elapsed()).ok()
}

async fn track_request_time(req: Request, next: Next) -> Response {
    REQUEST_START.scope(Instant::now(), next.run(req)).await
}

pub fn build_router(state: AppState) -> Router {
    let upload_router = Router::new()
        .route("/_/upload", post(handlers::upload_post))
        .route("/_/upload/{*path}", post(handlers::upload_post))
        .layer(DefaultBodyLimit::disable());

    let inbox_router = Router::new()
        .route(
            "/_/inbox",
            post(handlers::inbox_post).options(handlers::inbox_options),
        )
        .route(
            "/inbox",
            get(handlers::view_inbox)
                .post(handlers::inbox_post)
                .options(handlers::inbox_options),
        )
        .layer(DefaultBodyLimit::max(handlers::MAX_CREATE_BYTES + 1));

    Router::new()
        .route("/_/static/style.css", get(handlers::static_css))
        .route("/_/static/app.js", get(handlers::static_js))
        .route("/_/static/favicon.svg", get(handlers::static_favicon))
        .route(
            "/_/static/apple-touch-icon.png",
            get(handlers::static_apple_touch_icon),
        )
        .route(
            "/_/static/manifest.webmanifest",
            get(handlers::static_manifest),
        )
        .route("/_/static/icon/{name}", get(handlers::static_icon))
        .route(
            "/_/login",
            get(handlers::login_get).post(handlers::login_post),
        )
        .route("/_/logout", post(handlers::logout_post))
        .route("/_/search", get(handlers::search_get))
        .route("/_/new", get(handlers::new_page_get))
        .route("/_/today", get(handlers::today_get))
        .route("/_/raw", get(handlers::raw_get))
        .route("/_/raw/{*path}", get(handlers::raw_get))
        .route("/_/recent", get(handlers::recent_get))
        .route("/_/all", get(handlers::all_get))
        .route("/_/random", get(handlers::random_get))
        .route("/_/orphans", get(handlers::orphans_get))
        .route("/_/wanted", get(handlers::wanted_get))
        .route("/_/lint", get(handlers::lint_get))
        .route("/_/categories", get(handlers::categories_index_get))
        .route("/_/categories/{tag}", get(handlers::categories_tag_get))
        .route(
            "/_/interwiki",
            get(handlers::interwiki_get).post(handlers::interwiki_post),
        )
        .route(
            "/_/shared",
            get(handlers::shared_manage_get).post(handlers::share_create_post),
        )
        .route("/_/share/create", post(handlers::share_create_post))
        .route("/_/share/revoke", post(handlers::share_revoke_post))
        .route("/_/share/{token}", get(handlers::share_view_get))
        .route(
            "/_/share/{token}/asset/{*rel}",
            get(handlers::share_asset_get),
        )
        .route("/_/sync", get(handlers::sync_get).post(handlers::sync_post))
        .route("/_/toggle-todo", post(handlers::toggle_todo_post))
        .route("/_/toggle-todo/{*path}", post(handlers::toggle_todo_post))
        .route(
            "/_/topbar",
            get(handlers::topbar_get).post(handlers::topbar_post),
        )
        .route("/_/history", get(handlers::history_global_get))
        .route("/_/history/{*path}", get(handlers::history_path_get))
        .route("/_/edit", get(handlers::edit_get).post(handlers::edit_post))
        .route(
            "/_/edit/{*path}",
            get(handlers::edit_get).post(handlers::edit_post),
        )
        .route("/_/move/{*path}", post(handlers::move_path_post))
        .route("/_/delete", post(handlers::delete_post))
        .route("/_/delete/{*path}", post(handlers::delete_post))
        .route(
            "/_/delete-attachment/{*path}",
            post(handlers::delete_attachment_post),
        )
        .merge(upload_router)
        .merge(inbox_router)
        .route("/", get(handlers::view_root))
        .route("/{*path}", get(handlers::view_path))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_auth,
        ))
        .layer(middleware::from_fn(track_request_time))
        .with_state(state)
}
