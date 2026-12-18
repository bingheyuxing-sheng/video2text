//! 章节总结：时间线逐章摘要与主题模式划分。

use std::sync::Arc;

use serde_json::{json, Value};

use super::{
    compact, content_duration, coverage, lang_rule, max_end_of, num_of, plan_chapters,
    subtitles_of, time_scale_factor,
};
use crate::domain::jsonpayload::json_payload;
use crate::domain::opts::{py_str, round1, take_chars};
use crate::domain::transcript::{build_transcript, chapter_text};
use crate::error::AppResult;
use crate::services::{llm, summarizer};
use crate::state::AppState;

pub async fn summarize_chapters(
    state: &Arc<AppState>,
    content: &Value,
    mut chapters: Vec<Value>,
    mode: &str,
    focus_topics: &[String],
    language: &str,
    override_ai: Option<Value>,
) -> Value {
    let subs = subtitles_of(content);
    let focus: Vec<String> = focus_topics
        .iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    if subs.is_empty() {
        return json!({ "summary": "", "chapters": [], "mode": mode, "focusTopics": focus });
    }
    let mut mode = mode.to_string();

    if mode == "thematic" {
        if let Some(result) =
            thematic_chapters(state, content, &focus, language, override_ai.clone()).await
        {
            return result;
        }
        mode = "timeline".into();
    }

    if chapters.is_empty() {
        chapters = plan_chapters(state, content, override_ai.clone(), language).await;
    }
    if chapters.is_empty() {
        return json!({ "summary": "", "chapters": [], "mode": mode, "focusTopics": focus });
    }

    let summaries =
        timeline_summaries(state, content, &chapters, language, override_ai.clone()).await;

    let mut out_chapters: Vec<Value> = Vec::new();
    for (i, chapter) in chapters.iter().enumerate() {
        let info = summaries.get(&i).cloned().unwrap_or(Value::Null);
        let mut title = info
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if title.is_empty() || title.chars().count() > 24 {
            title = chapter
                .get("title")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("第 {} 章", i + 1));
        }
        out_chapters.push(json!({
            "start": chapter.get("start").and_then(Value::as_f64).unwrap_or_default(),
            "end": chapter.get("end").and_then(Value::as_f64).unwrap_or_default(),
            "title": title,
            "summary": info.get("summary").and_then(Value::as_str).unwrap_or(""),
        }));
    }
    let mut overall = out_chapters
        .iter()
        .map(|c| c["summary"].as_str().unwrap_or(""))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    overall = take_chars(&overall, 800);
    if out_chapters.len() > 1 {
        overall = compact(&overall, 600);
    }
    json!({ "summary": overall, "chapters": out_chapters, "mode": mode, "focusTopics": focus })
}

async fn timeline_summaries(
    state: &Arc<AppState>,
    content: &Value,
    chapters: &[Value],
    language: &str,
    override_ai: Option<Value>,
) -> std::collections::HashMap<usize, Value> {
    let subs = subtitles_of(content);
    let budget = llm::transcript_limit_for(&state.settings, override_ai.as_ref());
    let per_chapter = (500.max((budget.saturating_sub(1200)) / 1.max(chapters.len()))).max(500);
    let payload: Vec<Value> = chapters
        .iter()
        .enumerate()
        .map(|(i, chapter)| {
            let start = chapter
                .get("start")
                .and_then(Value::as_f64)
                .unwrap_or_default();
            let end = chapter.get("end").and_then(Value::as_f64).unwrap_or(start);
            json!({
                "index": i,
                "title": chapter.get("title").and_then(Value::as_str).unwrap_or(""),
                "start": start,
                "end": end,
                "text": chapter_text(&subs, start, end, per_chapter),
            })
        })
        .collect();
    let system = format!(
        "你是视频内容编辑。根据章节标题和该章字幕，为每一章写一个精炼标题和一段 80-150 字的摘要。
只输出 JSON 对象，格式：
{{\"overall\": \"全片章节总览，150-250 字\", \"chapters\": [{{\"index\": 0, \"title\": \"不超过 16 字的章节标题\", \"summary\": \"本章摘要\"}}]}}
要求：
1. 摘要必须基于该章字幕，不要编造。
2. chapters 的 index 与输入一一对应，不要遗漏。
3. 标题要概括本章主题，不要照抄第一句话。
4. {}
5. 不要输出 Markdown 代码块或任何其他文字。",
        lang_rule(language)
    );
    let user = format!(
        "视频：{}\n\n章节与字幕：\n{}",
        content.get("title").and_then(Value::as_str).unwrap_or(""),
        serde_json::to_string(&payload).unwrap_or_default()
    );
    let attempt: AppResult<Option<std::collections::HashMap<usize, Value>>> = async {
        let raw = llm::complete(state, vec![
            json!({ "role": "system", "content": system.clone() }),
            json!({ "role": "user", "content": user.clone() }),
        ], 0.3, 3, override_ai.clone()).await?;
        let data = json_payload(&raw).filter(|v| v.is_object());
        let Some(list) = data.as_ref().and_then(|d| d.get("chapters")).and_then(Value::as_array) else {
            return Ok(None);
        };
        let mut out: std::collections::HashMap<usize, Value> = std::collections::HashMap::new();
        for row in list {
            let Value::Object(map) = row else { continue };
            let Some(idx) = map.get("index").and_then(|v| {
                v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
            }) else { continue };
            if idx < 0 {
                continue;
            }
            out.insert(
                idx as usize,
                json!({
                    "title": compact(py_str(map.get("title").unwrap_or(&Value::Null)).trim(), 30),
                    "summary": compact(py_str(map.get("summary").unwrap_or(&Value::Null)).trim(), 600),
                }),
            );
        }
        Ok((!out.is_empty()).then_some(out))
    }
    .await;
    if let Ok(Some(out)) = attempt {
        return out;
    }

    // 结构化输出失败时退化为逐章生成，保证部分可用
    let mut out = std::collections::HashMap::new();
    for (i, chapter) in chapters.iter().take(10).enumerate() {
        let start = chapter
            .get("start")
            .and_then(Value::as_f64)
            .unwrap_or_default();
        let end = chapter.get("end").and_then(Value::as_f64).unwrap_or(start);
        let text = chapter_text(&subs, start, end, 2600);
        if text.is_empty() {
            continue;
        }
        let raw = llm::complete(
            state,
            vec![
                json!({ "role": "system", "content": format!("用 80-150 字概括这一章视频内容，只输出摘要正文。{}", lang_rule(language)) }),
                json!({ "role": "user", "content": format!("章节：{}\n\n{text}", chapter.get("title").and_then(Value::as_str).unwrap_or("")) }),
            ],
            0.3,
            3,
            override_ai.clone(),
        )
        .await;
        if let Ok(raw) = raw {
            out.insert(i, json!({ "title": "", "summary": compact(&raw, 600) }));
        }
    }
    out
}

async fn thematic_chapters(
    state: &Arc<AppState>,
    content: &Value,
    focus: &[String],
    language: &str,
    override_ai: Option<Value>,
) -> Option<Value> {
    let subs = subtitles_of(content);
    let transcript = build_transcript(
        &subs,
        llm::transcript_limit_for(&state.settings, override_ai.as_ref()),
    );
    let focus_rule = if focus.is_empty() {
        "自动提炼 3-6 个贯穿全片的核心主题。".to_string()
    } else {
        format!("优先围绕这些聚焦主题组织章节：{}。", focus.join("、"))
    };
    let system = format!(
        "你是视频内容编辑。请按主题（而不是严格时间线）把视频划分为 3-6 个部分。
{focus_rule}
只输出 JSON 对象，格式：
{{\"overall\": \"全片主题总览，120-200 字\", \"chapters\": [{{\"title\": \"主题名\", \"start\": 0, \"end\": 120, \"summary\": \"该主题的 80-120 字摘要\"}}]}}
要求：
1. start/end 为秒数，来自字幕中的真实时间，按时间排序且 end 大于 start。
2. 每个主题的标题精炼（不超过 16 字）。
3. 章节要覆盖视频的主要时间段，不要只总结开头。
4. {}
5. 不要输出 Markdown 代码块或任何其他文字。",
        lang_rule(language)
    );
    let raw = llm::complete(
        state,
        vec![
            json!({ "role": "system", "content": system }),
            json!({ "role": "user", "content": format!("{}\n\n字幕：\n{transcript}", summarizer::meta(content)) }),
        ],
        0.3,
        3,
        override_ai,
    )
    .await
    .ok()?;

    let mut data = json_payload(&raw)?;
    if data.is_array() {
        data = json!({ "overall": "", "chapters": data });
    }
    let list = data.get("chapters").and_then(Value::as_array).cloned()?;
    let duration = content_duration(content);
    let rows: Vec<Value> = list.into_iter().filter(Value::is_object).collect();
    let factor = time_scale_factor(duration, max_end_of(&rows));
    let mut chapters: Vec<Value> = Vec::new();
    for row in &rows {
        let title = row
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if title.is_empty() {
            continue;
        }
        let start_raw = num_of(row.get("start")).unwrap_or_default();
        let end_raw = num_of(row.get("end")).unwrap_or(start_raw);
        let mut start = (start_raw * factor).max(0.0);
        let mut end = end_raw * factor;
        if duration > 0.0 {
            start = start.min(duration);
            end = end.min(duration);
        }
        if end <= start {
            end = if duration > 0.0 {
                (start + 120.0).min(duration)
            } else {
                start + 120.0
            };
        }
        if end <= start {
            continue;
        }
        chapters.push(json!({
            "start": round1(start),
            "end": round1(end),
            "title": take_chars(&title, 40),
            "summary": compact(py_str(row.get("summary").unwrap_or(&Value::Null)).trim(), 500),
        }));
    }
    if chapters.len() < 2 {
        return None;
    }
    chapters.sort_by(|a, b| {
        a["start"]
            .as_f64()
            .partial_cmp(&b["start"].as_f64())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    if duration >= 300.0 && coverage(&chapters) < duration * 0.4 {
        return None;
    }
    let mut overall = compact(
        py_str(data.get("overall").unwrap_or(&Value::Null)).trim(),
        800,
    );
    if overall.is_empty() {
        overall = compact(
            &chapters
                .iter()
                .map(|c| c["summary"].as_str().unwrap_or(""))
                .collect::<Vec<_>>()
                .join(" "),
            600,
        );
    }
    Some(
        json!({ "summary": overall, "chapters": chapters, "mode": "thematic", "focusTopics": focus }),
    )
}
