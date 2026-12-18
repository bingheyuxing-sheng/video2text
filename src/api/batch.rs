//! 选集与多链接：列出分集，并按顺序提取文字或下载。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use axum::Json;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::api::videos::canonical_url;
use crate::domain::opts::clean_cookie;
use crate::error::{AppError, AppResult};
use crate::integrations::bilibili;
use crate::services::{downloader, extractor, Progress};
use crate::sse;
use crate::state::AppState;
use crate::urlnorm;
use crate::util::AbortOnDrop;

const MAX_BATCH: usize = 200;

fn take_urls(body: &Value) -> AppResult<Vec<String>> {
    let raw = body
        .get("urls")
        .and_then(Value::as_array)
        .ok_or_else(|| AppError::InvalidInput("请选择要处理的视频".into()))?;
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
        let key = urlnorm::stable_url(&normalized);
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

fn title_hints(raw: Option<&Value>) -> HashMap<String, String> {
    let mut titles = HashMap::new();
    let Some(map) = raw.and_then(Value::as_object) else {
        return titles;
    };
    for (key, value) in map {
        let url = urlnorm::stable_url(&urlnorm::normalize_url(key));
        let title = value.as_str().unwrap_or("").trim();
        if url.is_empty() || title.is_empty() {
            continue;
        }
        titles.insert(url, crate::domain::opts::take_chars(title, 120));
    }
    titles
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
    if urls.len() == 1 {
        let platform = urlnorm::platform_of(&urls[0]);
        if platform == "bilibili" {
            if let Ok(payload) =
                bilibili::list_episodes(&state.settings, &state.http, &urls[0]).await
            {
                series = payload;
            }
        }
        // 单条视频也返回一份单集列表，前端统一弹出选集面板（单集/合集走同一界面）。
        if series.is_null() && matches!(platform, "bilibili" | "douyin") {
            series = single_series(&state, &urls[0]).await;
        }
    }
    Ok(Json(json!({ "urls": urls, "series": series })))
}

/// 单条非合集视频的选集壳：尽量取标题、作者、封面与时长，失败时退化成链接本身。
async fn single_series(state: &AppState, url: &str) -> Value {
    let mut title = String::new();
    let mut author = String::new();
    let mut cover = String::new();
    let mut duration: i64 = 0;
    if let Ok(Some(cached)) = crate::repositories::content::get(&state.db, url).await {
        let content = &cached.content;
        title = content
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        author = content
            .get("author")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        cover = content
            .get("cover")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        duration = content
            .get("duration")
            .and_then(Value::as_i64)
            .unwrap_or_default();
    }
    if title.is_empty() {
        if let Ok(Ok(info)) = tokio::time::timeout(
            std::time::Duration::from_secs(4),
            crate::integrations::bibigpt::content_info(&state.http, url),
        )
        .await
        {
            title = info
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            author = info
                .get("author")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            cover = info
                .get("cover")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            duration = info
                .get("duration")
                .and_then(Value::as_i64)
                .unwrap_or_default();
        }
    }
    let episode_title = if title.is_empty() {
        url.to_string()
    } else {
        title.clone()
    };
    json!({
        "bvid": "",
        "title": title,
        "author": author,
        "cover": cover,
        "duration": duration,
        "episodes": [{
            "page": 1,
            "cid": 0,
            "title": episode_title,
            "duration": duration,
            "bvid": "",
            "url": urlnorm::stable_url(url),
            "section": "",
        }],
    })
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
    Ok(Json(
        bilibili::list_episodes(&state.settings, &state.http, &url).await?,
    ))
}

async fn transcribe_one(
    state: Arc<AppState>,
    url: String,
    refresh: bool,
    cookie: String,
    progress: mpsc::UnboundedSender<Progress>,
) -> AppResult<Value> {
    let url = canonical_url(&state, &url).await;
    let url = urlnorm::stable_url(&url);
    let lock = state.lock_for(&url).clone();
    let _guard = lock.lock().await;
    if !refresh {
        if let Ok(Some(cached)) = crate::repositories::content::get(&state.db, &url).await {
            if has_subs(&cached.content) {
                return Ok(cached.content);
            }
        }
    }
    let mut content = extractor::extract(&state, &url, &cookie).await?;
    let _ = crate::repositories::content::save_content(&state.db, &content).await;
    if !has_subs(&content) {
        content = extractor::transcribe_if_needed(&state, content, Some(&progress), &cookie).await;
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
            "elapsed": sse::elapsed_since(t0),
        }));
    };
    Ok(sse::response(stream))
}

fn download_owner(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("static/downloads/")?;
    let id = rest.split('/').next().unwrap_or("");
    if id.is_empty() || id == "batches" || id.contains("..") {
        None
    } else {
        Some(id)
    }
}

fn pack_dest(paths: &[String]) -> String {
    let owners: Vec<&str> = paths
        .iter()
        .filter_map(|path| download_owner(path))
        .collect();
    if let Some(id) = owners.first() {
        if owners.iter().all(|item| item == id) {
            return format!("static/downloads/{id}/pack.zip");
        }
    }
    format!(
        "static/downloads/batches/{}.zip",
        uuid::Uuid::new_v4().simple()
    )
}

fn is_download_path(path: &str) -> bool {
    let path = path.replace('\\', "/");
    path.starts_with("static/downloads/")
        && !path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
}

/// 纯 Rust 打包（不压缩），避免依赖 Python 运行时。
fn write_zip_blocking(
    dest: &std::path::Path,
    files: &[(std::path::PathBuf, String)],
) -> Result<i64, String> {
    let file = std::fs::File::create(dest).map_err(|err| format!("无法创建压缩包：{err}"))?;
    let mut writer = zip::ZipWriter::new(file);
    let mut used = HashSet::new();
    for (path, name) in files {
        // 同名文件按 Python 版规则追加 _2、_3 后缀。
        let (stem, suffix) = match name.rsplit_once('.') {
            Some((base, ext)) if !base.is_empty() => (base.to_string(), format!(".{ext}")),
            _ => (name.clone(), String::new()),
        };
        let mut candidate = name.clone();
        let mut n = 2;
        while used.contains(&candidate) {
            candidate = format!("{stem}_{n}{suffix}");
            n += 1;
        }
        used.insert(candidate.clone());
        let mut src =
            std::fs::File::open(path).map_err(|err| format!("读取待打包文件失败：{err}"))?;
        let len = src
            .metadata()
            .map_err(|err| format!("读取待打包文件失败：{err}"))?
            .len();
        // 与 Python 的 allowZip64 一致：只有超大文件才写 Zip64 扩展。
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .large_file(len > u32::MAX as u64);
        writer
            .start_file(&candidate, options)
            .map_err(|err| format!("写入压缩包失败：{err}"))?;
        std::io::copy(&mut src, &mut writer).map_err(|err| format!("写入压缩包失败：{err}"))?;
    }
    writer.finish().map_err(|err| format!("打包失败：{err}"))?;
    let len = std::fs::metadata(dest)
        .map_err(|err| format!("打包失败：{err}"))?
        .len();
    Ok(len as i64)
}

async fn write_zip(dest: &str, files: &[(String, String)]) -> AppResult<i64> {
    let root = std::env::current_dir().map_err(|err| AppError::Internal(err.to_string()))?;
    let dest_abs = root.join(dest);
    if let Some(parent) = dest_abs.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let _ = tokio::fs::remove_file(&dest_abs).await;
    let mut payload = Vec::new();
    for (path, name) in files {
        if !is_download_path(path) {
            continue;
        }
        payload.push((root.join(path), name.clone()));
    }
    if payload.is_empty() {
        return Err(AppError::ToolExecution("没有可以打包的文件".into()));
    }
    // 打包是阻塞 IO，放到阻塞线程池，避免卡住运行时。
    let size = tokio::task::spawn_blocking(move || write_zip_blocking(&dest_abs, &payload))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
        .map_err(AppError::ToolExecution)?;
    if size == 0 {
        return Err(AppError::ToolExecution("压缩包是空的".into()));
    }
    Ok(size)
}

/// POST /api/v1/videos/download-batch —— 按顺序下载，多于一个文件时再打包。
pub async fn download_batch(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    let urls = take_urls(&body)?;
    let kind = if body.get("kind").and_then(Value::as_str) == Some("audio") {
        "audio"
    } else {
        "video"
    };
    let refresh = body
        .get("refresh")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let titles = title_hints(body.get("titles"));
    let archive_name = downloader::safe_name(
        body.get("filename")
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .unwrap_or("选集"),
        ".zip",
    );
    let stream = async_stream::stream! {
        let t0 = std::time::Instant::now();
        let total = urls.len();
        let mut ok = 0usize;
        let mut failed = 0usize;
        let mut packed: Vec<(String, String)> = Vec::new();
        for (index, url) in urls.iter().enumerate() {
            let label = label_of(url);
            yield sse::event("progress", json!({
                "index": index,
                "total": total,
                "pct": overall_pct(index, total, 0),
                "itemPct": 0,
                "detail": "正在解析视频流…",
                "message": format!("正在下载 {}/{} · {label}", index + 1, total),
            }));
            let (tx, mut rx) = mpsc::unbounded_channel::<(String, i64, String)>();
            let task_url = url.clone();
            let task_kind = kind.to_string();
            let lock_state = state.clone();
            let task_state = state.clone();
            let hinted = titles.get(url).cloned().unwrap_or_default();
            let lock_key = format!("{url}|download|{kind}");
            let mut task = AbortOnDrop(tokio::spawn(async move {
                let lock = lock_state.lock_for(&lock_key).clone();
                let _guard = lock.lock().await;
                downloader::prepare(
                    &task_state,
                    &task_url,
                    &task_kind,
                    refresh,
                    Some(&tx),
                    &hinted,
                )
                .await
            }));
            let mut open = true;
            let result = loop {
                tokio::select! {
                    biased;
                    msg = rx.recv(), if open => {
                        match msg {
                            Some((stage, pct, detail)) => {
                                yield sse::event("progress", json!({
                                    "index": index,
                                    "total": total,
                                    "pct": overall_pct(index, total, pct),
                                    "itemPct": pct,
                                    "stage": stage,
                                    "detail": detail,
                                    "message": format!("正在下载 {}/{} · {label}", index + 1, total),
                                }));
                            }
                            None => open = false,
                        }
                    }
                    joined = &mut task.0 => {
                        break match joined {
                            Ok(value) => value,
                            Err(_) => Err(AppError::Internal("下载已中断".into())),
                        };
                    }
                }
            };
            match result {
                Ok(file) => {
                    ok += 1;
                    let path = file.get("path").and_then(Value::as_str).unwrap_or("").to_string();
                    let filename = file.get("filename").and_then(Value::as_str).unwrap_or("").to_string();
                    if is_download_path(&path) && !filename.is_empty() {
                        packed.push((path, filename));
                    }
                    let mut public = file;
                    if let Some(obj) = public.as_object_mut() {
                        obj.remove("path");
                    }
                    if let Some(obj) = public.as_object_mut() {
                        obj.insert("index".into(), json!(index));
                        obj.insert("total".into(), json!(total));
                        obj.insert("status".into(), json!("done"));
                        obj.insert("sourceUrl".into(), json!(url));
                    }
                    yield sse::event("item", public);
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
        let mut archive = Value::Null;
        if packed.len() >= 2 {
            let dest = pack_dest(&packed.iter().map(|(path, _)| path.clone()).collect::<Vec<_>>());
            yield sse::event("progress", json!({
                "index": total.saturating_sub(1),
                "total": total,
                "pct": 99,
                "itemPct": 100,
                "detail": "正在打包…",
                "message": format!("正在把 {ok} 个文件打包…"),
            }));
            // 同一部剧集的分集共用 pack.zip，两个请求同时打包会互相截断，按目标路径排队。
            let pack_lock = state.lock_for(&format!("{dest}|pack")).clone();
            let _pack_guard = pack_lock.lock().await;
            match write_zip(&dest, &packed).await {
                Ok(size) => {
                    archive = json!({
                        "url": format!("/{dest}"),
                        "filename": archive_name,
                        "size": size,
                        "count": packed.len(),
                    });
                    yield sse::event("archive", archive.clone());
                }
                Err(err) => {
                    yield sse::event("progress", json!({
                        "index": total.saturating_sub(1),
                        "total": total,
                        "pct": 100,
                        "detail": err.user_message(),
                        "message": format!("打包失败：{}。可以逐集点「保存」。", err.user_message()),
                    }));
                }
            }
        } else if packed.len() == 1 {
            archive = json!({
                "url": format!("/{}", packed[0].0),
                "filename": packed[0].1,
                "count": 1,
            });
            yield sse::event("archive", archive.clone());
        }
        yield sse::event("done", json!({
            "ok": ok,
            "failed": failed,
            "elapsed": sse::elapsed_since(t0),
            "archive": archive,
        }));
    };
    Ok(sse::response(stream))
}

#[cfg(test)]
mod tests {
    use super::write_zip_blocking;

    #[test]
    fn zip_keeps_every_file_and_dedupes_names() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.mp4");
        let second = dir.path().join("second.mp4");
        std::fs::write(&first, b"first").unwrap();
        std::fs::write(&second, b"second").unwrap();
        let dest = dir.path().join("out.zip");
        let size = write_zip_blocking(
            &dest,
            &[
                (first, "剧集.mp4".to_string()),
                (second, "剧集.mp4".to_string()),
            ],
        )
        .unwrap();
        assert!(size > 0);
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&dest).unwrap()).unwrap();
        assert_eq!(archive.len(), 2);
        assert!(archive.by_name("剧集.mp4").is_ok());
        assert!(archive.by_name("剧集_2.mp4").is_ok());
    }

    #[test]
    fn title_hints_use_the_stable_episode_url() {
        let raw = serde_json::json!({
            "https://www.bilibili.com/video/BV1xx411c7mD?p=2&vd_source=abc": "第二集"
        });
        let titles = super::title_hints(Some(&raw));
        assert_eq!(
            titles
                .get("https://www.bilibili.com/video/BV1xx411c7mD?p=2")
                .map(String::as_str),
            Some("第二集")
        );
    }
}
