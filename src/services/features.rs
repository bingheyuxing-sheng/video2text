//! 全部 AI 能力：章节总结、翻译、润色、校对、高光、问答、文章。
//! 提示词与兜底逻辑逐字迁移自 `core/features.py`。

use std::sync::Arc;

use regex::Regex;
use serde_json::{json, Value};
use std::sync::OnceLock;

use crate::domain::chapter::even_chapters;
use crate::domain::jsonpayload::json_payload;
use crate::domain::opts::{py_str, round1, round2, take_chars};
use crate::domain::subtitle::Subtitle;
use crate::domain::transcript::{build_transcript, chapter_text};
use crate::error::{AppError, AppResult};
use crate::services::{llm, summarizer};
use crate::state::AppState;

pub fn translate_lang(lang: &str) -> &'static str {
    match lang {
        "zh-CN" => "简体中文",
        "zh-TW" => "繁體中文",
        "en" => "English",
        "ja" => "日本語",
        "ko" => "한국어",
        "es" => "Español",
        "fr" => "Français",
        "de" => "Deutsch",
        "ru" => "Русский",
        "pt" => "Português",
        "it" => "Italiano",
        "ar" => "العربية",
        _ => "English",
    }
}

pub fn is_translate_lang(lang: &str) -> bool {
    matches!(
        lang,
        "zh-CN" | "zh-TW" | "en" | "ja" | "ko" | "es" | "fr" | "de" | "ru" | "pt" | "it" | "ar"
    )
}

fn lang_rule(language: &str) -> &'static str {
    summarizer::lang_instruction(language)
}

pub fn content_duration(content: &Value) -> f64 {
    let mut duration = content
        .get("duration")
        .and_then(Value::as_f64)
        .unwrap_or_default();
    if duration <= 0.0 {
        let subs = content
            .get("subtitles")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if let Some(last) = subs.last() {
            duration = last
                .get("end")
                .and_then(Value::as_f64)
                .or_else(|| last.get("start").and_then(Value::as_f64))
                .unwrap_or_default();
        }
    }
    duration
}

fn coverage(chapters: &[Value]) -> f64 {
    chapters
        .iter()
        .map(|c| c.get("end").and_then(Value::as_f64).unwrap_or_default())
        .fold(0.0_f64, f64::max)
}

/// 对应 `features.plan_chapters`。
pub async fn plan_chapters(
    state: &Arc<AppState>,
    content: &Value,
    override_ai: Option<Value>,
    language: &str,
) -> Vec<Value> {
    let duration = content_duration(content);
    let chapters = summarizer::generate_chapters(state, content, override_ai, language)
        .await
        .unwrap_or_default();
    if chapters.is_empty()
        || chapters.len() < 3
        || (duration >= 300.0 && coverage(&chapters) < duration * 0.6)
    {
        return even_chapters(content, 0);
    }
    chapters
}

fn compact(text: &str, limit: usize) -> String {
    static WS: OnceLock<Regex> = OnceLock::new();
    let collapsed: String = WS
        .get_or_init(|| Regex::new(r"\s+").unwrap())
        .replace_all(text, " ")
        .to_string();
    let collapsed = collapsed.trim().to_string();
    if collapsed.chars().count() <= limit {
        collapsed
    } else {
        format!("{}…", take_chars(&collapsed, limit).trim_end())
    }
}

fn subtitles_of(content: &Value) -> Vec<Subtitle> {
    summarizer::subtitles_of(content)
}

fn rows_of(content: &Value) -> Vec<Value> {
    content
        .get("subtitles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// 对应 `features.summarize_chapters`。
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
    let budget = llm::transcript_limit(override_ai.as_ref());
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
    let transcript = build_transcript(&subs, llm::transcript_limit(override_ai.as_ref()));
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
    let max_end = rows
        .iter()
        .map(|r| {
            r.get("end")
                .map(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                        .unwrap_or_default()
                })
                .unwrap_or_default()
        })
        .fold(0.0_f64, f64::max);
    let factor = if duration >= 300.0 && max_end > 0.0 && max_end <= 120.0_f64.min(duration / 10.0)
    {
        60.0
    } else {
        1.0
    };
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
        let num = |v: Option<&Value>| {
            v.and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
        };
        let start_raw = num(row.get("start")).unwrap_or_default();
        let end_raw = num(row.get("end")).unwrap_or(start_raw);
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

fn parse_string_array(raw: &str) -> Vec<String> {
    if let Some(Value::Array(list)) = json_payload(raw) {
        return list
            .iter()
            .map(|x| {
                if x.is_null() {
                    String::new()
                } else {
                    py_str(x).trim().to_string()
                }
            })
            .collect();
    }
    // 兜底：按行解析编号列表
    static NUM: OnceLock<Regex> = OnceLock::new();
    let num_re = NUM.get_or_init(|| Regex::new(r"^\s*(?:\d+[.、)]|[-*])\s*").unwrap());
    let mut rows = Vec::new();
    for line in raw.lines() {
        let mut line = line.trim().trim_matches(',').to_string();
        if line.is_empty() {
            continue;
        }
        line = num_re.replace(&line, "").to_string();
        let line = line.trim().trim_matches('"').trim().to_string();
        if !line.is_empty() && !line.starts_with(['[', ']', '{', '}']) {
            rows.push(line);
        }
    }
    rows
}

/// 逐条翻译字幕；`on_batch` 用于断点保存与事件推送。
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
    F: FnMut(usize, usize, Vec<Value>),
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
    let max_chars = (6000
        .min(3000.max(llm::transcript_limit(override_ai.as_ref()).saturating_sub(1500))))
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
    for batch in batches {
        let translated = translate_chunk(state, &batch, target, override_ai.clone()).await;
        for (i, line) in batch.iter().enumerate() {
            out.push(json!({
                "start": line.get("start").and_then(Value::as_f64).unwrap_or_default(),
                "end": line.get("end").and_then(Value::as_f64).unwrap_or_default(),
                "text": line.get("text").cloned().unwrap_or(Value::String(String::new())),
                "translation": translated.get(i).cloned().unwrap_or_default(),
            }));
        }
        done += batch.len();
        let done = done.min(total);
        progress(done, total);
        on_batch(done, total, out.clone());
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

/// 把逐句字幕合并成适合阅读的段落，保留时间范围。
pub fn group_paragraphs(subtitles: &[Value], target_chars: usize, max_seconds: f64) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut buf: Vec<String> = Vec::new();
    let mut start: Option<f64> = None;
    let mut end = 0.0;
    let mut chars = 0usize;
    for line in subtitles {
        let text = line
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if text.is_empty() {
            continue;
        }
        let ls = line
            .get("start")
            .and_then(Value::as_f64)
            .unwrap_or_default();
        let le = line.get("end").and_then(Value::as_f64).unwrap_or(ls);
        if start.is_none() {
            start = Some(ls);
        }
        end = le;
        chars += text.chars().count();
        buf.push(text);
        if chars >= target_chars || (end - start.unwrap()) >= max_seconds {
            out.push(json!({
                "start": round2(start.unwrap()),
                "end": round2(end),
                "text": buf.concat(),
            }));
            buf.clear();
            start = None;
            chars = 0;
        }
    }
    if !buf.is_empty() {
        if let Some(s) = start {
            out.push(json!({ "start": round2(s), "end": round2(end), "text": buf.concat() }));
        }
    }
    out
}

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
    let budget = 2500.max(llm::transcript_limit(override_ai.as_ref()).saturating_sub(2000));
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
    let transcript = build_transcript(&subs, llm::transcript_limit(override_ai.as_ref()));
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
    let max_end = rows_obj
        .iter()
        .map(|r| {
            r.get("end")
                .map(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                        .unwrap_or_default()
                })
                .unwrap_or_default()
        })
        .fold(0.0_f64, f64::max);
    let factor = if duration >= 300.0 && max_end > 0.0 && max_end <= 120.0_f64.min(duration / 10.0)
    {
        60.0
    } else {
        1.0
    };
    let mut out: Vec<Value> = Vec::new();
    for row in &rows_obj {
        let quote = compact(py_str(row.get("quote").unwrap_or(&Value::Null)).trim(), 300);
        if quote.is_empty() {
            continue;
        }
        let num = |v: Option<&Value>| {
            v.and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
        };
        let (Some(start_raw), Some(end_raw)) = (num(row.get("start")), num(row.get("end"))) else {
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
    let budget = 2500.max(llm::transcript_limit(override_ai.as_ref()).saturating_sub(2000));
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

const CHAT_SYSTEM: &str = "你是视频内容助手。你只能根据提供的视频字幕回答用户问题。
要求：
1. 使用用户提问的语言回答。
2. 引用字幕依据时用 [mm:ss] 标注时间点。
3. 字幕没有提到的信息，要明确说“字幕里没有提到”，不要编造。
4. 回答简洁、有结构；需要时用列表。";

pub async fn stream_chat(
    state: &Arc<AppState>,
    content: &Value,
    messages: &[Value],
    override_ai: Option<Value>,
) -> AppResult<impl futures_util::Stream<Item = AppResult<String>>> {
    let subs = subtitles_of(content);
    let transcript = build_transcript(&subs, llm::transcript_limit(override_ai.as_ref()));
    let system = format!(
        "{CHAT_SYSTEM}\n\n视频资料：\n{}\n\n字幕：\n{transcript}",
        summarizer::meta(content)
    );
    let mut conv: Vec<Value> = vec![json!({ "role": "system", "content": system })];
    for message in messages.iter().rev().take(10).rev() {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        let text = py_str(message.get("content").unwrap_or(&Value::Null))
            .trim()
            .to_string();
        if (role == "user" || role == "assistant") && !text.is_empty() {
            conv.push(json!({ "role": role, "content": take_chars(&text, 4000) }));
        }
    }
    llm::stream_chat(state, conv, 0.4, 3, override_ai).await
}

const ARTICLE_SYSTEM: &str =
    "你是资深内容编辑。请把视频字幕改写成一篇结构完整、可读性强的 Markdown 文章。
要求：
1. 起一个准确的标题，并写一段导语。
2. 用 3-6 个小节组织正文，小标题简洁。
3. 保留关键事实、案例、数据和时间点，不要编造字幕中没有的信息。
4. 结尾给出总结或行动建议。
5. 使用与字幕相同的语言，除非用户另有要求。
6. 直接输出 Markdown 正文，不要输出解释性前言。";

pub async fn stream_article(
    state: &Arc<AppState>,
    content: &Value,
    override_ai: Option<Value>,
    summary: &str,
) -> AppResult<impl futures_util::Stream<Item = AppResult<String>>> {
    let subs = subtitles_of(content);
    let transcript = build_transcript(&subs, llm::transcript_limit(override_ai.as_ref()));
    let mut parts = vec![summarizer::meta(content)];
    if !summary.is_empty() {
        parts.push(format!(
            "已有总结（可参考，但不要照抄）：\n{}",
            take_chars(summary, 4000)
        ));
    }
    parts.push(format!("字幕：\n{transcript}"));
    llm::stream_chat(
        state,
        vec![
            json!({ "role": "system", "content": ARTICLE_SYSTEM }),
            json!({ "role": "user", "content": parts.join("\n\n") }),
        ],
        0.5,
        3,
        override_ai,
    )
    .await
}
