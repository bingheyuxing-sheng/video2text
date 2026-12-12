//! 业务服务层。

pub mod asr;
pub mod collections;
pub mod downloader;
pub mod extractor;
pub mod features;
pub mod llm;
pub mod screenshots;
pub mod summarizer;

use serde_json::Value;

use crate::state::AppState;

/// 转写进度事件：(百分比, 消息, 预计剩余秒)。
pub type Progress = (i64, String, Option<f64>);

/// 取本地缓存内容；缺失时重新解析并转写。对应 `app.ensure_content`。
pub async fn ensure_content(
    state: &AppState,
    url: &str,
    cookie: &str,
) -> crate::error::AppResult<Value> {
    let lock = state.lock_for(&format!("{url}|content")).clone();
    let _guard = lock.lock().await;
    let cached = crate::repositories::content::get(&state.db, url)
        .await
        .ok()
        .flatten();
    let mut content = match cached {
        Some(c) => c.content,
        None => extractor::extract(&state.http, url, cookie).await?,
    };
    if content
        .get("subtitles")
        .and_then(Value::as_array)
        .map(|a| a.is_empty())
        .unwrap_or(true)
    {
        content = extractor::transcribe_if_needed(&state.http, content, None, cookie).await;
    }
    if !content
        .get("subtitles")
        .and_then(Value::as_array)
        .map(|a| a.is_empty())
        .unwrap_or(true)
    {
        let _ = crate::repositories::content::save_content(&state.db, &content).await;
    }
    Ok(content)
}
