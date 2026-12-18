//! 视频解析编排：B 站官方与参考站并行，谁先拿到字幕就返回。
//! 对应 `core/extractor.py` 的 `extract` / `transcribe_if_needed`。

use std::sync::OnceLock;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

use crate::config::Settings;
use crate::domain::video::{empty_content, remote_chapters};
use crate::error::{AppError, AppResult};
use crate::integrations::{bibigpt, bilibili, ytdlp};
use crate::services::{asr, Progress};
use crate::state::AppState;

fn content_id_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"bibigpt\.cn/content/([0-9a-f-]{36})").unwrap())
}

fn platform_cookie(platform: &str, override_cookie: &str, settings: &Settings) -> String {
    if !override_cookie.is_empty() {
        return override_cookie.to_string();
    }
    match platform {
        "douyin" => settings.douyin_cookie.clone(),
        _ => settings.bilibili_cookie.clone(),
    }
}

pub async fn extract(state: &AppState, url: &str, cookie: &str) -> AppResult<Value> {
    let http = &state.http;
    let url = bibigpt::expand_url(http, url).await;

    // 支持内容页链接：/content/<uuid>
    let mut url = url;
    if let Some(caps) = content_id_re().captures(&url) {
        if let Ok(info) = bibigpt::content_info_by_id(http, &caps[1]).await {
            if let Some(u) = info.get("url").and_then(Value::as_str) {
                if !u.is_empty() {
                    url = u.to_string();
                }
            }
        }
    }

    let platform = crate::urlnorm::platform_of(&url);
    let cookie = platform_cookie(platform, cookie, &state.settings);
    match platform {
        "bilibili" => extract_bilibili(state, &url, &cookie).await,
        "douyin" => extract_douyin(state, &url, &cookie).await,
        _ => Err(AppError::UnsupportedPlatform(
            "目前支持哔哩哔哩（bilibili.com / b23.tv）与抖音（v.douyin.com / douyin.com）视频链接"
                .into(),
        )),
    }
}

async fn extract_douyin(state: &AppState, url: &str, cookie: &str) -> AppResult<Value> {
    let http = &state.http;
    let settings = &state.settings;
    let canonical = crate::urlnorm::cache_key(url);
    let mut content = empty_content(&canonical, "douyin");

    if settings.reuse_remote_cache {
        match tokio::time::timeout(Duration::from_secs(4), from_remote_cache(http, url)).await {
            Ok(Ok(remote)) if has_title(&remote) => {
                content = remote;
                if transcript_ready(&content) {
                    return Ok(finish(content, &canonical));
                }
            }
            _ => {}
        }
    }

    // 没配 Cookie 时 yt-dlp 会直接要 Fresh cookies。公开视频改用无头浏览器抓页面和真实流。
    if !cookie.is_empty() {
        match tokio::time::timeout(Duration::from_secs(20), ytdlp::from_ytdlp(url, cookie)).await {
            Ok(Ok(yd)) if has_title(&yd) => return Ok(finish(yd, &canonical)),
            Ok(Ok(yd)) => merge_missing(&mut content, &yd),
            _ => {}
        }
    }

    let play_url = content
        .get("playUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let audio_url = content
        .get("audioUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if !has_title(&content)
        || (subtitles_of(&content).is_empty() && play_url.is_empty() && audio_url.is_empty())
    {
        match crate::integrations::douyin_cdp::probe(settings, url).await {
            Ok(probed) if !has_title(&content) && has_title(&probed) => content = probed,
            Ok(probed) => {
                for key in ["playUrl", "audioUrl"] {
                    let missing = content
                        .get(key)
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .is_empty();
                    if missing {
                        if let Some(stream) = probed
                            .get(key)
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            content[key] = Value::String(stream.to_string());
                        }
                    }
                }
                merge_missing(&mut content, &probed);
            }
            Err(err) if !has_title(&content) => return Err(err),
            Err(_) => {}
        }
    }

    if has_title(&content) {
        return Ok(finish(content, &canonical));
    }
    Err(AppError::NotFound(
        "无法解析该抖音视频，请粘贴分享文案里的 v.douyin.com 链接".into(),
    ))
}

async fn extract_bilibili(state: &AppState, url: &str, cookie: &str) -> AppResult<Value> {
    let http = &state.http;
    let settings = &state.settings;
    // 官方接口和参考站同时请求。任一端已经带上标题和字幕就立刻返回，
    // 不再等另一端（参考站慢或超时时，这条路径会从几十秒变成一次 B 站往返）。
    let native_fut = bilibili::bili_native(settings, http, url);
    let page_no = crate::urlnorm::page_of(url);
    let remote_fut = async {
        // 参考站缓存不区分分 P，第 2 集及以后不能拿第 1 集的字幕来充数。
        if page_no > 1 {
            return Err(AppError::ExternalService("分集不使用整片缓存".into()));
        }
        if !settings.reuse_remote_cache {
            return Err(AppError::ExternalService("已关闭参考站缓存".into()));
        }
        match tokio::time::timeout(Duration::from_secs(4), from_remote_cache(http, url)).await {
            Ok(result) => result,
            Err(_) => Err(AppError::Timeout("参考站超时".into())),
        }
    };
    tokio::pin!(native_fut);
    tokio::pin!(remote_fut);
    let mut native_done: Option<AppResult<Value>> = None;
    let mut remote_done: Option<AppResult<Value>> = None;
    loop {
        if let Some(Ok(content)) = native_done.as_ref() {
            if transcript_ready(content) {
                return Ok(ensure_page_url(finish(content.clone(), url), url));
            }
        }
        if let Some(Ok(content)) = remote_done.as_ref() {
            if transcript_ready(content) {
                return Ok(ensure_page_url(finish(content.clone(), url), url));
            }
        }
        if native_done.is_some() && remote_done.is_some() {
            break;
        }
        tokio::select! {
            biased;
            res = &mut native_fut, if native_done.is_none() => native_done = Some(res),
            res = &mut remote_fut, if remote_done.is_none() => remote_done = Some(res),
        }
    }

    let mut content = match (native_done.as_ref(), remote_done.as_ref()) {
        (Some(Ok(native)), Some(Ok(remote))) => {
            let native_has = !subtitles_of(native).is_empty();
            let prefer_native = native_has || (!has_title(remote) && has_title(native));
            let (mut base, extra) = if prefer_native {
                (native.clone(), remote)
            } else {
                (remote.clone(), native)
            };
            merge_missing(&mut base, extra);
            base
        }
        (Some(Ok(native)), _) => native.clone(),
        (_, Some(Ok(remote))) => remote.clone(),
        _ => empty_content(url, "bilibili"),
    };

    if subtitles_of(&content).is_empty() && !has_title(&content) {
        if let Ok(fallback) = ytdlp::from_ytdlp(url, cookie).await {
            content["subtitles"] = fallback
                .get("subtitles")
                .cloned()
                .unwrap_or(Value::Array(vec![]));
            content["subtitleSource"] = fallback
                .get("subtitleSource")
                .cloned()
                .unwrap_or(Value::String(String::new()));
        }
    }
    if !has_title(&content) {
        return Err(AppError::NotFound(
            "无法解析该视频，请确认链接可公开访问".into(),
        ));
    }
    Ok(ensure_page_url(finish(content, url), url))
}

/// 分 P 的缓存地址必须带上集数。上游若把链接收成不带 `p` 的 BV，会把后面几集写进第 1 集。
fn ensure_page_url(mut content: Value, request_url: &str) -> Value {
    let page = crate::urlnorm::page_of(request_url);
    if page <= 1 || crate::urlnorm::platform_of(request_url) != "bilibili" {
        return content;
    }
    let bvid = crate::urlnorm::bvid_of(request_url).or_else(|| {
        content
            .get("videoId")
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("BV"))
            .map(str::to_string)
    });
    if let Some(bvid) = bvid {
        content["url"] = Value::String(crate::urlnorm::bili_canonical(&bvid, page));
        content["page"] = Value::from(page);
    }
    content
}

fn transcript_ready(content: &Value) -> bool {
    has_title(content) && !subtitles_of(content).is_empty()
}

fn has_title(content: &Value) -> bool {
    content
        .get("title")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
}

fn finish(mut content: Value, url: &str) -> Value {
    if content
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .is_empty()
    {
        content["url"] = Value::String(url.to_string());
    }
    content
}

fn subtitles_of(content: &Value) -> Vec<Value> {
    content
        .get("subtitles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// 官方接口结果只补齐缺失字段，对应 Python 的逐 key 合并。
fn merge_missing(content: &mut Value, native: &Value) {
    for key in [
        "title",
        "cover",
        "author",
        "duration",
        "description",
        "videoId",
    ] {
        let empty = content.get(key).map(is_empty_value).unwrap_or(true);
        if empty {
            if let Some(v) = native.get(key).filter(|v| !is_empty_value(v)) {
                content[key] = v.clone();
            }
        }
    }
    if content
        .get("chapters")
        .map(|c| c.as_array().map(|a| a.is_empty()).unwrap_or(true))
        .unwrap_or(true)
    {
        if let Some(ch) = native
            .get("chapters")
            .filter(|c| !c.as_array().map(|a| a.is_empty()).unwrap_or(true))
        {
            content["chapters"] = ch.clone();
        }
    }
    if subtitles_of(content).is_empty() {
        let native_subs = native.get("subtitles").cloned().unwrap_or(Value::Null);
        if !native_subs.as_array().map(|a| a.is_empty()).unwrap_or(true) {
            content["subtitles"] = native_subs;
            let src = native
                .get("subtitleSource")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("bilibili");
            content["subtitleSource"] = Value::String(src.to_string());
        }
    }
}

fn is_empty_value(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

async fn from_remote_cache(http: &reqwest::Client, url: &str) -> AppResult<Value> {
    let info = bibigpt::content_bundle(http, url).await?;
    if info.is_null() {
        return Err(AppError::ExternalService("参考站接口未返回视频信息".into()));
    }
    let chapters = remote_chapters(&info);

    let mut subtitles = bibigpt::subtitles_in_info(&info);
    let subtitle_url = info
        .get("subtitleUrl")
        .and_then(Value::as_str)
        .unwrap_or("");
    if subtitles.is_empty() && !subtitle_url.is_empty() {
        subtitles = bibigpt::fetch_subtitle_json(http, subtitle_url)
            .await
            .unwrap_or_default();
    }
    if subtitles.is_empty() {
        let real = info.get("url").and_then(Value::as_str).unwrap_or(url);
        subtitles = bibigpt::cached_subtitles(http, real)
            .await
            .unwrap_or_default();
    }

    Ok(serde_json::json!({
        "url": info.get("url").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(url),
        "platform": info.get("type").and_then(Value::as_str).unwrap_or("bilibili"),
        "videoId": info.get("id").and_then(Value::as_str).unwrap_or(""),
        "title": info.get("title").and_then(Value::as_str).unwrap_or(""),
        "cover": info.get("cover").and_then(Value::as_str).unwrap_or(""),
        "author": info.get("author").and_then(Value::as_str).unwrap_or(""),
        "duration": info.get("duration").and_then(Value::as_i64).unwrap_or_default(),
        "publishedDate": info.get("publishedDate").and_then(Value::as_str).unwrap_or(""),
        "description": info.get("descriptionText").and_then(Value::as_str).unwrap_or(""),
        "chapters": chapters,
        "subtitles": subtitles,
        "subtitleSource": if subtitles.is_empty() { "" } else { "bilibili" },
        "dbId": info.get("dbId").and_then(Value::as_str).unwrap_or(""),
        "embedId": info.get("embedId").and_then(Value::as_str).unwrap_or(""),
        "pageId": info.get("pageId").and_then(Value::as_str).unwrap_or(""),
    }))
}

/// 无字幕时转写：云端优先、本地兜底；失败静默返回原内容（与 Python 一致）。
pub async fn transcribe_if_needed(
    state: &AppState,
    mut content: Value,
    progress: Option<&UnboundedSender<Progress>>,
    cookie: &str,
) -> Value {
    if !subtitles_of(&content).is_empty() {
        return content;
    }
    let settings = &state.settings;
    let url = content
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let platform = content
        .get("platform")
        .and_then(Value::as_str)
        .unwrap_or_else(|| crate::urlnorm::platform_of(&url))
        .to_string();
    let cookie = platform_cookie(&platform, cookie, settings);

    // 本机 whisper 直接拉 B 站音轨，比先走 yt-dlp 再上传云端快一个数量级。
    // 失败原因写回 asrError，避免接口把超时、进程崩溃都说成「没有人声」。
    let mut asr_error = String::new();
    let local_ready =
        asr::whisper_cli_path(settings).is_some() && asr::find_ggml_model(settings).is_some();
    if local_ready {
        let media_url = content
            .get("audioUrl")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                content
                    .get("playUrl")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("")
            .to_string();
        let mut whisper_result = asr::whisper_cpp(state, &url, &cookie, progress, &media_url).await;
        if platform == "douyin" && !matches!(whisper_result, Ok(ref subs) if !subs.is_empty()) {
            if let Ok(probed) = crate::integrations::douyin_cdp::probe(settings, &url).await {
                let retry_url = probed
                    .get("audioUrl")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        probed
                            .get("playUrl")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or("")
                    .to_string();
                if !retry_url.is_empty() {
                    if let Some(audio) = probed.get("audioUrl").and_then(Value::as_str) {
                        content["audioUrl"] = Value::String(audio.to_string());
                    }
                    if let Some(play) = probed.get("playUrl").and_then(Value::as_str) {
                        content["playUrl"] = Value::String(play.to_string());
                    }
                    if let Some(tx) = progress {
                        let _ = tx.send((40, "音轨地址失效，正在重新抓取…".into(), None));
                    }
                    whisper_result =
                        asr::whisper_cpp(state, &url, &cookie, progress, &retry_url).await;
                }
            }
        }
        match whisper_result {
            Ok(subs) if !subs.is_empty() => {
                content["subtitles"] = Value::Array(subs);
                content["subtitleSource"] =
                    Value::String(format!("asr:{}", asr::asr_model_label(settings)));
                return content;
            }
            Ok(_) => {
                asr_error = if platform == "douyin" {
                    "语音识别跑完了，但没有得到句子。请换一段有人声的视频重试。".into()
                } else {
                    "语音识别跑完了，但没有得到句子。若视频有讲解，多半是静音过滤过严，或 B 站没有返回字幕。配置 BILIBILI_COOKIE 后重新提取，通常能直接拿到官方或 AI 字幕。".into()
                };
            }
            Err(err) => asr_error = err.user_message(),
        }
    }
    if platform != "douyin" && !settings.openai_api_key.is_empty() {
        match asr::remote_whisper(state, &url, &cookie, progress).await {
            Ok(subs) if !subs.is_empty() => {
                content["subtitles"] = Value::Array(subs);
                content["subtitleSource"] = Value::String("whisper".into());
                if let Some(tx) = progress {
                    let _ = tx.send((94, "云端转写完成".into(), None));
                }
                return content;
            }
            Ok(_) => {
                if asr_error.is_empty() {
                    asr_error = "云端转写没有返回文字。".into();
                }
            }
            Err(err) => {
                if asr_error.is_empty() {
                    asr_error = err.user_message();
                }
            }
        }
    }
    if asr_error.is_empty() {
        asr_error = if platform == "douyin" {
            "没有拿到文字稿。抖音通常需配置 DOUYIN_COOKIE 后由 yt-dlp 拉取音轨，再本地或云端转写。"
                .into()
        } else {
            "没有拿到文字稿。配置 BILIBILI_COOKIE 后可以读取 B 站官方或 AI 字幕。".into()
        };
    }
    content["asrError"] = Value::String(asr_error);
    content
}
