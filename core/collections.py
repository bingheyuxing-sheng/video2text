"""合集 / 知识库：聚合总结与合集问答。"""
from __future__ import annotations

from typing import Any, AsyncIterator

from . import llm, summarizer


def _lang_rule(language: str) -> str:
    return summarizer.LANGUAGE_INSTRUCTIONS.get(language, summarizer.LANGUAGE_INSTRUCTIONS["auto"])


def _context(collection: dict[str, Any], limit: int = 12000) -> str:
    parts = []
    for index, item in enumerate(collection.get("items") or [], 1):
        summary = (item.get("summary") or "").strip()
        if not summary:
            summary = "（暂无总结）"
        parts.append(
            f"### {index}. {item.get('title') or item.get('url')}\n"
            f"作者：{item.get('author') or '未知'}\n"
            f"总结：{summary[:3000]}"
        )
    text = "\n\n".join(parts)
    return text if len(text) <= limit else text[:limit] + "\n...[后续内容省略]..."


AGGREGATE_SYSTEM = """你是研究助理。下面是一个合集（知识库）中多个视频的标题与总结。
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
3. 不要输出解释性前言或结语。"""


async def aggregate_summary_stream(
    collection: dict[str, Any],
    ai: dict[str, Any] | None = None,
    language: str = "auto",
) -> AsyncIterator[str]:
    messages = [
        {
            "role": "system",
            "content": f"{AGGREGATE_SYSTEM}\n4. {_lang_rule(language)}",
        },
        {
            "role": "user",
            "content": f"合集名称：{collection.get('name') or '未命名合集'}\n\n"
            f"{_context(collection, llm.transcript_limit(ai))}",
        },
    ]
    async for piece in llm.stream_chat(messages, temperature=0.4, override=ai):
        yield piece


COLLECTION_CHAT_SYSTEM = """你是合集知识库助手。你只能根据提供的合集视频标题与总结回答用户问题。
要求：
1. 使用用户提问的语言回答。
2. 引用依据时说明是哪个视频（用标题）。
3. 合集里没有的信息，明确说“合集里没有提到”，不要编造。
4. 回答简洁、有结构；需要时用列表。"""


async def collection_chat_stream(
    collection: dict[str, Any],
    messages: list[dict[str, str]],
    ai: dict[str, Any] | None = None,
) -> AsyncIterator[str]:
    system = (
        f"{COLLECTION_CHAT_SYSTEM}\n\n合集名称：{collection.get('name') or '未命名合集'}\n\n"
        f"合集资料：\n{_context(collection, llm.transcript_limit(ai))}"
    )
    conv = [{"role": "system", "content": system}]
    for message in messages[-10:]:
        role = message.get("role")
        text = str(message.get("content") or "").strip()
        if role in ("user", "assistant") and text:
            conv.append({"role": role, "content": text[:4000]})
    async for piece in llm.stream_chat(conv, temperature=0.4, override=ai):
        yield piece
