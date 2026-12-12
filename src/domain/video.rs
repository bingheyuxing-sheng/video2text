//! 内容对象辅助：与 Python 的 dict 结构逐字段对齐。

use serde_json::{json, Value};

/// 空内容骨架，对应 `extractor._empty_content`。
pub fn empty_content(url: &str, platform: &str) -> Value {
    json!({
        "url": url,
        "platform": platform,
        "videoId": "",
        "title": "",
        "cover": "",
        "author": "",
        "duration": 0,
        "publishedDate": "",
        "description": "",
        "chapters": [],
        "subtitles": [],
        "subtitleSource": "",
    })
}

/// 发给前端的元信息（字幕单独下发），对应 `app.public_content`。
pub fn public_content(content: &Value) -> Value {
    let mut out = content.as_object().cloned().unwrap_or_default();
    let count = out
        .remove("subtitles")
        .and_then(|v| v.as_array().map(|a| a.len()))
        .unwrap_or(0);
    out.insert("subtitleCount".into(), json!(count));
    Value::Object(out)
}

/// 字幕事件载荷，对应 `app._transcript_payload`。
pub fn transcript_payload(subtitles: &[Value]) -> Value {
    let chars: usize = subtitles
        .iter()
        .map(|s| {
            s.get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .count()
        })
        .sum();
    json!({ "lines": subtitles, "count": subtitles.len(), "chars": chars })
}

/// 参考站章节 → 内部章节结构，对应 `extractor._from_remote_cache` 的循环。
pub fn remote_chapters(info: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    if let Some(Value::Array(chs)) = info.get("chapters") {
        for ch in chs {
            let start = ch
                .get("from")
                .and_then(Value::as_f64)
                .or_else(|| {
                    ch.get("from")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse().ok())
                })
                .unwrap_or_default();
            let end = ch
                .get("to")
                .and_then(Value::as_f64)
                .or_else(|| {
                    ch.get("to")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse().ok())
                })
                .unwrap_or_default();
            out.push(json!({
                "start": start,
                "end": end,
                "title": ch.get("content").and_then(Value::as_str).unwrap_or(""),
                "imgUrl": ch.get("imgUrl").and_then(Value::as_str).unwrap_or(""),
            }));
        }
    }
    out
}
