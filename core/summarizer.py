"""总结与章节生成：复刻 BibiGPT 的输出结构（摘要 / 亮点 / 思考 / 术语 / 章节）。"""
from __future__ import annotations

import json
import re
from typing import Any, AsyncIterator

from . import llm

MAX_TRANSCRIPT_CHARS = 48000

DEFAULT_OPTIONS: dict[str, Any] = {
    "template": "default",
    "language": "auto",
    "detailLevel": 2,
    "showEmoji": True,
    "showTimestamp": True,
    "customPrompt": "",
}

TEMPLATES: dict[str, str] = {
    "default": """按以下结构输出 Markdown：
## 摘要
用 3-5 段完整的话概括视频的核心论点、论证脉络和结论。每段中的关键论点后用 [mm:ss] 标注对应时间点。
## 亮点
- 用 4-6 条列出最有价值的观点，每条以合适的 emoji 开头，并在结尾用 [mm:ss] 标注时间点。
## 思考
1. 提出 2-3 个由视频内容引申出的深度问题，每个问题下用 "  - " 给出答案。
## 术语解释
- **术语**: 解释（只列出视频中实际出现的专业术语，没有则写“无”）
## 标签
用空格分隔的 3-6 个 #话题标签。""",
    "brief": """输出一份精简总结：先用一句话概括主题，再用 5-8 条要点列出最关键的结论，最后给出 3 个 #话题标签。不要展开成长文。""",
    "detailed": """输出详细学习笔记，结构为：
## 核心概念
解释视频涉及的关键概念。
## 详细笔记
按主题分成若干小节，保留重要细节、例子、数据和论证过程。
## 结论与行动建议
总结结论，并给出可执行的建议。
## 术语表
列出术语及解释。""",
    "academic": """按学术论文摘要的风格输出：
## 研究问题
## 方法与材料
## 主要发现
## 局限
## 启示
语言客观、克制，区分视频作者的观点与事实。""",
    "xiaohongshu": """输出一篇小红书风格的笔记：一个带 emoji 的吸睛标题、3-5 个短段落、要点清单、结尾互动问题，以及 5 个 #话题标签。口语化，但不要夸大或编造。""",
    "script": """把视频内容改写成可直接口播的短视频脚本：
## 开场钩子
## 主体
按段落给出可念的文案，并在每段开头标注对应时间点。
## 结尾
给出行动号召。语言自然、有节奏。""",
    "custom": """严格遵循用户在「额外要求」中给出的写作要求；如果没有额外要求，则按默认结构输出。""",
}

LANGUAGE_INSTRUCTIONS = {
    "auto": "使用与字幕相同的语言输出。",
    "zh-CN": "使用简体中文输出。",
    "zh-TW": "使用繁體中文輸出。",
    "en": "Write the output in English.",
    "ja": "日本語で出力してください。",
    "ko": "한국어로 출력하세요.",
}


def fmt_time(seconds: float) -> str:
    seconds = max(0, int(seconds))
    return f"{seconds // 60:02d}:{seconds % 60:02d}"


def build_transcript(subtitles: list[dict[str, Any]], limit: int = MAX_TRANSCRIPT_CHARS) -> str:
    lines = [f"[{fmt_time(s['start'])}] {s['text']}" for s in subtitles]
    text = "\n".join(lines)
    if len(text) > limit:
        # 超长时保留头尾，避免只截断开头导致结论失真
        head = text[: int(limit * 0.7)]
        tail = text[-int(limit * 0.3):]
        text = f"{head}\n...[中间内容省略]...\n{tail}"
    return text


def _meta(content: dict[str, Any]) -> str:
    return (
        f"标题：{content.get('title', '')}\n"
        f"作者：{content.get('author', '')}\n"
        f"时长：{fmt_time(content.get('duration', 0))}\n"
        f"简介：{(content.get('description') or '')[:500]}"
    )


def _style_rules(options: dict[str, Any]) -> str:
    rules = [LANGUAGE_INSTRUCTIONS.get(options.get("language", "auto"), LANGUAGE_INSTRUCTIONS["auto"])]
    detail = int(options.get("detailLevel") or 2)
    if detail <= 1:
        rules.append("整体控制在 500 字以内，只保留最重要的信息。")
    elif detail >= 3:
        rules.append("尽量详尽，覆盖所有关键论点、例子、数据与限定条件。")
    else:
        rules.append("整体控制在 800-1500 字，兼顾完整与易读。")
    if not options.get("showEmoji", True):
        rules.append("不要使用任何 emoji。")
    if not options.get("showTimestamp", True):
        rules.append("不要输出时间戳。")
    rules.append("时间戳必须来自字幕中真实存在的时间点，格式为 [mm:ss]。")
    return "\n".join(f"{i + 1}. {r}" for i, r in enumerate(rules))


def build_summary_messages(
    content: dict[str, Any],
    options: dict[str, Any] | None = None,
    ai: dict[str, Any] | None = None,
) -> list[dict[str, str]]:
    opts = {**DEFAULT_OPTIONS, **(options or {})}
    template = opts.get("template") if opts.get("template") in TEMPLATES else "default"
    system = f"""你是一名专业的视频内容分析师。用户会给出一个视频的元信息和带时间戳的字幕。
请严格基于字幕内容输出 Markdown，不要编造字幕中没有的信息，不要输出解释性前言或结语。

写作要求：
{_style_rules(opts)}

输出结构：
{TEMPLATES[template]}"""
    custom = str(opts.get("customPrompt") or "").strip()
    if custom:
        system += f"\n\n用户额外要求：\n{custom[:2000]}"
    transcript = build_transcript(content["subtitles"], limit=llm.transcript_limit(ai))
    return [
        {"role": "system", "content": system},
        {"role": "user", "content": f"{_meta(content)}\n\n字幕：\n{transcript}"},
    ]


CHAPTER_SYSTEM = """你是视频章节规划专家。根据带时间戳的字幕，把视频划分为 4-10 个语义完整的章节。
只输出一个 JSON 数组，不要输出 Markdown 代码块或任何其他文字。格式：
[{"title": "章节标题", "start": 0, "end": 80, "summary": "一句话概括本章内容"}]
要求：
1. start/end 为秒数，必须来自字幕时间戳，且首尾相接、覆盖全片。
2. 标题精炼（不超过 16 个字），使用与字幕相同的语言。
3. summary 不超过 50 字。"""


async def stream_summary(
    content: dict[str, Any],
    ai: dict[str, Any] | None = None,
    options: dict[str, Any] | None = None,
) -> AsyncIterator[str]:
    messages = build_summary_messages(content, options, ai)
    async for piece in llm.stream_chat(messages, temperature=0.4, override=ai):
        yield piece


async def generate_chapters(
    content: dict[str, Any],
    ai: dict[str, Any] | None = None,
    language: str = "auto",
) -> list[dict[str, Any]]:
    if not content.get("subtitles"):
        return []
    transcript = build_transcript(content["subtitles"], limit=min(36000, llm.transcript_limit(ai)))
    lang_rule = LANGUAGE_INSTRUCTIONS.get(language, LANGUAGE_INSTRUCTIONS["auto"])
    messages = [
        {"role": "system", "content": f"{CHAPTER_SYSTEM}\n4. {lang_rule}"},
        {"role": "user", "content": f"{_meta(content)}\n\n字幕：\n{transcript}"},
    ]
    raw = await llm.complete(messages, temperature=0.2, override=ai)
    return parse_chapters(raw, content.get("duration", 0))


def parse_chapters(raw: str, duration: float) -> list[dict[str, Any]]:
    text = raw.strip()
    text = re.sub(r"^```(?:json)?|```$", "", text, flags=re.M).strip()
    match = re.search(r"\[[\s\S]*\]", text)
    if not match:
        return []
    try:
        rows = json.loads(match.group(0))
    except json.JSONDecodeError:
        return []
    out = []
    for row in rows:
        if not isinstance(row, dict):
            continue
        try:
            start = float(row.get("start", 0))
            end = float(row.get("end", 0))
        except (TypeError, ValueError):
            continue
        title = str(row.get("title") or "").strip()
        if not title:
            continue
        out.append(
            {
                "start": round(start, 1),
                "end": round(end, 1),
                "title": title,
                "summary": str(row.get("summary") or "").strip(),
            }
        )
    if out and duration >= 300:
        # 模型可能把秒写成分钟：对明显偏小的时间轴整体换算
        max_end = max(row["end"] for row in out)
        if 0 < max_end <= min(120, duration / 10):
            for row in out:
                row["start"] = round(row["start"] * 60, 1)
                row["end"] = round(row["end"] * 60, 1)
    out.sort(key=lambda x: x["start"])
    for i, row in enumerate(out):
        if i + 1 < len(out) and row["end"] > out[i + 1]["start"]:
            row["end"] = out[i + 1]["start"]
    if out and duration and out[-1]["end"] <= out[-1]["start"]:
        out[-1]["end"] = duration
    return out
