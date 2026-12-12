//! 选集与多链接：列出分集，并按顺序提取文字。

use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::State;
use axum::response::sse::{KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::api::videos::canonical_url;
use crate::domain::opts::clean_cookie;
use crate::error::{AppError, AppResult};
use crate::integrations::bilibili;
use crate::services::{extractor, Progress};
use crate::sse;
use crate::state::AppState;
use crate::urlnorm;

const MAX_BATCH: usize = 200;

struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn elapsed(t0: std::time::Instant) -> f64 {
    format!("{:.1}", t0.elapsed().as_secs_f64())
        .parse()
        .unwrap_or_default()
}

fn sse_response(
    stream: impl futures_util::Stream<Item = axum::response::sse::Event> + Send + 'static,
) -> Response {
    (
        crate::sse::headers(),
        Sse::new(stream.map(|ev| -> Result<_, std::convert::Infallible> { Ok(ev) }))
            .keep_alive(KeepAlive::new().interval(std::time::Duration::from_secs(15))),
    )
        .into_response()
}

fn stable_url(url: &str) -> String {
    match urlnorm::platform_of(url) {
        "bilibili" | "douyin" => urlnorm::cache_key(url),
        _ => url.to_string(),
    }
}

fn take_urls(body: &Value) -> AppResult<Vec<String>> {
    let raw = body.get("urls").and_then(Value::as_array).ok_or_else(|| {
        AppError::InvalidInput("请选择要处理的视频".into())
    })?;
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    for item in raw {
        let normalized = urlnorm::normalize_url(item.as_str().unwrap_or(""));
        if normalized.is_empty() {
            continue;
        }
        let platform = urlnorm::platform_of(&normalized);
        if platform != "bilibili" && platform != "douyin" {
            return Err(AppError::InvalidInput(
                "批量处理目前只支持哔哩哔哩和抖音链接".into(),
            ));
        }
        let key = stable_url(&normalized);
        if seen.insert(key.clone()) {
            urls.push(key);
        }
    }
    if urls.is_empty() {
        return Err(AppError::InvalidInput("没有识别到视频链接".into()));
    }
    if urls.len() > MAX_BATCH {
        return Err(AppError::InvalidInput(format!(
            "一次最多处理 {MAX_BATCH} 个视频"
        )));
    }
    Ok(urls)
}

fn label_of(url: &str) -> String {
    if let Some(bvid) = urlnorm::bvid_of(url) {
        let page = urlnorm::page_of(url);
        if page > 1 {
            return format!("{bvid} 第{page}集");
        }
        return bvid;
    }
    url.chars().take(42).collect()
}

fn overall_pct(index: usize, total: usize, item_pct: i64) -> i64 {
    if total == 0 {
        return 0;
    }
    let item = item_pct.clamp(0, 100) as f64 / 100.0;
    (((index as f64 + item) / total as f64) * 100.0).round() as i64
}

fn text_of(content: &Value, key: &str) -> String {
    content
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn has_subs(content: &Value) -> bool {
    content
        .get("subtitles")
        .and_then(Value::as_array)
        .is_some_and(|rows| !rows.is_empty())
}

fn subtitle_stats(content: &Value) -> (usize, usize) {
    let Some(rows) = content.get("subtitles").and_then(Value::as_array) else {
        return (0, 0);
    };
    let chars = rows
        .iter()
        .map(|row| {
            row.get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .count()
        })
        .sum();
    (rows.len(), chars)
}

/// POST /api/v1/videos/resolve —— 从粘贴内容里取出全部链接；单条 B 站视频顺便带上选集。
pub async fn resolve(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> AppResult<Json<Value>> {
    let text = body
        .get("text")
        .and_then(Value::as_str)
        .or_else(|| body.get("url").and_then(Value::as_str))
        .unwrap_or("");
    let urls = urlnorm::normalize_urls(text);
    if urls.is_empty() {
        return Err(AppError::InvalidInput(
            "没有识别到视频链接，请粘贴完整链接或 BV 号".into(),
        ));
    }
    if urls.len() > MAX_BATCH {
        return Err(AppError::InvalidInput(format!(
            "一次最多处理 {MAX_BATCH} 个视频"
        )));
    }
    let mut series = Value::Null;
    if urls.len() == 1 && urlnorm::platform_of(&urls[0]) == "bilibili" {
        if let Ok(payload) = bilibili::list_episodes(&state.http, &urls[0]).await {
            series = payload;
        }
    }
    Ok(Json(json!({ "urls": urls, "series": series })))
}

/// POST /api/v1/videos/episodes —— 某个 B 站视频的选集。
pub async fn episodes(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> AppResult<Json<Value>> {
    let url = urlnorm::normalize_url(body.get("url").and_then(Value::as_str).unwrap_or(""));
    if url.is_empty() {
        return Err(AppError::InvalidInput("没有识别到视频链接".into()));
    }
    if urlnorm::platform_of(&url) != "bilibili" {
        return Err(AppError::InvalidInput("只有哔哩哔哩视频有选集".into()));
    }
    Ok(Json(bilibili::list_episodes(&state.http, &url).await?))
}

async fn transcribe_one(
    state: Arc<AppState>,
    url: String,
    refresh: bool,
    cookie: String,
    progress: mpsc::UnboundedSender<Progress>,
) -> AppResult<Value> {
    let url = canonical_url(&state, &url).await;
    let url = stable_url(&url);
    let lock = state.lock_for(&url).clone();
    let _guard = lock.lock().await;
    if !refresh {
        if let Ok(Some(cached)) = crate::repositories::content::get(&state.db, &url).await {
            if has_subs(&cached.content) {
                return Ok(cached.content);
            }
        }
    }
    let mut content = extractor::extract(&state.http, &url, &cookie).await?;
    let _ = crate::repositories::content::save_content(&state.db, &content).await;
    if !has_subs(&content) {
        content =
            extractor::transcribe_if_needed(&state.http, content, Some(&progress), &cookie).await;
    }
    if !has_subs(&content) {
        let message = content
            .get("asrError")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .unwrap_or("没有拿到文字稿")
            .to_string();
        return Err(AppError::NotFound(message));
    }
    let _ = crate::repositories::content::save_content(&state.db, &content).await;
    Ok(content)
}

/// POST /api/v1/videos/transcripts —— 按顺序提取多条视频的文字稿。
pub async fn transcripts(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    let urls = take_urls(&body)?;
    let refresh = body
        .get("refresh")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let cookie = clean_cookie(body.get("cookie"));
    let stream = async_stream::stream! {
        let t0 = std::time::Instant::now();
        let total = urls.len();
        let mut ok = 0usize;
        let mut failed = 0usize;
        for (index, url) in urls.iter().enumerate() {
            let label = label_of(url);
            yield sse::event("progress", json!({
                "index": index,
                "total": total,
                "pct": overall_pct(index, total, 0),
                "itemPct": 0,
                "detail": "正在解析…",
                "message": format!("正在提取 {}/{} · {label}", index + 1, total),
            }));
            let (tx, mut rx) = mpsc::unbounded_channel::<Progress>();
            let task_state = state.clone();
            let task_url = url.clone();
            let task_cookie = cookie.clone();
            let mut task = AbortOnDrop(tokio::spawn(async move {
                transcribe_one(task_state, task_url, refresh, task_cookie, tx).await
            }));
            let mut open = true;
            let result = loop {
                tokio::select! {
                    biased;
                    msg = rx.recv(), if open => {
                        match msg {
                            Some((pct, detail, _)) => {
                                yield sse::event("progress", json!({
                                    "index": index,
                                    "total": total,
                                    "pct": overall_pct(index, total, pct),
                                    "itemPct": pct,
                                    "detail": detail,
                                    "message": format!("正在提取 {}/{} · {label}", index + 1, total),
                                }));
                            }
                            None => open = false,
                        }
                    }
                    joined = &mut task.0 => {
                        break match joined {
                            Ok(value) => value,
                            Err(_) => Err(AppError::Internal("提取已中断".into())),
                        };
                    }
                }
            };
            match result {
                Ok(content) => {
                    ok += 1;
                    let (count, chars) = subtitle_stats(&content);
                    yield sse::event("item", json!({
                        "index": index,
                        "total": total,
                        "status": "done",
                        "url": text_of(&content, "url"),
                        "title": text_of(&content, "title"),
                        "author": text_of(&content, "author"),
                        "cover": text_of(&content, "cover"),
                        "duration": content.get("duration").and_then(Value::as_i64).unwrap_or(0),
                        "count": count,
                        "chars": chars,
                    }));
                }
                Err(err) => {
                    failed += 1;
                    yield sse::event("item", json!({
                        "index": index,
                        "total": total,
                        "status": "error",
                        "url": url,
                        "message": err.user_message(),
                    }));
                }
            }
        }
        yield sse::event("done", json!({
            "ok": ok,
            "failed": failed,
            "elapsed": elapsed(t0),
        }));
    };
    Ok(sse_response(stream))
}
