//! 高成本接口的按客户端限流。
//! 只拦截会触发解析、转写、下载或模型调用的 POST 请求；轻量的列表/健康检查不受影响。

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use crate::state::AppState;

const WINDOW: Duration = Duration::from_secs(60);
const PRUNE_THRESHOLD: usize = 256;

pub struct RateLimiter {
    limit: u32,
    entries: Mutex<HashMap<IpAddr, (Instant, u32)>>,
}

impl RateLimiter {
    pub fn new(limit: u32) -> Self {
        Self {
            limit,
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// 在固定一分钟窗口内计数；超限时返回建议的重试等待时间。
    pub fn check(&self, ip: IpAddr) -> Result<(), Duration> {
        if self.limit == 0 {
            return Ok(());
        }
        self.check_at(ip, Instant::now())
    }

    fn check_at(&self, ip: IpAddr, now: Instant) -> Result<(), Duration> {
        let mut map = self.entries.lock().unwrap_or_else(|err| err.into_inner());
        if map.len() > PRUNE_THRESHOLD {
            map.retain(|_, (start, _)| now.saturating_duration_since(*start) < WINDOW);
        }
        match map.get_mut(&ip) {
            Some((start, count)) => {
                let elapsed = now.saturating_duration_since(*start);
                if elapsed >= WINDOW {
                    *start = now;
                    *count = 1;
                    Ok(())
                } else if *count >= self.limit {
                    Err(WINDOW - elapsed)
                } else {
                    *count += 1;
                    Ok(())
                }
            }
            None => {
                map.insert(ip, (now, 1));
                Ok(())
            }
        }
    }
}

/// 哪些请求算高成本调用。
pub fn is_heavy(method: &Method, path: &str) -> bool {
    if method != Method::POST {
        return false;
    }
    if matches!(
        path,
        "/api/v1/videos/transcript"
            | "/api/v1/videos/analyze"
            | "/api/v1/videos/chapters"
            | "/api/v1/videos/polish"
            | "/api/v1/videos/proofread"
            | "/api/v1/videos/highlights"
            | "/api/v1/videos/translate"
            | "/api/v1/videos/article"
            | "/api/v1/videos/chat"
            | "/api/v1/videos/download"
            | "/api/v1/videos/file"
            | "/api/v1/videos/screenshots"
            | "/api/v1/videos/resolve"
            | "/api/v1/videos/episodes"
            | "/api/v1/videos/transcripts"
            | "/api/v1/videos/download-batch"
            | "/api/v1/collections/import"
    ) {
        return true;
    }
    path.starts_with("/api/v1/collections/")
        && (path.ends_with("/summarize") || path.ends_with("/chat") || path.ends_with("/items"))
}

pub async fn limit(State(state): State<Arc<AppState>>, request: Request, next: Next) -> Response {
    if state.settings.rate_limit_per_minute == 0
        || !is_heavy(request.method(), request.uri().path())
    {
        return next.run(request).await;
    }
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip());
    let ip = crate::api::auth::client_ip(&state.settings, request.headers(), peer)
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    match state.rate_limiter.check(ip) {
        Ok(()) => next.run(request).await,
        Err(wait) => {
            let seconds = wait.as_secs().max(1).to_string();
            let mut response = (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({ "error": "请求太频繁，请稍后再试" })),
            )
                .into_response();
            if let Ok(value) = HeaderValue::from_str(&seconds) {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{is_heavy, RateLimiter};
    use axum::http::Method;
    use std::net::{IpAddr, Ipv4Addr};
    use std::time::{Duration, Instant};

    #[test]
    fn heavy_routes_are_rate_limited() {
        assert!(is_heavy(&Method::POST, "/api/v1/videos/transcript"));
        assert!(is_heavy(&Method::POST, "/api/v1/videos/analyze"));
        assert!(is_heavy(&Method::POST, "/api/v1/collections/abc/summarize"));
        assert!(is_heavy(&Method::POST, "/api/v1/collections/abc/chat"));
        assert!(!is_heavy(&Method::GET, "/api/v1/videos/transcript"));
        assert!(!is_heavy(&Method::POST, "/api/v1/collections"));
        assert!(!is_heavy(&Method::GET, "/api/v1/health"));
    }

    #[test]
    fn limiter_allows_up_to_limit_then_blocks_until_window_resets() {
        let limiter = RateLimiter::new(2);
        let ip = IpAddr::V4(Ipv4Addr::new(1, 2, 3, 4));
        let start = Instant::now();
        assert!(limiter.check_at(ip, start).is_ok());
        assert!(limiter.check_at(ip, start + Duration::from_secs(1)).is_ok());
        assert!(limiter
            .check_at(ip, start + Duration::from_secs(2))
            .is_err());
        assert!(limiter
            .check_at(ip, start + Duration::from_secs(61))
            .is_ok());
    }

    #[test]
    fn zero_limit_disables_rate_limiting() {
        let limiter = RateLimiter::new(0);
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        for _ in 0..1000 {
            assert!(limiter.check(ip).is_ok());
        }
    }
}
