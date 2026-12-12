//! 视频/音频下载：B 站走 DASH + ffmpeg，抖音走无头浏览器抓原片。

use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::mpsc::UnboundedSender;

use crate::error::{AppError, AppResult};
use crate::integrations::{bilibili, UA};

pub const ROOT: &str = "static/downloads";

/// 解析可下载的音视频流地址，对应 `downloader._streams`。
pub async fn streams(http: &reqwest::Client, url: &str) -> AppResult<Value> {
    let bvid = crate::urlnorm::bvid_of(url)
        .ok_or_else(|| AppError::UnsupportedPlatform("目前仅支持哔哩哔哩视频下载".into()))?;
    let (play, data) = bilibili::playurl(http, url).await?;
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
    let title = data
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or(&bvid)
        .to_string();
    Ok(json!({
        "bvid": bvid,
        "title": title,
        "video": video.get("baseUrl").and_then(Value::as_str).unwrap_or(""),
        "audio": audio.get("baseUrl").and_then(Value::as_str).unwrap_or(""),
        "duration": data.get("duration").and_then(Value::as_i64).unwrap_or_default(),
    }))
}

async fn download_file(
    http: &reqwest::Client,
    url: &str,
    path: &str,
    mut progress: impl FnMut(i64, i64) + Send,
) -> AppResult<i64> {
    let resp = http
        .get(url)
        .header("referer", "https://www.bilibili.com")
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

async fn merge(video_path: &str, audio_path: &str, out_path: &str) -> AppResult<()> {
    let output = tokio::process::Command::new("ffmpeg")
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

fn safe_name(title: &str, ext: &str) -> String {
    let name: String = title
        .chars()
        .map(|c| {
            if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let name = name.trim();
    if name.is_empty() {
        return format!("video{ext}");
    }
    format!("{}{ext}", name.chars().take(80).collect::<String>())
}

fn report(
    progress: Option<&UnboundedSender<(String, i64, String)>>,
    pct: i64,
    message: &str,
) {
    if let Some(tx) = progress {
        let _ = tx.send(("download".into(), pct, message.to_string()));
    }
}

/// 生成可下载文件，返回 {url, filename, size, title}。
pub async fn prepare(
    http: &reqwest::Client,
    url: &str,
    kind: &str,
    refresh: bool,
    progress: Option<&UnboundedSender<(String, i64, String)>>,
) -> AppResult<Value> {
    let url = crate::integrations::bibigpt::expand_url(http, url).await;
    if crate::urlnorm::platform_of(&url) == "douyin" {
        return prepare_douyin(http, &url, kind, refresh, progress).await;
    }
    let kind = if kind == "audio" { "audio" } else { "video" };
    let info = streams(http, &url).await?;
    let bvid = info["bvid"].as_str().unwrap_or("").to_string();
    let safe_id: String = bvid
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    let outdir = format!("{ROOT}/{safe_id}");
    tokio::fs::create_dir_all(&outdir).await?;
    let ext = if kind == "audio" { ".m4a" } else { ".mp4" };
    let out_path = format!("{outdir}/{kind}{ext}");
    let filename = safe_name(info["title"].as_str().unwrap_or(""), ext);
    let public_url = format!("/static/downloads/{bvid}/{kind}{ext}");

    if let Ok(meta) = tokio::fs::metadata(&out_path).await {
        if meta.len() > 0 && !refresh {
            return Ok(json!({
                "url": public_url, "filename": filename,
                "size": meta.len() as i64, "title": info["title"],
            }));
        }
    }

    let tmp = tempfile::tempdir().map_err(|e| AppError::Internal(e.to_string()))?;
    let report = |stage: &str, pct: i64, message: &str| {
        if let Some(tx) = progress {
            let _ = tx.send((stage.to_string(), pct, message.to_string()));
        }
    };
    if kind == "audio" {
        report("download", 5, "正在下载音频…");
        let audio_path = format!("{}/audio.m4a", tmp.path().to_string_lossy());
        download_file(
            http,
            info["audio"].as_str().unwrap_or(""),
            &audio_path,
            |done, total| {
                if total > 0 {
                    report(
                        "download",
                        ((done as f64 / total as f64 * 90.0) as i64 + 5).min(95),
                        "正在下载音频…",
                    );
                }
            },
        )
        .await?;
        tokio::fs::copy(&audio_path, &out_path).await?;
    } else {
        let video_path = format!("{}/video.m4s", tmp.path().to_string_lossy());
        let audio_path = format!("{}/audio.m4s", tmp.path().to_string_lossy());
        report("download", 3, "正在下载视频画面…");
        download_file(
            http,
            info["video"].as_str().unwrap_or(""),
            &video_path,
            |done, total| {
                if total > 0 {
                    report(
                        "download",
                        ((done as f64 / total as f64 * 65.0) as i64 + 3).min(70),
                        "正在下载视频画面…",
                    );
                }
            },
        )
        .await?;
        report("download", 72, "正在下载音频…");
        download_file(
            http,
            info["audio"].as_str().unwrap_or(""),
            &audio_path,
            |done, total| {
                if total > 0 {
                    report(
                        "download",
                        (72 + (done as f64 / total as f64 * 15.0) as i64).min(88),
                        "正在下载音频…",
                    );
                }
            },
        )
        .await?;
        report("merge", 92, "正在合并音视频…");
        let merged = format!("{}/out.mp4", tmp.path().to_string_lossy());
        merge(&video_path, &audio_path, &merged).await?;
        tokio::fs::copy(&merged, &out_path).await?;
    }
    let size = tokio::fs::metadata(&out_path)
        .await
        .map(|m| m.len() as i64)
        .unwrap_or_default();
    Ok(json!({
        "url": public_url, "filename": filename, "size": size, "title": info["title"],
    }))
}

async fn prepare_douyin(
    http: &reqwest::Client,
    url: &str,
    kind: &str,
    refresh: bool,
    progress: Option<&UnboundedSender<(String, i64, String)>>,
) -> AppResult<Value> {
    let kind = if kind == "audio" { "audio" } else { "video" };
    report(progress, 6, "正在解析抖音作品…");
    let target = crate::integrations::douyin_cdp::resolve_target(url).await?;
    if target.note {
        return Err(AppError::UnsupportedPlatform(
            "这是抖音图文笔记，当前只下载视频原片".into(),
        ));
    }
    let id = target.id;
    let outdir = format!("{ROOT}/{id}");
    tokio::fs::create_dir_all(&outdir).await?;
    let video_path = format!("{outdir}/video.mp4");
    let audio_path = format!("{outdir}/audio.m4a");
    let out_path = if kind == "audio" {
        audio_path.clone()
    } else {
        video_path.clone()
    };
    let public_name = if kind == "audio" { "audio.m4a" } else { "video.mp4" };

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
            return Ok(json!({
                "url": format!("/static/downloads/{id}/{public_name}"),
                "filename": public_name,
                "size": size,
                "title": id,
            }));
        }
    }

    let have_video = video_ready;
    if refresh || !have_video {
        report(progress, 18, "正在打开抖音页面并抓取视频流…");
        let saved = crate::integrations::douyin_cdp::save_video(http, url, std::path::Path::new(&video_path)).await?;
        let fallback = format!("抖音_{id}");
        let title = if saved.title.is_empty() {
            fallback.as_str()
        } else {
            saved.title.as_str()
        };
        let filename = safe_name(title, if kind == "audio" { ".m4a" } else { ".mp4" });
        if kind == "audio" {
            report(progress, 90, "正在提取音频…");
            extract_audio(&video_path, &audio_path).await?;
        }
        let size = tokio::fs::metadata(&out_path)
            .await
            .map(|m| m.len() as i64)
            .unwrap_or_default();
        return Ok(json!({
            "url": format!("/static/downloads/{id}/{public_name}"),
            "filename": filename,
            "size": size,
            "title": if saved.title.is_empty() { id } else { saved.title },
        }));
    }

    report(progress, 90, "正在提取音频…");
    extract_audio(&video_path, &audio_path).await?;
    let size = tokio::fs::metadata(&audio_path)
        .await
        .map(|m| m.len() as i64)
        .unwrap_or_default();
    Ok(json!({
        "url": format!("/static/downloads/{id}/audio.m4a"),
        "filename": format!("{id}.m4a"),
        "size": size,
        "title": id,
    }))
}

const MIN_BYTES: u64 = 30_000;

async fn extract_audio(video: &str, audio: &str) -> AppResult<()> {
    let _ = tokio::fs::create_dir_all("data/tmp").await;
    let output = tokio::process::Command::new("ffmpeg")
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
        .env("TMPDIR", "data/tmp")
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
