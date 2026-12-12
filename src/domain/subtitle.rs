//! 字幕解析与归一化：对齐 Python `core/extractor.py` 的字幕函数。

use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::sync::OnceLock;

use super::opts::{round2, take_chars};

#[derive(Debug, Clone, PartialEq)]
pub struct Subtitle {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

impl Subtitle {
    pub fn to_json(&self) -> Value {
        serde_json::json!({ "start": self.start, "end": self.end, "text": self.text })
    }
}

/// VTT 时间戳转秒，对应 `extractor._ts`。
pub fn ts(value: &str) -> f64 {
    let normalized = value.replace(',', ".");
    let raw: Vec<&str> = normalized.split(':').collect();
    let mut parts: Vec<f64> = Vec::with_capacity(raw.len());
    for p in &raw {
        // Python `float(p)`：任一非法段直接返回 0.0
        match p.trim().parse::<f64>() {
            Ok(v) => parts.push(v),
            Err(_) => return 0.0,
        }
    }
    match parts.len() {
        3 => parts[0] * 3600.0 + parts[1] * 60.0 + parts[2],
        2 => parts[0] * 60.0 + parts[1],
        1 => parts[0],
        _ => 0.0,
    }
}

/// 合并过短、重复的字幕行，对应 `extractor._merge`。
pub fn merge(rows: Vec<Subtitle>) -> Vec<Subtitle> {
    let mut merged: Vec<Subtitle> = Vec::new();
    for mut row in rows {
        let text = row.text.trim().to_string();
        if text.is_empty() {
            continue;
        }
        if let Some(last) = merged.last_mut() {
            if text == last.text {
                last.end = row.end;
                continue;
            }
            if text.chars().count() < 6 && row.start - last.end < 0.6 {
                last.text.push_str(&text);
                last.end = row.end;
                continue;
            }
        }
        row.text = text;
        merged.push(row);
    }
    merged
}

/// YouTube json3 字幕解析，对应 `extractor._parse_json3`。
pub fn parse_json3(text: &str) -> Vec<Subtitle> {
    #[derive(Deserialize)]
    struct Json3 {
        #[serde(default)]
        events: Vec<Event>,
    }
    #[derive(Deserialize)]
    struct Event {
        #[serde(default, rename = "tStartMs")]
        t_start_ms: Option<f64>,
        #[serde(default, rename = "dDurationMs")]
        d_duration_ms: Option<f64>,
        #[serde(default)]
        segs: Vec<Seg>,
    }
    #[derive(Deserialize)]
    struct Seg {
        #[serde(default)]
        utf8: Option<String>,
    }
    let Ok(data) = serde_json::from_str::<Json3>(text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for ev in data.events {
        let content: String = ev
            .segs
            .iter()
            .map(|s| s.utf8.clone().unwrap_or_default())
            .collect::<String>()
            .trim()
            .to_string();
        if content.is_empty() {
            continue;
        }
        let start = ev.t_start_ms.unwrap_or(0.0) / 1000.0;
        let dur = ev.d_duration_ms.unwrap_or(0.0) / 1000.0;
        out.push(Subtitle {
            start: round2(start),
            end: round2(start + dur),
            text: content,
        });
    }
    merge(out)
}

fn vtt_time_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^([\d:.]+)\s*-->\s*([\d:.]+)").unwrap())
}

fn tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<[^>]+>").unwrap())
}

/// WebVTT 字幕解析，对应 `extractor._parse_vtt`。
pub fn parse_vtt(text: &str) -> Vec<Subtitle> {
    let mut out = Vec::new();
    // re.split(r"\n\s*\n", text)
    for block in split_blank_lines(text) {
        let lines: Vec<&str> = block
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let Some(&time_line) = lines.iter().find(|l| l.contains("-->")) else {
            continue;
        };
        let Some(caps) = vtt_time_re().captures(time_line) else {
            continue;
        };
        let start = ts(&caps[1]);
        let end = ts(&caps[2]);
        let content = lines
            .iter()
            .filter(|l| **l != time_line && !l.chars().all(|c| c.is_ascii_digit()) && !l.is_empty())
            .copied()
            .collect::<Vec<&str>>()
            .join(" ");
        let content = tag_re().replace_all(&content, "").trim().to_string();
        if !content.is_empty() {
            out.push(Subtitle {
                start: round2(start),
                end: round2(end),
                text: content,
            });
        }
    }
    merge(out)
}

/// 按空行块切分（等价 Python `re.split(r"\n\s*\n", text)` 的近似实现）。
fn split_blank_lines(text: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
        } else {
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(line);
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }
    blocks
}

/// bibigpt 字幕数组转换，对应 `source_api.fetch_subtitle_json` 的清洗。
pub fn from_bibigpt_rows(rows: &[Value]) -> Vec<Subtitle> {
    let mut out = Vec::new();
    for row in rows {
        let text = row
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if text.is_empty() {
            continue;
        }
        let start = row.get("from").and_then(Value::as_f64).unwrap_or_default();
        let end = row.get("to").and_then(Value::as_f64).unwrap_or_default();
        out.push(Subtitle {
            start: round2(start),
            end: round2(end),
            text,
        });
    }
    out
}

/// 供截断使用的字符数工具（保持与 Python 切片一致）。
pub fn clip(s: &str, n: usize) -> String {
    take_chars(s, n)
}
