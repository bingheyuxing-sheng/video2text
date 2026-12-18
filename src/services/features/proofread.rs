//! 字幕校对：按批请求模型修正错别字、标点与断句。

use std::sync::Arc;

use serde_json::{json, Value};

use super::{parse_string_array, rows_of};
use crate::domain::jsonpayload::json_payload;
use crate::domain::opts::py_str;
use crate::services::llm;
use crate::state::AppState;

const PROOFREAD_SYSTEM: &str = "你是专业字幕校对员。用户会给出一个 JSON 数组，每项包含 index 和 text。
请逐条校对字幕，要求：
1. 修正语音识别造成的错别字、同音字、专有名词、断句和标点错误。
2. 保留原意、事实、数字和时间顺序，不添加原文没有的信息。
3. 不要合并或拆分条目，每条保持独立。
4. 只输出 JSON 对象：{\"items\":[{\"index\":0,\"text\":\"校对后的文本\"}]}，index 必须与输入一致，不要输出其他文字。";

pub async fn proofread_subtitles(
    state: &Arc<AppState>,
    content: &Value,
    override_ai: Option<Value>,
    mut progress: impl FnMut(usize, usize),
) -> Vec<Value> {
    let lines = rows_of(content);
    if lines.is_empty() {
        return Vec::new();
    }
    let budget = 2500
        .max(llm::transcript_limit_for(&state.settings, override_ai.as_ref()).saturating_sub(2000));
    let mut batches: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut chars = 0usize;
    for (i, line) in lines.iter().enumerate() {
        let size = line
            .get("text")
            .and_then(Value::as_str)
            .map(str::chars)
            .map_or(0, |c| c.count());
        if !current.is_empty() && (current.len() >= 40 || chars + size > budget) {
            batches.push(std::mem::take(&mut current));
            chars = 0;
        }
        current.push(i);
        chars += size;
    }
    if !current.is_empty() {
        batches.push(current);
    }

    let mut fixed: Vec<String> = lines
        .iter()
        .map(|l| {
            l.get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        })
        .collect();
    let mut done = 0usize;
    for batch in batches {
        let payload: Vec<Value> = batch
            .iter()
            .map(|&i| json!({ "index": i, "text": fixed[i] }))
            .collect();
        let call = llm::complete(
            state,
            vec![
                json!({ "role": "system", "content": PROOFREAD_SYSTEM }),
                json!({ "role": "user", "content": serde_json::to_string(&payload).unwrap_or_default() }),
            ],
            0.2,
            1,
            override_ai.clone(),
        )
        .await;
        if let Ok(raw) = call {
            let data = json_payload(&raw);
            let items = match &data {
                Some(Value::Object(map)) => map.get("items").cloned(),
                Some(Value::Array(list)) => Some(Value::Array(list.clone())),
                _ => None,
            };
            match items {
                Some(Value::Array(list)) => {
                    for row in list {
                        let Value::Object(map) = row else { continue };
                        let Some(idx) = map.get("index").and_then(|v| {
                            v.as_i64()
                                .or_else(|| v.as_f64().map(|f| f as i64))
                                .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
                        }) else {
                            continue;
                        };
                        if idx < 0 || idx as usize >= fixed.len() {
                            continue;
                        }
                        if !batch.contains(&(idx as usize)) {
                            continue;
                        }
                        let text = py_str(map.get("text").unwrap_or(&Value::Null))
                            .trim()
                            .to_string();
                        if !text.is_empty() {
                            fixed[idx as usize] = text;
                        }
                    }
                }
                _ => {
                    let parsed = parse_string_array(&raw);
                    for (slot, text) in batch.iter().zip(parsed) {
                        let text = text.trim().to_string();
                        if !text.is_empty() {
                            fixed[*slot] = text;
                        }
                    }
                }
            }
        }
        done += batch.len();
        progress(done, lines.len());
    }
    lines
        .iter()
        .enumerate()
        .map(|(i, line)| {
            json!({
                "start": line.get("start").and_then(Value::as_f64).unwrap_or_default(),
                "end": line.get("end").and_then(Value::as_f64).unwrap_or_default(),
                "text": if fixed[i].is_empty() { line.get("text").and_then(Value::as_str).unwrap_or("").to_string() } else { fixed[i].clone() },
            })
        })
        .collect()
}
