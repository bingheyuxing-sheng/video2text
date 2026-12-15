//! bibigpt.cn 公开 tRPC 接口客户端，对齐 `core/source_api.py`。

use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::integrations::UA;

const BASE: &str = "https://bibigpt.cn";

/// Python `urllib.parse.quote`（safe='/'）等价：仅放行字母数字与 `_.-~/`。
const PY_QUOTE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'_')
    .remove(b'.')
    .remove(b'-')
    .remove(b'~')
    .remove(b'/');

fn encode_input(input: &Value) -> String {
    let payload = json!({ "0": { "json": input } });
    utf8_percent_encode(
        &serde_json::to_string(&payload).unwrap_or_default(),
        PY_QUOTE,
    )
    .to_string()
}

pub async fn call_query(
    http: &reqwest::Client,
    procedure: &str,
    input: &Value,
) -> AppResult<Value> {
    let url = format!(
        "{BASE}/api/trpc/{procedure}?batch=1&input={}",
        encode_input(input)
    );
    let resp = http
        .get(&url)
        .header("accept", "*/*")
        .header("referer", format!("{BASE}/"))
        .header("user-agent", UA)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await?;
    let status = resp.status();
    let body: Value = resp
        .json()
        .await
        .map_err(|_| AppError::ExternalService(format!("接口返回非 JSON: {status}")))?;
    let item = match &body {
        Value::Array(list) if !list.is_empty() => list[0].clone(),
        other => other.clone(),
    };
    if let Some(err) = item.get("error") {
        let msg = err
            .get("json")
            .and_then(|j| j.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("未知错误");
        return Err(AppError::ExternalService(msg.to_string()));
    }
    Ok(item
        .get("result")
        .and_then(|r| r.get("data"))
        .and_then(|d| d.get("json"))
        .cloned()
        .unwrap_or(Value::Null))
}

/// 解析视频元信息（哔哩哔哩地址可匿名调用）。
pub async fn content_info(http: &reqwest::Client, url: &str) -> AppResult<Value> {
    call_query(
        http,
        "content.info",
        &json!({ "url": url, "contentId": "", "notIncludeSubtitles": true }),
    )
    .await
}

pub async fn content_info_by_id(http: &reqwest::Client, content_id: &str) -> AppResult<Value> {
    call_query(
        http,
        "content.info",
        &json!({ "url": "", "contentId": content_id, "notIncludeSubtitles": true }),
    )
    .await
}

/// 读取站内已有的缓存总结（未收录时 summary 为空）。
pub async fn cached_summary(
    http: &reqwest::Client,
    url: &str,
    output_language: &str,
) -> AppResult<Value> {
    call_query(
        http,
        "video.cachedSummary",
        &json!({ "videoUrl": url, "summarySetting": { "outputLanguage": output_language } }),
    )
    .await
}

/// 读取站内已收录视频的完整字幕。
pub async fn cached_subtitles(http: &reqwest::Client, url: &str) -> AppResult<Vec<Value>> {
    let data = call_query(http, "content.cachedSubtitles", &json!({ "url": url })).await?;
    let mut out = Vec::new();
    if let Some(Value::Array(rows)) = data.get("subtitles") {
        for row in rows {
            let text = row.get("text").and_then(Value::as_str).unwrap_or("").trim();
            if text.is_empty() {
                continue;
            }
            let start = row
                .get("startTime")
                .and_then(Value::as_f64)
                .or_else(|| {
                    row.get("startTime")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse().ok())
                })
                .unwrap_or_default();
            let end = row
                .get("end")
                .and_then(Value::as_f64)
                .or_else(|| {
                    row.get("end")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse().ok())
                })
                .unwrap_or_default();
            out.push(json!({
                "start": crate::domain::opts::round2(start),
                "end": crate::domain::opts::round2(end),
                "text": text,
            }));
        }
    }
    Ok(out)
}

/// 下载哔哩哔哩字幕 JSON 并归一化。
pub async fn fetch_subtitle_json(
    http: &reqwest::Client,
    subtitle_url: &str,
) -> AppResult<Vec<Value>> {
    if subtitle_url.is_empty() {
        return Ok(Vec::new());
    }
    crate::netguard::ensure_public_http(subtitle_url).await?;
    let resp = http
        .get(subtitle_url)
        .header("referer", "https://www.bilibili.com")
        .header("user-agent", UA)
        .send()
        .await?;
    let resp = resp.error_for_status()?;
    let data: Value = resp.json().await?;
    let mut out = Vec::new();
    if let Some(Value::Array(rows)) = data.get("body") {
        for row in rows {
            let text = row
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if text.is_empty() {
                continue;
            }
            let start = row.get("from").and_then(Value::as_f64).unwrap_or_default();
            let end = row.get("to").and_then(Value::as_f64).unwrap_or_default();
            out.push(json!({
                "start": crate::domain::opts::round2(start),
                "end": crate::domain::opts::round2(end),
                "text": text,
            }));
        }
    }
    Ok(out)
}

/// 展开短链，失败时原样返回。只跟随对应平台的域名，不跟随到内网。
pub async fn expand_url(_http: &reqwest::Client, url: &str) -> String {
    let Some(host) = crate::urlnorm::host_of(url) else {
        return url.to_string();
    };
    let roots: &[&str] = if crate::urlnorm::host_is(&host, "b23.tv") {
        &["b23.tv", "bilibili.com"]
    } else if crate::urlnorm::host_is(&host, "douyin.com")
        || crate::urlnorm::host_is(&host, "iesdouyin.com")
    {
        &["douyin.com", "iesdouyin.com"]
    } else if crate::urlnorm::host_is(&host, "tiktok.com") {
        &["tiktok.com"]
    } else {
        return url.to_string();
    };
    match crate::netguard::follow_platform(url, roots, UA).await {
        Ok(expanded) => expanded,
        Err(_) => url.to_string(),
    }
}

/// 一次拿到元信息和字幕数组，避免「先 info 再拉字幕」两次往返。
pub async fn content_bundle(http: &reqwest::Client, url: &str) -> AppResult<Value> {
    call_query(
        http,
        "content.info",
        &json!({ "url": url, "contentId": "", "notIncludeSubtitles": false }),
    )
    .await
}

/// 从 content.info 里直接取出字幕（字段名随接口版本变化）。
pub fn subtitles_in_info(info: &Value) -> Vec<Value> {
    for key in ["subtitlesArray", "subtitles"] {
        let Some(Value::Array(rows)) = info.get(key) else {
            continue;
        };
        let out: Vec<Value> = rows.iter().filter_map(normalize_subtitle_row).collect();
        if !out.is_empty() {
            return out;
        }
    }
    Vec::new()
}

fn normalize_subtitle_row(row: &Value) -> Option<Value> {
    let text = row
        .get("text")
        .and_then(Value::as_str)
        .or_else(|| row.get("content").and_then(Value::as_str))
        .unwrap_or("")
        .trim();
    if text.is_empty() {
        return None;
    }
    let start = row_seconds(row, &["start", "startTime", "from"]);
    let end = row_seconds(row, &["end", "to"]);
    Some(json!({
        "start": crate::domain::opts::round2(start),
        "end": crate::domain::opts::round2(end),
        "text": text,
    }))
}

fn row_seconds(row: &Value, keys: &[&str]) -> f64 {
    for key in keys {
        if let Some(v) = row.get(*key) {
            if let Some(n) = v.as_f64() {
                return n;
            }
            if let Some(s) = v.as_str() {
                if let Ok(n) = s.parse::<f64>() {
                    return n;
                }
            }
        }
    }
    0.0
}
