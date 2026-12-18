//! 语音转写：云端 Whisper 优先，本地 whisper.cpp 兜底。
//! 对应 `core/extractor.py` 的 `_whisper_transcribe` / `_local_transcribe`。

use serde_json::{json, Value};
use tokio::sync::mpsc::UnboundedSender;
use unicode_normalization::UnicodeNormalization;

use crate::config::Settings;
use crate::domain::opts::round2;
use crate::error::{AppError, AppResult};
use crate::integrations::{bilibili, ytdlp};
use crate::services::Progress;
use crate::state::AppState;

/// 云端 Whisper：yt-dlp 取音频 → POST /audio/transcriptions。
pub async fn remote_whisper(
    state: &AppState,
    url: &str,
    cookie: &str,
    progress: Option<&UnboundedSender<Progress>>,
) -> AppResult<Vec<Value>> {
    let tmp = crate::util::work_tempdir().map_err(|e| AppError::Internal(e.to_string()))?;
    let audio = ytdlp::fetch_audio(url, cookie, &tmp.path().to_string_lossy()).await?;
    if let Some(tx) = progress {
        let _ = tx.send((52, "正在上传音频到云端转写…".into(), None));
    }
    let cfg = &state.settings;
    let base = cfg.openai_base_url.trim_end_matches('/').to_string();
    // 走 /audio/transcriptions 时同样是打模型服务：本地 whisper-server 只有一路算力。
    let local = crate::netguard::targets_local_host(&base);
    let _slot = crate::services::acquire_model_slot(state, local).await?;
    let file_bytes = tokio::fs::read(&audio).await?;
    let file_name = std::path::Path::new(&audio)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "audio.m4a".into());
    let part = reqwest::multipart::Part::bytes(file_bytes)
        .file_name(file_name)
        .mime_str("application/octet-stream")
        .map_err(|e| AppError::Internal(e.to_string()))?;
    let form = reqwest::multipart::Form::new()
        .part("file", part)
        .text("model", cfg.whisper_model.clone())
        .text("response_format", "verbose_json");
    let resp = state
        .http
        .post(format!("{base}/audio/transcriptions"))
        .bearer_auth(&cfg.openai_api_key)
        .multipart(form)
        .timeout(std::time::Duration::from_secs(600))
        .send()
        .await?
        .error_for_status()?;
    let data: Value = resp.json().await?;
    let mut out = Vec::new();
    if let Some(Value::Array(segs)) = data.get("segments") {
        for seg in segs {
            let start = seg.get("start").and_then(Value::as_f64).unwrap_or_default();
            let end = seg.get("end").and_then(Value::as_f64).unwrap_or_default();
            let text = seg.get("text").and_then(Value::as_str).unwrap_or("").trim();
            out.push(json!({ "start": round2(start), "end": round2(end), "text": text }));
        }
    }
    Ok(out)
}

/// 定位 whisper-cli：环境变量/配置 → 项目 bin/ → PATH。
pub fn whisper_cli_path(settings: &Settings) -> Option<String> {
    let configured = settings.whisper_cli.trim().to_string();
    if !configured.is_empty() {
        return Some(configured);
    }
    let local = "bin/whisper-cli";
    if std::path::Path::new(local).is_file() {
        return Some(local.to_string());
    }
    crate::util::tool_exists("whisper-cli").then(|| "whisper-cli".to_string())
}

/// 在 models/ 里按模型族找 ggml 文件：精确名优先，其次量化变体。
fn find_model_family(family: &str) -> Option<std::path::PathBuf> {
    let dir = std::path::Path::new("models");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };
    let wanted = format!("ggml-{family}.bin");
    let quantized = format!("ggml-{family}-");
    let mut quant_hit: Option<std::path::PathBuf> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("ggml-") || !name.ends_with(".bin") || name.contains("silero") {
            continue;
        }
        if name == wanted {
            return Some(entry.path());
        }
        if quant_hit.is_none() && name.starts_with(&quantized) {
            quant_hit = Some(entry.path());
        }
    }
    quant_hit
}

/// whisper-cli 是否链上了 CUDA 后端。有 3060 时用它跑更大的模型。
pub fn whisper_cuda_ready(settings: &Settings) -> bool {
    let Some(cli) = whisper_cli_path(settings) else {
        return false;
    };
    let Ok(out) = std::process::Command::new("ldd").arg(&cli).output() else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        if !line.contains("libggml.so") {
            continue;
        }
        let Some(rest) = line.split("=>").nth(1) else {
            continue;
        };
        let Some(path) = rest.split_whitespace().next() else {
            continue;
        };
        if path == "not" {
            continue;
        }
        if let Some(dir) = std::path::Path::new(path).parent() {
            if dir.join("libggml-cuda.so").is_file() {
                return true;
            }
        }
    }
    false
}

/// 查找 whisper.cpp 的 ggml 模型。
/// 显卡可用且存在 large-v3-turbo 时优先用它：比 small 准，在 3060 上仍比 CPU small 快。
pub fn find_ggml_model(settings: &Settings) -> Option<std::path::PathBuf> {
    if whisper_cuda_ready(settings) {
        if let Some(path) = find_model_family("large-v3-turbo") {
            return Some(path);
        }
    }
    if let Some(path) = find_model_family(&settings.asr_model) {
        return Some(path);
    }
    let dir = std::path::Path::new("models");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("ggml-") && name.ends_with(".bin") && !name.contains("silero") {
            return Some(entry.path());
        }
    }
    None
}

/// 让子进程找得到 CUDA 运行库。优先沿 whisper-cli 的 RUNPATH，其次本机已解压的 toolkit。
fn whisper_ld_library_path(cli: &str) -> Option<String> {
    let mut dirs: Vec<String> = Vec::new();
    if let Ok(out) = std::process::Command::new("readelf")
        .args(["-d", cli])
        .output()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            if !(line.contains("RPATH") || line.contains("RUNPATH")) {
                continue;
            }
            if let Some(start) = line.find('[') {
                if let Some(end) = line[start + 1..].find(']') {
                    for dir in line[start + 1..start + 1 + end].split(':') {
                        if !dir.is_empty() && !dirs.iter().any(|d| d == dir) {
                            dirs.push(dir.to_string());
                        }
                    }
                }
            }
        }
    }
    // 显式配置的额外运行库目录，优先级最高（支持多个路径用 ':' 分隔）。
    if let Ok(extra) = std::env::var("WHISPER_LD_LIBRARY_PATH") {
        for dir in extra.split(':').filter(|item| !item.is_empty()) {
            if !dirs.iter().any(|existing| existing == dir) {
                dirs.push(dir.to_string());
            }
        }
    }
    // 常见的 CUDA 安装位置，不再写死任何个人目录。
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    for var in ["CUDA_HOME", "CUDA_PATH"] {
        if let Ok(root) = std::env::var(var) {
            let root = std::path::PathBuf::from(root);
            candidates.push(root.join("lib64"));
            candidates.push(root.join("lib/x86_64-linux-gnu"));
            candidates.push(root.join("targets/x86_64-linux/lib"));
        }
    }
    candidates.push(std::path::PathBuf::from("/usr/local/cuda/lib64"));
    candidates.push(std::path::PathBuf::from("/usr/lib/x86_64-linux-gnu"));
    for dir in candidates {
        let dir_text = dir.to_string_lossy().into_owned();
        if (dir.join("libcudart.so.12").is_file() || dir.join("libcudart.so").is_file())
            && !dirs.iter().any(|existing| existing == &dir_text)
        {
            dirs.push(dir_text);
        }
    }
    if let Ok(current) = std::env::var("LD_LIBRARY_PATH") {
        if !current.is_empty() {
            dirs.push(current);
        }
    }
    if dirs.is_empty() {
        None
    } else {
        Some(dirs.join(":"))
    }
}

fn whisper_command(cli: &str) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(cli);
    if let Some(path) = whisper_ld_library_path(cli) {
        cmd.env("LD_LIBRARY_PATH", path);
    }
    cmd
}

/// 给界面看的模型名，例如 `large-v3-turbo-q5_0`。
pub fn asr_model_label(settings: &Settings) -> String {
    find_ggml_model(settings)
        .and_then(|path| path.file_name().map(|s| s.to_string_lossy().into_owned()))
        .map(|name| {
            name.trim_start_matches("ggml-")
                .trim_end_matches(".bin")
                .to_string()
        })
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| settings.asr_model.clone())
}

/// 查找 silero VAD 模型（用于跳过音乐/静音，抑制重复幻觉）。
pub fn find_vad_model(settings: &Settings) -> Option<std::path::PathBuf> {
    let configured = settings.whisper_vad_model.trim().to_string();
    if !configured.is_empty() {
        return Some(std::path::PathBuf::from(configured));
    }
    let Ok(entries) = std::fs::read_dir("models") else {
        return None;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".bin") && name.contains("silero") {
            return Some(entry.path());
        }
    }
    None
}

fn bili_ffmpeg_headers(settings: &Settings) -> String {
    let cookie = settings.bilibili_cookie.replace(['\r', '\n'], "");
    if cookie.is_empty() {
        String::new()
    } else {
        format!("Cookie: {cookie}\r\n")
    }
}

fn transcription_empty(data: &Value) -> bool {
    match data.get("transcription") {
        Some(Value::Array(rows)) => rows.is_empty(),
        _ => true,
    }
}

/// 从 whisper-cli 的进度行中提取百分比。
fn parse_progress_line(line: &str) -> Option<i64> {
    let idx = line.find("progress")?;
    let rest = &line[idx..];
    let pct = rest.find('%')?;
    let digits: String = rest[..pct]
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    digits.parse().ok()
}

/// 本地 whisper.cpp 转写：DASH/yt-dlp 取音频 → ffmpeg 转 WAV → whisper-cli。
pub async fn whisper_cpp(
    state: &AppState,
    url: &str,
    cookie: &str,
    progress: Option<&UnboundedSender<Progress>>,
    media_url: &str,
) -> AppResult<Vec<Value>> {
    let settings = &state.settings;
    let http = &state.http;
    let cli = whisper_cli_path(settings).ok_or_else(|| {
        AppError::ToolExecution(
            "未找到 whisper-cli：请安装 whisper.cpp 并放到 bin/whisper-cli 或 PATH".into(),
        )
    })?;
    let model = find_ggml_model(settings)
        .ok_or_else(|| AppError::ToolExecution("models/ 下缺少 ggml-*.bin 语音模型".into()))?;
    // 识别是最吃显卡的一步：全进程只放行 ASR_WORKERS 个，排队超时快速返回。
    let _slot = crate::services::acquire_asr_slot(state).await?;
    let tmp = crate::util::work_tempdir().map_err(|e| AppError::Internal(e.to_string()))?;
    let tmp_path = tmp.path().to_string_lossy().into_owned();

    if let Some(tx) = progress {
        let _ = tx.send((42, "正在拉取音频…".into(), None));
    }
    let wav = format!("{tmp_path}/audio.wav");
    // 最低码率音轨 + ffmpeg 边下边转，避免把整段音频读进内存再转一次。
    let douyin = crate::urlnorm::platform_of(url) == "douyin";
    let streamed = if !media_url.is_empty() {
        match ytdlp::url_to_wav(media_url, &wav, "https://www.douyin.com/", "").await {
            Ok(()) => true,
            Err(err) if douyin => {
                return Err(AppError::ToolExecution(format!(
                    "拉取抖音音轨失败：{}",
                    err.user_message()
                )));
            }
            Err(_) => false,
        }
    } else if crate::urlnorm::platform_of(url) == "bilibili" {
        match bilibili::speech_audio_url(settings, http, url).await {
            Ok(stream_url) if !stream_url.is_empty() => ytdlp::url_to_wav(
                &stream_url,
                &wav,
                "https://www.bilibili.com",
                &bili_ffmpeg_headers(settings),
            )
            .await
            .is_ok(),
            _ => false,
        }
    } else {
        false
    };
    if !streamed {
        let audio = ytdlp::fetch_audio(url, cookie, &tmp_path).await?;
        ytdlp::to_wav(&audio, &wav).await?;
    }
    let duration = ytdlp::probe_duration(&wav).await;
    let cuda = whisper_cuda_ready(settings);
    // CPU 上按半速估剩余时间；3060 上同一段音频大约快一个数量级。
    let eta = if cuda {
        (duration >= 30.0).then(|| (duration / 15.0).max(2.0))
    } else {
        (duration >= 300.0).then(|| duration / 2.0)
    };

    if let Some(tx) = progress {
        let message = if cuda {
            "正在用显卡识别…"
        } else {
            "正在加载语音模型并识别…"
        };
        let _ = tx.send((50, message.into(), eta));
    }

    // whisper.cpp 用 -of 指定输出前缀，-oj 才会生成 <前缀>.json
    let out_prefix = format!("{tmp_path}/result");
    // 线程数超过物理核数会因 SMT 争抢反而慢数倍，这里压到 8 以内
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8)
        .to_string();
    // VAD 会跳过音乐与静音段，避免长段非语音触发重复幻觉
    let vad = find_vad_model(settings);
    let mut args: Vec<String> = vec![
        "-m".into(),
        model.to_string_lossy().into_owned(),
        "-f".into(),
        wav.clone(),
        "-l".into(),
        "zh".into(),
        "--prompt".into(),
        "以下是普通话内容，请使用简体中文，并添加标点符号。".into(),
        // 贪心解码。准确率靠显卡上的 large-v3-turbo，不靠把同一段音频解码多遍。
        "-bs".into(),
        "1".into(),
        "-bo".into(),
        "1".into(),
        "-sns".into(),
        "-pp".into(),
        "-oj".into(),
        "-of".into(),
        out_prefix.clone(),
        "-t".into(),
        threads,
    ];
    let base_args = args.clone();
    if let Some(vad) = &vad {
        args.push("--vad".into());
        args.push("-vm".into());
        args.push(vad.to_string_lossy().into_owned());
    }
    let budget = std::time::Duration::from_secs((duration.max(60.0) * 4.0).max(600.0) as u64);
    let mut child = whisper_command(&cli)
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        // 请求被取消时连同子进程一起收掉，别留下还在占显存的孤儿进程。
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| AppError::ToolExecution(format!("无法运行 whisper-cli: {e}")))?;

    // 逐行读取 stderr：既抽取进度百分比，也保留失败诊断
    let mut tail: Vec<String> = Vec::new();
    if let Some(stderr) = child.stderr.take() {
        use tokio::io::AsyncBufReadExt;
        let mut lines = tokio::io::BufReader::new(stderr).lines();
        let wait_future = async {
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(pct) = parse_progress_line(&line) {
                    if let Some(tx) = progress {
                        let _ = tx.send((50 + pct * 44 / 100, "正在识别语音…".into(), eta));
                    }
                } else if !line.trim().is_empty() {
                    tail.push(line);
                    if tail.len() > 20 {
                        tail.remove(0);
                    }
                }
            }
        };
        if tokio::time::timeout(budget, wait_future).await.is_err() {
            let _ = child.kill().await;
            return Err(AppError::Timeout("语音识别超时".into()));
        }
    }
    let status = child
        .wait()
        .await
        .map_err(|e| AppError::ToolExecution(format!("whisper-cli 异常退出: {e}")))?;
    if !status.success() {
        let detail: String = tail.join("\n").chars().take(500).collect();
        let detail = if detail.trim().is_empty() {
            format!("语音识别异常退出（退出码 {}）", status.code().unwrap_or(-1))
        } else {
            detail
        };
        return Err(AppError::ToolExecution(detail));
    }

    let json_out = format!("{out_prefix}.json");
    let mut text = tokio::fs::read_to_string(&json_out).await?;
    let mut data: Value = serde_json::from_str(&text)
        .map_err(|_| AppError::ToolExecution("whisper-cli 输出解析失败".into()))?;
    // 带 VAD 时整段讲解可能被当成静音丢掉，结果是空数组。再识别一次，不再跳过静音。
    if vad.is_some() && transcription_empty(&data) {
        if let Some(tx) = progress {
            let _ = tx.send((50, "静音过滤后没有文字，正在完整识别…".into(), eta));
        }
        let mut child = whisper_command(&cli)
            .args(&base_args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| AppError::ToolExecution(format!("无法运行 whisper-cli: {e}")))?;
        let status = tokio::time::timeout(budget, child.wait())
            .await
            .map_err(|_| AppError::Timeout("语音识别超时".into()))?
            .map_err(|e| AppError::ToolExecution(format!("whisper-cli 异常退出: {e}")))?;
        if !status.success() {
            return Err(AppError::ToolExecution(
                "去掉静音过滤后语音识别仍然失败".into(),
            ));
        }
        text = tokio::fs::read_to_string(&json_out).await?;
        data = serde_json::from_str(&text)
            .map_err(|_| AppError::ToolExecution("whisper-cli 输出解析失败".into()))?;
    }
    let mut rows: Vec<crate::domain::subtitle::Subtitle> = Vec::new();
    if let Some(Value::Array(segs)) = data.get("transcription") {
        for seg in segs {
            let start = seg
                .get("offsets")
                .and_then(|o| o.get("from"))
                .and_then(Value::as_f64)
                .unwrap_or_default()
                / 1000.0;
            let end = seg
                .get("offsets")
                .and_then(|o| o.get("to"))
                .and_then(Value::as_f64)
                .unwrap_or_default()
                / 1000.0;
            let raw = seg
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if raw.is_empty() {
                continue;
            }
            // VAD 下常出现整段几十秒的长句，按标点切成可逐句跳转的短句
            rows.extend(split_long_segment(start, end, &raw));
        }
    }
    if let Some(tx) = progress {
        let _ = tx.send((95, "语音识别完成".into(), None));
    }
    Ok(crate::domain::subtitle::merge(rows)
        .iter()
        .map(|s| s.to_json())
        .collect())
}

/// 单条字幕的目标字数与最长时长，超出即按标点切开。
const SEG_TARGET_CHARS: usize = 20;
const SEG_TARGET_SECONDS: f64 = 12.0;

/// 把一条长字幕按标点切成多条，时间戳按字数比例分配。
fn split_long_segment(start: f64, end: f64, text: &str) -> Vec<crate::domain::subtitle::Subtitle> {
    // whisper 常输出全角小逗号（U+FE50）等兼容字符，先归一化再判断标点
    let normalized: String = text.nfkc().collect();
    let normalized = normalized.trim();
    let chars: Vec<char> = normalized.chars().collect();
    let total = chars.len();
    let duration = (end - start).max(0.0);
    if total == 0 {
        return Vec::new();
    }
    if total <= SEG_TARGET_CHARS && duration <= SEG_TARGET_SECONDS {
        return vec![crate::domain::subtitle::Subtitle {
            start: round2(start),
            end: round2(end),
            text: ensure_period(normalized),
        }];
    }

    // 按标点聚合：硬标点立即切，软标点凑满目标字数再切
    let mut pieces: Vec<String> = Vec::new();
    let mut current = String::new();
    for ch in &chars {
        let hard = matches!(ch, '。' | '！' | '？' | '!' | '?' | '；' | ';' | '…');
        let soft = matches!(ch, '，' | ',' | '、');
        current.push(*ch);
        let cur_len = current.chars().count();
        if hard || (soft && cur_len >= SEG_TARGET_CHARS) {
            pieces.push(std::mem::take(&mut current));
        }
    }
    if !current.trim().is_empty() {
        pieces.push(current);
    }

    if pieces.len() <= 1 {
        // 完全没有标点时按字数硬切
        let mut out = Vec::new();
        let step = SEG_TARGET_CHARS;
        let mut idx = 0;
        while idx < total {
            let slice: String = chars[idx..(idx + step).min(total)].iter().collect();
            let ratio_start = idx as f64 / total as f64;
            let ratio_end = (idx + step).min(total) as f64 / total as f64;
            out.push(crate::domain::subtitle::Subtitle {
                start: round2(start + duration * ratio_start),
                end: round2(start + duration * ratio_end),
                text: ensure_period(&slice),
            });
            idx += step;
        }
        return out;
    }

    // 按字数比例把原时间区间分配给各片
    let trimmed: Vec<String> = pieces
        .iter()
        .map(|p| p.trim_matches(is_leading_punct).trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    let piece_chars: Vec<usize> = trimmed.iter().map(|p| p.chars().count()).collect();
    let sum: usize = piece_chars.iter().sum::<usize>().max(1);
    let mut out = Vec::new();
    let mut acc = 0usize;
    for (piece, count) in trimmed.iter().zip(piece_chars.iter()) {
        let ratio_start = acc as f64 / sum as f64;
        acc += count;
        let ratio_end = acc as f64 / sum as f64;
        out.push(crate::domain::subtitle::Subtitle {
            start: round2(start + duration * ratio_start),
            end: round2(start + duration * ratio_end),
            text: ensure_period(piece),
        });
    }
    out
}

/// 片首残留的标点需要裁掉。
fn is_leading_punct(c: char) -> bool {
    matches!(
        c,
        '，' | ',' | '、' | '。' | '；' | ';' | '：' | ':' | ' ' | '…'
    )
}

/// 补上句末标点（Python 版本同样处理）。
fn ensure_period(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.ends_with(['。', '！', '？', '!', '?', '…', '，', ',']) {
        trimmed.to_string()
    } else {
        format!("{trimmed}。")
    }
}

#[cfg(test)]
mod tests {
    use super::split_long_segment;

    #[test]
    fn short_segment_kept_as_is() {
        let out = split_long_segment(0.0, 6.0, "短句测试。");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].text, "短句测试。");
        assert_eq!(out[0].start, 0.0);
        assert_eq!(out[0].end, 6.0);
    }

    #[test]
    fn long_segment_split_by_punctuation() {
        let text =
            "第一句话说得比较长一些，第二句话也不算太短，第三句话继续补充内容，第四句话收尾结束。";
        let out = split_long_segment(10.0, 40.0, text);
        assert!(out.len() > 1, "长句应被切分: {:?}", out);
        // 时间戳连续且不越界
        assert!((out[0].start - 10.0).abs() < 1e-6);
        assert!((out.last().unwrap().end - 40.0).abs() < 1e-6);
        for pair in out.windows(2) {
            assert!(
                (pair[0].end - pair[1].start).abs() < 1e-6,
                "时间戳应首尾相接"
            );
        }
        // 拼接后内容不丢
        let joined: String = out.iter().map(|s| s.text.clone()).collect();
        assert!(joined.contains("第一句话"));
        assert!(joined.contains("收尾结束"));
    }

    #[test]
    fn segment_without_punctuation_hard_split() {
        let text = "无标点连续文本".repeat(12);
        let out = split_long_segment(0.0, 60.0, &text);
        assert!(out.len() > 1);
        for seg in &out {
            assert!(seg.text.chars().count() <= 34, "单片应受字数上限约束");
            assert!(seg
                .text
                .ends_with(['。', '，', '！', '？', '…', ',', '!', '?']));
        }
    }

    #[test]
    fn full_width_small_comma_is_normalized() {
        // whisper 输出的 U+FE50 小逗号必须能被识别为切分点
        let text = "第一段内容比较长一些﹐第二段内容也不算短﹐第三段继续补充一些内容﹐第四段收尾。";
        let out = split_long_segment(0.0, 30.0, text);
        assert!(out.len() > 1, "全角小逗号应触发切分: {:?}", out);
        for seg in &out {
            assert!(
                !seg.text.starts_with(['，', ',', '﹐']),
                "片首不应残留标点: {}",
                seg.text
            );
        }
    }
}
