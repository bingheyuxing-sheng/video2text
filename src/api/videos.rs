//! 视频解析/转写接口：SSE 事件流与 Python 版逐字段对齐。

use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::sse::{KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::domain::video::{public_content, transcript_payload};
use crate::error::AppResult;
use crate::services::{extractor, Progress};
use crate::sse;
use crate::state::AppState;
use crate::urlnorm;

fn sse_headers() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("Cache-Control", "no-cache".parse().unwrap());
    h.insert("X-Accel-Buffering", "no".parse().unwrap());
    h.insert("Connection", "keep-alive".parse().unwrap());
    h
}

/// 把 bibigpt 内容页链接还原成真实视频地址，统一缓存键。
pub async fn canonical_url(state: &AppState, url: &str) -> String {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"bibigpt\.cn/content/([0-9a-f-]{36})").unwrap());
    let Some(caps) = re.captures(url) else {
        return url.to_string();
    };
    match crate::integrations::bibigpt::content_info_by_id(&state.http, &caps[1]).await {
        Ok(info) => info
            .get("url")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| url.to_string()),
        Err(_) => url.to_string(),
    }
}

fn elapsed(t0: std::time::Instant) -> f64 {
    format!("{:.1}", t0.elapsed().as_secs_f64())
        .parse()
        .unwrap_or_default()
}

fn progress_event(p: &Progress) -> axum::response::sse::Event {
    sse::event(
        "progress",
        json!({ "pct": p.0, "message": p.1, "eta": p.2 }),
    )
}

/// POST /api/v1/videos/transcript —— 只取字幕/转写，不调用大模型。
pub async fn transcript(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    let raw = body.get("url").and_then(Value::as_str).unwrap_or("");
    let url = urlnorm::normalize_url(raw);
    if url.is_empty() {
        return Err(crate::error::AppError::InvalidInput(
            "没有识别到视频链接，请粘贴完整链接或 BV 号".into(),
        ));
    }
    let refresh = body
        .get("refresh")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let cookie = crate::domain::opts::clean_cookie(body.get("cookie"));

    let stream = async_stream::stream! {
        let t0 = std::time::Instant::now();
        let url = canonical_url(&state, &url).await;
        let lock = state.lock_for(&url).clone();
        let _guard = lock.lock().await;

        let cached = crate::repositories::content::get(&state.db, &url).await.ok().flatten();
        // refresh 时忽略缓存，重新解析并转写，避免旧的坏字幕一直命中
        let cached_content = if refresh {
            None
        } else {
            cached.as_ref().map(|c| c.content.clone())
        };
        if let Some(content) = cached_content.clone() {
            let subs = content.get("subtitles").and_then(Value::as_array).cloned().unwrap_or_default();
            if !subs.is_empty() && !refresh {
                yield sse::event("meta", json!({ "content": public_content(&content) }));
                yield sse::event("transcript", transcript_payload(&subs));
                yield sse::event("done", json!({ "cached": true, "elapsed": elapsed(t0) }));
                return;
            }
        }

        yield sse::stage("resolve", "正在解析视频…");
        let mut content = cached_content.unwrap_or(Value::Null);
        if content.is_null() {
            content = match extractor::extract(&state.http, &url, &cookie).await {
                Ok(c) => c,
                Err(exc) => {
                    yield sse::error(format!("解析失败：{}", exc.user_message()));
                    return;
                }
            };
        }

        let _ = crate::repositories::content::save_content(&state.db, &content).await;
        yield sse::event("meta", json!({ "content": public_content(&content) }));

        if content.get("subtitles").and_then(Value::as_array).map(|a| a.is_empty()).unwrap_or(true) {
            yield sse::stage("asr", "未找到字幕，正在提取语音…");
            let (tx, mut rx) = mpsc::unbounded_channel::<Progress>();
            let http = state.http.clone();
            let content_in = content.clone();
            let cookie_owned = cookie.clone();
            let mut handle = tokio::spawn(async move {
                extractor::transcribe_if_needed(&http, content_in, Some(&tx), &cookie_owned).await
            });
            loop {
                tokio::select! {
                    biased;
                    Some(p) = rx.recv() => yield progress_event(&p),
                    r = &mut handle => {
                        if let Ok(c) = r { content = c }
                        break;
                    }
                }
            }
            while let Ok(p) = rx.try_recv() {
                yield progress_event(&p);
            }
        }

        let subs = content.get("subtitles").and_then(Value::as_array).cloned().unwrap_or_default();
        if subs.is_empty() {
            let cli = crate::services::asr::whisper_cli_path();
            let model = crate::services::asr::find_ggml_model();
            let message = content
                .get("asrError")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| match (cli, model) {
                    (None, _) | (_, None) => {
                        "该视频没有可用字幕，本地语音识别当前也不可用（缺少 whisper-cli 或 models/ggml-*.bin）。\
                         安装 whisper.cpp 后即可自动转写，或配置 BILIBILI_COOKIE 获取官方字幕。"
                            .into()
                    }
                    _ => "没有拿到文字稿。配置 BILIBILI_COOKIE 后可以读取 B 站官方或 AI 字幕。".into(),
                });
            yield sse::error(message);
            return;
        }

        let _ = crate::repositories::content::save_content(&state.db, &content).await;
        yield sse::event("transcript", transcript_payload(&subs));
        yield sse::event("done", json!({ "cached": false, "elapsed": elapsed(t0) }));
    };

    Ok((
        sse_headers(),
        Sse::new(futures_util::StreamExt::map(
            stream,
            |ev| -> Result<_, std::convert::Infallible> { Ok(ev) },
        ))
        .keep_alive(KeepAlive::new().interval(std::time::Duration::from_secs(15))),
    )
        .into_response())
}
