//! 视频/音频下载：B 站走 DASH + ffmpeg，抖音走无头浏览器抓原片。

use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::mpsc::UnboundedSender;

use crate::error::{AppError, AppResult};
use crate::integrations::{bilibili, UA};
use crate::state::AppState;

pub const ROOT: &str = "static/downloads";

/// 解析可下载的音视频流地址，对应 `downloader._streams`。
pub async fn streams(
    settings: &crate::config::Settings,
    http: &reqwest::Client,
    url: &str,
) -> AppResult<Value> {
    let bvid = crate::urlnorm::bvid_of(url)
        .ok_or_else(|| AppError::UnsupportedPlatform("目前仅支持哔哩哔哩视频下载".into()))?;
    let (play, data) = bilibili::playurl(settings, http, url).await?;
    let dash = play.get("dash").cloned().unwrap_or(Value::Null);
    let videos = dash
        .get("video")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let audios = dash
        .get("audio")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if videos.is_empty() || audios.is_empty() {
        return Err(AppError::ExternalService("无法获取视频或音频流".into()));
    }
    let max_width = 1280i64;
    let candidates: Vec<&Value> = videos
        .iter()
        .filter(|v| v.get("width").and_then(Value::as_i64).unwrap_or(0) <= max_width)
        .collect();
    let pick = if candidates.is_empty() {
        videos.iter().collect()
    } else {
        candidates
    };
    let video = pick
        .into_iter()
        .max_by_key(|v| {
            v.get("bandwidth")
                .and_then(Value::as_i64)
                .unwrap_or_default()
        })
        .unwrap();
    let audio = audios
        .iter()
        .max_by_key(|a| {
            a.get("bandwidth")
                .and_then(Value::as_i64)
                .unwrap_or_default()
        })
        .unwrap();
    let video_urls = dash_urls(video);
    let audio_urls = dash_urls(audio);
    if video_urls.is_empty() || audio_urls.is_empty() {
        return Err(AppError::ExternalService("无法获取视频或音频流".into()));
    }
    let target = bilibili::page_target(&data, url);
    let title = if target.page_count > 1 {
        episode_filename(target.page, &target.title)
    } else if !target.title.is_empty() {
        target.title
    } else {
        data.get("title")
            .and_then(Value::as_str)
            .unwrap_or(&bvid)
            .to_string()
    };
    let duration = if target.duration > 0 {
        target.duration
    } else {
        data.get("duration")
            .and_then(Value::as_i64)
            .unwrap_or_default()
    };
    Ok(json!({
        "bvid": bvid,
        "title": title,
        "page": target.page.max(1),
        "pageCount": target.page_count.max(1),
        "video": video_urls[0],
        "audio": audio_urls[0],
        "videoUrls": video_urls,
        "audioUrls": audio_urls,
        "duration": duration,
    }))
}

/// 分集文件名带上集数，标题里已经有 `65_` 时不再重复加一次。
fn episode_filename(page: i64, title: &str) -> String {
    let padded = format!("{page:02}_");
    let plain = format!("{page}_");
    if title.starts_with(&padded)
        || title.starts_with(&plain)
        || title.starts_with(&format!("{page} "))
    {
        title.to_string()
    } else {
        format!("{padded}{title}")
    }
}

/// 主地址后面跟着备用地址。bilivideo 的节点优先，避开会直接 403 的第三方 CDN。
fn dash_urls(item: &Value) -> Vec<String> {
    let mut urls = Vec::new();
    let mut push = |value: &str| {
        if value.is_empty() || urls.iter().any(|existing| existing == value) {
            return;
        }
        urls.push(value.to_string());
    };
    for key in ["baseUrl", "base_url"] {
        if let Some(url) = item.get(key).and_then(Value::as_str) {
            push(url);
        }
    }
    for key in ["backupUrl", "backup_url"] {
        if let Some(list) = item.get(key).and_then(Value::as_array) {
            for url in list {
                if let Some(url) = url.as_str() {
                    push(url);
                }
            }
        }
    }
    urls.sort_by_key(|url| !url.contains("bilivideo.com"));
    urls
}

/// 下载目录已达上限时拒绝新的下载，避免在后台回收周期之外把磁盘写满。
fn ensure_download_quota(settings: &crate::config::Settings) -> AppResult<()> {
    let max_mb = settings.disk_downloads_max_mb;
    if max_mb == 0 {
        return Ok(());
    }
    let max_bytes = max_mb.saturating_mul(1024 * 1024);
    let used = crate::services::disk_governor::directory_bytes(std::path::Path::new(ROOT));
    if used >= max_bytes {
        return Err(AppError::ToolExecution(
            "下载目录已达容量上限，请在管理页清理旧文件或调大 DISK_DOWNLOADS_MAX_MB".into(),
        ));
    }
    Ok(())
}

async fn download_file(
    http: &reqwest::Client,
    url: &str,
    path: &str,
    mut progress: impl FnMut(i64, i64) + Send,
) -> AppResult<i64> {
    crate::netguard::ensure_public_http(url).await?;
    let resp = http
        .get(url)
        .header("referer", "https://www.bilibili.com")
        .header("origin", "https://www.bilibili.com")
        .header("user-agent", UA)
        .timeout(Duration::from_secs(600))
        .send()
        .await?
        .error_for_status()?;
    let total = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    use futures_util::TryStreamExt;
    let mut stream = std::pin::pin!(resp.bytes_stream());
    let mut file = tokio::fs::File::create(path).await?;
    let mut done: i64 = 0;
    while let Some(chunk) = stream.try_next().await? {
        tokio::io::AsyncWriteExt::write_all(&mut file, &chunk).await?;
        done += chunk.len() as i64;
        progress(done, total);
    }
    tokio::io::AsyncWriteExt::flush(&mut file).await?;
    Ok(done)
}

fn media_urls(info: &Value, plural: &str, single: &str) -> Vec<String> {
    let mut urls: Vec<String> = info
        .get(plural)
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .filter(|item| !item.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if urls.is_empty() {
        if let Some(url) = info
            .get(single)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            urls.push(url.to_string());
        }
    }
    urls
}

fn can_retry(err: &AppError) -> bool {
    let message = err.user_message();
    message.contains("403") || message.contains("404") || message.contains("Forbidden")
}

async fn download_any<F>(
    http: &reqwest::Client,
    urls: &[String],
    path: &str,
    progress: &mut F,
) -> AppResult<i64>
where
    F: FnMut(i64, i64) + Send,
{
    let mut last = AppError::ExternalService("无法下载媒体流".into());
    if urls.is_empty() {
        return Err(last);
    }
    for url in urls {
        match download_file(http, url, path, &mut *progress).await {
            Ok(size) => return Ok(size),
            Err(err) if can_retry(&err) => {
                let _ = tokio::fs::remove_file(path).await;
                last = err;
            }
            Err(err) => return Err(err),
        }
    }
    Err(last)
}

/// ffmpeg 的临时文件也放到可用的磁盘上，避免 /tmp 满时合并失败。
fn with_scratch(cmd: &mut tokio::process::Command) -> &mut tokio::process::Command {
    let dir = crate::util::scratch_dir();
    cmd.env("TMPDIR", &dir).env("TEMP", &dir).env("TMP", &dir)
}

async fn merge(video_path: &str, audio_path: &str, out_path: &str) -> AppResult<()> {
    let mut cmd = tokio::process::Command::new("ffmpeg");
    with_scratch(&mut cmd);
    cmd.kill_on_drop(true);
    let output = cmd
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-i",
            video_path,
            "-i",
            audio_path,
            "-c",
            "copy",
            "-movflags",
            "+faststart",
            out_path,
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|e| AppError::ToolExecution(format!("无法运行 ffmpeg: {e}")))?;
    if !output.status.success() {
        return Err(AppError::ToolExecution(
            String::from_utf8_lossy(&output.stderr)
                .chars()
                .take(300)
                .collect(),
        ));
    }
    let meta = tokio::fs::metadata(out_path).await.ok();
    if !meta.map(|m| m.len() > 0).unwrap_or(false) {
        return Err(AppError::ToolExecution("合并后没有生成文件".into()));
    }
    Ok(())
}

pub(crate) fn safe_name(title: &str, ext: &str) -> String {
    let name: String = title
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let name = name.trim().trim_matches('.');
    if name.is_empty() || name == ".." {
        return format!("video{ext}");
    }
    format!("{}{ext}", name.chars().take(80).collect::<String>())
}

/// 下载时展示的文件名。已带音视频或压缩包后缀时先去掉，再按这次的类型补上。
pub(crate) fn titled_filename(title: &str, ext: &str) -> String {
    let trimmed = title.trim();
    let lower = trimmed.to_ascii_lowercase();
    let stem = [".mp4", ".m4a", ".zip"]
        .into_iter()
        .find(|suffix| lower.ends_with(suffix))
        .map(|suffix| trimmed[..trimmed.len() - suffix.len()].trim())
        .unwrap_or(trimmed);
    safe_name(stem, ext)
}

/// 页面上的标题优先；没有时用解析到的标题。
pub(crate) fn choose_filename(hint: &str, fallback: &str, ext: &str) -> String {
    let hint = hint.trim();
    if hint.is_empty() {
        titled_filename(fallback, ext)
    } else {
        titled_filename(hint, ext)
    }
}

fn report(progress: Option<&UnboundedSender<(String, i64, String)>>, pct: i64, message: &str) {
    if let Some(tx) = progress {
        let _ = tx.send(("download".into(), pct, message.to_string()));
    }
}

/// 生成可下载文件，返回 {url, filename, size, title}。
pub async fn prepare(
    state: &AppState,
    url: &str,
    kind: &str,
    refresh: bool,
    progress: Option<&UnboundedSender<(String, i64, String)>>,
    title_hint: &str,
) -> AppResult<Value> {
    let http = &state.http;
    let settings = &state.settings;
    let url = crate::integrations::bibigpt::expand_url(http, url).await;
    if crate::urlnorm::platform_of(&url) == "douyin" {
        return prepare_douyin(state, &url, kind, refresh, progress, title_hint).await;
    }
    let kind = if kind == "audio" { "audio" } else { "video" };
    let info = streams(settings, http, &url).await?;
    let bvid = info["bvid"].as_str().unwrap_or("").to_string();
    let safe_id: String = bvid
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    let page = info["page"].as_i64().unwrap_or(1).max(1);
    let page_count = info["pageCount"].as_i64().unwrap_or(1).max(1);
    let ext = if kind == "audio" { ".m4a" } else { ".mp4" };
    let leaf = if page_count > 1 {
        format!("p{page:02}/{kind}{ext}")
    } else {
        format!("{kind}{ext}")
    };
    let out_path = format!("{ROOT}/{safe_id}/{leaf}");
    if let Some(parent) = std::path::Path::new(&out_path).parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let filename = choose_filename(title_hint, info["title"].as_str().unwrap_or(""), ext);
    let public_url = format!("/static/downloads/{bvid}/{leaf}");

    if let Ok(meta) = tokio::fs::metadata(&out_path).await {
        if meta.len() > 0 && !refresh {
            return Ok(json!({
                "url": public_url, "filename": filename, "path": out_path,
                "size": meta.len() as i64, "title": info["title"],
            }));
        }
    }

    ensure_download_quota(settings)?;
    let tmp = crate::util::work_tempdir().map_err(|e| AppError::Internal(e.to_string()))?;
    // 真正落盘的部分才占下载名额，命中缓存时不会被排队拖慢。
    let _slot = crate::services::acquire_download_slot(state).await?;
    let report = |stage: &str, pct: i64, message: &str| {
        if let Some(tx) = progress {
            let _ = tx.send((stage.to_string(), pct, message.to_string()));
        }
    };
    let video_urls = media_urls(&info, "videoUrls", "video");
    let audio_urls = media_urls(&info, "audioUrls", "audio");
    if kind == "audio" {
        report("download", 5, "正在下载音频…");
        let audio_path = format!("{}/audio.m4a", tmp.path().to_string_lossy());
        download_any(http, &audio_urls, &audio_path, &mut |done, total| {
            if total > 0 {
                report(
                    "download",
                    ((done as f64 / total as f64 * 90.0) as i64 + 5).min(95),
                    "正在下载音频…",
                );
            }
        })
        .await?;
        publish_file(&audio_path, &out_path).await?;
    } else {
        let video_path = format!("{}/video.m4s", tmp.path().to_string_lossy());
        let audio_path = format!("{}/audio.m4s", tmp.path().to_string_lossy());
        report("download", 3, "正在下载视频画面…");
        download_any(http, &video_urls, &video_path, &mut |done, total| {
            if total > 0 {
                report(
                    "download",
                    ((done as f64 / total as f64 * 65.0) as i64 + 3).min(70),
                    "正在下载视频画面…",
                );
            }
        })
        .await?;
        report("download", 72, "正在下载音频…");
        download_any(http, &audio_urls, &audio_path, &mut |done, total| {
            if total > 0 {
                report(
                    "download",
                    (72 + (done as f64 / total as f64 * 15.0) as i64).min(88),
                    "正在下载音频…",
                );
            }
        })
        .await?;
        report("merge", 92, "正在合并音视频…");
        let merged = format!("{}/out.mp4", tmp.path().to_string_lossy());
        merge(&video_path, &audio_path, &merged).await?;
        publish_file(&merged, &out_path).await?;
    }
    let size = tokio::fs::metadata(&out_path)
        .await
        .map(|m| m.len() as i64)
        .unwrap_or_default();
    Ok(json!({
        "url": public_url, "filename": filename, "path": out_path,
        "size": size, "title": info["title"],
    }))
}

/// 先写入旁边的临时文件，完成后再换名，避免中断后留下半截文件被当成已下载。
/// 临时名带随机后缀：两个请求同时下载同一视频时也不会写进同一个 .part。
async fn publish_file(src: &str, dest: &str) -> AppResult<()> {
    let dest_path = std::path::Path::new(dest);
    let parent = dest_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let stem = dest_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let partial = parent.join(format!(".{stem}.{}.part", uuid::Uuid::new_v4().simple()));
    let mut guard = crate::util::TempFileGuard::new(partial.clone());
    if let Err(err) = tokio::fs::copy(src, &partial).await {
        return Err(err.into());
    }
    if tokio::fs::rename(&partial, dest).await.is_err() {
        let copied = tokio::fs::copy(&partial, dest).await;
        copied?;
    }
    guard.disarm();
    Ok(())
}

async fn content_title(state: &AppState, url: &str) -> String {
    crate::repositories::content::get(&state.db, url)
        .await
        .ok()
        .flatten()
        .and_then(|cached| {
            cached
                .content
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_default()
}

fn douyin_names(hint: &str, metadata: &str, stored: &str, id: &str, ext: &str) -> (String, String) {
    let fallback = if !metadata.trim().is_empty() {
        metadata.trim()
    } else if !stored.trim().is_empty() {
        stored.trim()
    } else {
        id
    };
    let filename = choose_filename(hint, fallback, ext);
    let display = if hint.trim().is_empty() {
        fallback
    } else {
        hint.trim()
    };
    (filename, display.to_string())
}

fn douyin_payload(
    id: &str,
    public_name: &str,
    path: &str,
    filename: &str,
    size: i64,
    title: &str,
) -> Value {
    json!({
        "url": format!("/static/downloads/{id}/{public_name}"),
        "filename": filename,
        "path": path,
        "size": size,
        "title": title,
    })
}

async fn prepare_douyin(
    state: &AppState,
    url: &str,
    kind: &str,
    refresh: bool,
    progress: Option<&UnboundedSender<(String, i64, String)>>,
    title_hint: &str,
) -> AppResult<Value> {
    let http = &state.http;
    let settings = &state.settings;
    let kind = if kind == "audio" { "audio" } else { "video" };
    report(progress, 6, "正在解析抖音作品…");
    let target = crate::integrations::douyin_cdp::resolve_target(url).await?;
    if target.note {
        return Err(AppError::UnsupportedPlatform(
            "这是抖音图文笔记，当前只下载视频原片".into(),
        ));
    }
    let id = target.id;
    let ext = if kind == "audio" { ".m4a" } else { ".mp4" };
    let stored_title = content_title(state, url).await;
    let outdir = format!("{ROOT}/{id}");
    tokio::fs::create_dir_all(&outdir).await?;
    let video_path = format!("{outdir}/video.mp4");
    let audio_path = format!("{outdir}/audio.m4a");
    let out_path = if kind == "audio" {
        audio_path.clone()
    } else {
        video_path.clone()
    };
    let public_name = if kind == "audio" {
        "audio.m4a"
    } else {
        "video.mp4"
    };

    let video_ready = tokio::fs::metadata(&video_path)
        .await
        .map(|m| m.len() > MIN_BYTES)
        .unwrap_or(false)
        && crate::integrations::douyin_cdp::file_has_audio(std::path::Path::new(&video_path)).await;
    if !refresh {
        let cached_ok = if kind == "audio" {
            tokio::fs::metadata(&out_path)
                .await
                .map(|m| m.len() > MIN_BYTES)
                .unwrap_or(false)
        } else {
            video_ready
        };
        if cached_ok {
            let size = tokio::fs::metadata(&out_path)
                .await
                .map(|m| m.len() as i64)
                .unwrap_or_default();
            let (filename, display) = douyin_names(title_hint, "", &stored_title, &id, ext);
            return Ok(douyin_payload(
                &id,
                public_name,
                &out_path,
                &filename,
                size,
                &display,
            ));
        }
    }

    let have_video = video_ready;
    if refresh || !have_video {
        ensure_download_quota(settings)?;
        // 抓原片要开浏览器、写同一个视频文件，串行执行，避免两个请求互相覆盖。
        let _slot = crate::services::acquire_download_slot(state).await?;
        report(progress, 18, "正在打开抖音页面并抓取视频流…");
        let saved = crate::integrations::douyin_cdp::save_video(
            settings,
            http,
            url,
            std::path::Path::new(&video_path),
        )
        .await?;
        if kind == "audio" {
            report(progress, 90, "正在提取音频…");
            extract_audio(&video_path, &audio_path).await?;
        }
        let size = tokio::fs::metadata(&out_path)
            .await
            .map(|m| m.len() as i64)
            .unwrap_or_default();
        let (filename, display) = douyin_names(title_hint, &saved.title, &stored_title, &id, ext);
        return Ok(douyin_payload(
            &id,
            public_name,
            &out_path,
            &filename,
            size,
            &display,
        ));
    }

    report(progress, 90, "正在提取音频…");
    extract_audio(&video_path, &audio_path).await?;
    let size = tokio::fs::metadata(&audio_path)
        .await
        .map(|m| m.len() as i64)
        .unwrap_or_default();
    let (filename, display) = douyin_names(title_hint, "", &stored_title, &id, ".m4a");
    Ok(douyin_payload(
        &id,
        "audio.m4a",
        &audio_path,
        &filename,
        size,
        &display,
    ))
}

const MIN_BYTES: u64 = 30_000;

async fn extract_audio(video: &str, audio: &str) -> AppResult<()> {
    let mut cmd = tokio::process::Command::new("ffmpeg");
    with_scratch(&mut cmd);
    cmd.kill_on_drop(true);
    let output = cmd
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-i",
            video,
            "-vn",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            audio,
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|e| AppError::ToolExecution(format!("无法运行 ffmpeg: {e}")))?;
    if !output.status.success() {
        return Err(AppError::ToolExecution(
            String::from_utf8_lossy(&output.stderr)
                .chars()
                .take(300)
                .collect(),
        ));
    }
    let meta = tokio::fs::metadata(audio).await.ok();
    if !meta.map(|m| m.len() > 0).unwrap_or(false) {
        return Err(AppError::ToolExecution("没有提取到音频".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::dash_urls;
    use serde_json::json;

    #[test]
    fn dash_urls_try_bilivideo_before_other_hosts() {
        let item = json!({
            "baseUrl": "https://zz10.yirujs.com/a.m4s",
            "backupUrl": [
                "https://upos-sz-mirrorhw.bilivideo.com/a.m4s",
                "https://zz10.yirujs.com/a.m4s"
            ]
        });
        let urls = dash_urls(&item);
        assert_eq!(urls.len(), 2);
        assert!(urls[0].contains("bilivideo.com"));
    }

    #[test]
    fn episode_filename_does_not_repeat_the_page_number() {
        assert_eq!(
            super::episode_filename(65, "65_测试容器上的微服务"),
            "65_测试容器上的微服务"
        );
        assert_eq!(super::episode_filename(1, "01_教程简介"), "01_教程简介");
        assert_eq!(
            super::episode_filename(2, "docker为什么出现"),
            "02_docker为什么出现"
        );
    }

    #[test]
    fn download_filename_follows_the_visible_title() {
        assert_eq!(
            super::choose_filename("画面里的标题", "video", ".mp4"),
            "画面里的标题.mp4"
        );
        assert_eq!(
            super::choose_filename("", "02_分集名", ".m4a"),
            "02_分集名.m4a"
        );
        assert_eq!(
            super::choose_filename("标题.mp4", "别的名字", ".m4a"),
            "标题.m4a"
        );
        let named = super::choose_filename("a/../../b", "备用", ".mp4");
        assert!(!named.contains('/'));
        assert!(named.ends_with(".mp4"));
    }
}
