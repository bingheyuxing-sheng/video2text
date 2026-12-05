"""BibiGPT 公开接口客户端（逆向自 bibigpt.cn 的 tRPC 接口）。

请求格式说明：
  GET  /api/trpc/<procedure>?batch=1&input={"0":{"json":<input>}}
  superjson 会把输入包在 {"json": ...} 里，返回结果同样在 result.data.json 中。
"""
from __future__ import annotations

import json
import re
import urllib.parse
from typing import Any

import httpx

BASE = "https://bibigpt.cn"
_UA = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
    "(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
)
_TIMEOUT = httpx.Timeout(30.0, connect=10.0)


class BibiAPIError(RuntimeError):
    pass


def _encode(input_obj: dict[str, Any]) -> str:
    payload = {"0": {"json": input_obj}}
    return urllib.parse.quote(json.dumps(payload, ensure_ascii=False, separators=(",", ":")))


async def call_query(procedure: str, input_obj: dict[str, Any]) -> Any:
    url = f"{BASE}/api/trpc/{procedure}?batch=1&input={_encode(input_obj)}"
    headers = {
        "accept": "*/*",
        "referer": f"{BASE}/",
        "user-agent": _UA,
    }
    async with httpx.AsyncClient(timeout=_TIMEOUT, headers=headers) as client:
        resp = await client.get(url)
    try:
        body = resp.json()
    except Exception as exc:  # noqa: BLE001
        raise BibiAPIError(f"接口返回非 JSON: {resp.status_code}") from exc

    if isinstance(body, list) and body:
        item = body[0]
    else:
        item = body
    if isinstance(item, dict) and item.get("error"):
        err = item["error"].get("json", {})
        raise BibiAPIError(err.get("message", "未知错误"))
    return item.get("result", {}).get("data", {}).get("json")


async def content_info(url: str) -> dict[str, Any]:
    """解析视频元信息。哔哩哔哩地址可匿名调用。"""
    return await call_query(
        "content.info",
        {"url": url, "contentId": "", "notIncludeSubtitles": True},
    )


async def content_info_by_id(content_id: str) -> dict[str, Any]:
    return await call_query(
        "content.info",
        {"url": "", "contentId": content_id, "notIncludeSubtitles": True},
    )


async def cached_summary(url: str, output_language: str = "zh-CN") -> dict[str, Any]:
    """读取 BibiGPT 已有的缓存总结（未收录时 summary 为空）。"""
    return await call_query(
        "video.cachedSummary",
        {"videoUrl": url, "summarySetting": {"outputLanguage": output_language}},
    )


async def cached_subtitles(url: str) -> list[dict[str, Any]]:
    """读取 BibiGPT 已收录视频的完整字幕（公开接口，无需登录）。"""
    data = await call_query("content.cachedSubtitles", {"url": url})
    rows = (data or {}).get("subtitles") or []
    out = []
    for row in rows:
        text = (row.get("text") or "").strip()
        if not text:
            continue
        out.append(
            {
                "start": round(float(row.get("startTime", 0)), 2),
                "end": round(float(row.get("end", 0)), 2),
                "text": text,
            }
        )
    return out


async def fetch_subtitle_json(subtitle_url: str) -> list[dict[str, Any]]:
    """下载哔哩哔哩字幕 JSON 并归一化为 [{start,end,text}]。"""
    if not subtitle_url:
        return []
    headers = {"referer": "https://www.bilibili.com", "user-agent": _UA}
    async with httpx.AsyncClient(timeout=_TIMEOUT, headers=headers, follow_redirects=True) as client:
        resp = await client.get(subtitle_url)
    resp.raise_for_status()
    data = resp.json()
    body = data.get("body", []) if isinstance(data, dict) else []
    out: list[dict[str, Any]] = []
    for row in body:
        text = (row.get("content") or "").strip()
        if not text:
            continue
        out.append(
            {
                "start": round(float(row.get("from", 0)), 2),
                "end": round(float(row.get("to", 0)), 2),
                "text": text,
            }
        )
    return out


def bvid_of(url: str) -> str | None:
    m = re.search(r"(BV[0-9A-Za-z]{10})", url)
    return m.group(1) if m else None


def platform_of(url: str) -> str:
    host = urllib.parse.urlparse(url).netloc.lower()
    if "bilibili.com" in host or "b23.tv" in host:
        return "bilibili"
    if "youtube.com" in host or "youtu.be" in host:
        return "youtube"
    if "douyin.com" in host:
        return "douyin"
    if "xiaohongshu.com" in host:
        return "xiaohongshu"
    if "xiaoyuzhoufm.com" in host:
        return "podcast"
    return "other"


_SHORT_HOSTS = ("b23.tv", "v.douyin.com", "vm.tiktok.com", "vt.tiktok.com")


async def expand_url(url: str) -> str:
    """展开 b23.tv / v.douyin.com 等短链。"""
    if not any(host in url for host in _SHORT_HOSTS):
        return url
    try:
        async with httpx.AsyncClient(timeout=_TIMEOUT, follow_redirects=True, headers={"user-agent": _UA}) as client:
            resp = await client.get(url)
            return str(resp.url)
    except Exception:  # noqa: BLE001
        return url
