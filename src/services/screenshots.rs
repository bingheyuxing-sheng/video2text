//! 章节截图：从哔哩哔哩视频流或抖音原片抓取指定时间点画面。

use std::path::Path;
use std::time::Duration;

use serde_json::{json, Value};

use crate::domain::opts::round2;
use crate::error::{AppError, AppResult};
use crate::integrations::{bilibili, douyin_cdp, UA};
use crate::state::AppState;

pub const ROOT: &str = "static/shots";

const MIN_VIDEO_BYTES: u64 = 30_000;

struct Source {
    input: String,
    id: String,
    /// 远程流需要的 Referer。本地文件为 None。
    referer: Option<String>,
}

/// 选择截图用的视频。哔哩哔哩用 DASH 画面流，抖音用已下载原片，没有则先抓取。
async fn stream_url(state: &AppState, url: &str) -> AppResult<Source> {
    if let Some(bvid) = crate::urlnorm::bvid_of(url) {
        return bilibili_source(state, url, &bvid).await;
    }
    if crate::urlnorm::platform_of(url) == "douyin" {
        return douyin_source(state, url).await;
    }
    Err(AppError::UnsupportedPlatform(
        "目前支持哔哩哔哩和抖音视频截图".into(),
    ))
}

async fn bilibili_source(state: &AppState, url: &str, bvid: &str) -> AppResult<Source> {
    let (play, _data) = bilibili::playurl(&state.settings, &state.http, url).await?;
    let mut videos = play
        .get("dash")
        .and_then(|d| d.get("video"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if videos.is_empty() {
        return Err(AppError::ExternalService("无法获取视频画面流".into()));
    }
    videos.sort_by_key(|v| {
        (
            v.get("width").and_then(Value::as_i64).unwrap_or_default(),
            v.get("bandwidth")
                .and_then(Value::as_i64)
                .unwrap_or_default(),
        )
    });
    let chosen = videos
        .iter()
        .find(|v| v.get("width").and_then(Value::as_i64).unwrap_or_default() >= 640)
        .unwrap_or(videos.last().unwrap());
    Ok(Source {
        input: chosen
            .get("baseUrl")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        id: bvid.to_string(),
        referer: Some("https://www.bilibili.com".into()),
    })
}

async fn douyin_source(state: &AppState, url: &str) -> AppResult<Source> {
    let http = &state.http;
    let target = douyin_cdp::resolve_target(url).await?;
    if target.note {
        return Err(AppError::UnsupportedPlatform(
            "这是抖音图文笔记，没有可截取的视频画面".into(),
        ));
    }
    let path = format!("static/downloads/{}/video.mp4", target.id);
    if !file_ready(&path).await {
        if let Some(parent) = Path::new(&path).parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        douyin_cdp::save_video(&state.settings, http, url, Path::new(&path)).await?;
    }
    if !file_ready(&path).await {
        return Err(AppError::ExternalService("没有拿到可截图的抖音视频".into()));
    }
    Ok(Source {
        input: path,
        id: target.id,
        referer: None,
    })
}

async fn file_ready(path: &str) -> bool {
    tokio::fs::metadata(path)
        .await
        .map(|meta| meta.len() > MIN_VIDEO_BYTES)
        .unwrap_or(false)
}

/// 抓取单帧，对应 `shots._grab`。
async fn grab(
    stream_url: &str,
    timestamp: f64,
    path: &str,
    referer: Option<&str>,
) -> AppResult<()> {
    if stream_url.contains("://") {
        crate::netguard::ensure_public_http(stream_url).await?;
    }
    let headers = referer.map(|referer| format!("Referer: {referer}\r\nUser-Agent: {UA}\r\n"));
    let ss = format!("{:.3}", timestamp.max(0.1));
    let mut command = tokio::process::Command::new("ffmpeg");
    command.kill_on_drop(true);
    command.args(["-hide_banner", "-loglevel", "error"]);
    if let Some(headers) = &headers {
        command.args(["-headers", headers]);
    }
    let output = command
        .args([
            "-ss",
            &ss,
            "-i",
            stream_url,
            "-frames:v",
            "1",
            "-vf",
            "scale='min(960,iw)':-2",
            "-q:v",
            "3",
            "-y",
            path,
        ])
        .stdin(std::process::Stdio::null())
        .output();
    let output = tokio::time::timeout(Duration::from_secs(60), output)
        .await
        .map_err(|_| AppError::Timeout("截图超时".into()))?
        .map_err(|e| AppError::ToolExecution(format!("无法运行 ffmpeg: {e}")))?;
    if !output.status.success() {
        let _ = tokio::fs::remove_file(path).await;
        return Err(AppError::ToolExecution(
            String::from_utf8_lossy(&output.stderr)
                .chars()
                .take(300)
                .collect(),
        ));
    }
    let meta = tokio::fs::metadata(path).await.ok();
    if !meta.map(|m| m.len() > 0).unwrap_or(false) {
        return Err(AppError::ToolExecution("截图失败：没有生成图片".into()));
    }
    Ok(())
}

/// 按时间点抓取画面，对应 `shots.capture`。
pub async fn capture(
    state: &AppState,
    url: &str,
    timestamps: &[f64],
    refresh: bool,
    mut progress: impl FnMut(usize, usize),
) -> AppResult<Vec<Value>> {
    let mut points: Vec<f64> = Vec::new();
    for value in timestamps {
        let point = round2(*value);
        if point < 0.0 {
            continue;
        }
        if !points.contains(&point) {
            points.push(point);
        }
    }
    points.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    points.truncate(20);
    if points.is_empty() {
        return Ok(Vec::new());
    }

    let source = stream_url(state, url).await?;
    let safe_id: String = source
        .id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    let safe_id = if safe_id.is_empty() {
        "video".to_string()
    } else {
        safe_id
    };
    let outdir = format!("{ROOT}/{safe_id}");
    tokio::fs::create_dir_all(&outdir).await?;

    let mut out = Vec::new();
    for (i, point) in points.iter().enumerate() {
        let filename = format!("{}.jpg", (*point * 1000.0).round() as i64);
        let path = format!("{outdir}/{filename}");
        let mut success = tokio::fs::metadata(&path)
            .await
            .map(|m| m.len() > 0)
            .unwrap_or(false);
        let mut error = String::new();
        if refresh || !success {
            match grab(&source.input, *point, &path, source.referer.as_deref()).await {
                Ok(()) => {
                    success = tokio::fs::metadata(&path)
                        .await
                        .map(|m| m.len() > 0)
                        .unwrap_or(false)
                }
                Err(exc) => {
                    success = false;
                    error = exc.user_message();
                }
            }
        }
        out.push(json!({
            "success": success,
            "timestamp": point,
            "url": if success { format!("/static/shots/{safe_id}/{filename}") } else { String::new() },
            "filename": filename,
            "error": if error.is_empty() { Value::Null } else { Value::String(error) },
        }));
        progress(i + 1, points.len());
    }
    Ok(out)
}
