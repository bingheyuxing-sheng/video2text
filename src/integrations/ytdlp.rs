//! yt-dlp 子进程集成：元信息解析、字幕兜底、音频下载。
//! 对齐 `core/extractor.py` 的 `_from_ytdlp` / `_fetch_audio`。

use serde_json::{json, Value};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::domain::subtitle;
use crate::error::{AppError, AppResult};
use crate::integrations::UA;

fn tool_error(raw: &str) -> String {
    if raw.contains("No space left") || raw.contains("Errno 28") || raw.contains("ENOSPC") {
        return "临时磁盘已满，音频没法保存。请重试这一集。".into();
    }
    raw.trim().chars().take(240).collect()
}

fn scratch_env(cmd: &mut Command, dir: &std::path::Path) {
    cmd.env("TMPDIR", dir);
    cmd.env("TEMP", dir);
    cmd.env("TMP", dir);
}

/// 运行 yt-dlp 并收集 stdout（带超时与输出上限）。
async fn run_ytdlp(args: &[String], timeout_secs: u64) -> AppResult<String> {
    let scratch = crate::util::scratch_dir();
    let mut cmd = Command::new("yt-dlp");
    scratch_env(&mut cmd, &scratch);
    cmd.args(["-P", &format!("temp:{}", scratch.display())])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = tokio::time::timeout(Duration::from_secs(timeout_secs), cmd.output())
        .await
        .map_err(|_| AppError::Timeout("yt-dlp 执行超时".into()))?
        .map_err(|e| AppError::ToolExecution(format!("无法运行 yt-dlp: {e}")))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(AppError::ToolExecution(tool_error(&err)));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn referer_of(url: &str) -> &'static str {
    match crate::urlnorm::platform_of(url) {
        "bilibili" => "https://www.bilibili.com",
        _ => "https://www.douyin.com/",
    }
}

fn cookie_domain(url: &str) -> &'static str {
    match crate::urlnorm::platform_of(url) {
        "bilibili" => ".bilibili.com",
        _ => ".douyin.com",
    }
}

fn base_args(url: &str) -> Vec<String> {
    vec![
        "--no-warnings".into(),
        "--no-playlist".into(),
        "--socket-timeout".into(),
        "20".into(),
        "--user-agent".into(),
        UA.into(),
        "--referer".into(),
        referer_of(url).into(),
    ]
}

/// 把浏览器 Cookie 写成 Netscape 文件（按目标域名）。
async fn cookie_file(cookie: &str, domain: &str, tmp: &str) -> AppResult<std::path::PathBuf> {
    let mut lines = vec!["# Netscape HTTP Cookie File".to_string()];
    for part in cookie.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((name, value)) = part.split_once('=') else {
            continue;
        };
        lines.push(format!(
            "{domain}\tTRUE\t/\tFALSE\t0\t{}\t{}",
            name.trim(),
            value.trim()
        ));
    }
    let path = std::path::Path::new(tmp).join("cookies.txt");
    tokio::fs::write(&path, lines.join("\n") + "\n").await?;
    Ok(path)
}

/// 解析链接信息（不下载）。
pub async fn extract_info(url: &str, cookie: &str) -> AppResult<Value> {
    crate::netguard::ensure_video_page(url)?;
    let mut args = base_args(url);
    args.push("--skip-download".into());
    args.push("-J".into());
    // cookie 文件含明文凭据，放在 TempDir 里，函数结束即删除。
    let mut cookie_tmp: Option<tempfile::TempDir> = None;
    if !cookie.is_empty() {
        let tmp = crate::util::work_tempdir().map_err(|e| AppError::Internal(e.to_string()))?;
        let file = cookie_file(cookie, cookie_domain(url), &tmp.path().to_string_lossy()).await?;
        args.push("--cookies".into());
        args.push(file.to_string_lossy().into_owned());
        if crate::urlnorm::platform_of(url) != "bilibili" {
            args.push("--impersonate".into());
            args.push("chrome".into());
        }
        cookie_tmp = Some(tmp);
    }
    args.push(url.to_string());
    let out = run_ytdlp(&args, 90).await?;
    drop(cookie_tmp);
    let mut info: Value = serde_json::from_str(&out)
        .map_err(|_| AppError::ToolExecution("yt-dlp 未能解析该链接".into()))?;
    if let Some(Value::Array(entries)) = info.get("entries").cloned() {
        if let Some(first) = entries.into_iter().find(|e| !e.is_null()) {
            info = first;
        }
    }
    Ok(info)
}

fn pick_caption(map: &Value) -> Option<(String, Vec<Value>)> {
    let map = map.as_object()?;
    if map.is_empty() {
        return None;
    }
    for lang in ["zh-Hans", "zh-CN", "zh", "zh-Hant", "zh-TW", "en", "en-US"] {
        for (key, tracks) in map {
            if key == lang || key.starts_with(&format!("{lang}-")) {
                return Some((key.clone(), tracks.as_array().cloned().unwrap_or_default()));
            }
        }
    }
    let (key, tracks) = map.iter().next()?;
    Some((key.clone(), tracks.as_array().cloned().unwrap_or_default()))
}

/// 从 yt-dlp 信息构造内容对象，对应 `extractor._from_ytdlp`。
pub async fn from_ytdlp(url: &str, cookie: &str) -> AppResult<Value> {
    let info = extract_info(url, cookie).await?;
    let mut subtitles: Vec<Value> = Vec::new();
    let mut source = String::new();
    let sub_map = info.get("subtitles").cloned().unwrap_or(Value::Null);
    let auto_map = info
        .get("automatic_captions")
        .cloned()
        .unwrap_or(Value::Null);
    let chosen = pick_caption(&sub_map).or_else(|| pick_caption(&auto_map));
    if let Some((lang, mut tracks)) = chosen {
        tracks.sort_by_key(|t| {
            if t.get("ext").and_then(Value::as_str) == Some("json3") {
                0
            } else {
                1
            }
        });
        if let Some(track) = tracks.first() {
            let track_url = track
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let ext = track
                .get("ext")
                .and_then(Value::as_str)
                .unwrap_or("vtt")
                .to_string();
            if let Ok(rows) = download_caption(&track_url, &ext).await {
                subtitles = rows;
                source = if url.contains("youtube") {
                    format!("youtube:{lang}")
                } else {
                    format!("caption:{lang}")
                };
            }
        }
    }

    let mut chapters: Vec<Value> = Vec::new();
    if let Some(Value::Array(chs)) = info.get("chapters") {
        for ch in chs {
            chapters.push(json!({
                "start": ch.get("start_time").and_then(Value::as_f64).unwrap_or_default(),
                "end": ch.get("end_time").and_then(Value::as_f64).unwrap_or_default(),
                "title": ch.get("title").and_then(Value::as_str).unwrap_or(""),
                "imgUrl": "",
            }));
        }
    }

    let description: String = info
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(2000)
        .collect();

    Ok(json!({
        "url": info.get("webpage_url").and_then(Value::as_str).unwrap_or(url),
        "platform": crate::urlnorm::platform_of(url),
        "videoId": info.get("id").map(|v| v.to_string()).unwrap_or_default(),
        "title": info.get("title").and_then(Value::as_str).unwrap_or(""),
        "cover": info.get("thumbnail").and_then(Value::as_str).unwrap_or(""),
        "author": info.get("uploader").and_then(Value::as_str)
            .or_else(|| info.get("channel").and_then(Value::as_str))
            .unwrap_or(""),
        "duration": info.get("duration").and_then(Value::as_i64).unwrap_or_default(),
        "publishedDate": info.get("upload_date").and_then(Value::as_str).unwrap_or(""),
        "description": description,
        "chapters": chapters,
        "subtitles": subtitles,
        "subtitleSource": source,
        "playUrl": info.get("url").and_then(Value::as_str).unwrap_or(""),
    }))
}

async fn download_caption(url: &str, ext: &str) -> AppResult<Vec<Value>> {
    if url.is_empty() {
        return Ok(Vec::new());
    }
    crate::netguard::ensure_public_http(url).await?;
    let client = reqwest::Client::builder()
        .user_agent(UA)
        .build()
        .map_err(|e| AppError::Internal(e.to_string()))?;
    let resp = client
        .get(url)
        .timeout(Duration::from_secs(30))
        .send()
        .await?
        .error_for_status()?;
    let text = resp.text().await?;
    let rows = if ext == "json3" || text.trim_start().starts_with('{') {
        subtitle::parse_json3(&text)
    } else {
        subtitle::parse_vtt(&text)
    };
    Ok(rows.iter().map(|s| s.to_json()).collect())
}

/// 下载最佳音轨到 tmp 目录，返回文件路径。
pub async fn fetch_audio(url: &str, cookie: &str, tmp: &str) -> AppResult<String> {
    crate::netguard::ensure_video_page(url)?;
    let mut args = base_args(url);
    args.push("-f".into());
    args.push("bestaudio/best".into());
    args.push("-o".into());
    args.push(format!("{tmp}/audio.%(ext)s"));
    if !cookie.is_empty() {
        let file = cookie_file(cookie, cookie_domain(url), tmp).await?;
        args.push("--cookies".into());
        args.push(file.to_string_lossy().into_owned());
        if crate::urlnorm::platform_of(url) != "bilibili" {
            args.push("--impersonate".into());
            args.push("chrome".into());
        }
    }
    args.push(url.to_string());
    run_ytdlp(&args, 600).await?;
    // 找到实际落盘文件
    let mut entries = tokio::fs::read_dir(tmp).await?;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("audio.") {
            return Ok(entry.path().to_string_lossy().into_owned());
        }
    }
    Err(AppError::ToolExecution("yt-dlp 未产出音频文件".into()))
}

/// 直接从音频 URL 拉流并转成 16kHz 单声道 WAV，省掉先落盘再转码的一趟。
pub async fn url_to_wav(
    src_url: &str,
    dst: &str,
    referer: &str,
    extra_headers: &str,
) -> AppResult<()> {
    crate::netguard::ensure_public_http(src_url).await?;
    let mut cmd = Command::new("ffmpeg");
    scratch_env(&mut cmd, &crate::util::scratch_dir());
    cmd.arg("-y")
        .arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-user_agent")
        .arg(UA)
        .arg("-referer")
        .arg(referer);
    if !extra_headers.is_empty() {
        cmd.arg("-headers").arg(extra_headers);
    }
    cmd.args([
        "-i", src_url, "-vn", "-ac", "1", "-ar", "16000", "-f", "wav", dst,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    let output = tokio::time::timeout(Duration::from_secs(600), cmd.output())
        .await
        .map_err(|_| AppError::Timeout("音频拉取超时".into()))?
        .map_err(|e| AppError::ToolExecution(format!("无法运行 ffmpeg: {e}")))?;
    if !output.status.success() {
        return Err(AppError::ToolExecution(tool_error(
            &String::from_utf8_lossy(&output.stderr),
        )));
    }
    Ok(())
}

/// 用 ffmpeg 转成 16kHz 单声道 WAV。
pub async fn to_wav(src: &str, dst: &str) -> AppResult<()> {
    let mut cmd = Command::new("ffmpeg");
    scratch_env(&mut cmd, &crate::util::scratch_dir());
    let output = cmd
        .args([
            "-y", "-i", src, "-vn", "-ac", "1", "-ar", "16000", "-f", "wav", dst,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(|e| AppError::ToolExecution(format!("无法运行 ffmpeg: {e}")))?;
    if !output.status.success() {
        return Err(AppError::ToolExecution(tool_error(
            &String::from_utf8_lossy(&output.stderr),
        )));
    }
    Ok(())
}

/// ffprobe 探测时长。
pub async fn probe_duration(path: &str) -> f64 {
    let ok = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=nw=1:nk=1",
            path,
        ])
        .stdin(Stdio::null())
        .output()
        .await;
    match ok {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .trim()
            .parse()
            .unwrap_or(0.0),
        _ => 0.0,
    }
}

/// 生成 Netscape cookie 文件供外部工具使用（B 站域）。
pub async fn bili_cookie_file(cookie: &str, tmp: &str) -> AppResult<Option<std::path::PathBuf>> {
    if cookie.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(cookie_file(cookie, ".bilibili.com", tmp).await?))
}

// 保留给未来复用的写入接口（避免 dead_code 警告扩散）
#[allow(dead_code)]
async fn write_text(path: &std::path::Path, text: &str) -> AppResult<()> {
    let mut fh = tokio::fs::File::create(path).await?;
    fh.write_all(text.as_bytes()).await?;
    Ok(())
}
