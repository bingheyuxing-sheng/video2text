//! 模型输出 JSON 提取：对齐 `features._json_payload`。

use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;

fn fence_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(m)^```(?:json)?\s*|```$").unwrap())
}

/// 从模型输出中提取第一个可解析的 JSON 对象/数组。
/// 逐个尝试 `{` / `[` 起始位置，等价于 Python `raw_decode`。
pub fn json_payload(raw: &str) -> Option<Value> {
    let text = fence_re().replace_all(raw.trim(), "").trim().to_string();
    let bytes: Vec<char> = text.chars().collect();
    // raw_decode 从字符偏移开始；这里用字节偏移重新切串
    let mut offset = 0usize;
    for ch in &bytes {
        let size = ch.len_utf8();
        if *ch == '{' || *ch == '[' {
            if let Some(v) = decode_at(&text, offset) {
                return Some(v);
            }
        }
        offset += size;
    }
    None
}

fn decode_at(text: &str, index: usize) -> Option<Value> {
    let mut chars = serde_json::Deserializer::from_str(&text[index..]).into_iter::<Value>();
    match chars.next() {
        Some(Ok(v)) => Some(v),
        _ => None,
    }
}
