//! 请求参数清洗：逐字对齐 Python `app.py` 的 clean_* 系列函数。

use regex::Regex;
use serde_json::{json, Value};
use std::sync::OnceLock;

use crate::util::{md5_prefix, now_ts};
use unicode_normalization::UnicodeNormalization;

pub const TEMPLATES: &[&str] = &[
    "default",
    "brief",
    "detailed",
    "academic",
    "xiaohongshu",
    "script",
    "custom",
];

pub const LANGUAGES: &[&str] = &["auto", "zh-CN", "zh-TW", "en", "ja", "ko"];

/// Python 的 `str(value)` 近似实现（覆盖清洗函数会用到的标量类型）。
pub fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => {
            if *b {
                "True".into()
            } else {
                "False".into()
            }
        }
        Value::Null => "None".into(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// Python `str(x or "")`：falsy 值（None/False/0/""/[]/{}）得到空串。
fn py_str_or_empty(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => {
            if *b {
                "True".into()
            } else {
                String::new()
            }
        }
        Value::String(s) => s.clone(),
        Value::Number(n) => {
            if n.as_f64().unwrap_or(1.0) == 0.0 {
                String::new()
            } else {
                n.to_string()
            }
        }
        Value::Array(a) if a.is_empty() => String::new(),
        Value::Object(o) if o.is_empty() => String::new(),
        other => py_str(other),
    }
}

/// Python `str.strip()`：按 Unicode 空白裁剪。
pub fn py_strip(s: &str) -> String {
    s.trim().to_string()
}

/// 按字符数截断（Python 切片语义）。
pub fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn default_options() -> Value {
    json!({
        "template": "default",
        "language": "auto",
        "detailLevel": 2,
        "showEmoji": true,
        "showTimestamp": true,
        "customPrompt": "",
    })
}

pub fn default_summary_options() -> Value {
    default_options()
}

/// 对应 `app.clean_summary_options`。
pub fn clean_summary_options(raw: Option<&Value>) -> Value {
    let mut opts = default_options();
    let Some(Value::Object(map)) = raw else {
        return opts;
    };
    if let Some(Value::String(t)) = map.get("template") {
        if TEMPLATES.contains(&t.as_str()) {
            opts["template"] = json!(t);
        }
    }
    if let Some(Value::String(l)) = map.get("language") {
        if LANGUAGES.contains(&l.as_str()) {
            opts["language"] = json!(l);
        }
    }
    // int(raw.get("detailLevel", 默认)) 后钳位到 1..3；转换失败保持原值
    let converted: Option<i64> = match map.get("detailLevel") {
        None => Some(2),
        Some(Value::Number(n)) => n.as_f64().map(|f| f as i64),
        Some(Value::Bool(b)) => Some(if *b { 1 } else { 0 }),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        Some(_) => None,
    };
    if let Some(detail) = converted {
        opts["detailLevel"] = json!(detail.clamp(1, 3));
    }
    for key in ["showEmoji", "showTimestamp"] {
        if let Some(Value::Bool(b)) = map.get(key) {
            opts[key] = json!(b);
        }
    }
    if let Some(Value::String(c)) = map.get("customPrompt") {
        opts["customPrompt"] = json!(take_chars(&py_strip(c), 2000));
    }
    opts
}

/// 对应 `app.summary_variant`：排序紧凑 JSON 的 md5 前 10 位。
/// serde_json 的 Map 默认按键排序，序列化即紧凑格式。
pub fn summary_variant(opts: &Value) -> String {
    md5_prefix(
        serde_json::to_string(opts).unwrap_or_default().as_bytes(),
        10,
    )
}

/// 总结功能缓存键：在变体哈希后追加提示词版本。
/// 升级总结结构时递增版本号，旧总结会自然失效并重新生成。
pub fn summary_feature_key(opts: &Value) -> String {
    format!("{}-v2", summary_variant(opts))
}

pub fn clean_language(raw: Option<&Value>) -> String {
    match raw {
        Some(Value::String(s)) if LANGUAGES.contains(&s.as_str()) => s.clone(),
        _ => "auto".into(),
    }
}

fn focus_split_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[,，、\n]+").unwrap())
}

/// 对应 `app.clean_focus`。
pub fn clean_focus(raw: Option<&Value>) -> Vec<String> {
    let items: Vec<String> = match raw {
        Some(Value::Array(list)) => list.iter().map(py_str).collect(),
        Some(Value::String(s)) => focus_split_re().split(s).map(|p| p.to_string()).collect(),
        _ => Vec::new(),
    };
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let item = take_chars(&py_strip(&item), 40);
        if !item.is_empty() && !out.contains(&item) {
            out.push(item);
        }
        if out.len() >= 6 {
            break;
        }
    }
    out
}

/// Python `round(v, 2)`：格式化两位小数后回读。
pub fn round2(v: f64) -> f64 {
    format!("{v:.2}").parse().unwrap_or(v)
}

pub fn round1(v: f64) -> f64 {
    format!("{v:.1}").parse().unwrap_or(v)
}

/// 对应 `app.clean_timestamps`。
pub fn clean_timestamps(raw: Option<&Value>) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    let Some(Value::Array(list)) = raw else {
        return out;
    };
    for value in list.iter().take(20) {
        let parsed: Option<f64> = match value {
            Value::Number(n) => n.as_f64(),
            Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Value::String(s) => s.trim().parse().ok(),
            _ => None,
        };
        let Some(point) = parsed.map(round2) else {
            continue;
        };
        if (0.0..=100000.0).contains(&point) && !out.contains(&point) {
            out.push(point);
        }
    }
    out
}

/// 对应 `app.clean_messages`。
pub fn clean_messages(raw: Option<&Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let Some(Value::Array(list)) = raw else {
        return out;
    };
    for message in list.iter().rev().take(12).rev() {
        let Value::Object(map) = message else {
            continue;
        };
        let role = map.get("role").and_then(Value::as_str).unwrap_or("");
        let text = py_strip(&py_str_or_empty(map.get("content").unwrap_or(&Value::Null)));
        if (role == "user" || role == "assistant") && !text.is_empty() {
            out.push(json!({ "role": role, "content": take_chars(&text, 4000) }));
        }
    }
    out
}

/// 对应 `app.clean_ai`：无有效字段时返回 None。
pub fn clean_ai(raw: Option<&Value>) -> Option<Value> {
    let Value::Object(map) = raw? else {
        return None;
    };
    let mut out = serde_json::Map::new();
    for key in ["baseUrl", "apiKey", "model"] {
        if let Some(Value::String(v)) = map.get(key) {
            let v = py_strip(v);
            if !v.is_empty() {
                out.insert(key.into(), json!(take_chars(&v, 300)));
            }
        }
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

/// 对应 `app.clean_cookie`。
pub fn clean_cookie(raw: Option<&Value>) -> String {
    match raw {
        Some(Value::String(s)) => take_chars(&py_strip(s), 8000),
        _ => String::new(),
    }
}

/// 章节缓存 key，对应 `app.chapter_stream` 中的 key 构造。
pub fn chapter_key(mode: &str, language: &str, focus: &[String]) -> String {
    let joined = focus.join("|");
    format!("{mode}|{language}|{}", md5_prefix(joined.as_bytes(), 8))
}

/// 合集条目时间戳辅助（保持与 Python 相同的浮点秒）。
pub fn timestamp() -> f64 {
    now_ts()
}

/// NFKC 归一化（供其他模块复用）。
pub fn nfkc(s: &str) -> String {
    s.nfkc().collect()
}
