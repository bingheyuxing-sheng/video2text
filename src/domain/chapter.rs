//! 章节解析与等分兜底：对齐 `summarizer.parse_chapters` / `features.even_chapters`。

use regex::Regex;
use serde_json::{json, Value};
use std::sync::OnceLock;

use super::opts::{round1, take_chars};

fn fence_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(m)^```(?:json)?|```$").unwrap())
}

fn array_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[[\s\S]*\]").unwrap())
}

/// 对应 `summarizer.parse_chapters`。
pub fn parse_chapters(raw: &str, duration: f64) -> Vec<Value> {
    let text = fence_re().replace_all(raw.trim(), "").trim().to_string();
    let Some(m) = array_re().find(&text) else {
        return Vec::new();
    };
    let Ok(rows) = serde_json::from_str::<Vec<Value>>(m.as_str()) else {
        return Vec::new();
    };
    let mut out: Vec<Value> = Vec::new();
    for row in rows {
        let Value::Object(map) = row else { continue };
        let (Some(start), Some(end)) = (num(map.get("start")), num(map.get("end"))) else {
            continue;
        };
        let title = map
            .get("title")
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default()
            .trim()
            .to_string();
        if title.is_empty() {
            continue;
        }
        let summary = map
            .get("summary")
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default()
            .trim()
            .to_string();
        out.push(json!({ "start": round1(start), "end": round1(end), "title": title, "summary": summary }));
    }
    if !out.is_empty() && duration >= 300.0 {
        // 模型可能把秒写成分钟：对明显偏小的时间轴整体换算
        let max_end = out
            .iter()
            .map(|r| r["end"].as_f64().unwrap_or_default())
            .fold(f64::MIN, f64::max);
        if max_end > 0.0 && max_end <= 120.0_f64.min(duration / 10.0) {
            for row in out.iter_mut() {
                let s = row["start"].as_f64().unwrap_or_default() * 60.0;
                let e = row["end"].as_f64().unwrap_or_default() * 60.0;
                row["start"] = json!(round1(s));
                row["end"] = json!(round1(e));
            }
        }
    }
    // 稳定排序（Python list.sort 稳定；serde_json Map 无索引，用位置兜底）
    let mut indexed: Vec<(usize, Value)> = out.drain(..).enumerate().collect();
    indexed.sort_by(|a, b| {
        a.1["start"]
            .as_f64()
            .partial_cmp(&b.1["start"].as_f64())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out = indexed.into_iter().map(|(_, v)| v).collect();
    for i in 0..out.len() {
        if i + 1 < out.len() {
            let end = out[i]["end"].as_f64().unwrap_or_default();
            let next_start = out[i + 1]["start"].as_f64().unwrap_or_default();
            if end > next_start {
                out[i]["end"] = json!(next_start);
            }
        }
    }
    if let Some(last) = out.last_mut() {
        let last_end = last["end"].as_f64().unwrap_or_default();
        let last_start = last["start"].as_f64().unwrap_or_default();
        if duration != 0.0 && last_end <= last_start {
            last["end"] = json!(duration);
        }
    }
    out
}

fn num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn content_duration(content: &Value) -> f64 {
    let mut duration = num(content.get("duration")).unwrap_or(0.0);
    if duration <= 0.0 {
        if let Some(Value::Array(subs)) = content.get("subtitles") {
            if let Some(last) = subs.last() {
                duration = num(last.get("end"))
                    .or_else(|| num(last.get("start")))
                    .unwrap_or(0.0);
            }
        }
    }
    duration
}

/// 模型划分章节失败时，按时间等分兜底，保证覆盖全片。
/// 对应 `features.even_chapters`。
pub fn even_chapters(content: &Value, count: i64) -> Vec<Value> {
    let duration = content_duration(content);
    if duration <= 0.0 {
        return Vec::new();
    }
    let count = if count != 0 {
        count
    } else {
        (duration as i64 / 420 + 1).clamp(3, 8)
    };
    let step = duration / count as f64;
    let subs: Vec<Value> = content
        .get("subtitles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for i in 0..count {
        let start = i as f64 * step;
        let end = if i == count - 1 {
            duration
        } else {
            (i + 1) as f64 * step
        };
        let text = subs
            .iter()
            .find(|s| num(s.get("start")).unwrap_or(0.0) >= start)
            .map(|s| match s.get("text") {
                Some(Value::String(t)) => t.trim().to_string(),
                None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
                Some(other) => other.to_string(),
            })
            .unwrap_or_default();
        let title = if text.chars().count() > 18 {
            format!("{}…", take_chars(&text, 18))
        } else if !text.is_empty() {
            text
        } else {
            format!("第 {} 部分", i + 1)
        };
        out.push(json!({
            "start": round1(start),
            "end": round1(end),
            "title": title,
            "summary": "",
        }));
    }
    out
}

/// 平台自带章节转换，对应 `app._platform_chapters`。
pub fn platform_chapters(content: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    if let Some(Value::Array(chs)) = content.get("chapters") {
        for ch in chs {
            out.push(json!({
                "start": ch.get("start").and_then(Value::as_f64).unwrap_or(0.0),
                "end": ch.get("end").and_then(Value::as_f64).unwrap_or(0.0),
                "title": ch.get("title").and_then(Value::as_str).unwrap_or(""),
                "summary": "",
            }));
        }
    }
    out
}
