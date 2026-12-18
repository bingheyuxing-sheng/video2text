//! 字幕逐条翻译：分批请求模型、失败二分兜底、断点续翻。

use std::sync::Arc;

use serde_json::{json, Value};

use super::{parse_string_array, rows_of, translate_lang};
use crate::error::{AppError, AppResult};
use crate::services::llm;
use crate::state::AppState;

#[allow(clippy::too_many_arguments)]
pub async fn translate_subtitles<F>(
    state: &Arc<AppState>,
    content: &Value,
    lang: &str,
    override_ai: Option<Value>,
    mut progress: impl FnMut(usize, usize),
    mut on_batch: F,
    existing: Vec<Value>,
    start: usize,
) -> Vec<Value>
where
    F: FnMut(usize, usize, Vec<Value>, usize),
{
    let lines = rows_of(content);
    if lines.is_empty() {
        return Vec::new();
    }
    let start = start.min(lines.len());
    let mut out: Vec<Value> = existing.into_iter().take(start).collect();
    let total = lines.len();
    if start >= total {
        return out;
    }
    let target = translate_lang(lang);
    let max_chars = (6000.min(3000.max(
        llm::transcript_limit_for(&state.settings, override_ai.as_ref()).saturating_sub(1500),
    )))
    .max(3000);
    let mut batches: Vec<Vec<Value>> = Vec::new();
    let mut current: Vec<Value> = Vec::new();
    let mut chars = 0usize;
    for line in &lines[start..] {
        let text = line
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .count();
        if !current.is_empty() && (current.len() >= 100 || chars + text > max_chars) {
            batches.push(std::mem::take(&mut current));
            chars = 0;
        }
        current.push(line.clone());
        chars += text;
    }
    if !current.is_empty() {
        batches.push(current);
    }

    let mut done = start;
    let mut offset = start;
    for batch in batches {
        let translated = translate_chunk(state, &batch, target, override_ai.clone()).await;
        let mut fresh: Vec<Value> = Vec::with_capacity(batch.len());
        for (i, line) in batch.iter().enumerate() {
            fresh.push(json!({
                "start": line.get("start").and_then(Value::as_f64).unwrap_or_default(),
                "end": line.get("end").and_then(Value::as_f64).unwrap_or_default(),
                "text": line.get("text").cloned().unwrap_or(Value::String(String::new())),
                "translation": translated.get(i).cloned().unwrap_or_default(),
            }));
        }
        done += fresh.len();
        let done = done.min(total);
        progress(done, total);
        let batch_start = offset;
        offset += fresh.len();
        out.extend(fresh.iter().cloned());
        // 只把本批新增行交给调用方，避免每批克隆并重发全量译文。
        on_batch(done, total, fresh, batch_start);
    }
    out
}

fn translate_chunk<'a>(
    state: &'a Arc<AppState>,
    batch: &'a [Value],
    target: &'a str,
    override_ai: Option<Value>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<String>> + Send + 'a>> {
    Box::pin(async move {
        let texts: Vec<String> = batch
            .iter()
            .map(|l| {
                l.get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            })
            .collect();
        let system = format!(
            "你是专业的字幕翻译。把用户给出的 JSON 字符串数组逐条翻译成{target}。
要求：
1. 只输出 JSON 字符串数组，长度与输入完全一致，顺序一致。
2. 每条只包含译文，不要解释、不要合并、不要拆分。
3. 保留人名、专有名词、数字、单位和时间表达。
4. 不要输出 Markdown 代码块或任何其他文字。"
        );
        let ov = override_ai.clone();
        let call: AppResult<String> = async {
        let raw = llm::complete(
            state,
            vec![
                json!({ "role": "system", "content": system }),
                json!({ "role": "user", "content": serde_json::to_string(&texts).unwrap_or_default() }),
            ],
            0.1,
            1,
            ov,
        )
        .await?;
        tokio::time::timeout(std::time::Duration::from_secs(120), async { Ok(raw) })
            .await
            .map_err(|_| AppError::Timeout("翻译超时".into()))?
    }
    .await;
        let raw = match call {
            Ok(raw) => raw,
            Err(_) => {
                if batch.len() > 20 {
                    let mid = batch.len() / 2;
                    let mut left =
                        translate_chunk(state, &batch[..mid], target, override_ai.clone()).await;
                    let right = translate_chunk(state, &batch[mid..], target, override_ai).await;
                    left.extend(right);
                    return left;
                }
                return vec![String::new(); texts.len()];
            }
        };
        let parsed = parse_string_array(&raw);
        if parsed.len() == texts.len() {
            return parsed;
        }
        if batch.len() > 20 {
            let mid = batch.len() / 2;
            let mut left = translate_chunk(state, &batch[..mid], target, override_ai.clone()).await;
            let right = translate_chunk(state, &batch[mid..], target, override_ai).await;
            left.extend(right);
            return left;
        }
        let mut padded = parsed;
        padded.resize(texts.len(), String::new());
        padded.truncate(texts.len());
        padded
    })
}
