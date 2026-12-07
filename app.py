"""视频链接转文字 —— FastAPI 服务。"""
from __future__ import annotations

import asyncio
import hashlib
import json
import logging
import re
import time
import unicodedata
from typing import Any, AsyncIterator
from urllib.parse import urlsplit, urlunsplit

from fastapi import FastAPI, Request
from fastapi.responses import FileResponse, JSONResponse, StreamingResponse
from fastapi.staticfiles import StaticFiles

from core import (
    collections as collections_service,
    downloader,
    extractor,
    features,
    shots,
    source_api,
    store,
    summarizer,
)
from core.config import settings

app = FastAPI(title="Video2Text", docs_url=None, redoc_url=None)
logger = logging.getLogger("uvicorn.error")
app.mount("/static", StaticFiles(directory="static"), name="static")

_locks: dict[str, asyncio.Lock] = {}

DEFAULT_SUMMARY_OPTIONS = dict(summarizer.DEFAULT_OPTIONS)
_SUMMARY_TEMPLATES = set(summarizer.TEMPLATES)
_SUMMARY_LANGUAGES = set(summarizer.LANGUAGE_INSTRUCTIONS)


def sse(event: str, data: Any) -> str:
    return f"event: {event}\ndata: {json.dumps(data, ensure_ascii=False)}\n\n"


def clean_summary_options(raw: Any) -> dict[str, Any]:
    opts = dict(DEFAULT_SUMMARY_OPTIONS)
    if not isinstance(raw, dict):
        return opts
    template = raw.get("template")
    if isinstance(template, str) and template in _SUMMARY_TEMPLATES:
        opts["template"] = template
    language = raw.get("language")
    if isinstance(language, str) and language in _SUMMARY_LANGUAGES:
        opts["language"] = language
    try:
        detail = int(raw.get("detailLevel", opts["detailLevel"]))
        opts["detailLevel"] = max(1, min(3, detail))
    except (TypeError, ValueError):
        pass
    for key in ("showEmoji", "showTimestamp"):
        if isinstance(raw.get(key), bool):
            opts[key] = raw[key]
    custom = raw.get("customPrompt")
    if isinstance(custom, str):
        opts["customPrompt"] = custom.strip()[:2000]
    return opts


def summary_variant(opts: dict[str, Any]) -> str:
    raw = json.dumps(opts, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
    return hashlib.md5(raw.encode()).hexdigest()[:10]


def clean_language(raw: Any) -> str:
    return raw if isinstance(raw, str) and raw in _SUMMARY_LANGUAGES else "auto"


def clean_focus(raw: Any) -> list[str]:
    items: list[str] = []
    if isinstance(raw, list):
        items = [str(x) for x in raw]
    elif isinstance(raw, str):
        items = re.split(r"[,，、\n]+", raw)
    out = []
    for item in items:
        item = item.strip()[:40]
        if item and item not in out:
            out.append(item)
    return out[:6]


def clean_timestamps(raw: Any) -> list[float]:
    out: list[float] = []
    if not isinstance(raw, list):
        return out
    for value in raw[:20]:
        try:
            point = round(float(value), 2)
        except (TypeError, ValueError):
            continue
        if 0 <= point <= 100000 and point not in out:
            out.append(point)
    return out


def clean_messages(raw: Any) -> list[dict[str, str]]:
    out: list[dict[str, str]] = []
    if not isinstance(raw, list):
        return out
    for message in raw[-12:]:
        if not isinstance(message, dict):
            continue
        role = message.get("role")
        text = str(message.get("content") or "").strip()
        if role in ("user", "assistant") and text:
            out.append({"role": role, "content": text[:4000]})
    return out


_URL_RE = re.compile(r"https?://[^\s<>\"'，。！？、；：）】》”’]+", re.I)
_DOMAIN_RE = re.compile(
    r"((?:[a-z0-9][a-z0-9-]*\.)+"
    r"(?:com|cn|tv|be|ai|me|net|org|fm|xyz|cc|app|link|video|so|co))"
    r"(?:/[^\s<>\"'，。！？、；：）】》”’]*)?",
    re.I,
)
_BVID_RE = re.compile(r"(BV[0-9A-Za-z]{10})")
_TRAILING = "，。！？、；：）】》”’\"'.,;:!?)]}>"


def _clean_url(url: str) -> str:
    """去掉粘贴时带进来的中文标点、空白与非法域名。"""
    url = unicodedata.normalize("NFKC", url).replace("\u200b", "").strip()
    url = re.sub(r"\s+", "", url)
    # 链接本体只保留 ASCII，避免「链接后面紧跟中文」被拼进路径
    url = re.sub(r"[^\x00-\x7f]", "", url)
    url = url.rstrip(_TRAILING)
    if not url:
        return ""
    if not url.startswith(("http://", "https://")):
        url = "https://" + url
    try:
        parts = urlsplit(url)
    except ValueError:
        return ""
    host = parts.netloc.strip()
    if not host or "." not in host:
        return ""
    return urlunsplit((parts.scheme, host, parts.path, parts.query, parts.fragment))


def normalize_url(raw: str) -> str:
    """从任意粘贴内容中提取视频链接。

    兼容「【标题】https://...」「标题 https://...」「分享文案 + 短链」
    以及只粘贴 BV 号的情况。
    """
    text = unicodedata.normalize("NFKC", (raw or "").strip())
    if not text:
        return ""

    m = _URL_RE.search(text)
    if m:
        cleaned = _clean_url(m.group(0))
        if cleaned:
            return cleaned

    m = _DOMAIN_RE.search(text)
    if m:
        cleaned = _clean_url("https://" + m.group(0))
        if cleaned:
            return cleaned

    m = _BVID_RE.search(text)
    if m:
        return f"https://www.bilibili.com/video/{m.group(1)}"

    return ""


def public_content(content: dict[str, Any]) -> dict[str, Any]:
    """发给前端的元信息（字幕单独下发，避免体积重复）。"""
    return {k: v for k, v in content.items() if k != "subtitles"} | {
        "subtitleCount": len(content.get("subtitles") or [])
    }


async def canonical_url(url: str) -> str:
    """把内容页链接还原成真实视频地址，统一缓存键。"""
    m = re.search(r"bibigpt\.cn/content/([0-9a-f-]{36})", url)
    if not m:
        return url
    try:
        info = await source_api.content_info_by_id(m.group(1))
        return info.get("url") or url
    except Exception:  # noqa: BLE001
        return url


async def _transcribe_events(content: dict[str, Any], cookie: str = "") -> AsyncIterator[tuple]:
    """边转写边把真实进度吐出来，避免长时间停在同一个百分比。"""
    loop = asyncio.get_running_loop()
    queue: asyncio.Queue = asyncio.Queue()

    def on_progress(pct: int, message: str, eta: float | None) -> None:
        loop.call_soon_threadsafe(queue.put_nowait, (pct, message, eta))

    task = asyncio.create_task(extractor.transcribe_if_needed(content, on_progress, cookie))
    while True:
        try:
            pct, message, eta = await asyncio.wait_for(queue.get(), timeout=0.4)
            yield ("progress", pct, message, eta)
        except asyncio.TimeoutError:
            pass
        if task.done() and queue.empty():
            break
    try:
        result = await task
    except Exception:  # noqa: BLE001
        result = content
    yield ("content", result)


async def transcript_stream(
    url: str, refresh: bool, cookie: str = ""
) -> AsyncIterator[str]:
    """视频链接转文字：只取字幕/转写，不调用大模型。"""
    t0 = time.time()
    url = await canonical_url(url)
    lock = _locks.setdefault(url, asyncio.Lock())
    async with lock:
        try:
            cached = store.get(url)
            if cached and cached["content"].get("subtitles") and not refresh:
                content = cached["content"]
                yield sse("meta", {"content": public_content(content)})
                yield sse("transcript", _transcript_payload(content["subtitles"]))
                yield sse("done", {"cached": True, "elapsed": round(time.time() - t0, 1)})
                return

            yield sse("stage", {"stage": "resolve", "message": "正在解析视频…"})
            content = cached["content"] if cached else None
            if not content:
                try:
                    content = await extractor.extract(url, cookie)
                except Exception as exc:  # noqa: BLE001
                    yield sse("error", {"message": f"解析失败：{exc}"})
                    return

            if not content.get("subtitles"):
                yield sse("stage", {"stage": "asr", "message": "未找到字幕，正在提取语音…"})
                async for event in _transcribe_events(content, cookie):
                    if event[0] == "progress":
                        yield sse(
                            "progress",
                            {"pct": event[1], "message": event[2], "eta": event[3]},
                        )
                    else:
                        content = event[1]

            if not content.get("subtitles"):
                yield sse(
                    "error",
                    {
                        "message": "该视频没有识别到说话内容。可配置 BILIBILI_COOKIE 获取官方字幕，"
                        "或安装 faster-whisper 后本地转写。"
                    },
                )
                return

            store.save_content(content)
            yield sse("meta", {"content": public_content(content)})
            yield sse("transcript", _transcript_payload(content["subtitles"]))
            yield sse("done", {"cached": False, "elapsed": round(time.time() - t0, 1)})
        except asyncio.CancelledError:
            raise
        except Exception as exc:  # noqa: BLE001
            yield sse("error", {"message": f"服务异常：{exc}"})


def _transcript_payload(subtitles: list[dict[str, Any]]) -> dict[str, Any]:
    chars = sum(len(s.get("text", "")) for s in subtitles)
    return {"lines": subtitles, "count": len(subtitles), "chars": chars}


async def ensure_content(url: str, cookie: str = "") -> dict[str, Any]:
    """取本地缓存内容；缺失时重新解析并转写。"""
    lock = _locks.setdefault(url + "|content", asyncio.Lock())
    async with lock:
        cached = store.get(url)
        content = cached["content"] if cached else None
        if not content:
            content = await extractor.extract(url, cookie)
        if not content.get("subtitles"):
            content = await extractor.transcribe_if_needed(content, cookie=cookie)
        if content.get("subtitles"):
            store.save_content(content)
        return content


async def analyze(
    url: str,
    refresh: bool,
    ai: dict[str, Any] | None = None,
    cookie: str = "",
    options: dict[str, Any] | None = None,
) -> AsyncIterator[str]:
    t0 = time.time()
    opts = clean_summary_options(options)
    variant = summary_variant(opts)
    url = await canonical_url(url)
    logger.info("analyze start url=%s variant=%s refresh=%s custom_ai=%s", url, variant, refresh, bool(ai))
    lock = _locks.setdefault(url, asyncio.Lock())
    async with lock:
        try:
            cached = store.get(url)
            content = cached["content"] if cached and cached["content"].get("subtitles") else None
            feature = None if refresh else store.get_feature(url, "summary", variant)
            if feature and content:
                yield sse("meta", {"content": public_content(content), "subtitles": content.get("subtitles", [])})
                yield sse("summary", {"text": feature.get("summary", "")})
                yield sse("chapters", {"chapters": feature.get("chapters", []), "generated": False})
                yield sse("done", {"cached": True, "elapsed": round(time.time() - t0, 1)})
                return

            # 1) 参考站公开缓存总结只适用于默认设置（无需 Key，秒出）
            public_summary = ""
            default_variant = summary_variant(DEFAULT_SUMMARY_OPTIONS)
            if variant == default_variant and settings.reuse_remote_cache:
                yield sse("stage", {"stage": "resolve", "message": "正在解析视频信息…"})
                try:
                    public = await source_api.cached_summary(url, "zh-CN")
                    public_summary = (public or {}).get("summary") or ""
                except Exception:  # noqa: BLE001
                    public_summary = ""

            # 2) 解析元信息 + 字幕
            if not content:
                yield sse("stage", {"stage": "resolve", "message": "正在解析视频信息…"})
                try:
                    content = await extractor.extract(url, cookie)
                except Exception as exc:  # noqa: BLE001
                    logger.exception("analyze extract failed url=%s", url)
                    yield sse("error", {"message": f"解析失败：{exc}"})
                    return

            if not content.get("subtitles"):
                yield sse("stage", {"stage": "asr", "message": "未找到字幕，尝试语音转写…"})
                content = await extractor.transcribe_if_needed(content, cookie=cookie)

            store.save_content(content)
            yield sse("meta", {"content": public_content(content), "subtitles": content.get("subtitles", [])})

            if public_summary:
                chapters = _platform_chapters(content)
                store.save_feature(
                    url, "summary", variant, {"summary": public_summary, "chapters": chapters, "options": opts}
                )
                yield sse("summary", {"text": public_summary})
                yield sse("chapters", {"chapters": chapters, "generated": False})
                yield sse("done", {"cached": True, "source": "remote-cache", "elapsed": round(time.time() - t0, 1)})
                return

            if not content.get("subtitles"):
                yield sse(
                    "error",
                    {
                        "message": "该视频没有可用字幕。可配置 OPENAI_API_KEY 后自动语音转写，"
                        "或先在参考站生成过该视频的总结。"
                    },
                )
                return

            # 3) 生成章节（平台自带章节优先，其次 LLM）
            platform_chapters = _platform_chapters(content)
            chapters = platform_chapters if len(platform_chapters) >= 3 else []
            need_llm_chapters = not chapters

            # 4) 流式生成总结
            yield sse("stage", {"stage": "summarize", "message": "正在生成 AI 总结…"})
            parts: list[str] = []
            try:
                async for piece in summarizer.stream_summary(content, ai, opts):
                    parts.append(piece)
                    yield sse("delta", {"text": piece})
            except Exception as exc:  # noqa: BLE001
                logger.exception("analyze summary failed url=%s variant=%s", url, variant)
                if ai:
                    hint = ""
                elif settings.free_fallback:
                    hint = "（免费通道有频率限制，建议在设置里配置自己的模型）"
                else:
                    hint = ""
                yield sse("error", {"message": f"生成失败：{exc}{hint}"})
                return

            summary = "".join(parts).strip()

            if need_llm_chapters:
                yield sse("stage", {"stage": "chapters", "message": "正在划分章节…"})
                chapters = await features.plan_chapters(content, ai, opts["language"])

            if summary:
                store.save_feature(
                    url, "summary", variant, {"summary": summary, "chapters": chapters, "options": opts}
                )
            yield sse("chapters", {"chapters": chapters, "generated": bool(chapters)})
            yield sse("done", {"cached": False, "elapsed": round(time.time() - t0, 1)})
        except asyncio.CancelledError:
            raise
        except Exception as exc:  # noqa: BLE001
            logger.exception("analyze unexpected error url=%s", url)
            yield sse("error", {"message": f"服务异常：{exc}"})


def _platform_chapters(content: dict[str, Any]) -> list[dict[str, Any]]:
    out = []
    for ch in content.get("chapters") or []:
        out.append(
            {
                "start": float(ch.get("start", 0)),
                "end": float(ch.get("end", 0)),
                "title": ch.get("title") or "",
                "summary": "",
            }
        )
    return out


async def chapter_stream(
    url: str,
    mode: str,
    focus: list[str],
    language: str,
    refresh: bool,
    ai: dict[str, Any] | None = None,
    cookie: str = "",
) -> AsyncIterator[str]:
    """章节总结：时间线模式复用已有章节，主题模式按主题重新划分。"""
    t0 = time.time()
    mode = "thematic" if mode == "thematic" else "timeline"
    language = clean_language(language)
    focus = clean_focus(focus)
    url = await canonical_url(url)
    key = (
        f"{mode}|{language}|"
        + hashlib.md5("|".join(focus).encode()).hexdigest()[:8]
    )
    lock = _locks.setdefault(url + "|chapters", asyncio.Lock())
    async with lock:
        try:
            if not refresh:
                cached = store.get_feature(url, "chapters", key)
                if cached:
                    yield sse("result", cached)
                    yield sse("done", {"cached": True, "elapsed": round(time.time() - t0, 1)})
                    return

            yield sse("stage", {"stage": "prepare", "message": "正在准备字幕…"})
            content = await ensure_content(url, cookie)
            yield sse("meta", {"content": public_content(content)})
            if not content.get("subtitles"):
                yield sse("error", {"message": "该视频没有可用字幕，无法生成章节总结"})
                return

            chapters = _platform_chapters(content) if mode == "timeline" else []
            if mode == "timeline" and len(chapters) < 3:
                yield sse("stage", {"stage": "plan", "message": "正在规划章节…"})
                chapters = await features.plan_chapters(content, ai, language)

            yield sse("stage", {"stage": "summary", "message": "正在生成章节摘要…"})
            result = await features.summarize_chapters(
                content, chapters, mode, focus, language, ai
            )
            if not result.get("chapters"):
                yield sse("error", {"message": "未能生成章节总结，请稍后重试"})
                return
            store.save_feature(url, "chapters", key, result)
            yield sse("result", result)
            yield sse("done", {"cached": False, "elapsed": round(time.time() - t0, 1)})
        except asyncio.CancelledError:
            raise
        except Exception as exc:  # noqa: BLE001
            yield sse("error", {"message": f"章节总结失败：{exc}"})


async def polish_stream(
    url: str,
    refresh: bool,
    ai: dict[str, Any] | None = None,
    cookie: str = "",
) -> AsyncIterator[str]:
    """把逐句口播稿润色成适合阅读的段落。"""
    t0 = time.time()
    url = await canonical_url(url)
    lock = _locks.setdefault(url + "|polish", asyncio.Lock())
    async with lock:
        try:
            if not refresh:
                cached = store.get_feature(url, "polish", "default")
                if cached:
                    yield sse("result", cached)
                    yield sse("done", {"cached": True, "elapsed": round(time.time() - t0, 1)})
                    return

            yield sse("stage", {"stage": "prepare", "message": "正在准备字幕…"})
            content = await ensure_content(url, cookie)
            yield sse("meta", {"content": public_content(content)})
            if not content.get("subtitles"):
                yield sse("error", {"message": "该视频没有可用字幕，无法润色"})
                return

            yield sse("stage", {"stage": "polish", "message": "正在润色文字稿…"})
            paragraphs = await features.polish_paragraphs(content, ai)
            if not paragraphs:
                yield sse("error", {"message": "没有生成润色结果"})
                return
            result = {"paragraphs": paragraphs}
            store.save_feature(url, "polish", "default", result)
            yield sse("result", result)
            yield sse("done", {"cached": False, "elapsed": round(time.time() - t0, 1)})
        except asyncio.CancelledError:
            raise
        except Exception as exc:  # noqa: BLE001
            yield sse("error", {"message": f"润色失败：{exc}"})


async def proofread_stream(
    url: str,
    refresh: bool,
    ai: dict[str, Any] | None = None,
    cookie: str = "",
) -> AsyncIterator[str]:
    """AI 校对字幕：修正 ASR 错别字、断句和标点，保留时间戳。"""
    t0 = time.time()
    url = await canonical_url(url)
    lock = _locks.setdefault(url + "|proofread", asyncio.Lock())
    async with lock:
        try:
            if not refresh:
                cached = store.get_feature(url, "proofread", "default")
                if cached:
                    yield sse("result", cached)
                    yield sse("done", {"cached": True, "elapsed": round(time.time() - t0, 1)})
                    return

            yield sse("stage", {"stage": "prepare", "message": "正在准备字幕…"})
            content = await ensure_content(url, cookie)
            yield sse("meta", {"content": public_content(content)})
            if not content.get("subtitles"):
                yield sse("error", {"message": "该视频没有可用字幕，无法校对"})
                return

            yield sse("stage", {"stage": "proofread", "message": "正在校对字幕…"})
            lines = await features.proofread_subtitles(content, ai)
            if not lines:
                yield sse("error", {"message": "没有生成校对结果"})
                return
            result = {"lines": lines}
            store.save_feature(url, "proofread", "default", result)
            yield sse("result", result)
            yield sse("done", {"cached": False, "elapsed": round(time.time() - t0, 1)})
        except asyncio.CancelledError:
            raise
        except Exception as exc:  # noqa: BLE001
            yield sse("error", {"message": f"字幕校对失败：{exc}"})


async def highlights_stream(
    url: str,
    refresh: bool,
    language: str,
    ai: dict[str, Any] | None = None,
    cookie: str = "",
) -> AsyncIterator[str]:
    """从字幕中挑选高光片段。"""
    t0 = time.time()
    language = clean_language(language)
    url = await canonical_url(url)
    key = language
    lock = _locks.setdefault(url + "|highlights", asyncio.Lock())
    async with lock:
        try:
            if not refresh:
                cached = store.get_feature(url, "highlights", key)
                if cached:
                    yield sse("result", cached)
                    yield sse("done", {"cached": True, "elapsed": round(time.time() - t0, 1)})
                    return

            yield sse("stage", {"stage": "prepare", "message": "正在准备字幕…"})
            content = await ensure_content(url, cookie)
            yield sse("meta", {"content": public_content(content)})
            if not content.get("subtitles"):
                yield sse("error", {"message": "该视频没有可用字幕，无法生成高光笔记"})
                return

            yield sse("stage", {"stage": "highlights", "message": "正在挑选高光片段…"})
            result = await features.generate_highlights(content, ai, language)
            store.save_feature(url, "highlights", key, result)
            yield sse("result", result)
            yield sse("done", {"cached": False, "elapsed": round(time.time() - t0, 1)})
        except asyncio.CancelledError:
            raise
        except Exception as exc:  # noqa: BLE001
            yield sse("error", {"message": f"高光笔记生成失败：{exc}"})


async def download_stream(
    url: str, kind: str, refresh: bool
) -> AsyncIterator[str]:
    """下载视频或音频，并在完成后返回本地静态文件地址。"""
    t0 = time.time()
    kind = "audio" if kind == "audio" else "video"
    url = await canonical_url(url)
    lock = _locks.setdefault(f"{url}|download|{kind}", asyncio.Lock())
    async with lock:
        try:
            yield sse(
                "stage",
                {"stage": "prepare", "message": "正在解析视频流…"},
            )
            queue: asyncio.Queue = asyncio.Queue()
            loop = asyncio.get_running_loop()

            def on_progress(stage: str, pct: int, message: str) -> None:
                loop.call_soon_threadsafe(queue.put_nowait, (stage, pct, message))

            task = asyncio.create_task(
                asyncio.to_thread(downloader.prepare, url, kind, refresh, on_progress)
            )
            last = None
            while True:
                try:
                    stage, pct, message = await asyncio.wait_for(queue.get(), timeout=0.5)
                    key = (stage, pct)
                    if key != last:
                        last = key
                        yield sse(
                            "progress",
                            {"stage": stage, "pct": pct, "message": message},
                        )
                except asyncio.TimeoutError:
                    pass
                if task.done() and queue.empty():
                    break
            result = await task
            yield sse("result", result)
            yield sse("done", {"elapsed": round(time.time() - t0, 1)})
        except asyncio.CancelledError:
            raise
        except Exception as exc:  # noqa: BLE001
            yield sse("error", {"message": f"下载失败：{exc}"})


async def screenshots_stream(
    url: str,
    timestamps: list[float],
    refresh: bool,
) -> AsyncIterator[str]:
    """按时间点抓取视频画面。"""
    t0 = time.time()
    url = await canonical_url(url)
    lock = _locks.setdefault(url + "|shots", asyncio.Lock())
    async with lock:
        try:
            if not timestamps:
                yield sse("error", {"message": "没有需要截图的时间点"})
                return
            yield sse("stage", {"stage": "shots", "message": "正在抓取视频画面…"})
            results = await shots.capture(url, timestamps, refresh)
            yield sse("result", {"screenshots": results})
            yield sse(
                "done",
                {
                    "cached": False,
                    "count": len(results),
                    "elapsed": round(time.time() - t0, 1),
                },
            )
        except asyncio.CancelledError:
            raise
        except Exception as exc:  # noqa: BLE001
            yield sse("error", {"message": f"截图失败：{exc}"})


async def translate_stream(
    url: str,
    lang: str,
    refresh: bool,
    ai: dict[str, Any] | None = None,
    cookie: str = "",
) -> AsyncIterator[str]:
    """双语字幕：逐条翻译并保留时间戳。"""
    t0 = time.time()
    lang = lang if lang in features.TRANSLATE_LANGS else "en"
    url = await canonical_url(url)
    lock = _locks.setdefault(url + "|translate", asyncio.Lock())
    async with lock:
        try:
            existing: list[dict[str, Any]] | None = None
            start = 0
            if not refresh:
                cached = store.get_feature(url, "translation", lang)
                if cached:
                    cached_lines = cached.get("lines") or []
                    yield sse("translated", {**cached, "partial": True})
                    missing = next(
                        (
                            i
                            for i, line in enumerate(cached_lines)
                            if not str(line.get("translation") or "").strip()
                        ),
                        len(cached_lines),
                    )
                    existing = cached_lines
                    start = missing

            yield sse("stage", {"stage": "prepare", "message": "正在准备字幕…"})
            content = await ensure_content(url, cookie)
            yield sse("meta", {"content": public_content(content)})
            if not content.get("subtitles"):
                yield sse("error", {"message": "该视频没有可用字幕，无法翻译"})
                return

            subtitles = content["subtitles"]
            if start >= len(subtitles):
                yield sse("done", {"cached": True, "elapsed": round(time.time() - t0, 1)})
                return
            if start > 0:
                yield sse(
                    "stage",
                    {"stage": "resume", "message": f"从第 {start + 1} 条继续翻译…"},
                )

            queue: asyncio.Queue = asyncio.Queue()
            loop = asyncio.get_running_loop()

            def on_progress(done: int, total: int) -> None:
                loop.call_soon_threadsafe(queue.put_nowait, ("progress", done, total, None))

            def on_batch(done: int, total: int, lines: list[dict[str, Any]]) -> None:
                store.save_feature(url, "translation", lang, {"lang": lang, "lines": lines})
                loop.call_soon_threadsafe(queue.put_nowait, ("batch", done, total, lines))

            task = asyncio.create_task(
                features.translate_subtitles(
                    content, lang, ai, on_progress, on_batch, existing, start
                )
            )
            try:
                while True:
                    try:
                        kind, done, total, lines = await asyncio.wait_for(queue.get(), timeout=0.5)
                        pct = int(done / total * 100) if total else 100
                        if kind == "batch":
                            yield sse("translated", {"lang": lang, "lines": lines, "partial": True})
                        else:
                            yield sse("progress", {"done": done, "total": total, "pct": pct})
                    except asyncio.TimeoutError:
                        pass
                    if task.done() and queue.empty():
                        break
                lines = await task
            finally:
                if not task.done():
                    task.cancel()
            result = {"lang": lang, "lines": lines}
            store.save_feature(url, "translation", lang, result)
            yield sse("translated", result)
            yield sse("done", {"cached": False, "elapsed": round(time.time() - t0, 1)})
        except asyncio.CancelledError:
            raise
        except Exception as exc:  # noqa: BLE001
            yield sse("error", {"message": f"翻译失败：{exc}"})


async def article_stream(
    url: str,
    refresh: bool,
    ai: dict[str, Any] | None = None,
    cookie: str = "",
) -> AsyncIterator[str]:
    """把视频字幕改写成文章。"""
    t0 = time.time()
    url = await canonical_url(url)
    lock = _locks.setdefault(url + "|article", asyncio.Lock())
    async with lock:
        try:
            if not refresh:
                cached = store.get_feature(url, "article", "default")
                if cached:
                    yield sse("article", cached)
                    yield sse("done", {"cached": True, "elapsed": round(time.time() - t0, 1)})
                    return

            yield sse("stage", {"stage": "prepare", "message": "正在准备字幕…"})
            content = await ensure_content(url, cookie)
            yield sse("meta", {"content": public_content(content)})
            if not content.get("subtitles"):
                yield sse("error", {"message": "该视频没有可用字幕，无法改写文章"})
                return

            summary_feature = store.get_feature(
                url, "summary", summary_variant(DEFAULT_SUMMARY_OPTIONS)
            )
            summary = (summary_feature or {}).get("summary", "")
            yield sse("stage", {"stage": "write", "message": "正在撰写文章…"})
            parts: list[str] = []
            async for piece in features.stream_article(content, ai, summary):
                parts.append(piece)
                yield sse("delta", {"text": piece})
            article = "".join(parts).strip()
            if not article:
                yield sse("error", {"message": "模型没有返回文章内容"})
                return
            store.save_feature(url, "article", "default", article)
            yield sse("done", {"cached": False, "elapsed": round(time.time() - t0, 1)})
        except asyncio.CancelledError:
            raise
        except Exception as exc:  # noqa: BLE001
            yield sse("error", {"message": f"文章生成失败：{exc}"})


async def chat_stream(
    url: str,
    messages: list[dict[str, str]],
    ai: dict[str, Any] | None = None,
    cookie: str = "",
) -> AsyncIterator[str]:
    """与视频对话：只基于当前视频字幕回答。"""
    url = await canonical_url(url)
    try:
        content = await ensure_content(url, cookie)
        if not content.get("subtitles"):
            yield sse("error", {"message": "该视频没有可用字幕，无法进行问答"})
            return
        yield sse("meta", {"content": public_content(content)})
        async for piece in features.stream_chat(content, messages, ai):
            yield sse("delta", {"text": piece})
        yield sse("done", {})
    except asyncio.CancelledError:
        raise
    except Exception as exc:  # noqa: BLE001
        yield sse("error", {"message": f"回答失败：{exc}"})


async def _collection_item_meta(url: str) -> dict[str, Any]:
    cached = store.get(url)
    if cached:
        content = cached["content"]
        return {
            "title": content.get("title") or "",
            "author": content.get("author") or "",
            "cover": content.get("cover") or "",
            "duration": int(content.get("duration") or 0),
        }
    try:
        info = await source_api.content_info(url)
        if info and info.get("title"):
            return {
                "title": info.get("title") or "",
                "author": info.get("author") or "",
                "cover": info.get("cover") or "",
                "duration": int(info.get("duration") or 0),
            }
    except Exception:  # noqa: BLE001
        pass
    content = await extractor.extract(url)
    return {
        "title": content.get("title") or "",
        "author": content.get("author") or "",
        "cover": content.get("cover") or "",
        "duration": int(content.get("duration") or 0),
    }


async def collection_summarize_stream(
    collection_id: str,
    refresh: bool,
    ai: dict[str, Any] | None = None,
    language: str = "auto",
) -> AsyncIterator[str]:
    t0 = time.time()
    language = clean_language(language)
    lock = _locks.setdefault(f"{collection_id}|collection", asyncio.Lock())
    async with lock:
        try:
            collection = store.get_collection(collection_id)
            if not collection:
                yield sse("error", {"message": "合集不存在"})
                return
            items = collection.get("items") or []
            if not items:
                yield sse("error", {"message": "合集里还没有视频"})
                return

            total = len(items)
            for index, item in enumerate(items):
                if item.get("status") == "ready" and item.get("summary") and not refresh:
                    yield sse("progress", {"done": index + 1, "total": total})
                    continue
                title = item.get("title") or item.get("url")
                yield sse(
                    "stage",
                    {"stage": "item", "message": f"正在处理 {index + 1}/{total}：{title}"},
                )
                store.update_collection_item(
                    collection_id, item["url"], status="summarizing", error=""
                )
                summary = ""
                try:
                    public = await source_api.cached_summary(item["url"], "zh-CN")
                    summary = (public or {}).get("summary") or ""
                except Exception:  # noqa: BLE001
                    summary = ""

                if not summary:
                    try:
                        content = await ensure_content(item["url"])
                        if not content.get("subtitles"):
                            raise RuntimeError("没有可用字幕")
                        parts: list[str] = []
                        async for piece in summarizer.stream_summary(
                            content, ai, DEFAULT_SUMMARY_OPTIONS
                        ):
                            parts.append(piece)
                        summary = "".join(parts).strip()
                    except Exception as exc:  # noqa: BLE001
                        store.update_collection_item(
                            collection_id, item["url"], status="error", error=str(exc)[:300]
                        )
                        yield sse(
                            "item",
                            {
                                "url": item["url"],
                                "status": "error",
                                "summary": "",
                                "error": f"总结失败：{exc}",
                            },
                        )
                        yield sse("progress", {"done": index + 1, "total": total})
                        continue

                if summary:
                    store.update_collection_item(
                        collection_id, item["url"], summary=summary, status="ready", error=""
                    )
                    yield sse(
                        "item",
                        {
                            "url": item["url"],
                            "status": "ready",
                            "summary": summary,
                            "error": "",
                        },
                    )
                yield sse("progress", {"done": index + 1, "total": total})

            collection = store.get_collection(collection_id)
            ready = [
                item for item in (collection or {}).get("items", [])
                if item.get("status") == "ready" and item.get("summary")
            ]
            if not ready:
                yield sse("error", {"message": "没有可用的视频总结，无法生成合集总结"})
                return

            yield sse("stage", {"stage": "aggregate", "message": "正在生成合集总结…"})
            parts = []
            async for piece in collections_service.aggregate_summary_stream(
                collection, ai, language
            ):
                parts.append(piece)
                yield sse("delta", {"text": piece})
            summary = "".join(parts).strip()
            if not summary:
                yield sse("error", {"message": "模型没有返回合集总结"})
                return
            store.save_collection_summary(collection_id, summary)
            yield sse("summary", {"text": summary})
            yield sse("done", {"elapsed": round(time.time() - t0, 1)})
        except asyncio.CancelledError:
            raise
        except Exception as exc:  # noqa: BLE001
            yield sse("error", {"message": f"合集总结失败：{exc}"})


async def collection_chat_stream(
    collection_id: str,
    messages: list[dict[str, str]],
    ai: dict[str, Any] | None = None,
) -> AsyncIterator[str]:
    try:
        collection = store.get_collection(collection_id)
        if not collection:
            yield sse("error", {"message": "合集不存在"})
            return
        if not (collection.get("items") or []):
            yield sse("error", {"message": "合集里还没有视频"})
            return
        async for piece in collections_service.collection_chat_stream(collection, messages, ai):
            yield sse("delta", {"text": piece})
        yield sse("done", {})
    except asyncio.CancelledError:
        raise
    except Exception as exc:  # noqa: BLE001
        yield sse("error", {"message": f"合集问答失败：{exc}"})


def clean_ai(raw: Any) -> dict[str, str] | None:
    """校验前端随请求带来的临时模型配置（不落盘）。"""
    if not isinstance(raw, dict):
        return None
    out: dict[str, str] = {}
    for key in ("baseUrl", "apiKey", "model"):
        value = raw.get(key)
        if isinstance(value, str) and value.strip():
            out[key] = value.strip()[:300]
    return out or None


def clean_cookie(raw: Any) -> str:
    """前端带来的站点 Cookie（仅当次请求使用，不落盘）。"""
    if not isinstance(raw, str):
        return ""
    return raw.strip()[:8000]


@app.post("/api/analyze")
async def api_analyze(request: Request):
    body = await request.json()
    url = normalize_url(body.get("url", ""))
    if not url:
        return JSONResponse({"error": "没有识别到视频链接，请粘贴完整链接或 BV 号"}, status_code=400)
    refresh = bool(body.get("refresh"))
    ai = clean_ai(body.get("ai"))
    cookie = clean_cookie(body.get("cookie"))
    options = clean_summary_options(body.get("options"))
    return StreamingResponse(
        analyze(url, refresh, ai, cookie, options),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "X-Accel-Buffering": "no",
            "Connection": "keep-alive",
        },
    )


@app.post("/api/transcript")
async def api_transcript(request: Request):
    body = await request.json()
    url = normalize_url(body.get("url", ""))
    if not url:
        return JSONResponse({"error": "没有识别到视频链接，请粘贴完整链接或 BV 号"}, status_code=400)
    refresh = bool(body.get("refresh"))
    cookie = clean_cookie(body.get("cookie"))
    return StreamingResponse(
        transcript_stream(url, refresh, cookie),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "X-Accel-Buffering": "no",
            "Connection": "keep-alive",
        },
    )


@app.post("/api/chapters")
async def api_chapters(request: Request):
    body = await request.json()
    url = normalize_url(body.get("url", ""))
    if not url:
        return JSONResponse({"error": "没有识别到视频链接"}, status_code=400)
    return StreamingResponse(
        chapter_stream(
            url,
            str(body.get("mode") or "timeline"),
            clean_focus(body.get("focusTopics")),
            clean_language(body.get("language")),
            bool(body.get("refresh")),
            clean_ai(body.get("ai")),
            clean_cookie(body.get("cookie")),
        ),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "X-Accel-Buffering": "no",
            "Connection": "keep-alive",
        },
    )


@app.post("/api/polish")
async def api_polish(request: Request):
    body = await request.json()
    url = normalize_url(body.get("url", ""))
    if not url:
        return JSONResponse({"error": "没有识别到视频链接"}, status_code=400)
    return StreamingResponse(
        polish_stream(
            url,
            bool(body.get("refresh")),
            clean_ai(body.get("ai")),
            clean_cookie(body.get("cookie")),
        ),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "X-Accel-Buffering": "no",
            "Connection": "keep-alive",
        },
    )


@app.post("/api/proofread")
async def api_proofread(request: Request):
    body = await request.json()
    url = normalize_url(body.get("url", ""))
    if not url:
        return JSONResponse({"error": "没有识别到视频链接"}, status_code=400)
    return StreamingResponse(
        proofread_stream(
            url,
            bool(body.get("refresh")),
            clean_ai(body.get("ai")),
            clean_cookie(body.get("cookie")),
        ),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "X-Accel-Buffering": "no",
            "Connection": "keep-alive",
        },
    )


@app.post("/api/highlights")
async def api_highlights(request: Request):
    body = await request.json()
    url = normalize_url(body.get("url", ""))
    if not url:
        return JSONResponse({"error": "没有识别到视频链接"}, status_code=400)
    return StreamingResponse(
        highlights_stream(
            url,
            bool(body.get("refresh")),
            clean_language(body.get("language")),
            clean_ai(body.get("ai")),
            clean_cookie(body.get("cookie")),
        ),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "X-Accel-Buffering": "no",
            "Connection": "keep-alive",
        },
    )


@app.post("/api/download")
async def api_download(request: Request):
    body = await request.json()
    url = normalize_url(body.get("url", ""))
    if not url:
        return JSONResponse({"error": "没有识别到视频链接"}, status_code=400)
    kind = "audio" if body.get("kind") == "audio" else "video"
    return StreamingResponse(
        download_stream(url, kind, bool(body.get("refresh"))),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "X-Accel-Buffering": "no",
            "Connection": "keep-alive",
        },
    )


@app.post("/api/screenshots")
async def api_screenshots(request: Request):
    body = await request.json()
    url = normalize_url(body.get("url", ""))
    if not url:
        return JSONResponse({"error": "没有识别到视频链接"}, status_code=400)
    timestamps = clean_timestamps(body.get("timestamps"))
    if not timestamps:
        return JSONResponse({"error": "没有需要截图的时间点"}, status_code=400)
    return StreamingResponse(
        screenshots_stream(url, timestamps, bool(body.get("refresh"))),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "X-Accel-Buffering": "no",
            "Connection": "keep-alive",
        },
    )


@app.post("/api/translate")
async def api_translate(request: Request):
    body = await request.json()
    url = normalize_url(body.get("url", ""))
    if not url:
        return JSONResponse({"error": "没有识别到视频链接"}, status_code=400)
    lang = body.get("lang") if body.get("lang") in features.TRANSLATE_LANGS else "en"
    return StreamingResponse(
        translate_stream(
            url,
            lang,
            bool(body.get("refresh")),
            clean_ai(body.get("ai")),
            clean_cookie(body.get("cookie")),
        ),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "X-Accel-Buffering": "no",
            "Connection": "keep-alive",
        },
    )


@app.post("/api/article")
async def api_article(request: Request):
    body = await request.json()
    url = normalize_url(body.get("url", ""))
    if not url:
        return JSONResponse({"error": "没有识别到视频链接"}, status_code=400)
    return StreamingResponse(
        article_stream(
            url,
            bool(body.get("refresh")),
            clean_ai(body.get("ai")),
            clean_cookie(body.get("cookie")),
        ),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "X-Accel-Buffering": "no",
            "Connection": "keep-alive",
        },
    )


@app.post("/api/chat")
async def api_chat(request: Request):
    body = await request.json()
    url = normalize_url(body.get("url", ""))
    if not url:
        return JSONResponse({"error": "没有识别到视频链接"}, status_code=400)
    messages = clean_messages(body.get("messages"))
    if not messages:
        return JSONResponse({"error": "请输入问题"}, status_code=400)
    return StreamingResponse(
        chat_stream(url, messages, clean_ai(body.get("ai")), clean_cookie(body.get("cookie"))),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "X-Accel-Buffering": "no",
            "Connection": "keep-alive",
        },
    )


@app.get("/api/collections")
async def api_collections():
    return {"collections": store.list_collections()}


@app.post("/api/collections")
async def api_create_collection(request: Request):
    body = await request.json()
    name = str(body.get("name") or "").strip()
    if not name:
        return JSONResponse({"error": "请输入合集名称"}, status_code=400)
    return store.create_collection(name)


@app.get("/api/collections/{collection_id}")
async def api_get_collection(collection_id: str):
    collection = store.get_collection(collection_id)
    if not collection:
        return JSONResponse({"error": "合集不存在"}, status_code=404)
    return collection


@app.delete("/api/collections/{collection_id}")
async def api_delete_collection(collection_id: str):
    store.delete_collection(collection_id)
    return {"ok": True}


@app.post("/api/collections/{collection_id}/items")
async def api_add_collection_item(collection_id: str, request: Request):
    body = await request.json()
    url = normalize_url(body.get("url", ""))
    if not url:
        return JSONResponse({"error": "没有识别到视频链接"}, status_code=400)
    if not store.get_collection(collection_id):
        return JSONResponse({"error": "合集不存在"}, status_code=404)
    url = await canonical_url(url)
    meta = await _collection_item_meta(url)
    store.add_collection_item(
        collection_id,
        url,
        meta.get("title") or url,
        meta.get("author") or "",
        meta.get("cover") or "",
        meta.get("duration") or 0,
    )
    return store.get_collection(collection_id)


@app.delete("/api/collections/{collection_id}/items")
async def api_remove_collection_item(collection_id: str, request: Request):
    body = await request.json()
    url = normalize_url(body.get("url", ""))
    if not url:
        return JSONResponse({"error": "没有识别到视频链接"}, status_code=400)
    url = await canonical_url(url)
    store.remove_collection_item(collection_id, url)
    return store.get_collection(collection_id)


@app.post("/api/collections/{collection_id}/summarize")
async def api_collection_summarize(collection_id: str, request: Request):
    body = await request.json()
    return StreamingResponse(
        collection_summarize_stream(
            collection_id,
            bool(body.get("refresh")),
            clean_ai(body.get("ai")),
            clean_language(body.get("language")),
        ),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "X-Accel-Buffering": "no",
            "Connection": "keep-alive",
        },
    )


@app.post("/api/collections/{collection_id}/chat")
async def api_collection_chat(collection_id: str, request: Request):
    body = await request.json()
    messages = clean_messages(body.get("messages"))
    if not messages:
        return JSONResponse({"error": "请输入问题"}, status_code=400)
    return StreamingResponse(
        collection_chat_stream(collection_id, messages, clean_ai(body.get("ai"))),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "X-Accel-Buffering": "no",
            "Connection": "keep-alive",
        },
    )


@app.get("/api/health")
async def health():
    return {
        "ok": True,
        "model": settings.model,
        "baseUrl": settings.openai_base_url,
        "freeFallback": settings.free_fallback,
    }


@app.get("/")
async def index():
    return FileResponse("static/index.html")


if __name__ == "__main__":
    import uvicorn

    uvicorn.run("app:app", host=settings.host, port=settings.port, reload=False)
