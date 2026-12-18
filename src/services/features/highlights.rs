//! 高光片段：模型挑选片段并把时间对齐到真实字幕。

use std::sync::Arc;

use serde_json::{json, Value};

use super::{
    compact, content_duration, lang_rule, max_end_of, num_of, rows_of, subtitles_of,
    time_scale_factor,
};
use crate::domain::jsonpayload::json_payload;
use crate::domain::opts::{py_str, round2};
use crate::domain::transcript::build_transcript;
use crate::error::{AppError, AppResult};
use crate::services::{llm, summarizer};
use crate::state::AppState;

const HIGHLIGHT_SYSTEM: &str = "你是视频内容编辑。请从带时间戳的字幕中挑选 8-12 个最有价值的高光片段。
只输出 JSON 对象，格式：
{\"title\": \"整组高光的标题\", \"highlights\": [{\"start\": 12.3, \"end\": 30.5, \"title\": \"片段标题\", \"quote\": \"字幕中的原句\", \"comment\": \"40-80 字说明为什么值得看\"}]}
要求：
1. quote 尽量引用字幕原句，可以轻微删减，但不要编造。
2. start/end 为字幕中的真实秒数，且 end 大于 start。
3. 高光要覆盖视频的不同阶段，不要集中在开头。
4. 优先选择观点、结论、方法、反常识事实和有启发的例子。
5. 不要输出 Markdown 代码块或任何其他文字。";

pub async fn generate_highlights(
    state: &Arc<AppState>,
    content: &Value,
    override_ai: Option<Value>,
    language: &str,
) -> AppResult<Value> {
    let subs = subtitles_of(content);
    let transcript = build_transcript(
        &subs,
        llm::transcript_limit_for(&state.settings, override_ai.as_ref()),
    );
    let system = format!("{HIGHLIGHT_SYSTEM}\n6. {}", lang_rule(language));
    let raw = llm::complete(
        state,
        vec![
            json!({ "role": "system", "content": system }),
            json!({ "role": "user", "content": format!("{}\n\n字幕：\n{transcript}", summarizer::meta(content)) }),
        ],
        0.4,
        1,
        override_ai,
    )
    .await?;
    let mut data = json_payload(&raw).filter(|v| v.is_object() || v.is_array());
    if let Some(Value::Array(list)) = data.clone() {
        data = Some(json!({ "title": "", "highlights": list }));
    }
    let list = data
        .as_ref()
        .and_then(|d| d.get("highlights"))
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| AppError::Model("模型没有返回有效的高光 JSON".into()))?;
    let rows = rows_of(content);
    let duration = content_duration(content);
    let rows_obj: Vec<Value> = list.into_iter().filter(Value::is_object).collect();
    let factor = time_scale_factor(duration, max_end_of(&rows_obj));
    let mut out: Vec<Value> = Vec::new();
    for row in &rows_obj {
        let quote = compact(py_str(row.get("quote").unwrap_or(&Value::Null)).trim(), 300);
        if quote.is_empty() {
            continue;
        }
        let (Some(start_raw), Some(end_raw)) = (num_of(row.get("start")), num_of(row.get("end")))
        else {
            continue;
        };
        let start = (start_raw * factor).max(0.0);
        let end = end_raw * factor;
        let (start, end) = snap_time(&rows, start, end, &quote, duration);
        let title = compact(py_str(row.get("title").unwrap_or(&Value::Null)).trim(), 40);
        out.push(json!({
            "start": start,
            "end": end,
            "title": if title.is_empty() { "高光片段".to_string() } else { title },
            "quote": quote,
            "comment": compact(py_str(row.get("comment").unwrap_or(&Value::Null)).trim(), 200),
        }));
    }
    out.sort_by(|a, b| {
        a["start"]
            .as_f64()
            .partial_cmp(&b["start"].as_f64())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    if out.is_empty() {
        return Err(AppError::Model("模型没有返回有效的高光片段".into()));
    }
    out.truncate(12);
    let title = compact(
        py_str(
            data.as_ref()
                .and_then(|d| d.get("title"))
                .unwrap_or(&Value::Null),
        )
        .trim(),
        60,
    );
    Ok(
        json!({ "title": if title.is_empty() { "视频高光".to_string() } else { title }, "highlights": out }),
    )
}

/// 把模型给的时间对齐到真实字幕，避免跳转到不存在的时间点。
fn snap_time(subtitles: &[Value], start: f64, end: f64, quote: &str, duration: f64) -> (f64, f64) {
    let mut start = start;
    let mut end = end;
    if end <= start {
        end = start + 30.0;
    }
    let quote_head: String = quote.chars().take(12).collect();
    let mut best: Option<(i32, f64, f64, f64)> = None;
    for line in subtitles {
        let text = line.get("text").and_then(Value::as_str).unwrap_or("");
        if text.is_empty() {
            continue;
        }
        let s = line
            .get("start")
            .and_then(Value::as_f64)
            .unwrap_or_default();
        let e = line.get("end").and_then(Value::as_f64).unwrap_or(s);
        let overlap = (end.min(e) - start.max(s)).max(0.0);
        let contains = if !quote_head.is_empty() && text.contains(&quote_head) {
            1
        } else {
            0
        };
        let cand = (contains, overlap, s, e);
        best = Some(match best {
            None => cand,
            Some(b) => {
                if (cand.0, cand.1) > (b.0, b.1) {
                    cand
                } else {
                    b
                }
            }
        });
    }
    if let Some(b) = best {
        if b.0 > 0 || b.1 > 0.0 {
            return (round2(b.2), round2(b.3));
        }
    }
    if duration > 0.0 {
        start = start.clamp(0.0, duration);
        end = end.max(start + 5.0).min(duration);
    }
    (round2(start), round2(end))
}
