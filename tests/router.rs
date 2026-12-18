//! 路由级集成测试：鉴权、Cookie 解析、限流、安全头、合集隔离与 SSE 错误路径。

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use tower::ServiceExt;
use video2text::config::Settings;
use video2text::state::AppState;
use video2text::{api, repositories};

fn settings_for(dir: &Path) -> Settings {
    Settings {
        db_path: dir.join("test.db").to_string_lossy().into_owned(),
        host: "127.0.0.1".into(),
        rate_limit_per_minute: 0,
        reuse_remote_cache: false,
        ..Settings::default()
    }
}

async fn build(mut cfg: Settings, token: &str) -> (Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    cfg.db_path = dir.path().join("test.db").to_string_lossy().into_owned();
    let mut state = AppState::from_settings(cfg).await.unwrap();
    state.auth_token = token.to_string();
    let state = Arc::new(state);
    repositories::init(&state.db).await.unwrap();
    (api::router(state), dir)
}

fn post_json(uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn get(uri: &str) -> Request<Body> {
    Request::builder()
        .method("GET")
        .uri(uri)
        .body(Body::empty())
        .unwrap()
}

async fn body_json(res: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(res.into_body(), 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

#[tokio::test]
async fn admin_routes_require_token_but_accept_bearer_and_cookie() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _dir) = build(settings_for(dir.path()), "secret-token").await;

    let res = app
        .clone()
        .oneshot(post_json("/api/v1/videos/forget", json!({ "urls": [] })))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/videos/forget")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer secret-token")
        .body(Body::from(json!({ "urls": [] }).to_string()))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let res = app
        .clone()
        .oneshot(get("/api/v1/admin/catalog"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    // Cookie 中混入没有 '=' 的片段时仍应解析出 v2t_session
    let req = Request::builder()
        .uri("/api/v1/admin/catalog")
        .header(header::COOKIE, "plain; other=a=b; v2t_session=secret-token")
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let data = body_json(res).await;
    assert!(data["collections"].is_array());
    assert!(data["videos"].is_array());

    let req = Request::builder()
        .uri("/api/v1/session")
        .header(header::COOKIE, "v2t_session=secret-token")
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn session_cookie_is_http_only_and_secure_behind_https_proxy() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = Settings {
        trust_proxy: true,
        ..settings_for(dir.path())
    };
    let (app, _dir) = build(cfg, "secret-token").await;

    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/session")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-proto", "https")
        .body(Body::from(json!({ "token": "secret-token" }).to_string()))
        .unwrap();
    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let cookie = res
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("SameSite=Strict"));
    assert!(cookie.contains("Secure"));
}

#[tokio::test]
async fn heavy_endpoints_are_rate_limited_per_client() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = Settings {
        rate_limit_per_minute: 1,
        ..settings_for(dir.path())
    };
    let (app, _dir) = build(cfg, "").await;

    let res = app
        .clone()
        .oneshot(post_json("/api/v1/videos/transcript", json!({})))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let res = app
        .clone()
        .oneshot(post_json("/api/v1/videos/transcript", json!({})))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(res.headers().contains_key(header::RETRY_AFTER));
    let data = body_json(res).await;
    assert!(data["error"].as_str().unwrap().contains("频繁"));

    // 轻量接口不受影响
    let res = app.oneshot(get("/api/v1/health")).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn health_and_security_headers_do_not_leak_configuration() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _dir) = build(settings_for(dir.path()), "").await;

    let res = app.oneshot(get("/api/v1/health")).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let headers = res.headers().clone();
    assert!(headers
        .get(header::CONTENT_SECURITY_POLICY)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("default-src 'self'")));
    assert_eq!(
        headers.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
        "nosniff"
    );
    let data = body_json(res).await;
    assert_eq!(data["ok"], true);
    assert!(data.get("baseUrl").is_none());
}

#[tokio::test]
async fn collections_are_isolated_by_space_and_sse_error_streams() {
    let dir = tempfile::tempdir().unwrap();
    // 非本机监听模式（配置了管理口令）下才按空间校验合集归属；口令为空时视为本机信任环境。
    let (app, _dir) = build(settings_for(dir.path()), "secret-token").await;
    let space_a = "a".repeat(64);
    let space_b = "b".repeat(64);

    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/collections")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-space", &space_a)
        .body(Body::from(json!({ "name": "合集A" }).to_string()))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let created = body_json(res).await;
    let id = created["id"].as_str().unwrap().to_string();

    let req = Request::builder()
        .uri("/api/v1/collections")
        .header("x-space", &space_b)
        .body(Body::empty())
        .unwrap();
    let data = body_json(app.clone().oneshot(req).await.unwrap()).await;
    assert!(data["collections"].as_array().unwrap().is_empty());

    let req = Request::builder()
        .uri(format!("/api/v1/collections/{id}"))
        .header("x-space", &space_b)
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    // 空合集总结会走 SSE 并推送 error 事件后正常结束
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/collections/{id}/summarize"))
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-space", &space_a)
        .body(Body::from("{}"))
        .unwrap();
    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/event-stream")));
    let bytes = axum::body::to_bytes(res.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        text.contains("event: error"),
        "SSE 应包含 error 事件: {text}"
    );
    assert!(text.contains("合集里还没有视频"), "SSE 应包含原因: {text}");
}

/// 单条抖音视频也返回一份单集列表，前端统一用选集面板展示（标题优先取缓存元信息）。
#[tokio::test]
async fn resolve_single_video_returns_single_episode_series() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = settings_for(dir.path());
    let state = Arc::new(AppState::from_settings(cfg).await.unwrap());
    repositories::init(&state.db).await.unwrap();
    let url = "https://www.douyin.com/video/7714570888321977635";
    repositories::content::save_content(
        &state.db,
        &json!({ "url": url, "title": "抖音测试视频", "author": "作者", "duration": 15 }),
    )
    .await
    .unwrap();
    let app = api::router(state);

    let res = app
        .oneshot(post_json("/api/v1/videos/resolve", json!({ "text": url })))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let data = body_json(res).await;
    assert_eq!(data["urls"][0], url);
    assert_eq!(data["series"]["title"], "抖音测试视频");
    assert_eq!(data["series"]["episodes"].as_array().unwrap().len(), 1);
    assert_eq!(data["series"]["episodes"][0]["title"], "抖音测试视频");
    assert_eq!(data["series"]["episodes"][0]["duration"], 15);
    assert_eq!(data["series"]["episodes"][0]["url"], url);
}
