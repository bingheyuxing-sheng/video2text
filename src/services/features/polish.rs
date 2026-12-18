//! 口播稿润色：字幕合并为段落，再批量润色。

use std::sync::Arc;

use serde_json::{json, Value};

use super::{group_paragraphs, parse_string_array, rows_of};
use crate::services::llm;
use crate::state::AppState;

const POLISH_SYSTEM: &str =
    "你是视频文字稿编辑。用户会给出一个 JSON 字符串数组，每一项是一段视频口播文字。
请逐段润色，要求：
1. 保留原意、事实、数字、专有名词和时间顺序，不添加原文没有的信息。
2. 补全标点，去掉口头禅、重复、语气词和无意义停顿。
3. 让表达通顺、适合阅读，但不要改写成完全不同的文章。
4. 只输出 JSON 字符串数组，长度与输入完全一致，顺序一致，不要解释。";

pub async fn polish_paragraphs(
    state: &Arc<AppState>,
    content: &Value,
    override_ai: Option<Value>,
    mut progress: impl FnMut(usize, usize),
) -> Vec<Value> {
    let mut paragraphs = group_paragraphs(&rows_of(content), 420, 75.0);
    if paragraphs.is_empty() {
        return Vec::new();
    }
    let budget = 2500
        .max(llm::transcript_limit_for(&state.settings, override_ai.as_ref()).saturating_sub(2000));
    let mut batches: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut chars = 0usize;
    for (i, p) in paragraphs.iter().enumerate() {
        let size = p["text"].as_str().map(str::chars).map_or(0, |c| c.count());
        if !current.is_empty() && (current.len() >= 20 || chars + size > budget) {
            batches.push(std::mem::take(&mut current));
            chars = 0;
        }
        current.push(i);
        chars += size;
    }
    if !current.is_empty() {
        batches.push(current);
    }

    let mut done = 0usize;
    for batch in batches {
        let texts: Vec<String> = batch
            .iter()
            .map(|&i| paragraphs[i]["text"].as_str().unwrap_or("").to_string())
            .collect();
        let polished = polish_batch(state, &texts, override_ai.clone()).await;
        for (slot, text) in batch.iter().zip(polished) {
            paragraphs[*slot]["polished"] = json!(if text.is_empty() {
                paragraphs[*slot]["text"].as_str().unwrap_or("").to_string()
            } else {
                text
            });
        }
        done += batch.len();
        progress(done, paragraphs.len());
    }
    paragraphs
}

fn polish_batch<'a>(
    state: &'a Arc<AppState>,
    texts: &'a [String],
    override_ai: Option<Value>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<String>> + Send + 'a>> {
    Box::pin(async move {
        let call = llm::complete(
        state,
        vec![
            json!({ "role": "system", "content": POLISH_SYSTEM }),
            json!({ "role": "user", "content": serde_json::to_string(texts).unwrap_or_default() }),
        ],
        0.3,
        1,
        override_ai.clone(),
    )
    .await;
        let raw = match call {
            Ok(raw) => raw,
            Err(_) => {
                if texts.len() > 3 {
                    let mid = texts.len() / 2;
                    let mut left = polish_batch(state, &texts[..mid], override_ai.clone()).await;
                    let right = polish_batch(state, &texts[mid..], override_ai).await;
                    left.extend(right);
                    return left;
                }
                return texts.to_vec();
            }
        };
        let parsed = parse_string_array(&raw);
        if parsed.len() == texts.len() {
            return parsed;
        }
        if texts.len() > 3 {
            let mid = texts.len() / 2;
            let mut left = polish_batch(state, &texts[..mid], override_ai.clone()).await;
            let right = polish_batch(state, &texts[mid..], override_ai).await;
            left.extend(right);
            return left;
        }
        (0..texts.len())
            .map(|i| {
                let p = parsed.get(i).cloned().unwrap_or_default();
                if !p.trim().is_empty() {
                    p
                } else {
                    texts[i].clone()
                }
            })
            .collect()
    })
}
