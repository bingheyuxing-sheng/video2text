//! 管理口令。提取、总结、下载对公网开放。
//! 删自己浏览器里的合集不需要口令；清空转写缓存、下载文件，以及管理页，才要口令。

use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, Extension, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use crate::state::AppState;

const COOKIE: &str = "v2t_session";
const WINDOW: Duration = Duration::from_secs(10 * 60);
const MAX_FAILS: u32 = 8;

pub fn load_auth_token(host: &str) -> String {
    if let Ok(value) = std::env::var("APP_TOKEN") {
        let value = value.trim().to_string();
        if !value.is_empty() {
            return value;
        }
    }
    if is_loopback_host(host) {
        return String::new();
    }
    read_or_create_token("data/app.token")
}

pub fn is_loopback_host(host: &str) -> bool {
    matches!(
        host.trim().trim_matches(['[', ']']),
        "127.0.0.1" | "::1" | "localhost"
    )
}

fn read_or_create_token(path: &str) -> String {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    if let Ok(text) = std::fs::read_to_string(path) {
        let text = text.trim().to_string();
        if !text.is_empty() {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            return text;
        }
    }
    let mut bytes = [0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut bytes);
    let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    if let Some(parent) = std::path::Path::new(path).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .unwrap_or_else(|err| panic!("无法写入 {path}：{err}"));
    writeln!(file, "{token}").unwrap_or_else(|err| panic!("无法写入 {path}：{err}"));
    token
}

pub fn tokens_match(expected: &str, given: &str) -> bool {
    if expected.is_empty() || given.len() != expected.len() || given.len() > 512 {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in expected.bytes().zip(given.bytes()) {
        diff |= left ^ right;
    }
    diff == 0
}

/// 管理页专用：清空转写缓存和下载文件，以及列出全部空间的合集。
/// 删除合集本身按浏览器空间校验，不在这里挡。
pub fn needs_admin(method: &Method, path: &str) -> bool {
    match method {
        &Method::POST => path == "/api/v1/videos/forget",
        &Method::GET => path == "/api/v1/admin/catalog",
        _ => false,
    }
}

pub fn is_admin(state: &AppState, headers: &HeaderMap) -> bool {
    if state.auth_token.is_empty() {
        return true;
    }
    presented(headers).is_some_and(|token| tokens_match(&state.auth_token, &token))
}

async fn reclaim(state: &AppState, space: &str) {
    match crate::repositories::collection::claim_legacy(&state.db, space).await {
        Ok(0) => {}
        Ok(n) => tracing::info!(n, "旧合集已收回到这台浏览器"),
        Err(err) => tracing::warn!(%err, "收回旧合集失败"),
    }
}

pub async fn guard(
    State(state): State<std::sync::Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    if state.auth_token.is_empty() {
        return next.run(request).await;
    }
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    if !needs_admin(&method, &path) {
        return next.run(request).await;
    }
    if presented(request.headers()).is_some_and(|token| tokens_match(&state.auth_token, &token)) {
        return next.run(request).await;
    }
    reject(StatusCode::UNAUTHORIZED, "删除需要管理口令")
}

pub async fn session_get(
    State(state): State<std::sync::Arc<AppState>>,
    Extension(space): Extension<crate::api::space::SpaceId>,
    headers: HeaderMap,
) -> Response {
    if is_admin(&state, &headers) {
        reclaim(&state, space.as_str()).await;
        return StatusCode::NO_CONTENT.into_response();
    }
    reject(StatusCode::UNAUTHORIZED, "删除需要管理口令")
}

pub async fn session_post(
    State(state): State<std::sync::Arc<AppState>>,
    Extension(space): Extension<crate::api::space::SpaceId>,
    request: Request,
) -> Response {
    if state.auth_token.is_empty() {
        return StatusCode::NO_CONTENT.into_response();
    }
    let ip = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip());
    if rate_limited(&state.login_attempts, ip) {
        return reject(StatusCode::TOO_MANY_REQUESTS, "试得太多，请稍后再来");
    }
    let bytes = axum::body::to_bytes(request.into_body(), 4096)
        .await
        .unwrap_or_default();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let token = body
        .get("token")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if !tokens_match(&state.auth_token, token) {
        note_failure(&state.login_attempts, ip);
        return reject(StatusCode::UNAUTHORIZED, "管理口令不对");
    }
    clear_failures(&state.login_attempts, ip);
    reclaim(&state, space.as_str()).await;
    let mut response = StatusCode::NO_CONTENT.into_response();
    if let Ok(value) = HeaderValue::from_str(&session_cookie(&state.auth_token)) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

fn presented(headers: &HeaderMap) -> Option<String> {
    bearer(headers).or_else(|| cookie_token(headers))
}

fn bearer(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))?
        .trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

fn cookie_token(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let (name, value) = part.trim().split_once('=')?;
        if name.trim() != COOKIE {
            continue;
        }
        let decoded = percent_encoding::percent_decode_str(value.trim())
            .decode_utf8()
            .ok()?;
        return Some(decoded.to_string());
    }
    None
}

fn session_cookie(token: &str) -> String {
    let value: String =
        percent_encoding::utf8_percent_encode(token, percent_encoding::NON_ALPHANUMERIC).collect();
    format!("{COOKIE}={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age=2592000")
}

fn rate_limited(
    gate: &Mutex<std::collections::HashMap<IpAddr, (u32, Instant)>>,
    ip: Option<IpAddr>,
) -> bool {
    let ip = ip.unwrap_or(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
    let mut map = gate.lock().unwrap_or_else(|err| err.into_inner());
    let Some((count, start)) = map.get(&ip).copied() else {
        return false;
    };
    if start.elapsed() > WINDOW {
        map.remove(&ip);
        return false;
    }
    count >= MAX_FAILS
}

fn note_failure(
    gate: &Mutex<std::collections::HashMap<IpAddr, (u32, Instant)>>,
    ip: Option<IpAddr>,
) {
    let ip = ip.unwrap_or(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
    let mut map = gate.lock().unwrap_or_else(|err| err.into_inner());
    let entry = map.entry(ip).or_insert((0, Instant::now()));
    if entry.1.elapsed() > WINDOW {
        *entry = (1, Instant::now());
    } else {
        entry.0 = entry.0.saturating_add(1);
    }
}

fn clear_failures(
    gate: &Mutex<std::collections::HashMap<IpAddr, (u32, Instant)>>,
    ip: Option<IpAddr>,
) {
    let ip = ip.unwrap_or(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
    let mut map = gate.lock().unwrap_or_else(|err| err.into_inner());
    map.remove(&ip);
}

/// GET /api/v1/admin/catalog —— 管理页列出合集和缓存，不含字幕正文。
pub async fn catalog(
    State(state): State<std::sync::Arc<AppState>>,
) -> crate::error::AppResult<Json<Value>> {
    let mut collections = crate::repositories::collection::list_collections(&state.db).await?;
    let items = crate::repositories::collection::list_item_briefs(&state.db).await?;
    let videos = crate::repositories::content::list_briefs(&state.db).await?;
    let mut by_id: std::collections::HashMap<String, Vec<Value>> = std::collections::HashMap::new();
    for item in items {
        let id = item
            .get("collectionId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        by_id.entry(id).or_default().push(item);
    }
    if let Some(rows) = collections.as_array_mut() {
        for row in rows {
            if let Some(obj) = row.as_object_mut() {
                obj.remove("summary");
                let id = obj
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                obj.insert(
                    "items".into(),
                    Value::Array(by_id.remove(&id).unwrap_or_default()),
                );
            }
        }
    }
    Ok(Json(
        json!({ "collections": collections, "videos": videos }),
    ))
}

fn reject(status: StatusCode, message: &str) -> Response {
    let mut response = (status, Json(json!({ "error": message }))).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use super::{needs_admin, tokens_match};
    use axum::http::Method;

    #[test]
    fn only_cache_purge_and_the_manage_catalog_need_the_admin_token() {
        assert!(needs_admin(&Method::POST, "/api/v1/videos/forget"));
        assert!(needs_admin(&Method::GET, "/api/v1/admin/catalog"));
        assert!(!needs_admin(&Method::DELETE, "/api/v1/collections/abc"));
        assert!(!needs_admin(
            &Method::DELETE,
            "/api/v1/collections/abc/items"
        ));
        assert!(!needs_admin(&Method::GET, "/api/v1/collections"));
        assert!(!needs_admin(&Method::GET, "/manage"));
        assert!(!needs_admin(&Method::POST, "/api/v1/videos/transcript"));
        assert!(!needs_admin(&Method::POST, "/api/v1/videos/download"));
        assert!(!needs_admin(
            &Method::GET,
            "/static/downloads/BV1/video.mp4"
        ));
        assert!(!needs_admin(&Method::POST, "/api/v1/collections"));
    }

    #[test]
    fn token_compare_rejects_different_lengths_and_values() {
        assert!(tokens_match("abc123", "abc123"));
        assert!(!tokens_match("abc123", "abc124"));
        assert!(!tokens_match("abc123", "abc1234"));
        assert!(!tokens_match("", "abc"));
    }
}
