//! AI 能力：章节总结、翻译、润色、校对、高光、问答、文章。
//! 按能力拆分为子模块，公共的消息构建/文本工具放在这里。

mod chapters;
mod chat;
mod highlights;
mod polish;
mod proofread;
mod translate;

pub use chapters::summarize_chapters;
pub use chat::{stream_article, stream_chat};
pub use highlights::generate_highlights;
pub use polish::polish_paragraphs;
pub use proofread::proofread_subtitles;
pub use translate::translate_subtitles;

use std::sync::{Arc, OnceLock};

use regex::Regex;
use serde_json::{json, Value};

use crate::domain::chapter::even_chapters;
use crate::domain::jsonpayload::json_payload;
use crate::domain::opts::{py_str, round2, take_chars};
use crate::domain::subtitle::Subtitle;
use crate::services::summarizer;
use crate::state::AppState;

pub fn translate_lang(lang: &str) -> &'static str {
    match lang {
        "zh-CN" => "简体中文",
        "zh-TW" => "繁體中文",
        "en" => "English",
        "ja" => "日本語",
        "ko" => "한국어",
        "es" => "Español",
        "fr" => "Français",
        "de" => "Deutsch",
        "ru" => "Русский",
        "pt" => "Português",
        "it" => "Italiano",
        "ar" => "العربية",
        _ => "English",
    }
}

pub fn is_translate_lang(lang: &str) -> bool {
    matches!(
        lang,
        "zh-CN" | "zh-TW" | "en" | "ja" | "ko" | "es" | "fr" | "de" | "ru" | "pt" | "it" | "ar"
    )
}

pub(super) fn lang_rule(language: &str) -> &'static str {
    summarizer::lang_instruction(language)
}

pub fn content_duration(content: &Value) -> f64 {
    let mut duration = content
        .get("duration")
        .and_then(Value::as_f64)
        .unwrap_or_default();
    if duration <= 0.0 {
        let subs = content
            .get("subtitles")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if let Some(last) = subs.last() {
            duration = last
                .get("end")
                .and_then(Value::as_f64)
                .or_else(|| last.get("start").and_then(Value::as_f64))
                .unwrap_or_default();
        }
    }
    duration
}

pub(super) fn coverage(chapters: &[Value]) -> f64 {
    chapters
        .iter()
        .map(|c| c.get("end").and_then(Value::as_f64).unwrap_or_default())
        .fold(0.0_f64, f64::max)
}

/// 对应 `features.plan_chapters`。
pub async fn plan_chapters(
    state: &Arc<AppState>,
    content: &Value,
    override_ai: Option<Value>,
    language: &str,
) -> Vec<Value> {
    let duration = content_duration(content);
    let chapters = summarizer::generate_chapters(state, content, override_ai, language)
        .await
        .unwrap_or_default();
    if chapters.is_empty()
        || chapters.len() < 3
        || (duration >= 300.0 && coverage(&chapters) < duration * 0.6)
    {
        return even_chapters(content, 0);
    }
    chapters
}

pub(super) fn compact(text: &str, limit: usize) -> String {
    static WS: OnceLock<Regex> = OnceLock::new();
    let collapsed: String = WS
        .get_or_init(|| Regex::new(r"\s+").unwrap())
        .replace_all(text, " ")
        .to_string();
    let collapsed = collapsed.trim().to_string();
    if collapsed.chars().count() <= limit {
        collapsed
    } else {
        format!("{}…", take_chars(&collapsed, limit).trim_end())
    }
}

/// 模型偶尔把时间写成字符串或小数，这里统一转成 f64。
pub(super) fn num_of(value: Option<&Value>) -> Option<f64> {
    value.and_then(|v| {
        v.as_f64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    })
}

pub(super) fn max_end_of(rows: &[Value]) -> f64 {
    rows.iter()
        .map(|row| num_of(row.get("end")).unwrap_or_default())
        .fold(0.0_f64, f64::max)
}

/// 模型把分钟当成秒输出时（长视频却只覆盖到 120 秒内），按 60 倍还原时间。
pub(super) fn time_scale_factor(duration: f64, max_end: f64) -> f64 {
    if duration >= 300.0 && max_end > 0.0 && max_end <= 120.0_f64.min(duration / 10.0) {
        60.0
    } else {
        1.0
    }
}

pub(super) fn subtitles_of(content: &Value) -> Vec<Subtitle> {
    summarizer::subtitles_of(content)
}

pub(super) fn rows_of(content: &Value) -> Vec<Value> {
    content
        .get("subtitles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// 对应 `features.summarize_chapters`。
pub(super) fn parse_string_array(raw: &str) -> Vec<String> {
    if let Some(Value::Array(list)) = json_payload(raw) {
        return list
            .iter()
            .map(|x| {
                if x.is_null() {
                    String::new()
                } else {
                    py_str(x).trim().to_string()
                }
            })
            .collect();
    }
    // 兜底：按行解析编号列表
    static NUM: OnceLock<Regex> = OnceLock::new();
    let num_re = NUM.get_or_init(|| Regex::new(r"^\s*(?:\d+[.、)]|[-*])\s*").unwrap());
    let mut rows = Vec::new();
    for line in raw.lines() {
        let mut line = line.trim().trim_matches(',').to_string();
        if line.is_empty() {
            continue;
        }
        line = num_re.replace(&line, "").to_string();
        let line = line.trim().trim_matches('"').trim().to_string();
        if !line.is_empty() && !line.starts_with(['[', ']', '{', '}']) {
            rows.push(line);
        }
    }
    rows
}

/// 逐条翻译字幕；`on_batch` 用于断点保存与事件推送。
/// 把逐句字幕合并成适合阅读的段落，保留时间范围。
pub fn group_paragraphs(subtitles: &[Value], target_chars: usize, max_seconds: f64) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut buf: Vec<String> = Vec::new();
    let mut start: Option<f64> = None;
    let mut end = 0.0;
    let mut chars = 0usize;
    for line in subtitles {
        let text = line
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if text.is_empty() {
            continue;
        }
        let ls = line
            .get("start")
            .and_then(Value::as_f64)
            .unwrap_or_default();
        let le = line.get("end").and_then(Value::as_f64).unwrap_or(ls);
        if start.is_none() {
            start = Some(ls);
        }
        end = le;
        chars += text.chars().count();
        buf.push(text);
        if chars >= target_chars || (end - start.unwrap()) >= max_seconds {
            out.push(json!({
                "start": round2(start.unwrap()),
                "end": round2(end),
                "text": buf.concat(),
            }));
            buf.clear();
            start = None;
            chars = 0;
        }
    }
    if !buf.is_empty() {
        if let Some(s) = start {
            out.push(json!({ "start": round2(s), "end": round2(end), "text": buf.concat() }));
        }
    }
    out
}
