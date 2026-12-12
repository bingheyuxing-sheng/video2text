//! SSE 事件构造：与 Python 版 `sse(event, data)` 对齐。
//! 事件名与 JSON 字段保持逐字一致，前端只需改路由前缀。

use axum::response::sse::Event;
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

/// SSE 响应头，与 Python StreamingResponse 一致。
pub fn headers() -> axum::http::HeaderMap {
    let mut h = axum::http::HeaderMap::new();
    h.insert("Cache-Control", "no-cache".parse().unwrap());
    h.insert("X-Accel-Buffering", "no".parse().unwrap());
    h.insert("Connection", "keep-alive".parse().unwrap());
    h
}
