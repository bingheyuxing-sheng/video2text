//! SSE 事件构造与响应包装：事件名与 JSON 字段保持与旧版逐字一致。

use std::time::Instant;

use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use serde_json::Value;

pub fn event(name: &str, data: Value) -> Event {
    Event::default()
        .event(name)
        .data(serde_json::to_string(&data).unwrap_or_else(|_| "{}".into()))
}

/// 常用事件快捷构造。
pub fn stage(name: &str, message: &str) -> Event {
    event(
        "stage",
        serde_json::json!({ "stage": name, "message": message }),
    )
}

pub fn error(message: impl std::fmt::Display) -> Event {
    event(
        "error",
        serde_json::json!({ "message": message.to_string() }),
    )
}

pub fn done(extra: Option<Value>) -> Event {
    let mut map = serde_json::Map::new();
    if let Some(Value::Object(v)) = extra {
        map = v;
    }
    event("done", Value::Object(map))
}

pub fn delta(text: &str) -> Event {
    event("delta", serde_json::json!({ "text": text }))
}

/// SSE 响应头：关闭代理缓冲，不写 HTTP/2 禁用的 Connection 头。
pub fn headers() -> axum::http::HeaderMap {
    let mut h = axum::http::HeaderMap::new();
    h.insert("Cache-Control", "no-cache".parse().unwrap());
    h.insert("X-Accel-Buffering", "no".parse().unwrap());
    h
}

/// 已用秒数，保留一位小数。
pub fn elapsed_since(t0: Instant) -> f64 {
    (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0
}

/// 把事件流包装成标准 SSE 响应（带 15 秒心跳）。
pub fn response(stream: impl futures_util::Stream<Item = Event> + Send + 'static) -> Response {
    (
        headers(),
        Sse::new(stream.map(|ev| -> Result<_, std::convert::Infallible> { Ok(ev) }))
            .keep_alive(KeepAlive::new().interval(std::time::Duration::from_secs(15))),
    )
        .into_response()
}
