//! HTTP 路由组装。

pub mod ai;
pub mod auth;
pub mod batch;
pub mod collections;
pub mod health;
pub mod media;
pub mod ratelimit;
pub mod space;
pub mod videos;

use std::sync::Arc;

use axum::extract::Request;
use axum::http::{header, HeaderValue};
use axum::middleware::{from_fn, from_fn_with_state, Next};
use axum::response::Response;
use axum::routing::{delete, get, get_service, post};
use axum::Router;
use tower_http::services::{ServeDir, ServeFile};

use crate::state::AppState;

/// 页面只用同源脚本和接口；封面图、B 站播放器 iframe 需要外域。
const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; \
script-src 'self'; \
style-src 'self' 'unsafe-inline'; \
img-src 'self' data: blob: https: http:; \
media-src 'self' blob: https: http:; \
connect-src 'self'; \
frame-src 'self' https://player.bilibili.com https://www.douyin.com; \
font-src 'self' data:; \
object-src 'none'; \
base-uri 'self'; \
frame-ancestors 'self'; \
form-action 'self'";

async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CONTENT_SECURITY_POLICY),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("strict-origin-when-cross-origin"),
    );
    headers.insert(
        header::X_FRAME_OPTIONS,
        HeaderValue::from_static("SAMEORIGIN"),
    );
    response
}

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
        .route("/api/v1/videos/attachment", get(media::attachment))
        .route("/api/v1/videos/play/:id", get(media::play))
        .route("/api/v1/videos/bili-play/:bvid", get(media::play_bilibili))
        .route("/api/v1/videos/screenshots", post(media::capture))
        .route("/api/v1/space", delete(collections::drop_space))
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
        .route(
            "/api/v1/collections/:id/items",
            post(collections::add_item).delete(collections::remove_item),
        )
        .route(
            "/api/v1/collections/:id/summarize",
            post(collections::summarize),
        )
        .route("/api/v1/collections/:id/chat", post(collections::chat))
        .nest_service("/static", ServeDir::new("static"))
        .route("/manage", get_service(ServeFile::new("static/manage.html")))
        .route("/", get_service(ServeFile::new("static/index.html")))
        .layer(from_fn_with_state(state.clone(), ratelimit::limit))
        .layer(from_fn_with_state(state.clone(), auth::guard))
        .layer(from_fn(space::attach))
        .layer(from_fn(security_headers))
        .with_state(state)
}
