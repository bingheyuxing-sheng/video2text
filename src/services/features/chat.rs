//! 视频问答与文章改写（流式）。

use std::sync::Arc;

use serde_json::{json, Value};

use super::{subtitles_of, take_chars};
use crate::domain::opts::py_str;
use crate::domain::transcript::build_transcript;
use crate::error::AppResult;
use crate::services::{llm, summarizer};
use crate::state::AppState;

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
    let transcript = build_transcript(
        &subs,
        llm::transcript_limit_for(&state.settings, override_ai.as_ref()),
    );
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
    let transcript = build_transcript(
        &subs,
        llm::transcript_limit_for(&state.settings, override_ai.as_ref()),
    );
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
