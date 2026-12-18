//! 合集服务：聚合总结与合集问答。对齐 `core/collections.py`。

use std::sync::Arc;

use serde_json::{json, Value};

use crate::domain::opts::{py_str, take_chars};
use crate::services::llm;
use crate::state::AppState;

fn context(collection: &Value, limit: usize) -> String {
    let items = collection
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut parts: Vec<String> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let mut summary = item
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if summary.is_empty() {
            summary = "（暂无总结）".into();
        }
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .or_else(|| item.get("url").and_then(Value::as_str))
            .unwrap_or("");
        let author = item.get("author").and_then(Value::as_str).unwrap_or("");
        parts.push(format!(
            "### {}. {title}\n作者：{}\n总结：{}",
            index + 1,
            if author.is_empty() { "未知" } else { author },
            take_chars(&summary, 3000),
        ));
    }
    let text = parts.join("\n\n");
    if text.chars().count() <= limit {
        text
    } else {
        format!("{}\n...[后续内容省略]...", take_chars(&text, limit))
    }
}

const AGGREGATE_SYSTEM: &str = "你是研究助理。下面是一个合集（知识库）中多个视频的标题与总结。
请生成一篇合集总览，使用 Markdown，结构如下：
## 合集概览
用 2-3 段概括这个合集在讨论什么、覆盖范围与整体价值。
## 共同主题
列出 3-6 个贯穿多个视频的共同主题。
## 各视频要点
- **视频标题**：一句话要点（每个视频一条）
## 差异与互补
说明不同视频在视角、结论或方法上的差异与互补关系。
## 结论与行动建议
给出 3-5 条可执行的结论或建议。
要求：
1. 只基于提供的总结，不要编造视频中没有的信息。
2. 引用视频时使用原标题。
3. 不要输出解释性前言或结语。";

pub async fn aggregate_stream(
    state: &Arc<AppState>,
    collection: &Value,
    override_ai: Option<Value>,
    language: &str,
) -> crate::error::AppResult<impl futures_util::Stream<Item = crate::error::AppResult<String>>> {
    let messages = vec![
        json!({
            "role": "system",
            "content": format!(
                "{AGGREGATE_SYSTEM}\n4. {}",
                crate::services::summarizer::lang_instruction(language)
            ),
        }),
        json!({
            "role": "user",
            "content": format!(
                "合集名称：{}\n\n{}",
                collection.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("未命名合集"),
                context(collection, llm::transcript_limit_for(&state.settings, override_ai.as_ref())),
            ),
        }),
    ];
    llm::stream_chat(state, messages, 0.4, 3, override_ai).await
}

const COLLECTION_CHAT_SYSTEM: &str =
    "你是合集知识库助手。你只能根据提供的合集视频标题与总结回答用户问题。
要求：
1. 使用用户提问的语言回答。
2. 引用依据时说明是哪个视频（用标题）。
3. 合集里没有的信息，明确说“合集里没有提到”，不要编造。
4. 回答简洁、有结构；需要时用列表。";

pub async fn chat_stream(
    state: &Arc<AppState>,
    collection: &Value,
    messages: &[Value],
    override_ai: Option<Value>,
) -> crate::error::AppResult<impl futures_util::Stream<Item = crate::error::AppResult<String>>> {
    let system = format!(
        "{COLLECTION_CHAT_SYSTEM}\n\n合集名称：{}\n\n合集资料：\n{}",
        collection
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("未命名合集"),
        context(
            collection,
            llm::transcript_limit_for(&state.settings, override_ai.as_ref())
        ),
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
