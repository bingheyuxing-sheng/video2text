//! HTTP 路由组装。

pub mod ai;
pub mod auth;
pub mod batch;
pub mod collections;
pub mod health;
pub mod media;
pub mod space;
pub mod videos;

use std::sync::Arc;

use axum::middleware::{from_fn, from_fn_with_state};
use axum::routing::{delete, get, get_service, post};
use axum::Router;
use tower_http::services::{ServeDir, ServeFile};

use crate::state::AppState;

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route(
            "/api/v1/session",
            get(auth::session_get).post(auth::session_post),
        )
        .route("/api/v1/admin/catalog", get(auth::catalog))
        .route("/api/v1/health", get(health::health))
        .route("/api/v1/videos/resolve", post(batch::resolve))
        .route("/api/v1/videos/episodes", post(batch::episodes))
        .route("/api/v1/videos/transcript", post(videos::transcript))
        .route("/api/v1/videos/transcripts", post(batch::transcripts))
        .route("/api/v1/videos/download-batch", post(batch::download_batch))
        .route("/api/v1/videos/forget", post(videos::forget))
        .route("/api/v1/videos/analyze", post(ai::analyze))
        .route("/api/v1/videos/chapters", post(ai::chapters))
        .route("/api/v1/videos/polish", post(ai::polish))
        .route("/api/v1/videos/proofread", post(ai::proofread))
        .route("/api/v1/videos/highlights", post(ai::highlights))
        .route("/api/v1/videos/translate", post(ai::translate))
        .route("/api/v1/videos/article", post(ai::article))
        .route("/api/v1/videos/chat", post(ai::chat))
        .route("/api/v1/videos/download", post(media::download))
        .route("/api/v1/videos/file", post(media::download_file))
        .route("/api/v1/videos/play/:id", get(media::play))
        .route("/api/v1/videos/screenshots", post(media::capture))
        .route(
            "/api/v1/collections",
            get(collections::list).post(collections::create),
        )
        .route(
            "/api/v1/collections/import",
            post(collections::import_items),
        )
        .route(
            "/api/v1/collections/:id",
            get(collections::get_one).delete(collections::delete),
        )
        .route("/api/v1/collections/:id/items", post(collections::add_item))
        .route(
            "/api/v1/collections/:id/items",
            delete(collections::remove_item),
        )
        .route(
            "/api/v1/collections/:id/summarize",
            post(collections::summarize),
        )
        .route("/api/v1/collections/:id/chat", post(collections::chat))
        .nest_service("/static", ServeDir::new("static"))
        .route("/manage", get_service(ServeFile::new("static/manage.html")))
        .route("/", get_service(ServeFile::new("static/index.html")))
        .layer(from_fn_with_state(state.clone(), auth::guard))
        .layer(from_fn(space::attach))
        .with_state(state)
}
