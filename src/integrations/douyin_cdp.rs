//! 抖音原片下载：无头 Chrome 打开作品页，用 CDP 监听真实媒体请求。
//! 网页播放器的 `video.src` 是 blob，页面里没有可保存的 mp4 直链。
//! 流程对齐 `douyin-dl.mjs`：短链解析 → 确保调试端口 → 播放并嗅探 →
//! 按页面时长挑选正片 → 非 H.264 时转码。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::{connect_async, tungstenite::Message};

use crate::config::Settings;
use crate::error::{AppError, AppResult};
use crate::integrations::UA;

const MIN_VIDEO_BYTES: u64 = 30_000;
/// 单条 CDP 指令的等待上限。
const CDP_CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// 打开作品页后等页面脚本启动的时间。
const PAGE_SETTLE: Duration = Duration::from_secs(6);
/// 轮询媒体请求的间隔与轮数。
const MEDIA_POLL_INTERVAL: Duration = Duration::from_millis(1500);
const MEDIA_POLL_ROUNDS: usize = 24;
/// 抓到画面后再等音轨出现的宽限时间。
const AUDIO_GRACE: Duration = Duration::from_secs(2);

/// CDP 请求 id → 等待响应的通道。
type Pending = Arc<Mutex<HashMap<i64, oneshot::Sender<Result<Value, String>>>>>;

#[derive(Debug, Clone)]
pub struct Target {
    pub id: String,
    pub note: bool,
}

struct Call {
    id: i64,
    method: String,
    params: Value,
}

pub async fn resolve_target(url: &str) -> AppResult<Target> {
    if let Some(target) = extract_target(url) {
        return Ok(target);
    }
    let expanded =
        crate::netguard::follow_platform(url, &["douyin.com", "iesdouyin.com"], UA).await?;
    extract_target(&expanded)
        .ok_or_else(|| AppError::NotFound("解析不到作品 ID，链接可能失效".into()))
}

fn target_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?i)(share/note|note|video)/(\d{15,})").unwrap())
}

fn modal_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?i)modal_id=(\d{15,})").unwrap())
}

pub fn extract_target(text: &str) -> Option<Target> {
    if let Some(caps) = target_re().captures(text) {
        let kind = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let id = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        if !id.is_empty() {
            return Some(Target {
                id: id.to_string(),
                note: kind.to_lowercase().contains("note"),
            });
        }
    }
    modal_re().captures(text).and_then(|caps| {
        caps.get(1).map(|m| Target {
            id: m.as_str().to_string(),
            note: false,
        })
    })
}

fn scratch_dir() -> PathBuf {
    let base = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let dir = base.join("data/tmp");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn cdp_http() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .no_proxy()
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

fn cdp_base(settings: &Settings) -> String {
    let raw = settings.douyin_cdp.trim().trim_end_matches('/');
    if raw.is_empty() {
        "http://127.0.0.1:18801".into()
    } else {
        raw.to_string()
    }
}

fn cdp_port(base: &str) -> String {
    url::Url::parse(base)
        .ok()
        .and_then(|u| u.port())
        .map(|p| p.to_string())
        .unwrap_or_else(|| "18801".into())
}

async fn cdp_up(http: &reqwest::Client, base: &str) -> bool {
    http.get(format!("{base}/json/version"))
        .send()
        .await
        .map(|resp| resp.status().is_success())
        .unwrap_or(false)
}

fn find_chrome(settings: &Settings) -> Option<String> {
    let explicit = settings.douyin_chrome.trim();
    if !explicit.is_empty() && Path::new(explicit).is_file() {
        return Some(explicit.to_string());
    }
    for name in [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
    ] {
        if let Some(path) = crate::util::find_in_path(name) {
            return Some(path.to_string_lossy().into_owned());
        }
    }
    playwright_chrome()
}

fn playwright_chrome() -> Option<String> {
    let home = std::env::var("HOME").ok()?;
    let root = PathBuf::from(home).join(".cache/ms-playwright");
    let mut hits: Vec<(u32, PathBuf)> = Vec::new();
    for ent in std::fs::read_dir(&root).ok()?.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        let Some(ver) = name.strip_prefix("chromium-") else {
            continue;
        };
        let Ok(ver) = ver.parse::<u32>() else {
            continue;
        };
        let chrome = ent.path().join("chrome-linux64/chrome");
        if chrome.is_file() {
            hits.push((ver, chrome));
        }
    }
    hits.sort_by_key(|(ver, _)| *ver);
    hits.pop()
        .map(|(_, path)| path.to_string_lossy().into_owned())
}

/// Chrome 用户数据目录。空字符串走默认位置 `data/dy-chrome-profile`；不创建目录。
pub fn profile_path_from(custom: &str) -> PathBuf {
    let custom = custom.trim();
    if custom.is_empty() {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("data/dy-chrome-profile")
    } else {
        PathBuf::from(custom)
    }
}

fn profile_dir(settings: &Settings) -> PathBuf {
    let path = profile_path_from(&settings.douyin_profile);
    let _ = std::fs::create_dir_all(&path);
    std::fs::canonicalize(&path).unwrap_or(path)
}

fn start_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

async fn ensure_cdp(settings: &Settings, http: &reqwest::Client) -> AppResult<()> {
    let base = cdp_base(settings);
    if cdp_up(http, &base).await {
        return Ok(());
    }
    let _guard = start_lock().lock().await;
    if cdp_up(http, &base).await {
        return Ok(());
    }
    let chrome = find_chrome(settings).ok_or_else(|| {
        AppError::ToolExecution(
            "浏览器不可用。请安装 Chrome/Chromium，或在 .env 设置 DY_CHROME".into(),
        )
    })?;
    let profile = profile_dir(settings);
    let log_path = scratch_dir().join("chrome-cdp.log");
    let log = std::fs::File::create(&log_path).ok();
    let mut cmd = Command::new(&chrome);
    cmd.args([
        "--headless=new",
        &format!("--remote-debugging-port={}", cdp_port(&base)),
        "--remote-debugging-address=127.0.0.1",
        &format!("--user-data-dir={}", profile.display()),
        "--no-sandbox",
        "--disable-gpu",
        "--disable-dev-shm-usage",
        "--no-first-run",
        "--mute-audio",
        "--window-size=1280,1600",
        "about:blank",
    ])
    .env("TMPDIR", scratch_dir())
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .kill_on_drop(false);
    if let Some(log) = log {
        cmd.stderr(log);
    } else {
        cmd.stderr(std::process::Stdio::null());
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| AppError::ToolExecution(format!("浏览器不可用: {e}")))?;
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    for _ in 0..24 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        if cdp_up(http, &base).await {
            return Ok(());
        }
    }
    let tail = std::fs::read_to_string(&log_path)
        .unwrap_or_default()
        .chars()
        .rev()
        .take(400)
        .collect::<String>()
        .chars()
        .rev()
        .collect::<String>();
    let tail = tail.trim();
    if tail.is_empty() {
        Err(AppError::ToolExecution("浏览器不可用".into()))
    } else {
        Err(AppError::ToolExecution(format!("浏览器不可用。{tail}")))
    }
}

fn is_audio(mime: &str, url: &str) -> bool {
    if url.starts_with("blob:") || url.starts_with("data:") {
        return false;
    }
    mime.starts_with("audio/")
        || url.contains("media-audio")
        || url.contains("mime_type=audio")
        || url.contains("audio/tos")
}

fn video_url(mime: &str, url: &str) -> bool {
    if url.starts_with("blob:") || url.starts_with("data:") || is_audio(mime, url) {
        return false;
    }
    mime.starts_with("video/") || regex_hit(url)
}

struct MediaHits {
    video: Vec<String>,
    audio: Vec<String>,
}

fn regex_hit(url: &str) -> bool {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"douyinvod|video/tos|\.mp4").unwrap());
    re.is_match(url)
}

fn cookie_list(raw: &str) -> Vec<Value> {
    const SKIP: &[&str] = &[
        "path", "domain", "expires", "max-age", "samesite", "priority", "secure", "httponly",
    ];
    let mut out = Vec::new();
    for part in raw.split(';') {
        let Some((name, value)) = part.trim().split_once('=') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() || SKIP.iter().any(|s| name.eq_ignore_ascii_case(s)) {
            continue;
        }
        out.push(json!({
            "name": name,
            "value": value.trim(),
            "domain": ".douyin.com",
            "path": "/",
            "secure": true,
        }));
    }
    out
}

struct Capture {
    urls: Vec<String>,
    audio_urls: Vec<String>,
    title: String,
    author: String,
    cover: String,
    duration: f64,
}

async fn capture_media(settings: &Settings, aweme_id: &str) -> AppResult<Capture> {
    let http = cdp_http();
    ensure_cdp(settings, &http).await?;
    let base = cdp_base(settings);
    let blank =
        percent_encoding::utf8_percent_encode("about:blank", percent_encoding::NON_ALPHANUMERIC);
    let opened = open_tab(&http, &base, &blank.to_string()).await?;
    let ws_url = opened
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let tab_id = opened
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if ws_url.is_empty() {
        return Err(AppError::ToolExecution("浏览器没有返回调试通道".into()));
    }

    let result = async {
        let (ws, _) = connect_async(&ws_url).await.map_err(|e| {
            AppError::ToolExecution(format!("无法连接浏览器调试端口: {e}"))
        })?;
        let (mut write, mut read) = ws.split();
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let urls: Arc<Mutex<MediaHits>> = Arc::new(Mutex::new(MediaHits {
            video: Vec::new(),
            audio: Vec::new(),
        }));
        let (tx, mut rx) = mpsc::unbounded_channel::<Call>();
        let pending_task = pending.clone();
        let urls_task = urls.clone();
        let driver = tokio::spawn(async move {
            loop {
                tokio::select! {
                    cmd = rx.recv() => {
                        let Some(call) = cmd else { break };
                        let body = json!({
                            "id": call.id,
                            "method": call.method,
                            "params": call.params,
                        });
                        if write
                            .send(Message::Text(body.to_string().into()))
                            .await
                            .is_err()
                        {
                            if let Some(reply) = pending_task.lock().ok().and_then(|mut g| g.remove(&call.id)) {
                                let _ = reply.send(Err("浏览器连接中断".into()));
                            }
                            break;
                        }
                    }
                    msg = read.next() => {
                        match msg {
                            Some(Ok(Message::Ping(payload))) => {
                                let _ = write.send(Message::Pong(payload)).await;
                            }
                            Some(Ok(Message::Text(text))) => {
                                handle_cdp_text(&text, &pending_task, &urls_task);
                            }
                            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                            _ => {}
                        }
                    }
                }
            }
        });

        let mut seq = 0i64;
        let call = |seq: &mut i64, tx: &mpsc::UnboundedSender<Call>, method: &str, params: Value| {
            *seq += 1;
            let id = *seq;
            let (reply_tx, reply_rx) = oneshot::channel();
            if let Ok(mut guard) = pending.lock() {
                guard.insert(id, reply_tx);
            }
            let _ = tx.send(Call {
                id,
                method: method.to_string(),
                params,
            });
            reply_rx
        };

        let wait = |rx: oneshot::Receiver<Result<Value, String>>, id: i64, pending: Pending| async move {
            match tokio::time::timeout(CDP_CALL_TIMEOUT, rx).await {
                Ok(Ok(Ok(value))) => Ok(value),
                Ok(Ok(Err(message))) => Err(AppError::ToolExecution(message)),
                _ => {
                    if let Ok(mut guard) = pending.lock() {
                        guard.remove(&id);
                    }
                    Err(AppError::Timeout("浏览器指令超时".into()))
                }
            }
        };

        let rx1 = call(
            &mut seq,
            &tx,
            "Network.enable",
            json!({ "maxTotalBufferSize": 200 * 1024 * 1024 }),
        );
        wait(rx1, seq, pending.clone()).await?;
        let rx2 = call(&mut seq, &tx, "Page.enable", json!({}));
        wait(rx2, seq, pending.clone()).await?;
        let cookies = cookie_list(&settings.douyin_cookie);
        if !cookies.is_empty() {
            let rx_cookie = call(
                &mut seq,
                &tx,
                "Network.setCookies",
                json!({ "cookies": cookies }),
            );
            let _ = wait(rx_cookie, seq, pending.clone()).await;
        }
        let page = format!("https://www.douyin.com/video/{aweme_id}");
        let rx3 = call(&mut seq, &tx, "Page.navigate", json!({ "url": page }));
        wait(rx3, seq, pending.clone()).await?;
        tokio::time::sleep(PAGE_SETTLE).await;
        let rx4 = call(
            &mut seq,
            &tx,
            "Runtime.evaluate",
            json!({
                "expression": "(()=>{const v=document.querySelector('video'); if(v){v.muted=true; v.play().catch(()=>{});} })()",
                "returnByValue": true,
            }),
        );
        let _ = wait(rx4, seq, pending.clone()).await;

        for _ in 0..MEDIA_POLL_ROUNDS {
            tokio::time::sleep(MEDIA_POLL_INTERVAL).await;
            let (videos, audios) = urls
                .lock()
                .map(|g| (g.video.len(), g.audio.len()))
                .unwrap_or((0, 0));
            if videos > 0 {
                tokio::time::sleep(AUDIO_GRACE).await;
                let audios_now = urls.lock().map(|g| g.audio.len()).unwrap_or(audios);
                if audios_now == 0 && audios == 0 {
                    tokio::time::sleep(AUDIO_GRACE).await;
                }
                break;
            }
        }

        let rx_meta = call(
            &mut seq,
            &tx,
            "Runtime.evaluate",
            json!({
                "expression": "(()=>{const v=document.querySelector('video');const m=s=>document.querySelector('meta[property=\"'+s+'\"]')?.content||'';const author=((document.querySelector('[data-e2e=\"video-author-name\"]')?.innerText||'').split('\\n')[0]||'').trim();return JSON.stringify({title:document.title||m('og:title')||'',author,cover:(v&&v.poster)||m('og:image')||'',duration:v&&isFinite(v.duration)?v.duration:0});})()",
                "returnByValue": true,
            }),
        );
        let meta_raw = wait(rx_meta, seq, pending.clone())
            .await
            .ok()
            .and_then(|v| eval_string(&v))
            .unwrap_or_default();
        let meta: Value = serde_json::from_str(&meta_raw).unwrap_or(Value::Null);
        let title = meta
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let author = meta
            .get("author")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let cover = meta
            .get("cover")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let duration = meta
            .get("duration")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && *n > 0.0)
            .unwrap_or(0.0);
        drop(tx);
        let _ = driver.await;
        let (found, audio) = urls
            .lock()
            .map(|g| (g.video.clone(), g.audio.clone()))
            .unwrap_or_default();
        Ok::<Capture, AppError>(Capture {
            urls: found,
            audio_urls: audio,
            title,
            author,
            cover,
            duration,
        })
    }
    .await;

    if !tab_id.is_empty() {
        let _ = http.get(format!("{base}/json/close/{tab_id}")).send().await;
    }
    result
}

async fn open_tab(http: &reqwest::Client, base: &str, blank: &str) -> AppResult<Value> {
    let url = format!("{base}/json/new?{blank}");
    let put = http.put(&url).send().await;
    if let Ok(resp) = put {
        if resp.status().is_success() {
            if let Ok(value) = resp.json::<Value>().await {
                if value.get("webSocketDebuggerUrl").is_some() {
                    return Ok(value);
                }
            }
        }
    }
    let resp = http.get(&url).send().await?;
    let value = resp.json::<Value>().await?;
    if value.get("webSocketDebuggerUrl").is_none() {
        return Err(AppError::ToolExecution("浏览器无法新建标签页".into()));
    }
    Ok(value)
}

fn handle_cdp_text(text: &str, pending: &Pending, urls: &Arc<Mutex<MediaHits>>) {
    let Ok(msg) = serde_json::from_str::<Value>(text) else {
        return;
    };
    if let Some(id) = msg.get("id").and_then(Value::as_i64) {
        let reply = pending.lock().ok().and_then(|mut guard| guard.remove(&id));
        if let Some(reply) = reply {
            if let Some(err) = msg.get("error") {
                let message = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("浏览器指令失败");
                let _ = reply.send(Err(message.to_string()));
            } else {
                let _ = reply.send(Ok(msg.get("result").cloned().unwrap_or(Value::Null)));
            }
        }
        return;
    }
    if msg.get("method").and_then(Value::as_str) != Some("Network.responseReceived") {
        return;
    }
    let Some(response) = msg.pointer("/params/response") else {
        return;
    };
    let mime = response
        .get("mimeType")
        .and_then(Value::as_str)
        .unwrap_or("");
    let url = response.get("url").and_then(Value::as_str).unwrap_or("");
    if url.is_empty() {
        return;
    }
    let audio = is_audio(mime, url);
    if !audio && !video_url(mime, url) {
        return;
    }
    if let Ok(mut guard) = urls.lock() {
        let bucket = if audio {
            &mut guard.audio
        } else {
            &mut guard.video
        };
        if !bucket.iter().any(|item| item == url) {
            bucket.push(url.to_string());
        }
    }
}

fn eval_string(result: &Value) -> Option<String> {
    result
        .pointer("/result/value")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|s| !s.is_empty())
}

async fn probe_duration(path: &str) -> f64 {
    let Ok(output) = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=nw=1:nk=1",
            path,
        ])
        .env("TMPDIR", scratch_dir())
        .output()
        .await
    else {
        return 0.0;
    };
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .unwrap_or(0.0)
}

async fn probe_codec(path: &str) -> String {
    let Ok(output) = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name",
            "-of",
            "default=nw=1:nk=1",
            path,
        ])
        .env("TMPDIR", scratch_dir())
        .output()
        .await
    else {
        return String::new();
    };
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

async fn download_one(http: &reqwest::Client, url: &str, path: &Path) -> AppResult<u64> {
    crate::netguard::ensure_public_http(url).await?;
    let resp = http
        .get(url)
        .header("user-agent", UA)
        .header("referer", "https://www.douyin.com/")
        .timeout(Duration::from_secs(600))
        .send()
        .await?
        .error_for_status()?;
    let mut file = tokio::fs::File::create(path).await?;
    let mut stream = std::pin::pin!(resp.bytes_stream());
    let mut size = 0u64;
    while let Some(chunk) = futures_util::TryStreamExt::try_next(&mut stream).await? {
        file.write_all(&chunk).await?;
        size += chunk.len() as u64;
    }
    file.flush().await?;
    Ok(size)
}

struct Best {
    path: PathBuf,
    duration: f64,
    score: f64,
}

async fn download_best(
    http: &reqwest::Client,
    urls: &[String],
    dest: &Path,
    dom_duration: f64,
) -> AppResult<f64> {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let _ = tokio::fs::create_dir_all(parent).await;
    let mut best: Option<Best> = None;
    for (i, url) in urls.iter().take(5).enumerate() {
        let cand = parent.join(format!(".cand_{i}.mp4"));
        let size = match download_one(http, url, &cand).await {
            Ok(size) => size,
            Err(_) => {
                let _ = tokio::fs::remove_file(&cand).await;
                continue;
            }
        };
        if size < MIN_VIDEO_BYTES {
            let _ = tokio::fs::remove_file(&cand).await;
            continue;
        }
        let duration = probe_duration(&cand.to_string_lossy()).await;
        let score = if dom_duration > 0.0 {
            (duration - dom_duration).abs()
        } else {
            -(size as f64)
        };
        let replace = best.as_ref().map(|item| score < item.score).unwrap_or(true);
        if replace {
            if let Some(prev) = best.take() {
                let _ = tokio::fs::remove_file(prev.path).await;
            }
            best = Some(Best {
                path: cand,
                duration,
                score,
            });
        } else {
            let _ = tokio::fs::remove_file(&cand).await;
        }
    }
    let Some(best) = best else {
        return Err(AppError::ExternalService(
            "下载失败（候选流都不可用）".into(),
        ));
    };
    if dest.exists() {
        let _ = tokio::fs::remove_file(dest).await;
    }
    tokio::fs::rename(&best.path, dest)
        .await
        .map_err(|e| AppError::Internal(format!("无法保存视频文件: {e}")))?;
    transcode_if_needed(dest).await;
    Ok(best.duration)
}

async fn transcode_if_needed(dest: &Path) {
    let codec = probe_codec(&dest.to_string_lossy()).await;
    if codec.is_empty() || codec == "h264" {
        return;
    }
    let tmp = dest.with_extension("h264.mp4");
    let Ok(output) = tokio::time::timeout(
        Duration::from_secs(300),
        Command::new("ffmpeg")
            .args([
                "-y",
                "-v",
                "error",
                "-i",
                &dest.to_string_lossy(),
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-crf",
                "23",
                "-c:a",
                "aac",
                "-movflags",
                "+faststart",
            ])
            .arg(&tmp)
            .env("TMPDIR", scratch_dir())
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    else {
        let _ = tokio::fs::remove_file(&tmp).await;
        return;
    };
    if output.map(|out| out.status.success()).unwrap_or(false) {
        let _ = tokio::fs::rename(&tmp, dest).await;
    } else {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
}

fn query_num(url: &str, key: &str) -> i64 {
    let Some(query) = url
        .split_once('?')
        .map(|(_, q)| q.split('#').next().unwrap_or(q))
    else {
        return 0;
    };
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        if k == key {
            return v.parse().unwrap_or(0);
        }
    }
    0
}

/// 多个清晰度里优先码率最高的直链。同一码率保留较晚出现的那条，通常才是正片。
fn best_play_url(urls: &[String]) -> String {
    urls.iter()
        .rev()
        .max_by_key(|url| query_num(url, "br").max(query_num(url, "bt")))
        .cloned()
        .unwrap_or_default()
}

fn clean_title(raw: &str) -> String {
    raw.trim()
        .trim_end_matches("- 抖音")
        .trim()
        .chars()
        .take(80)
        .collect()
}

/// 打开作品页，返回标题、作者、封面和可立刻拉取的视频直链。直链有时效，调用方应马上使用。
pub async fn probe(settings: &Settings, url: &str) -> AppResult<Value> {
    let target = resolve_target(url).await?;
    if target.note {
        return Err(AppError::UnsupportedPlatform(
            "这是抖音图文笔记，当前只支持视频".into(),
        ));
    }
    let captured = capture_media(settings, &target.id).await?;
    let title = clean_title(&captured.title);
    if title.is_empty() && captured.urls.is_empty() {
        return Err(AppError::ExternalService(
            "页面没加载出内容（可能被风控）".into(),
        ));
    }
    if title.is_empty() {
        return Err(AppError::NotFound("打开了抖音页面，但没有读到标题".into()));
    }
    Ok(json!({
        "url": format!("https://www.douyin.com/video/{}", target.id),
        "platform": "douyin",
        "videoId": target.id,
        "title": title,
        "cover": captured.cover,
        "author": captured.author.trim(),
        "duration": captured.duration.round() as i64,
        "publishedDate": "",
        "description": "",
        "chapters": [],
        "subtitles": [],
        "subtitleSource": "",
        "playUrl": best_play_url(&captured.urls),
        "audioUrl": best_play_url(&captured.audio_urls),
    }))
}

pub struct Saved {
    pub id: String,
    pub title: String,
    pub duration: f64,
}

pub async fn file_has_audio(path: &Path) -> bool {
    let Ok(output) = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "a:0",
            "-show_entries",
            "stream=codec_type",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(path)
        .env("TMPDIR", scratch_dir())
        .output()
        .await
    else {
        return false;
    };
    String::from_utf8_lossy(&output.stdout).contains("audio")
}

/// 抖音网页把画面和声音拆成两条流。画面文件没有音轨时，把音轨合并进去。
async fn mux_audio(http: &reqwest::Client, audio_url: &str, dest: &Path) -> AppResult<()> {
    if audio_url.is_empty() || file_has_audio(dest).await {
        return Ok(());
    }
    let audio_path = dest.with_extension("audio.m4a");
    let size = download_one(http, audio_url, &audio_path).await?;
    if size < 8_000 {
        let _ = tokio::fs::remove_file(&audio_path).await;
        return Err(AppError::ExternalService("音轨太小".into()));
    }
    let tmp = dest.with_extension("mux.mp4");
    let output = Command::new("ffmpeg")
        .args(["-y", "-v", "error", "-i"])
        .arg(dest)
        .arg("-i")
        .arg(&audio_path)
        .args(["-c", "copy", "-movflags", "+faststart", "-shortest"])
        .arg(&tmp)
        .env("TMPDIR", scratch_dir())
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|e| AppError::ToolExecution(format!("无法合并音轨: {e}")))?;
    let _ = tokio::fs::remove_file(&audio_path).await;
    if !output.status.success() {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(AppError::ToolExecution(
            String::from_utf8_lossy(&output.stderr)
                .chars()
                .take(300)
                .collect(),
        ));
    }
    tokio::fs::rename(&tmp, dest)
        .await
        .map_err(|e| AppError::Internal(format!("无法保存带声音的视频: {e}")))?;
    Ok(())
}

/// 把抖音视频原片写到 `dest`（mp4）。直链只在浏览器当次播放时有效，抓到后立刻下载。
/// 先写到同目录的临时文件，全部完成后再换名，避免多个请求同时写同一个文件互相覆盖。
pub async fn save_video(
    settings: &Settings,
    http: &reqwest::Client,
    url: &str,
    dest: &Path,
) -> AppResult<Saved> {
    let target = resolve_target(url).await?;
    if target.note {
        return Err(AppError::UnsupportedPlatform(
            "这是抖音图文笔记，当前只下载视频原片".into(),
        ));
    }
    let captured = capture_media(settings, &target.id).await?;
    if captured.urls.is_empty() {
        return Err(AppError::ExternalService(
            "页面没加载出内容（可能被风控）".into(),
        ));
    }
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let stem = dest
        .file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "video".into());
    let work = parent.join(format!(
        ".{stem}.{}.save.mp4",
        uuid::Uuid::new_v4().simple()
    ));
    // 请求被取消时删掉半成品，别在 downloads 目录里留下没人认领的大文件。
    let mut guard = crate::util::TempFileGuard::new(work.clone());
    let duration: f64 = async {
        let duration = download_best(http, &captured.urls, &work, captured.duration).await?;
        let audio = best_play_url(&captured.audio_urls);
        let _ = mux_audio(http, &audio, &work).await;
        Ok::<f64, AppError>(duration)
    }
    .await?;
    if let Err(err) = tokio::fs::rename(&work, dest).await {
        return Err(AppError::Internal(format!("无法保存视频文件: {err}")));
    }
    guard.disarm();
    let title = clean_title(&captured.title);
    Ok(Saved {
        id: target.id,
        title,
        duration: if captured.duration > 0.0 {
            captured.duration
        } else {
            duration
        },
    })
}

#[cfg(test)]
mod tests {
    use super::extract_target;

    #[test]
    fn video_id_from_canonical_url() {
        let target = extract_target("https://www.douyin.com/video/7714570888321977635").unwrap();
        assert_eq!(target.id, "7714570888321977635");
        assert!(!target.note);
    }

    #[test]
    fn video_id_from_redirect_headers() {
        let headers = "HTTP/2 302\r\nlocation: https://www.douyin.com/video/7714570888321977635/?from=share\r\n";
        let target = extract_target(headers).unwrap();
        assert_eq!(target.id, "7714570888321977635");
        assert!(!target.note);
    }

    #[test]
    fn note_id() {
        let target =
            extract_target("https://www.douyin.com/share/note/1234567890123456789").unwrap();
        assert!(target.note);
        assert_eq!(target.id, "1234567890123456789");
    }
}
