//! 业务服务层。

pub mod asr;
pub mod collections;
pub mod disk_governor;
pub mod downloader;
pub mod extractor;
pub mod features;
pub mod llm;
pub mod screenshots;
pub mod summarizer;

use std::sync::Arc;

use serde_json::Value;
use tokio::sync::OwnedSemaphorePermit;

use crate::error::{AppError, AppResult};
use crate::state::AppState;

/// 转写进度事件：(百分比, 消息, 预计剩余秒)。
pub type Progress = (i64, String, Option<f64>);

/// 排队等太久就明确告诉前端忙，不把连接无限挂着。
const MODEL_QUEUE_WAIT: std::time::Duration = std::time::Duration::from_secs(300);
const DOWNLOAD_QUEUE_WAIT: std::time::Duration = std::time::Duration::from_secs(120);
const ASR_QUEUE_WAIT: std::time::Duration = std::time::Duration::from_secs(300);

async fn acquire(
    semaphore: Arc<tokio::sync::Semaphore>,
    wait: std::time::Duration,
    busy_message: &str,
) -> AppResult<OwnedSemaphorePermit> {
    match tokio::time::timeout(wait, semaphore.acquire_owned()).await {
        Ok(Ok(permit)) => Ok(permit),
        Ok(Err(_)) => Err(AppError::Internal("任务队列已关闭".into())),
        Err(_) => Err(AppError::ExternalService(busy_message.into())),
    }
}

/// 取一个下载名额，排队超时快速失败。
pub async fn acquire_download_slot(state: &AppState) -> AppResult<OwnedSemaphorePermit> {
    acquire(
        state.slots.download.clone(),
        DOWNLOAD_QUEUE_WAIT,
        "下载队列繁忙，请稍后再试",
    )
    .await
}

/// 取一个本地语音识别名额，排队超时快速失败。
pub async fn acquire_asr_slot(state: &AppState) -> AppResult<OwnedSemaphorePermit> {
    acquire(
        state.slots.asr.clone(),
        ASR_QUEUE_WAIT,
        "语音识别队列繁忙，请稍后再试",
    )
    .await
}

/// 取一个模型调用名额。`local` 为真时走本地模型的单路闸门。
pub async fn acquire_model_slot(state: &AppState, local: bool) -> AppResult<OwnedSemaphorePermit> {
    let (semaphore, message) = if local {
        (
            state.slots.local_llm.clone(),
            "本地模型正在处理别的请求，请稍后再试",
        )
    } else {
        (state.slots.llm.clone(), "模型调用排队超时，请稍后再试")
    };
    acquire(semaphore, MODEL_QUEUE_WAIT, message).await
}

/// 取本地缓存内容；缺失时重新解析并转写。对应 `app.ensure_content`。
pub async fn ensure_content(state: &AppState, url: &str, cookie: &str) -> AppResult<Value> {
    // 解析/转写/总结都按同一个 url 排队，避免同一视频被多个入口同时转写。
    let lock = state.lock_for(url).clone();
    let _guard = lock.lock().await;
    let cached = crate::repositories::content::get(&state.db, url)
        .await
        .ok()
        .flatten();
    let mut content = match cached {
        Some(c) => c.content,
        None => extractor::extract(state, url, cookie).await?,
    };
    let has_subs = content
        .get("subtitles")
        .and_then(Value::as_array)
        .map(|a| !a.is_empty())
        .unwrap_or(false);
    if !has_subs {
        content = extractor::transcribe_if_needed(state, content, None, cookie).await;
    }
    let has_subs = content
        .get("subtitles")
        .and_then(Value::as_array)
        .map(|a| !a.is_empty())
        .unwrap_or(false);
    if has_subs {
        let _ = crate::repositories::content::save_content(&state.db, &content).await;
    }
    Ok(content)
}
