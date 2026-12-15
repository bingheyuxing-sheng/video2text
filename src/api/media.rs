//! 下载与截图接口。

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Form, Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{KeepAlive, Sse};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Json;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;

use crate::api::videos::canonical_url;
use crate::domain::opts::clean_timestamps;
use crate::error::{AppError, AppResult};
use crate::services::{downloader, screenshots};
use crate::sse;
use crate::state::AppState;
use crate::urlnorm;

fn public_download(mut value: Value) -> Value {
    if let Some(obj) = value.as_object_mut() {
        obj.remove("path");
    }
    value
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

#[derive(Deserialize)]
pub struct DownloadForm {
    url: String,
    #[serde(default)]
    kind: String,
}

fn attachment_header(filename: &str) -> HeaderValue {
    let cleaned: String = filename
        .chars()
        .filter(|c| *c != '"' && *c != '\\' && !c.is_control())
        .take(180)
        .collect();
    let fallback = if cleaned.is_ascii() && !cleaned.is_empty() {
        cleaned.clone()
    } else if cleaned.to_ascii_lowercase().ends_with(".m4a") {
        "audio.m4a".to_string()
    } else {
        "video.mp4".to_string()
    };
    let encoded =
        percent_encoding::utf8_percent_encode(&cleaned, percent_encoding::NON_ALPHANUMERIC);
    let value = format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}");
    HeaderValue::from_str(&value).unwrap_or(HeaderValue::from_static("attachment"))
}

/// POST /api/v1/videos/file —— 表单提交，准备好后直接以附件返回，浏览器会马上保存。
pub async fn download_file(
    State(state): State<Arc<AppState>>,
    Form(form): Form<DownloadForm>,
) -> AppResult<Response> {
    let url = urlnorm::normalize_url(&form.url);
    if url.is_empty() {
        return Err(AppError::InvalidInput("没有识别到视频链接".into()));
    }
    let kind = if form.kind == "audio" {
        "audio"
    } else {
        "video"
    };
    let url = canonical_url(&state, &url).await;
    let lock = state.lock_for(&format!("{url}|download|{kind}")).clone();
    let _guard = lock.lock().await;
    let result = downloader::prepare(&state.http, &url, kind, false, None).await?;
    let public = result.get("url").and_then(Value::as_str).unwrap_or("");
    let filename = result
        .get("filename")
        .and_then(Value::as_str)
        .unwrap_or(if kind == "audio" {
            "audio.m4a"
        } else {
            "video.mp4"
        });
    let rel = public.trim_start_matches('/');
    if !rel.starts_with("static/downloads/") || rel.contains("..") {
        return Err(AppError::Internal("下载路径无效".into()));
    }
    let mut file = tokio::fs::File::open(rel).await?;
    let len = file.metadata().await?.len();
    let stream = async_stream::stream! {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match file.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => yield Ok::<Bytes, std::io::Error>(Bytes::copy_from_slice(&buf[..n])),
                Err(err) => {
                    yield Err(err);
                    break;
                }
            }
        }
    };
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(if kind == "audio" {
            "audio/mp4"
        } else {
            "video/mp4"
        }),
    );
    headers.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&len.to_string()).unwrap_or(HeaderValue::from_static("0")),
    );
    headers.insert(header::CONTENT_DISPOSITION, attachment_header(filename));
    Ok((headers, Body::from_stream(stream)).into_response())
}

/// POST /api/v1/videos/download —— 下载视频/音频 SSE。
pub async fn download(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    let url = urlnorm::normalize_url(body.get("url").and_then(Value::as_str).unwrap_or(""));
    if url.is_empty() {
        return Err(AppError::InvalidInput("没有识别到视频链接".into()));
    }
    let kind = if body.get("kind").and_then(Value::as_str) == Some("audio") {
        "audio"
    } else {
        "video"
    };
    let refresh = body
        .get("refresh")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let stream = async_stream::stream! {
        let t0 = std::time::Instant::now();
        let url = canonical_url(&state, &url).await;
        let lock = state.lock_for(&format!("{url}|download|{kind}")).clone();
        let _guard = lock.lock().await;
        yield sse::stage("prepare", "正在解析视频流…");

        let (tx, mut rx) = mpsc::unbounded_channel::<(String, i64, String)>();
        let http = state.http.clone();
        let url_c = url.clone();
        let kind_c = kind.to_string();
        let mut handle = tokio::spawn(async move {
            downloader::prepare(&http, &url_c, &kind_c, refresh, Some(&tx)).await
        });
        let mut last: Option<(String, i64)> = None;
        let mut result: AppResult<Value> = Err(AppError::Internal("任务未完成".into()));
        loop {
            tokio::select! {
                Some((stage, pct, message)) = rx.recv() => {
                    let key = (stage.clone(), pct);
                    if last.as_ref() != Some(&key) {
                        last = Some(key);
                        yield sse::event("progress", json!({ "stage": stage, "pct": pct, "message": message }));
                    }
                }
                r = &mut handle => {
                    match r {
                        Ok(Ok(v)) => result = Ok(v),
                        Ok(Err(e)) => result = Err(e),
                        Err(_) => {}
                    }
                    break;
                }
            }
        }
        // 冲刷剩余进度事件
        while let Ok((stage, pct, message)) = rx.try_recv() {
            let key = (stage.clone(), pct);
            if last.as_ref() != Some(&key) {
                last = Some(key);
                yield sse::event("progress", json!({ "stage": stage, "pct": pct, "message": message }));
            }
        }
        match result {
            Ok(v) => {
                yield sse::event("result", public_download(v));
                yield sse::event("done", json!({ "elapsed": elapsed(t0) }));
            }
            Err(exc) => {
                yield sse::error(format!("下载失败：{}", exc.user_message()));
            }
        }
    };
    Ok(sse_response(stream))
}

/// POST /api/v1/videos/screenshots —— 章节截图 SSE。
pub async fn capture(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    let url = urlnorm::normalize_url(body.get("url").and_then(Value::as_str).unwrap_or(""));
    if url.is_empty() {
        return Err(AppError::InvalidInput("没有识别到视频链接".into()));
    }
    let timestamps = clean_timestamps(body.get("timestamps"));
    if timestamps.is_empty() {
        return Err(AppError::InvalidInput("没有需要截图的时间点".into()));
    }
    let refresh = body
        .get("refresh")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let stream = async_stream::stream! {
        let t0 = std::time::Instant::now();
        let url = canonical_url(&state, &url).await;
        let lock = state.lock_for(&format!("{url}|shots")).clone();
        let _guard = lock.lock().await;
        let preparing = if urlnorm::platform_of(&url) == "douyin" {
            "正在准备抖音视频并截取画面…"
        } else {
            "正在抓取视频画面…"
        };
        yield sse::stage("shots", preparing);
        match screenshots::capture(&state.http, &url, &timestamps, refresh, |_, _| {}).await {
            Ok(results) => {
                let count = results.len();
                yield sse::event("result", json!({ "screenshots": results }));
                yield sse::event("done", json!({ "cached": false, "count": count, "elapsed": elapsed(t0) }));
            }
            Err(exc) => {
                yield sse::error(format!("截图失败：{}", exc.user_message()));
            }
        }
    };
    Ok(sse_response(stream))
}

fn valid_aweme(id: &str) -> bool {
    (15..=22).contains(&id.len()) && id.chars().all(|c| c.is_ascii_digit())
}

/// GET /api/v1/videos/play/:id —— 同源播放抖音视频。
/// 浏览器不能直接拉 douyinvod（防盗链 + 跨域），这里带 Referer 转发，并支持拖动进度。
pub async fn play(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !valid_aweme(&id) {
        return (StatusCode::NOT_FOUND, "没有这个视频").into_response();
    }
    let local = format!("static/downloads/{id}/video.mp4");
    if crate::integrations::douyin_cdp::file_has_audio(std::path::Path::new(&local)).await {
        return Redirect::temporary(&format!("/static/downloads/{id}/video.mp4")).into_response();
    }

    let page = format!("https://www.douyin.com/video/{id}");
    let range = headers.get(header::RANGE).cloned();
    let mut play_url = stored_play_url(&state, &page).await;
    if play_url.is_empty() {
        match refresh_play_url(&state, &page).await {
            Ok(url) => play_url = url,
            Err(err) => return (StatusCode::BAD_GATEWAY, err.user_message()).into_response(),
        }
    }

    match fetch_upstream(&state.http, &play_url, range.as_ref()).await {
        Ok(resp) if resp.status().is_success() || resp.status().as_u16() == 206 => proxy_body(resp),
        _ => match refresh_play_url(&state, &page).await {
            Ok(url) => match fetch_upstream(&state.http, &url, range.as_ref()).await {
                Ok(resp) if resp.status().is_success() || resp.status().as_u16() == 206 => {
                    proxy_body(resp)
                }
                Ok(resp) => (
                    StatusCode::BAD_GATEWAY,
                    format!("视频地址失效（{}）", resp.status()),
                )
                    .into_response(),
                Err(err) => (StatusCode::BAD_GATEWAY, err.user_message()).into_response(),
            },
            Err(err) => (StatusCode::BAD_GATEWAY, err.user_message()).into_response(),
        },
    }
}

async fn stored_play_url(state: &AppState, page: &str) -> String {
    crate::repositories::content::get(&state.db, page)
        .await
        .ok()
        .flatten()
        .and_then(|cached| {
            cached
                .content
                .get("playUrl")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default()
}

async fn refresh_play_url(state: &AppState, page: &str) -> AppResult<String> {
    let probed = crate::integrations::douyin_cdp::probe(page).await?;
    let play = probed
        .get("playUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if play.is_empty() {
        return Err(AppError::ExternalService("没有拿到可播放的视频地址".into()));
    }
    if let Ok(Some(mut cached)) = crate::repositories::content::get(&state.db, page).await {
        cached.content["playUrl"] = Value::String(play.clone());
        if let Some(audio) = probed.get("audioUrl").and_then(Value::as_str) {
            if !audio.is_empty() {
                cached.content["audioUrl"] = Value::String(audio.to_string());
            }
        }
        let _ = crate::repositories::content::save_content(&state.db, &cached.content).await;
    }
    Ok(play)
}

async fn fetch_upstream(
    http: &reqwest::Client,
    url: &str,
    range: Option<&axum::http::HeaderValue>,
) -> AppResult<reqwest::Response> {
    crate::netguard::ensure_public_http(url).await?;
    let mut req = http
        .get(url)
        .header("referer", "https://www.douyin.com/")
        .header("user-agent", crate::integrations::UA)
        .timeout(std::time::Duration::from_secs(600));
    if let Some(range) = range {
        req = req.header(header::RANGE, range);
    }
    Ok(req.send().await?)
}

fn proxy_body(resp: reqwest::Response) -> Response {
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::OK);
    let mut builder = Response::builder().status(status);
    for name in [
        header::CONTENT_TYPE,
        header::CONTENT_LENGTH,
        header::CONTENT_RANGE,
        header::ACCEPT_RANGES,
    ] {
        if let Some(value) = resp.headers().get(&name) {
            builder = builder.header(name, value);
        }
    }
    if resp.headers().get(header::ACCEPT_RANGES).is_none() {
        builder = builder.header(header::ACCEPT_RANGES, "bytes");
    }
    builder = builder.header(header::CACHE_CONTROL, "private, max-age=120");
    let stream = resp
        .bytes_stream()
        .map(|chunk| chunk.map_err(std::io::Error::other));
    builder
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}
