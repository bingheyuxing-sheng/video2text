//! 下载与截图接口。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{Form, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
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
    let result = downloader::prepare(&state, &url, kind, false, None, "").await?;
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
    let title_hint = crate::domain::opts::take_chars(
        body.get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim(),
        120,
    );
    let stream = async_stream::stream! {
        let t0 = std::time::Instant::now();
        let url = canonical_url(&state, &url).await;
        let lock = state.lock_for(&format!("{url}|download|{kind}")).clone();
        yield sse::stage("prepare", "正在解析视频流…");

        let (tx, mut rx) = mpsc::unbounded_channel::<(String, i64, String)>();
        let state_task = state.clone();
        let url_c = url.clone();
        let kind_c = kind.to_string();
        let title_c = title_hint.clone();
        // 锁跟着任务走：客户端断开时任务中止、锁同时释放，
        // 不会出现「锁放了但后台还在写同一个文件」的窗口。
        let mut task = crate::util::AbortOnDrop(tokio::spawn(async move {
            let _guard = lock.lock().await;
            downloader::prepare(&state_task, &url_c, &kind_c, refresh, Some(&tx), &title_c).await
        }));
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
                r = &mut task.0 => {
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
                yield sse::event("done", json!({ "elapsed": sse::elapsed_since(t0) }));
            }
            Err(exc) => {
                yield sse::error(format!("下载失败：{}", exc.user_message()));
            }
        }
    };
    Ok(sse::response(stream))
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
        match screenshots::capture(&state, &url, &timestamps, refresh, |_, _| {}).await {
            Ok(results) => {
                let count = results.len();
                yield sse::event("result", json!({ "screenshots": results }));
                yield sse::event("done", json!({ "cached": false, "count": count, "elapsed": sse::elapsed_since(t0) }));
            }
            Err(exc) => {
                yield sse::error(format!("截图失败：{}", exc.user_message()));
            }
        }
    };
    Ok(sse::response(stream))
}

#[derive(Deserialize)]
pub struct AttachmentQuery {
    url: String,
    #[serde(default)]
    filename: String,
}

/// 只允许把已经落在下载目录里的文件用指定文件名送出去。
fn local_download_file(public_url: &str) -> Option<String> {
    let rel = public_url.trim().trim_start_matches('/');
    if !rel.starts_with("static/downloads/") {
        return None;
    }
    if rel
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return None;
    }
    Some(rel.to_string())
}

fn file_type(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".m4a") {
        "audio/mp4"
    } else if lower.ends_with(".zip") {
        "application/zip"
    } else {
        "video/mp4"
    }
}

/// GET /api/v1/videos/attachment —— 用视频标题作为保存名把已下好的文件交给浏览器。
/// 静态地址末尾是 video.mp4，单靠链接上的 download 属性，中文标题经常被浏览器丢掉。
pub async fn attachment(Query(query): Query<AttachmentQuery>) -> AppResult<Response> {
    let rel = local_download_file(&query.url)
        .ok_or_else(|| AppError::InvalidInput("下载路径无效".into()))?;
    let mut file = match tokio::fs::File::open(&rel).await {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(AppError::NotFound("文件不存在或已被清理".into()));
        }
        Err(err) => return Err(err.into()),
    };
    let len = file.metadata().await?.len();
    let ext = if rel.ends_with(".m4a") {
        ".m4a"
    } else if rel.ends_with(".zip") {
        ".zip"
    } else {
        ".mp4"
    };
    let leaf = std::path::Path::new(&rel)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("video{ext}"));
    let filename = downloader::choose_filename(&query.filename, &leaf, ext);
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
        HeaderValue::from_static(file_type(&rel)),
    );
    headers.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&len.to_string()).unwrap_or(HeaderValue::from_static("0")),
    );
    headers.insert(header::CONTENT_DISPOSITION, attachment_header(&filename));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok((headers, Body::from_stream(stream)).into_response())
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
    let probed = crate::integrations::douyin_cdp::probe(&state.settings, page).await?;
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
    fetch_referred(http, url, range, "https://www.douyin.com/").await
}

async fn fetch_referred(
    http: &reqwest::Client,
    url: &str,
    range: Option<&HeaderValue>,
    referer: &str,
) -> AppResult<reqwest::Response> {
    crate::netguard::ensure_public_http(url).await?;
    let mut req = http
        .get(url)
        .header("referer", referer)
        .header("user-agent", crate::integrations::UA)
        .timeout(Duration::from_secs(600));
    if let Some(range) = range {
        req = req.header(header::RANGE, range);
    }
    Ok(req.send().await?)
}

const BILI_PLAY_TTL: Duration = Duration::from_secs(10 * 60);

struct CachedPlay {
    url: String,
    at: Instant,
}

fn bili_play_cache() -> &'static Mutex<HashMap<String, CachedPlay>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedPlay>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_bili_play(key: &str) -> Option<String> {
    let mut map = bili_play_cache()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    let hit = map.get(key)?;
    if hit.at.elapsed() > BILI_PLAY_TTL {
        map.remove(key);
        return None;
    }
    Some(hit.url.clone())
}

fn store_bili_play(key: &str, url: &str) {
    let mut map = bili_play_cache()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    if map.len() > 64 {
        map.retain(|_, item| item.at.elapsed() <= BILI_PLAY_TTL);
    }
    map.insert(
        key.to_string(),
        CachedPlay {
            url: url.to_string(),
            at: Instant::now(),
        },
    );
}

fn forget_bili_play(key: &str) {
    let mut map = bili_play_cache()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    map.remove(key);
}

#[derive(Deserialize)]
pub(crate) struct BiliPlayQuery {
    #[serde(default)]
    p: i64,
}

/// 已经下载过的成片直接给播放器，避免再向哔哩哔哩要一次地址。
async fn local_bili_file(bvid: &str, page: i64) -> Option<String> {
    let candidates = if page <= 1 {
        vec![
            format!("static/downloads/{bvid}/video.mp4"),
            format!("static/downloads/{bvid}/p01/video.mp4"),
        ]
    } else {
        vec![format!("static/downloads/{bvid}/p{page:02}/video.mp4")]
    };
    for path in candidates {
        if let Ok(meta) = tokio::fs::metadata(&path).await {
            if meta.is_file() && meta.len() > 0 {
                return Some(path);
            }
        }
    }
    None
}

async fn bili_upstream(
    state: &AppState,
    bvid: &str,
    page: i64,
    refresh: bool,
) -> AppResult<String> {
    let key = format!("{bvid}:{page}");
    if refresh {
        forget_bili_play(&key);
    } else if let Some(url) = cached_bili_play(&key) {
        return Ok(url);
    }
    let url =
        crate::integrations::bilibili::progressive_mp4(&state.settings, &state.http, bvid, page)
            .await?;
    store_bili_play(&key, &url);
    Ok(url)
}

async fn proxy_bili_once(
    http: &reqwest::Client,
    url: &str,
    range: Option<&HeaderValue>,
) -> AppResult<Option<Response>> {
    let resp = fetch_referred(http, url, range, "https://www.bilibili.com/").await?;
    let code = resp.status().as_u16();
    if resp.status().is_success() || code == 206 {
        return Ok(Some(proxy_body(resp)));
    }
    if code == 401 || code == 403 || code == 410 {
        return Ok(None);
    }
    Err(AppError::ExternalService(format!(
        "视频暂时打不开（{code}）"
    )))
}

/// GET /api/v1/videos/bili-play/:bvid?p=1
/// 同源播放哔哩哔哩。外链 iframe 不能在同一集里跳转，这里转发一条可拖动的 mp4。
pub(crate) async fn play_bilibili(
    State(state): State<Arc<AppState>>,
    Path(bvid): Path<String>,
    Query(query): Query<BiliPlayQuery>,
    headers: HeaderMap,
) -> Response {
    if !crate::integrations::bilibili::valid_bvid(&bvid) {
        return (StatusCode::NOT_FOUND, "没有这个视频").into_response();
    }
    let page = query.p.max(1);
    if page > 2000 {
        return (StatusCode::BAD_REQUEST, "分集号不正确").into_response();
    }
    if let Some(path) = local_bili_file(&bvid, page).await {
        return Redirect::temporary(&format!("/{path}")).into_response();
    }
    let range = headers.get(header::RANGE).cloned();
    let play = async {
        let first = bili_upstream(&state, &bvid, page, false).await?;
        if let Ok(Some(resp)) = proxy_bili_once(&state.http, &first, range.as_ref()).await {
            return Ok(resp);
        }
        let fresh = bili_upstream(&state, &bvid, page, true).await?;
        proxy_bili_once(&state.http, &fresh, range.as_ref())
            .await?
            .ok_or_else(|| AppError::ExternalService("视频地址失效".into()))
    };
    match play.await {
        Ok(resp) => resp,
        Err(err) => {
            let message = match &err {
                AppError::InvalidInput(text) | AppError::ExternalService(text)
                    if !text.contains("http") =>
                {
                    text.clone()
                }
                _ => "视频暂时打不开".to_string(),
            };
            (StatusCode::BAD_GATEWAY, message).into_response()
        }
    }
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

#[cfg(test)]
mod tests {
    use super::{attachment, local_download_file, AttachmentQuery};
    use axum::extract::Query;
    use axum::http::header;

    #[test]
    fn attachment_stays_inside_the_download_directory() {
        assert_eq!(
            local_download_file("/static/downloads/BV1/p02/video.mp4").as_deref(),
            Some("static/downloads/BV1/p02/video.mp4")
        );
        assert!(local_download_file("/static/downloads/../secret").is_none());
        assert!(local_download_file("/etc/passwd").is_none());
        assert!(local_download_file("/static/shots/a.jpg").is_none());
    }

    #[tokio::test]
    async fn attachment_saves_using_the_video_title() {
        let dir = "static/downloads/attachment-test";
        let _ = tokio::fs::remove_dir_all(dir).await;
        tokio::fs::create_dir_all(dir).await.unwrap();
        tokio::fs::write(format!("{dir}/video.mp4"), b"demo")
            .await
            .unwrap();
        let response = attachment(Query(AttachmentQuery {
            url: format!("/{dir}/video.mp4"),
            filename: "画面里的标题.mp4".into(),
        }))
        .await
        .unwrap();
        let disposition = response
            .headers()
            .get(header::CONTENT_DISPOSITION)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        let encoded = disposition.split("filename*=UTF-8''").nth(1).unwrap_or("");
        let decoded = percent_encoding::percent_decode_str(encoded)
            .decode_utf8()
            .unwrap_or_default();
        assert_eq!(decoded, "画面里的标题.mp4");
        let _ = tokio::fs::remove_dir_all(dir).await;
    }
}
