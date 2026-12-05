"""BibiGPT 其余核心能力的本地实现：章节总结、字幕翻译、视频对话、文章改写。"""
from __future__ import annotations

import asyncio
import json
import re
from typing import Any, AsyncIterator, Callable

from . import llm, summarizer

TRANSLATE_LANGS = {
    "zh-CN": "简体中文",
    "zh-TW": "繁體中文",
    "en": "English",
    "ja": "日本語",
    "ko": "한국어",
    "es": "Español",
    "fr": "Français",
    "de": "Deutsch",
    "ru": "Русский",
    "pt": "Português",
    "it": "Italiano",
    "ar": "العربية",
}

ProgressFn = Callable[[int, str], None]


def _json_payload(raw: str) -> Any:
    text = raw.strip()
    text = re.sub(r"^```(?:json)?\s*|```$", "", text, flags=re.M).strip()
    decoder = json.JSONDecoder()
    for index, char in enumerate(text):
        if char not in "{[":
            continue
        try:
            value, _end = decoder.raw_decode(text[index:])
            return value
        except json.JSONDecodeError:
            continue
    return None


def _chapter_text(
    subtitles: list[dict[str, Any]], start: float, end: float, limit: int = 2600
) -> str:
    limit = max(400, limit)
    rows = [
        f"[{summarizer.fmt_time(s['start'])}] {s['text']}"
        for s in subtitles
        if float(s.get("start", 0)) >= start and float(s.get("start", 0)) < end
    ]
    text = "\n".join(rows)
    return text[:limit]


def _lang_rule(language: str) -> str:
    return summarizer.LANGUAGE_INSTRUCTIONS.get(language, summarizer.LANGUAGE_INSTRUCTIONS["auto"])


def _duration(content: dict[str, Any]) -> float:
    duration = float(content.get("duration") or 0)
    if duration <= 0:
        subs = content.get("subtitles") or []
        if subs:
            duration = float(subs[-1].get("end") or subs[-1].get("start") or 0)
    return duration


def _coverage(chapters: list[dict[str, Any]]) -> float:
    if not chapters:
        return 0.0
    try:
        return max(float(c.get("end") or 0) for c in chapters)
    except (TypeError, ValueError):
        return 0.0


def even_chapters(content: dict[str, Any], count: int = 0) -> list[dict[str, Any]]:
    """模型划分章节失败时，按时间等分兜底，保证覆盖全片。"""
    duration = _duration(content)
    if duration <= 0:
        return []
    count = count or max(3, min(8, int(duration // 420) + 1))
    step = duration / count
    subs = content.get("subtitles") or []
    out = []
    for i in range(count):
        start = i * step
        end = duration if i == count - 1 else (i + 1) * step
        text = next(
            (
                str(s.get("text") or "").strip()
                for s in subs
                if float(s.get("start") or 0) >= start
            ),
            "",
        )
        title = (text[:18] + "…") if len(text) > 18 else (text or f"第 {i + 1} 部分")
        out.append(
            {
                "start": round(start, 1),
                "end": round(end, 1),
                "title": title,
                "summary": "",
            }
        )
    return out


async def plan_chapters(
    content: dict[str, Any],
    ai: dict[str, Any] | None = None,
    language: str = "auto",
) -> list[dict[str, Any]]:
    """让模型规划章节；结果明显没覆盖全片时退回等分章节。"""
    duration = _duration(content)
    chapters: list[dict[str, Any]] = []
    try:
        chapters = await summarizer.generate_chapters(content, ai, language)
    except Exception:  # noqa: BLE001
        chapters = []
    if (
        not chapters
        or len(chapters) < 3
        or (duration >= 300 and _coverage(chapters) < duration * 0.6)
    ):
        return even_chapters(content)
    return chapters


async def summarize_chapters(
    content: dict[str, Any],
    chapters: list[dict[str, Any]],
    mode: str = "timeline",
    focus_topics: list[str] | None = None,
    language: str = "auto",
    ai: dict[str, Any] | None = None,
    progress: ProgressFn | None = None,
) -> dict[str, Any]:
    """生成章节总览与逐章摘要。mode=timeline 使用已有章节，thematic 按主题重新划分。"""
    subtitles = content.get("subtitles") or []
    if not subtitles:
        return {"summary": "", "chapters": [], "mode": mode, "focusTopics": focus_topics or []}

    focus = [t.strip() for t in (focus_topics or []) if t and t.strip()]

    if mode == "thematic":
        if progress:
            progress(15, "正在按主题梳理内容…")
        result = await _thematic_chapters(content, focus, language, ai)
        if result:
            return result
        mode = "timeline"

    if not chapters:
        if progress:
            progress(10, "正在规划章节…")
        chapters = await plan_chapters(content, ai, language)
    if not chapters:
        return {"summary": "", "chapters": [], "mode": mode, "focusTopics": focus}

    if progress:
        progress(35, "正在生成章节摘要…")
    summaries = await _timeline_summaries(content, chapters, language, ai)

    out_chapters = []
    for i, chapter in enumerate(chapters):
        info = summaries.get(i) or {}
        title = str(info.get("title") or "").strip()
        if not title or len(title) > 24:
            title = chapter.get("title") or f"第 {i + 1} 章"
        out_chapters.append(
            {
                "start": float(chapter.get("start", 0)),
                "end": float(chapter.get("end", 0)),
                "title": title,
                "summary": str(info.get("summary") or ""),
            }
        )
    overall = " ".join(s for s in (c["summary"] for c in out_chapters) if s)[:800]
    if len(out_chapters) > 1:
        overall = _compact(overall, 600)
    return {
        "summary": overall,
        "chapters": out_chapters,
        "mode": mode,
        "focusTopics": focus,
    }


def _compact(text: str, limit: int) -> str:
    text = re.sub(r"\s+", " ", text).strip()
    return text if len(text) <= limit else text[:limit].rstrip() + "…"


async def _timeline_summaries(
    content: dict[str, Any],
    chapters: list[dict[str, Any]],
    language: str,
    ai: dict[str, Any] | None,
) -> dict[int, dict[str, str]]:
    subtitles = content.get("subtitles") or []
    budget = llm.transcript_limit(ai)
    per_chapter = max(500, (budget - 1200) // max(1, len(chapters)))
    payload = []
    for i, chapter in enumerate(chapters):
        start = float(chapter.get("start", 0))
        end = float(chapter.get("end", start))
        payload.append(
            {
                "index": i,
                "title": chapter.get("title") or "",
                "start": start,
                "end": end,
                "text": _chapter_text(subtitles, start, end, per_chapter),
            }
        )
    system = f"""你是视频内容编辑。根据章节标题和该章字幕，为每一章写一个精炼标题和一段 80-150 字的摘要。
只输出 JSON 对象，格式：
{{"overall": "全片章节总览，150-250 字", "chapters": [{{"index": 0, "title": "不超过 16 字的章节标题", "summary": "本章摘要"}}]}}
要求：
1. 摘要必须基于该章字幕，不要编造。
2. chapters 的 index 与输入一一对应，不要遗漏。
3. 标题要概括本章主题，不要照抄第一句话。
4. {_lang_rule(language)}
5. 不要输出 Markdown 代码块或任何其他文字。"""
    user = f"视频：{content.get('title', '')}\n\n章节与字幕：\n{json.dumps(payload, ensure_ascii=False)}"
    try:
        raw = await llm.complete(
            [{"role": "system", "content": system}, {"role": "user", "content": user}],
            temperature=0.3,
            override=ai,
        )
        data = _json_payload(raw)
        if isinstance(data, dict) and isinstance(data.get("chapters"), list):
            out: dict[int, dict[str, str]] = {}
            for row in data["chapters"]:
                if not isinstance(row, dict):
                    continue
                try:
                    idx = int(row.get("index"))
                except (TypeError, ValueError):
                    continue
                out[idx] = {
                    "title": _compact(str(row.get("title") or ""), 30),
                    "summary": _compact(str(row.get("summary") or ""), 600),
                }
            if out:
                return out
    except Exception:  # noqa: BLE001
        pass

    # 结构化输出失败时退化为逐章生成，保证部分可用
    out = {}
    for i, chapter in enumerate(chapters[:10]):
        text = _chapter_text(subtitles, float(chapter.get("start", 0)), float(chapter.get("end", 0)))
        if not text:
            continue
        try:
            raw = await llm.complete(
                [
                    {
                        "role": "system",
                        "content": f"用 80-150 字概括这一章视频内容，只输出摘要正文。{_lang_rule(language)}",
                    },
                    {"role": "user", "content": f"章节：{chapter.get('title', '')}\n\n{text}"},
                ],
                temperature=0.3,
                override=ai,
            )
            out[i] = {"title": "", "summary": _compact(raw, 600)}
        except Exception:  # noqa: BLE001
            continue
    return out


async def _thematic_chapters(
    content: dict[str, Any],
    focus: list[str],
    language: str,
    ai: dict[str, Any] | None,
) -> dict[str, Any] | None:
    transcript = summarizer.build_transcript(
        content["subtitles"], limit=llm.transcript_limit(ai)
    )
    focus_rule = (
        f"优先围绕这些聚焦主题组织章节：{'、'.join(focus)}。"
        if focus
        else "自动提炼 3-6 个贯穿全片的核心主题。"
    )
    system = f"""你是视频内容编辑。请按主题（而不是严格时间线）把视频划分为 3-6 个部分。
{focus_rule}
只输出 JSON 对象，格式：
{{"overall": "全片主题总览，120-200 字", "chapters": [{{"title": "主题名", "start": 0, "end": 120, "summary": "该主题的 80-120 字摘要"}}]}}
要求：
1. start/end 为秒数，来自字幕中的真实时间，按时间排序且 end 大于 start。
2. 每个主题的标题精炼（不超过 16 字）。
3. 章节要覆盖视频的主要时间段，不要只总结开头。
4. {_lang_rule(language)}
5. 不要输出 Markdown 代码块或任何其他文字。"""
    try:
        raw = await llm.complete(
            [
                {"role": "system", "content": system},
                {
                    "role": "user",
                    "content": f"{summarizer._meta(content)}\n\n字幕：\n{transcript}",
                },
            ],
            temperature=0.3,
            override=ai,
        )
    except Exception:  # noqa: BLE001
        return None

    data = _json_payload(raw)
    if isinstance(data, list):
        data = {"overall": "", "chapters": data}
    if not isinstance(data, dict) or not isinstance(data.get("chapters"), list):
        return None
    duration = _duration(content)
    rows = [row for row in data["chapters"] if isinstance(row, dict)]
    # 模型可能把秒写成分钟：对明显偏小的时间轴整体换算
    try:
        max_end = max(float(row.get("end", 0) or 0) for row in rows) if rows else 0
    except (TypeError, ValueError):
        max_end = 0
    if duration >= 300 and 0 < max_end <= min(120, duration / 10):
        factor = 60.0
    else:
        factor = 1.0
    chapters = []
    for row in rows:
        title = str(row.get("title") or "").strip()
        if not title:
            continue
        try:
            start = max(0.0, float(row.get("start", 0)) * factor)
            end = float(row.get("end", start)) * factor
        except (TypeError, ValueError):
            continue
        if duration:
            start = min(start, duration)
            end = min(end, duration)
        if end <= start:
            end = min(duration, start + 120) if duration else start + 120
        if end <= start:
            continue
        chapters.append(
            {
                "start": round(start, 1),
                "end": round(end, 1),
                "title": title[:40],
                "summary": _compact(str(row.get("summary") or ""), 500),
            }
        )
    if len(chapters) < 2:
        return None
    chapters.sort(key=lambda c: c["start"])
    if duration >= 300 and _coverage(chapters) < duration * 0.4:
        return None
    overall = _compact(str(data.get("overall") or ""), 800)
    if not overall:
        overall = _compact(" ".join(c["summary"] for c in chapters), 600)
    return {"summary": overall, "chapters": chapters, "mode": "thematic", "focusTopics": focus}


async def translate_subtitles(
    content: dict[str, Any],
    lang: str,
    ai: dict[str, Any] | None = None,
    progress: Callable[[int, int], None] | None = None,
    on_batch: Callable[[int, int, list[dict[str, Any]]], None] | None = None,
    existing: list[dict[str, Any]] | None = None,
    start: int = 0,
) -> list[dict[str, Any]]:
    """逐条翻译字幕，保持时间戳与顺序；existing/start 用于断点续翻。"""
    lines = content.get("subtitles") or []
    if not lines:
        return []
    start = max(0, min(int(start or 0), len(lines)))
    out: list[dict[str, Any]] = list(existing or [])[:start]
    total = len(lines)
    if start >= total:
        return out
    target = TRANSLATE_LANGS.get(lang, TRANSLATE_LANGS["en"])
    max_chars = min(6000, max(3000, llm.transcript_limit(ai) - 1500))
    batches: list[list[dict[str, Any]]] = []
    current: list[dict[str, Any]] = []
    chars = 0
    for line in lines[start:]:
        text = str(line.get("text") or "")
        if current and (len(current) >= 100 or chars + len(text) > max_chars):
            batches.append(current)
            current = []
            chars = 0
        current.append(line)
        chars += len(text)
    if current:
        batches.append(current)

    done = start
    for batch in batches:
        translated = await _translate_chunk(batch, target, ai)
        for i, line in enumerate(batch):
            text = translated[i] if i < len(translated) else ""
            out.append(
                {
                    "start": float(line.get("start", 0)),
                    "end": float(line.get("end", 0)),
                    "text": line.get("text", ""),
                    "translation": text,
                }
            )
        done += len(batch)
        if progress:
            progress(min(total, done), total)
        if on_batch:
            on_batch(min(total, done), total, out)
    return out


async def _translate_chunk(
    batch: list[dict[str, Any]], target: str, ai: dict[str, Any] | None
) -> list[str]:
    texts = [str(line.get("text") or "") for line in batch]
    system = f"""你是专业的字幕翻译。把用户给出的 JSON 字符串数组逐条翻译成{target}。
要求：
1. 只输出 JSON 字符串数组，长度与输入完全一致，顺序一致。
2. 每条只包含译文，不要解释、不要合并、不要拆分。
3. 保留人名、专有名词、数字、单位和时间表达。
4. 不要输出 Markdown 代码块或任何其他文字。"""
    try:
        raw = await asyncio.wait_for(
            llm.complete(
                [
                    {"role": "system", "content": system},
                    {"role": "user", "content": json.dumps(texts, ensure_ascii=False)},
                ],
                temperature=0.1,
                override=ai,
                max_retries=1,
            ),
            timeout=120,
        )
    except Exception:  # noqa: BLE001
        if len(batch) > 20:
            mid = len(batch) // 2
            left = await _translate_chunk(batch[:mid], target, ai)
            right = await _translate_chunk(batch[mid:], target, ai)
            return left + right
        return [""] * len(texts)
    parsed = _parse_string_array(raw)
    if len(parsed) == len(texts):
        return parsed
    if len(batch) > 20:
        mid = len(batch) // 2
        left = await _translate_chunk(batch[:mid], target, ai)
        right = await _translate_chunk(batch[mid:], target, ai)
        return left + right
    return (parsed + [""] * len(texts))[: len(texts)]


def _parse_string_array(raw: str) -> list[str]:
    data = _json_payload(raw)
    if isinstance(data, list):
        return [str(x).strip() if x is not None else "" for x in data]
    # 兜底：按行解析编号列表
    rows = []
    for line in raw.splitlines():
        line = line.strip().strip(",")
        if not line:
            continue
        line = re.sub(r"^\s*(?:\d+[.、)]|[-*])\s*", "", line)
        line = line.strip().strip('"').strip()
        if line and not line.startswith(("[", "]", "{", "}")):
            rows.append(line)
    return rows


def group_paragraphs(
    subtitles: list[dict[str, Any]], target_chars: int = 420, max_seconds: float = 75
) -> list[dict[str, Any]]:
    """把逐句字幕合并成适合阅读的段落，保留时间范围。"""
    out: list[dict[str, Any]] = []
    buf: list[str] = []
    start = None
    end = 0.0
    chars = 0
    for line in subtitles:
        text = str(line.get("text") or "").strip()
        if not text:
            continue
        if start is None:
            start = float(line.get("start") or 0)
        end = float(line.get("end") or start)
        buf.append(text)
        chars += len(text)
        if chars >= target_chars or (end - start) >= max_seconds:
            out.append(
                {"start": round(start, 2), "end": round(end, 2), "text": "".join(buf)}
            )
            buf = []
            start = None
            chars = 0
    if buf and start is not None:
        out.append({"start": round(start, 2), "end": round(end, 2), "text": "".join(buf)})
    return out


POLISH_SYSTEM = """你是视频文字稿编辑。用户会给出一个 JSON 字符串数组，每一项是一段视频口播文字。
请逐段润色，要求：
1. 保留原意、事实、数字、专有名词和时间顺序，不添加原文没有的信息。
2. 补全标点，去掉口头禅、重复、语气词和无意义停顿。
3. 让表达通顺、适合阅读，但不要改写成完全不同的文章。
4. 只输出 JSON 字符串数组，长度与输入完全一致，顺序一致，不要解释。"""


async def polish_paragraphs(
    content: dict[str, Any],
    ai: dict[str, Any] | None = None,
    progress: Callable[[int, int], None] | None = None,
) -> list[dict[str, Any]]:
    paragraphs = group_paragraphs(content.get("subtitles") or [])
    if not paragraphs:
        return []
    budget = max(2500, llm.transcript_limit(ai) - 2000)
    batches: list[list[int]] = []
    current: list[int] = []
    chars = 0
    for i, paragraph in enumerate(paragraphs):
        size = len(paragraph["text"])
        if current and (len(current) >= 20 or chars + size > budget):
            batches.append(current)
            current = []
            chars = 0
        current.append(i)
        chars += size
    if current:
        batches.append(current)

    out = [dict(p) for p in paragraphs]
    done = 0
    for batch in batches:
        texts = [out[i]["text"] for i in batch]
        polished = await _polish_batch(texts, ai)
        for i, text in zip(batch, polished):
            out[i]["polished"] = text or out[i]["text"]
        done += len(batch)
        if progress:
            progress(done, len(paragraphs))
    return out


async def _polish_batch(texts: list[str], ai: dict[str, Any] | None) -> list[str]:
    try:
        raw = await llm.complete(
            [
                {"role": "system", "content": POLISH_SYSTEM},
                {"role": "user", "content": json.dumps(texts, ensure_ascii=False)},
            ],
            temperature=0.3,
            override=ai,
            max_retries=1,
        )
    except Exception:  # noqa: BLE001
        if len(texts) > 3:
            mid = len(texts) // 2
            return await _polish_batch(texts[:mid], ai) + await _polish_batch(texts[mid:], ai)
        return texts
    parsed = _parse_string_array(raw)
    if len(parsed) == len(texts):
        return parsed
    if len(texts) > 3:
        mid = len(texts) // 2
        return await _polish_batch(texts[:mid], ai) + await _polish_batch(texts[mid:], ai)
    return [
        parsed[i] if i < len(parsed) and parsed[i].strip() else texts[i]
        for i in range(len(texts))
    ]


HIGHLIGHT_SYSTEM = """你是视频内容编辑。请从带时间戳的字幕中挑选 8-12 个最有价值的高光片段。
只输出 JSON 对象，格式：
{"title": "整组高光的标题", "highlights": [{"start": 12.3, "end": 30.5, "title": "片段标题", "quote": "字幕中的原句", "comment": "40-80 字说明为什么值得看"}]}
要求：
1. quote 尽量引用字幕原句，可以轻微删减，但不要编造。
2. start/end 为字幕中的真实秒数，且 end 大于 start。
3. 高光要覆盖视频的不同阶段，不要集中在开头。
4. 优先选择观点、结论、方法、反常识事实和有启发的例子。
5. 不要输出 Markdown 代码块或任何其他文字。"""


async def generate_highlights(
    content: dict[str, Any], ai: dict[str, Any] | None = None, language: str = "auto"
) -> dict[str, Any]:
    transcript = summarizer.build_transcript(
        content.get("subtitles") or [], limit=llm.transcript_limit(ai)
    )
    system = f"{HIGHLIGHT_SYSTEM}\n6. {_lang_rule(language)}"
    raw = await llm.complete(
        [
            {"role": "system", "content": system},
            {"role": "user", "content": f"{summarizer._meta(content)}\n\n字幕：\n{transcript}"},
        ],
        temperature=0.4,
        override=ai,
        max_retries=1,
    )
    data = _json_payload(raw)
    if isinstance(data, list):
        data = {"title": "", "highlights": data}
    if not isinstance(data, dict) or not isinstance(data.get("highlights"), list):
        raise RuntimeError("模型没有返回有效的高光 JSON")
    subtitles = content.get("subtitles") or []
    duration = _duration(content)
    rows = [row for row in data["highlights"] if isinstance(row, dict)]
    try:
        max_end = max(float(row.get("end", 0) or 0) for row in rows) if rows else 0
    except (TypeError, ValueError):
        max_end = 0
    factor = 1.0
    if duration >= 300 and 0 < max_end <= min(120, duration / 10):
        factor = 60.0
    out = []
    for row in rows:
        quote = _compact(str(row.get("quote") or ""), 300)
        if not quote:
            continue
        try:
            start = max(0.0, float(row.get("start", 0)) * factor)
            end = float(row.get("end", start)) * factor
        except (TypeError, ValueError):
            continue
        start, end = _snap_time(subtitles, start, end, quote, duration)
        out.append(
            {
                "start": start,
                "end": end,
                "title": _compact(str(row.get("title") or ""), 40) or "高光片段",
                "quote": quote,
                "comment": _compact(str(row.get("comment") or ""), 200),
            }
        )
    out.sort(key=lambda h: h["start"])
    if not out:
        raise RuntimeError("模型没有返回有效的高光片段")
    return {
        "title": _compact(str(data.get("title") or ""), 60) or "视频高光",
        "highlights": out[:12],
    }


def _snap_time(
    subtitles: list[dict[str, Any]],
    start: float,
    end: float,
    quote: str,
    duration: float,
) -> tuple[float, float]:
    """把模型给的时间对齐到真实字幕，避免跳转到不存在的时间点。"""
    if end <= start:
        end = start + 30
    candidates = []
    for line in subtitles:
        text = str(line.get("text") or "")
        s = float(line.get("start") or 0)
        e = float(line.get("end") or s)
        if not text:
            continue
        overlap = max(0.0, min(end, e) - max(start, s))
        contains = 1 if (quote[:12] and quote[:12] in text) else 0
        candidates.append((contains, overlap, s, e))
    if candidates:
        best = max(candidates, key=lambda x: (x[0], x[1]))
        if best[0] or best[1] > 0:
            return round(best[2], 2), round(best[3], 2)
    if duration:
        start = min(max(0.0, start), duration)
        end = min(max(start + 5, end), duration)
    return round(start, 2), round(end, 2)


PROOFREAD_SYSTEM = """你是专业字幕校对员。用户会给出一个 JSON 数组，每项包含 index 和 text。
请逐条校对字幕，要求：
1. 修正语音识别造成的错别字、同音字、专有名词、断句和标点错误。
2. 保留原意、事实、数字和时间顺序，不添加原文没有的信息。
3. 不要合并或拆分条目，每条保持独立。
4. 只输出 JSON 对象：{"items":[{"index":0,"text":"校对后的文本"}]}，index 必须与输入一致，不要输出其他文字。"""


async def proofread_subtitles(
    content: dict[str, Any],
    ai: dict[str, Any] | None = None,
    custom_rules: str = "",
    progress: Callable[[int, int], None] | None = None,
) -> list[dict[str, Any]]:
    lines = content.get("subtitles") or []
    if not lines:
        return []
    budget = max(2500, llm.transcript_limit(ai) - 2000)
    batches: list[list[int]] = []
    current: list[int] = []
    chars = 0
    for i, line in enumerate(lines):
        size = len(str(line.get("text") or ""))
        if current and (len(current) >= 40 or chars + size > budget):
            batches.append(current)
            current = []
            chars = 0
        current.append(i)
        chars += size
    if current:
        batches.append(current)

    fixed = [str(line.get("text") or "") for line in lines]
    done = 0
    for batch in batches:
        payload = [{"index": i, "text": fixed[i]} for i in batch]
        system = PROOFREAD_SYSTEM
        if custom_rules.strip():
            system += f"\n5. 额外校对规则：{custom_rules.strip()[:500]}"
        try:
            raw = await llm.complete(
                [
                    {"role": "system", "content": system},
                    {"role": "user", "content": json.dumps(payload, ensure_ascii=False)},
                ],
                temperature=0.2,
                override=ai,
                max_retries=1,
            )
            data = _json_payload(raw)
            items = data.get("items") if isinstance(data, dict) else data
            if isinstance(items, list):
                for row in items:
                    if not isinstance(row, dict):
                        continue
                    try:
                        idx = int(row.get("index"))
                    except (TypeError, ValueError):
                        continue
                    text = str(row.get("text") or "").strip()
                    if idx in batch and text:
                        fixed[idx] = text
            else:
                parsed = _parse_string_array(raw)
                for i, text in zip(batch, parsed):
                    if text.strip():
                        fixed[i] = text.strip()
        except Exception:  # noqa: BLE001
            continue
        done += len(batch)
        if progress:
            progress(done, len(lines))
    return [
        {
            "start": float(line.get("start") or 0),
            "end": float(line.get("end") or 0),
            "text": fixed[i] or str(line.get("text") or ""),
        }
        for i, line in enumerate(lines)
    ]


CHAT_SYSTEM = """你是视频内容助手。你只能根据提供的视频字幕回答用户问题。
要求：
1. 使用用户提问的语言回答。
2. 引用字幕依据时用 [mm:ss] 标注时间点。
3. 字幕没有提到的信息，要明确说“字幕里没有提到”，不要编造。
4. 回答简洁、有结构；需要时用列表。"""


async def stream_chat(
    content: dict[str, Any],
    messages: list[dict[str, str]],
    ai: dict[str, Any] | None = None,
) -> AsyncIterator[str]:
    transcript = summarizer.build_transcript(
        content["subtitles"], limit=llm.transcript_limit(ai)
    )
    system = (
        f"{CHAT_SYSTEM}\n\n视频资料：\n{summarizer._meta(content)}\n\n字幕：\n{transcript}"
    )
    conv = [{"role": "system", "content": system}]
    for message in messages[-10:]:
        role = message.get("role")
        text = str(message.get("content") or "").strip()
        if role in ("user", "assistant") and text:
            conv.append({"role": role, "content": text[:4000]})
    async for piece in llm.stream_chat(conv, temperature=0.4, override=ai):
        yield piece


ARTICLE_SYSTEM = """你是资深内容编辑。请把视频字幕改写成一篇结构完整、可读性强的 Markdown 文章。
要求：
1. 起一个准确的标题，并写一段导语。
2. 用 3-6 个小节组织正文，小标题简洁。
3. 保留关键事实、案例、数据和时间点，不要编造字幕中没有的信息。
4. 结尾给出总结或行动建议。
5. 使用与字幕相同的语言，除非用户另有要求。
6. 直接输出 Markdown 正文，不要输出解释性前言。"""


async def stream_article(
    content: dict[str, Any],
    ai: dict[str, Any] | None = None,
    summary: str = "",
) -> AsyncIterator[str]:
    transcript = summarizer.build_transcript(
        content["subtitles"], limit=llm.transcript_limit(ai)
    )
    parts = [summarizer._meta(content)]
    if summary:
        parts.append(f"已有总结（可参考，但不要照抄）：\n{summary[:4000]}")
    parts.append(f"字幕：\n{transcript}")
    async for piece in llm.stream_chat(
        [
            {"role": "system", "content": ARTICLE_SYSTEM},
            {"role": "user", "content": "\n\n".join(parts)},
        ],
        temperature=0.5,
        override=ai,
    ):
        yield piece
