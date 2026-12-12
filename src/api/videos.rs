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
use crate::error::{AppError, AppResult};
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

fn safe_id(raw: &str) -> Option<String> {
    let id: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if id.is_empty() || id != raw {
        None
    } else {
        Some(id)
    }
}

async fn remove_saved_media(url: &str) {
    let mut targets = Vec::new();
    match urlnorm::platform_of(url) {
        "bilibili" => {
            let Some(bvid) = urlnorm::bvid_of(url).and_then(|id| safe_id(&id)) else {
                return;
            };
            let page = urlnorm::page_of(url);
            targets.push(format!("static/downloads/{bvid}/p{page:02}"));
            // 打包和多集共用的产物里包含这一集，一并删掉，下次下载会重新生成。
            targets.push(format!("static/downloads/{bvid}/pack.zip"));
            targets.push(format!("static/shots/{bvid}"));
            if page <= 1 {
                for name in ["video.mp4", "audio.m4a"] {
                    targets.push(format!("static/downloads/{bvid}/{name}"));
                }
            }
        }
        "douyin" => {
            let Some(id) = urlnorm::aweme_id_of(url).and_then(|id| safe_id(&id)) else {
                return;
            };
            targets.push(format!("static/downloads/{id}"));
            targets.push(format!("static/shots/{id}"));
        }
        // 其它平台没有本机缓存目录，不能凭 URL 里的 BV/作品号误删别人的文件。
        _ => return,
    }
    for path in targets {
        if path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
        {
            continue;
        }
        let meta = tokio::fs::metadata(&path).await;
        let Ok(meta) = meta else { continue };
        let result = if meta.is_dir() {
            tokio::fs::remove_dir_all(&path).await
        } else {
            tokio::fs::remove_file(&path).await
        };
        if let Err(err) = result {
            tracing::warn!(path = %path, %err, "删除本机下载文件失败");
        }
    }
}

/// 清掉一条视频的转写缓存和本机下载文件。
pub async fn purge_cached_video(state: &AppState, url: &str) {
    let normalized = urlnorm::normalize_url(url);
    if normalized.is_empty() {
        return;
    }
    let key = urlnorm::cache_key(&normalized);
    // 与进行中的转写/下载串行，避免刚删完又被在途任务写回来。
    // 只做有限等待：正在跑本地语音识别时不能让删除请求一直挂着。
    const WAIT: std::time::Duration = std::time::Duration::from_secs(2);
    let content_lock = state.lock_for(&normalized).clone();
    let video_lock = state.lock_for(&format!("{key}|download|video")).clone();
    let audio_lock = state.lock_for(&format!("{key}|download|audio")).clone();
    let _content_guard = tokio::time::timeout(WAIT, content_lock.lock()).await.ok();
    let _video_guard = tokio::time::timeout(WAIT, video_lock.lock()).await.ok();
    let _audio_guard = tokio::time::timeout(WAIT, audio_lock.lock()).await.ok();
    let mut cleared = std::collections::HashSet::new();
    for item in [normalized.as_str(), key.as_str()] {
        if item.is_empty() || !cleared.insert(item.to_string()) {
            continue;
        }
        let _ = crate::repositories::content::clear(&state.db, item).await;
    }
    // 下载目录按稳定地址命名，只按它删一次。
    remove_saved_media(&key).await;
}

/// POST /api/v1/videos/forget —— 从合集、转写缓存和本机下载文件里删除这些视频。
pub async fn forget(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> AppResult<Json<Value>> {
    let raw = body
        .get("urls")
        .and_then(Value::as_array)
        .ok_or_else(|| AppError::InvalidInput("请选择要删除的视频".into()))?;
    if raw.len() > 200 {
        return Err(AppError::InvalidInput("一次最多删除 200 个视频".into()));
    }
    let mut keys = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut targets = 0usize;
    for item in raw {
        let normalized = urlnorm::normalize_url(item.as_str().unwrap_or(""));
        if normalized.is_empty() {
            continue;
        }
        targets += 1;
        let key = urlnorm::cache_key(&normalized);
        for url in [normalized, key] {
            if !url.is_empty() && seen.insert(url.clone()) {
                keys.push(url);
            }
        }
    }
    if keys.is_empty() {
        return Err(AppError::InvalidInput("没有识别到要删除的视频".into()));
    }
    for url in &keys {
        purge_cached_video(&state, url).await;
    }
    let removed = crate::repositories::collection::remove_urls_everywhere(&state.db, &keys).await?;
    Ok(Json(
        json!({ "ok": true, "removed": removed, "purged": targets }),
    ))
}
