//! 全部 AI 能力接口：SSE 事件名与 payload 和 Python 版逐字段对齐。

use std::sync::Arc;

use axum::extract::State;
use axum::response::sse::{KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::api::videos::canonical_url;
use crate::domain::chapter::platform_chapters;
use crate::domain::opts::{
    clean_ai, clean_cookie, clean_focus, clean_language, clean_messages, clean_summary_options,
    default_summary_options, summary_feature_key,
};
use crate::domain::video::public_content;
use crate::error::{AppError, AppResult};
use crate::integrations::bibigpt;
use crate::repositories::content as repo;
use crate::services::{extractor, features, summarizer};
use crate::sse;
use crate::state::AppState;
use crate::urlnorm;

fn parse_body(body: &Value) -> (String, bool, Option<Value>, String) {
    let url = urlnorm::normalize_url(body.get("url").and_then(Value::as_str).unwrap_or(""));
    let refresh = body
        .get("refresh")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let ai = clean_ai(body.get("ai"));
    let cookie = clean_cookie(body.get("cookie"));
    (url, refresh, ai, cookie)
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

fn subtitles_of(content: &Value) -> Vec<Value> {
    content
        .get("subtitles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// POST /api/v1/videos/analyze —— 总结 + 章节。
pub async fn analyze(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    let (url, refresh, ai, cookie) = parse_body(&body);
    if url.is_empty() {
        return Err(AppError::InvalidInput(
            "没有识别到视频链接，请粘贴完整链接或 BV 号".into(),
        ));
    }
    let opts = clean_summary_options(body.get("options"));
    let variant = summary_feature_key(&opts);
    let stream = async_stream::stream! {
        let t0 = std::time::Instant::now();
        let url = canonical_url(&state, &url).await;
        let lock = state.lock_for(&url).clone();
        let _guard = lock.lock().await;

        let cached = repo::get(&state.db, &url).await.ok().flatten();
        let content: Option<Value> = cached
            .as_ref()
            .filter(|c| !subtitles_of(&c.content).is_empty())
            .map(|c| c.content.clone());
        let feature = if refresh {
            None
        } else {
            repo::get_feature(&state.db, &url, "summary", &variant).await.ok().flatten()
        };
        if let (Some(feature), Some(content)) = (feature, content.as_ref()) {
            yield sse::event("meta", json!({ "content": public_content(content), "subtitles": subtitles_of(content) }));
            yield sse::event("summary", json!({ "text": feature.get("summary").cloned().unwrap_or(Value::String(String::new())) }));
            yield sse::event("chapters", json!({ "chapters": feature.get("chapters").cloned().unwrap_or(json!([])), "generated": false }));
            yield sse::event("done", json!({ "cached": true, "elapsed": elapsed(t0) }));
            return;
        }

        // 参考站公开缓存总结只适用于默认设置（无需 Key，秒出）
        let mut public_summary = String::new();
        let default_variant = summary_feature_key(&default_summary_options());
        if variant == default_variant && state.settings.reuse_remote_cache && !refresh {
            yield sse::stage("resolve", "正在解析视频信息…");
            if let Ok(pub_data) = bibigpt::cached_summary(&state.http, &url, "zh-CN").await {
                public_summary = summarizer::normalize_summary_headings(
                    pub_data.get("summary").and_then(Value::as_str).unwrap_or(""),
                );
            }
        }

        let mut content = match content {
            Some(c) => c,
            None => {
                yield sse::stage("resolve", "正在解析视频信息…");
                match extractor::extract(&state.http, &url, &cookie).await {
                    Ok(c) => c,
                    Err(exc) => {
                        yield sse::error(format!("解析失败：{}", exc.user_message()));
                        return;
                    }
                }
            }
        };
        if subtitles_of(&content).is_empty() {
            yield sse::stage("asr", "未找到字幕，尝试语音转写…");
            content = extractor::transcribe_if_needed(&state.http, content, None, &cookie).await;
        }
        let _ = repo::save_content(&state.db, &content).await;
        yield sse::event("meta", json!({ "content": public_content(&content), "subtitles": subtitles_of(&content) }));

        if !public_summary.is_empty() {
            let chapters = platform_chapters(&content);
            let _ = repo::save_feature(
                &state.db, &url, "summary", &variant,
                &json!({ "summary": public_summary, "chapters": chapters, "options": opts }),
            ).await;
            yield sse::event("summary", json!({ "text": public_summary }));
            yield sse::event("chapters", json!({ "chapters": chapters, "generated": false }));
            yield sse::event("done", json!({ "cached": true, "source": "remote-cache", "elapsed": elapsed(t0) }));
            return;
        }

        if subtitles_of(&content).is_empty() {
            yield sse::error(
                "该视频没有可用字幕。可配置 OPENAI_API_KEY 后自动语音转写，或先在参考站生成过该视频的总结。",
            );
            return;
        }

        let platform = platform_chapters(&content);
        let mut chapters = if platform.len() >= 3 { platform } else { Vec::new() };
        let need_llm_chapters = chapters.is_empty();

        yield sse::stage("summarize", "正在生成 AI 总结…");
        let mut parts = String::new();
        match summarizer::stream_summary(&state, &content, ai.clone(), &opts).await {
            Ok(s) => {
                let mut s = std::pin::pin!(s);
                while let Some(piece) = s.next().await {
                    match piece {
                        Ok(text) => {
                            parts.push_str(&text);
                            yield sse::delta(&text);
                        }
                        Err(exc) => {
                            let hint = if ai.is_some() {
                                ""
                            } else if state.settings.free_fallback {
                                "（免费通道有频率限制，建议在设置里配置自己的模型）"
                            } else {
                                ""
                            };
                            yield sse::error(format!("生成失败：{}{hint}", exc.user_message()));
                            return;
                        }
                    }
                }
            }
            Err(exc) => {
                yield sse::error(format!("生成失败：{}", exc.user_message()));
                return;
            }
        }
        let summary = summarizer::normalize_summary_headings(parts.trim());
        if !summary.is_empty() {
            // 用归一化后的完整文本覆盖前端流式渲染的内容
            yield sse::event("summary", json!({ "text": summary }));
        }

        if need_llm_chapters {
            yield sse::stage("chapters", "正在划分章节…");
            chapters = features::plan_chapters(&state, &content, ai.clone(), opts.get("language").and_then(Value::as_str).unwrap_or("auto")).await;
        }
        if !summary.is_empty() {
            let _ = repo::save_feature(
                &state.db, &url, "summary", &variant,
                &json!({ "summary": summary, "chapters": chapters, "options": opts }),
            ).await;
        }
        yield sse::event("chapters", json!({ "chapters": chapters, "generated": !chapters.is_empty() }));
        yield sse::event("done", json!({ "cached": false, "elapsed": elapsed(t0) }));
    };
    Ok(sse_response(stream))
}

/// POST /api/v1/videos/chapters —— 章节总结（时间线/主题）。
pub async fn chapters(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    let (url, refresh, ai, cookie) = parse_body(&body);
    if url.is_empty() {
        return Err(AppError::InvalidInput("没有识别到视频链接".into()));
    }
    let mode = if body.get("mode").and_then(Value::as_str) == Some("thematic") {
        "thematic"
    } else {
        "timeline"
    };
    let language = clean_language(body.get("language"));
    let focus = clean_focus(body.get("focusTopics"));
    let key = crate::domain::opts::chapter_key(mode, &language, &focus);
    let stream = async_stream::stream! {
        let t0 = std::time::Instant::now();
        let url = canonical_url(&state, &url).await;
        let lock = state.lock_for(&format!("{url}|chapters")).clone();
        let _guard = lock.lock().await;

        if !refresh {
            if let Some(cached) = repo::get_feature(&state.db, &url, "chapters", &key).await.ok().flatten() {
                yield sse::event("result", cached);
                yield sse::event("done", json!({ "cached": true, "elapsed": elapsed(t0) }));
                return;
            }
        }
        yield sse::stage("prepare", "正在准备字幕…");
        let content = match crate::services::ensure_content(&state, &url, &cookie).await {
            Ok(c) => c,
            Err(exc) => {
                yield sse::error(format!("章节总结失败：{}", exc.user_message()));
                return;
            }
        };
        yield sse::event("meta", json!({ "content": public_content(&content) }));
        if subtitles_of(&content).is_empty() {
            yield sse::error("该视频没有可用字幕，无法生成章节总结");
            return;
        }
        let mut chapter_list = if mode == "timeline" { platform_chapters(&content) } else { Vec::new() };
        if mode == "timeline" && chapter_list.len() < 3 {
            yield sse::stage("plan", "正在规划章节…");
            chapter_list = features::plan_chapters(&state, &content, ai.clone(), &language).await;
        }
        yield sse::stage("summary", "正在生成章节摘要…");
        let result = features::summarize_chapters(
            &state, &content, chapter_list, mode, &focus, &language, ai.clone(),
        ).await;
        if result.get("chapters").and_then(Value::as_array).map(|a| a.is_empty()).unwrap_or(true) {
            yield sse::error("未能生成章节总结，请稍后重试");
            return;
        }
        let _ = repo::save_feature(&state.db, &url, "chapters", &key, &result).await;
        yield sse::event("result", result);
        yield sse::event("done", json!({ "cached": false, "elapsed": elapsed(t0) }));
    };
    Ok(sse_response(stream))
}

/// POST /api/v1/videos/polish —— 口播稿润色。
pub async fn polish(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    let (url, refresh, ai, cookie) = parse_body(&body);
    if url.is_empty() {
        return Err(AppError::InvalidInput("没有识别到视频链接".into()));
    }
    let stream = async_stream::stream! {
        let t0 = std::time::Instant::now();
        let url = canonical_url(&state, &url).await;
        let lock = state.lock_for(&format!("{url}|polish")).clone();
        let _guard = lock.lock().await;
        if !refresh {
            if let Some(cached) = repo::get_feature(&state.db, &url, "polish", "default").await.ok().flatten() {
                yield sse::event("result", cached);
                yield sse::event("done", json!({ "cached": true, "elapsed": elapsed(t0) }));
                return;
            }
        }
        yield sse::stage("prepare", "正在准备字幕…");
        let content = match crate::services::ensure_content(&state, &url, &cookie).await {
            Ok(c) => c,
            Err(exc) => {
                yield sse::error(format!("润色失败：{}", exc.user_message()));
                return;
            }
        };
        yield sse::event("meta", json!({ "content": public_content(&content) }));
        if subtitles_of(&content).is_empty() {
            yield sse::error("该视频没有可用字幕，无法润色");
            return;
        }
        yield sse::stage("polish", "正在润色文字稿…");
        let paragraphs = features::polish_paragraphs(&state, &content, ai.clone(), |_, _| {}).await;
        if paragraphs.is_empty() {
            yield sse::error("没有生成润色结果");
            return;
        }
        let result = json!({ "paragraphs": paragraphs });
        let _ = repo::save_feature(&state.db, &url, "polish", "default", &result).await;
        yield sse::event("result", result);
        yield sse::event("done", json!({ "cached": false, "elapsed": elapsed(t0) }));
    };
    Ok(sse_response(stream))
}

/// POST /api/v1/videos/proofread —— AI 校对字幕。
pub async fn proofread(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    let (url, refresh, ai, cookie) = parse_body(&body);
    if url.is_empty() {
        return Err(AppError::InvalidInput("没有识别到视频链接".into()));
    }
    let stream = async_stream::stream! {
        let t0 = std::time::Instant::now();
        let url = canonical_url(&state, &url).await;
        let lock = state.lock_for(&format!("{url}|proofread")).clone();
        let _guard = lock.lock().await;
        if !refresh {
            if let Some(cached) = repo::get_feature(&state.db, &url, "proofread", "default").await.ok().flatten() {
                yield sse::event("result", cached);
                yield sse::event("done", json!({ "cached": true, "elapsed": elapsed(t0) }));
                return;
            }
        }
        yield sse::stage("prepare", "正在准备字幕…");
        let content = match crate::services::ensure_content(&state, &url, &cookie).await {
            Ok(c) => c,
            Err(exc) => {
                yield sse::error(format!("字幕校对失败：{}", exc.user_message()));
                return;
            }
        };
        yield sse::event("meta", json!({ "content": public_content(&content) }));
        if subtitles_of(&content).is_empty() {
            yield sse::error("该视频没有可用字幕，无法校对");
            return;
        }
        yield sse::stage("proofread", "正在校对字幕…");
        let lines = features::proofread_subtitles(&state, &content, ai.clone(), |_, _| {}).await;
        if lines.is_empty() {
            yield sse::error("没有生成校对结果");
            return;
        }
        let result = json!({ "lines": lines });
        let _ = repo::save_feature(&state.db, &url, "proofread", "default", &result).await;
        yield sse::event("result", result);
        yield sse::event("done", json!({ "cached": false, "elapsed": elapsed(t0) }));
    };
    Ok(sse_response(stream))
}

/// POST /api/v1/videos/highlights —— 高光片段。
pub async fn highlights(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    let (url, refresh, ai, cookie) = parse_body(&body);
    if url.is_empty() {
        return Err(AppError::InvalidInput("没有识别到视频链接".into()));
    }
    let language = clean_language(body.get("language"));
    let key = language.clone();
    let stream = async_stream::stream! {
        let t0 = std::time::Instant::now();
        let url = canonical_url(&state, &url).await;
        let lock = state.lock_for(&format!("{url}|highlights")).clone();
        let _guard = lock.lock().await;
        if !refresh {
            if let Some(cached) = repo::get_feature(&state.db, &url, "highlights", &key).await.ok().flatten() {
                yield sse::event("result", cached);
                yield sse::event("done", json!({ "cached": true, "elapsed": elapsed(t0) }));
                return;
            }
        }
        yield sse::stage("prepare", "正在准备字幕…");
        let content = match crate::services::ensure_content(&state, &url, &cookie).await {
            Ok(c) => c,
            Err(exc) => {
                yield sse::error(format!("高光笔记生成失败：{}", exc.user_message()));
                return;
            }
        };
        yield sse::event("meta", json!({ "content": public_content(&content) }));
        if subtitles_of(&content).is_empty() {
            yield sse::error("该视频没有可用字幕，无法生成高光笔记");
            return;
        }
        yield sse::stage("highlights", "正在挑选高光片段…");
        let result = match features::generate_highlights(&state, &content, ai.clone(), &language).await {
            Ok(r) => r,
            Err(exc) => {
                yield sse::error(format!("高光笔记生成失败：{}", exc.user_message()));
                return;
            }
        };
        let _ = repo::save_feature(&state.db, &url, "highlights", &key, &result).await;
        yield sse::event("result", result);
        yield sse::event("done", json!({ "cached": false, "elapsed": elapsed(t0) }));
    };
    Ok(sse_response(stream))
}

/// POST /api/v1/videos/translate —— 双语字幕（支持断点续翻）。
pub async fn translate(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    let (url, refresh, ai, cookie) = parse_body(&body);
    if url.is_empty() {
        return Err(AppError::InvalidInput("没有识别到视频链接".into()));
    }
    let lang = body
        .get("lang")
        .and_then(Value::as_str)
        .filter(|l| features::is_translate_lang(l))
        .unwrap_or("en")
        .to_string();
    let stream = async_stream::stream! {
        let t0 = std::time::Instant::now();
        let url = canonical_url(&state, &url).await;
        let lock = state.lock_for(&format!("{url}|translate")).clone();
        let _guard = lock.lock().await;

        let mut existing: Vec<Value> = Vec::new();
        let mut start = 0usize;
        if !refresh {
            if let Some(cached) = repo::get_feature(&state.db, &url, "translation", &lang).await.ok().flatten() {
                let cached_lines = cached.get("lines").and_then(Value::as_array).cloned().unwrap_or_default();
                yield sse::event("translated", json!({ "lang": lang, "lines": cached_lines, "partial": true }));
                let missing = cached_lines
                    .iter()
                    .position(|line| line.get("translation").and_then(Value::as_str).unwrap_or("").trim().is_empty())
                    .unwrap_or(cached_lines.len());
                existing = cached_lines;
                start = missing;
            }
        }

        yield sse::stage("prepare", "正在准备字幕…");
        let content = match crate::services::ensure_content(&state, &url, &cookie).await {
            Ok(c) => c,
            Err(exc) => {
                yield sse::error(format!("翻译失败：{}", exc.user_message()));
                return;
            }
        };
        yield sse::event("meta", json!({ "content": public_content(&content) }));
        let subtitles = subtitles_of(&content);
        if subtitles.is_empty() {
            yield sse::error("该视频没有可用字幕，无法翻译");
            return;
        }
        if start >= subtitles.len() {
            yield sse::event("done", json!({ "cached": true, "elapsed": elapsed(t0) }));
            return;
        }
        if start > 0 {
            yield sse::stage("resume", &format!("从第 {} 条继续翻译…", start + 1));
        }

        let (btx, mut brx) = mpsc::unbounded_channel::<(usize, usize, Vec<Value>)>();
        let (ptx, mut prx) = mpsc::unbounded_channel::<(usize, usize)>();
        let st = state.clone();
        let _url_c = url.clone();
        let lang_c = lang.clone();
        let content_c = content.clone();
        let ai_c = ai.clone();
        let existing_c = existing.clone();
        let mut handle = tokio::spawn(async move {
            let st2 = st.clone();
            features::translate_subtitles(
                &st2,
                &content_c,
                &lang_c,
                ai_c,
                move |d, t| {
                    let _ = ptx.send((d, t));
                },
                move |d, t, lines| {
                    let _ = btx.send((d, t, lines));
                },
                existing_c,
                start,
            )
            .await
        });
        let mut lines: Vec<Value> = Vec::new();
        loop {
            tokio::select! {
                Some((d, t)) = prx.recv() => {
                    let pct = if t > 0 { (d as f64 / t as f64 * 100.0) as i64 } else { 100 };
                    yield sse::event("progress", json!({ "done": d, "total": t, "pct": pct }));
                }
                Some((_d, _t, batch_lines)) = brx.recv() => {
                    let _ = repo::save_feature(
                        &state.db, &url, "translation", &lang,
                        &json!({ "lang": lang, "lines": batch_lines.clone() }),
                    ).await;
                    yield sse::event("translated", json!({ "lang": lang, "lines": batch_lines, "partial": true }));
                }
                r = &mut handle => {
                    if let Ok(v) = r { lines = v }
                    break;
                }
            }
        }
        while let Ok((d, t)) = prx.try_recv() {
            let pct = if t > 0 { (d as f64 / t as f64 * 100.0) as i64 } else { 100 };
            yield sse::event("progress", json!({ "done": d, "total": t, "pct": pct }));
        }
        while let Ok((_d, _t, batch_lines)) = brx.try_recv() {
            yield sse::event("translated", json!({ "lang": lang, "lines": batch_lines, "partial": true }));
        }
        let result = json!({ "lang": lang, "lines": lines });
        let _ = repo::save_feature(&state.db, &url, "translation", &lang, &result).await;
        yield sse::event("translated", result);
        yield sse::event("done", json!({ "cached": false, "elapsed": elapsed(t0) }));
    };
    Ok(sse_response(stream))
}

/// POST /api/v1/videos/article —— 字幕改写文章。
pub async fn article(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    let (url, refresh, ai, cookie) = parse_body(&body);
    if url.is_empty() {
        return Err(AppError::InvalidInput("没有识别到视频链接".into()));
    }
    let stream = async_stream::stream! {
        let t0 = std::time::Instant::now();
        let url = canonical_url(&state, &url).await;
        let lock = state.lock_for(&format!("{url}|article")).clone();
        let _guard = lock.lock().await;
        if !refresh {
            if let Some(cached) = repo::get_feature(&state.db, &url, "article", "default").await.ok().flatten() {
                yield sse::event("article", cached);
                yield sse::event("done", json!({ "cached": true, "elapsed": elapsed(t0) }));
                return;
            }
        }
        yield sse::stage("prepare", "正在准备字幕…");
        let content = match crate::services::ensure_content(&state, &url, &cookie).await {
            Ok(c) => c,
            Err(exc) => {
                yield sse::error(format!("文章生成失败：{}", exc.user_message()));
                return;
            }
        };
        yield sse::event("meta", json!({ "content": public_content(&content) }));
        if subtitles_of(&content).is_empty() {
            yield sse::error("该视频没有可用字幕，无法改写文章");
            return;
        }
        let summary_feature = repo::get_feature(
            &state.db, &url, "summary", &summary_feature_key(&default_summary_options())
        ).await.ok().flatten();
        let summary = summary_feature
            .as_ref()
            .and_then(|f| f.get("summary"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        yield sse::stage("write", "正在撰写文章…");
        let mut parts = String::new();
        let s = match features::stream_article(&state, &content, ai.clone(), &summary).await {
            Ok(s) => s,
            Err(exc) => {
                yield sse::error(format!("文章生成失败：{}", exc.user_message()));
                return;
            }
        };
        let mut s = std::pin::pin!(s);
        while let Some(piece) = s.next().await {
            match piece {
                Ok(text) => {
                    parts.push_str(&text);
                    yield sse::delta(&text);
                }
                Err(exc) => {
                    yield sse::error(format!("文章生成失败：{}", exc.user_message()));
                    return;
                }
            }
        }
        let article = parts.trim().to_string();
        if article.is_empty() {
            yield sse::error("模型没有返回文章内容");
            return;
        }
        let _ = repo::save_feature(&state.db, &url, "article", "default", &Value::String(article)).await;
        yield sse::event("done", json!({ "cached": false, "elapsed": elapsed(t0) }));
    };
    Ok(sse_response(stream))
}

/// POST /api/v1/videos/chat —— 与视频对话。
pub async fn chat(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    let (url, _refresh, ai, cookie) = parse_body(&body);
    if url.is_empty() {
        return Err(AppError::InvalidInput("没有识别到视频链接".into()));
    }
    let messages = clean_messages(body.get("messages"));
    if messages.is_empty() {
        return Err(AppError::InvalidInput("请输入问题".into()));
    }
    let stream = async_stream::stream! {
        let url = canonical_url(&state, &url).await;
        let content = match crate::services::ensure_content(&state, &url, &cookie).await {
            Ok(c) => c,
            Err(exc) => {
                yield sse::error(format!("回答失败：{}", exc.user_message()));
                return;
            }
        };
        if subtitles_of(&content).is_empty() {
            yield sse::error("该视频没有可用字幕，无法进行问答");
            return;
        }
        yield sse::event("meta", json!({ "content": public_content(&content) }));
        let s = match features::stream_chat(&state, &content, &messages, ai.clone()).await {
            Ok(s) => s,
            Err(exc) => {
                yield sse::error(format!("回答失败：{}", exc.user_message()));
                return;
            }
        };
        let mut s = std::pin::pin!(s);
        while let Some(piece) = s.next().await {
            match piece {
                Ok(text) => yield sse::delta(&text),
                Err(exc) => {
                    yield sse::error(format!("回答失败：{}", exc.user_message()));
                    return;
                }
            }
        }
        yield sse::done(None);
    };
    Ok(sse_response(stream))
}
