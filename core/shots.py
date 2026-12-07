"""视频截图：从 B 站视频流抓取指定时间点的画面。"""
from __future__ import annotations

import asyncio
import os
import re
import subprocess
from typing import Any, Callable

import httpx

from . import source_api

_UA = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
    "(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
)
_ROOT = os.path.join(os.path.dirname(os.path.dirname(__file__)), "static", "shots")


class ShotError(RuntimeError):
    pass


def _stream_url(url: str) -> tuple[str, str]:
    bvid = source_api.bvid_of(url)
    if not bvid:
        raise ShotError("目前仅支持哔哩哔哩视频截图")
    headers = {"referer": "https://www.bilibili.com", "user-agent": _UA}
    page_no = 1
    match = re.search(r"[?&]p=(\d+)", url)
    if match:
        page_no = int(match.group(1))
    with httpx.Client(headers=headers, timeout=20, follow_redirects=True) as client:
        view = client.get(
            "https://api.bilibili.com/x/web-interface/view", params={"bvid": bvid}
        ).json()
        if view.get("code") != 0:
            raise ShotError(view.get("message") or "无法获取视频信息")
        data = view["data"]
        pages = data.get("pages") or []
        cid = pages[page_no - 1]["cid"] if 0 < page_no <= len(pages) else data["cid"]
        play = client.get(
            "https://api.bilibili.com/x/player/playurl",
            params={"bvid": bvid, "cid": cid, "fnval": 16, "fourk": 1},
        ).json()
        dash = ((play.get("data") or {}).get("dash")) or {}
        videos = dash.get("video") or []
        if not videos:
            raise ShotError("无法获取视频画面流")
        videos.sort(key=lambda v: (int(v.get("width") or 0), int(v.get("bandwidth") or 0)))
        chosen = next((v for v in videos if int(v.get("width") or 0) >= 640), videos[-1])
        return chosen["baseUrl"], bvid


def _grab(stream_url: str, timestamp: float, path: str) -> None:
    headers = (
        "Referer: https://www.bilibili.com\r\n"
        f"User-Agent: {_UA}\r\n"
    )
    cmd = [
        "ffmpeg", "-hide_banner", "-loglevel", "error",
        "-headers", headers,
        "-ss", f"{max(0.1, timestamp):.3f}",
        "-i", stream_url,
        "-frames:v", "1",
        "-vf", "scale='min(960,iw)':-2",
        "-q:v", "3",
        "-y", path,
    ]
    try:
        subprocess.run(cmd, check=True, capture_output=True, timeout=60)
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired) as exc:
        if os.path.exists(path):
            try:
                os.remove(path)
            except OSError:
                pass
        raise ShotError(f"截图失败：{exc}") from exc
    if not os.path.exists(path) or os.path.getsize(path) == 0:
        raise ShotError("截图失败：没有生成图片")


async def capture(
    url: str,
    timestamps: list[float],
    refresh: bool = False,
    progress: Callable[[int, int], None] | None = None,
) -> list[dict[str, Any]]:
    points = []
    for value in timestamps:
        try:
            point = round(float(value), 2)
        except (TypeError, ValueError):
            continue
        if point < 0:
            continue
        if point not in points:
            points.append(point)
    points.sort()
    points = points[:20]
    if not points:
        return []

    stream_url, bvid = await asyncio.to_thread(_stream_url, url)
    safe_id = re.sub(r"[^A-Za-z0-9_-]", "", bvid) or "video"
    outdir = os.path.join(_ROOT, safe_id)
    os.makedirs(outdir, exist_ok=True)

    out = []
    for i, point in enumerate(points):
        filename = f"{int(point * 1000)}.jpg"
        path = os.path.join(outdir, filename)
        success = os.path.exists(path) and os.path.getsize(path) > 0
        error = ""
        if refresh or not success:
            try:
                await asyncio.to_thread(_grab, stream_url, point, path)
                success = os.path.exists(path) and os.path.getsize(path) > 0
            except ShotError as exc:
                success = False
                error = str(exc)
        out.append(
            {
                "success": success,
                "timestamp": point,
                "url": f"/static/shots/{safe_id}/{filename}" if success else "",
                "filename": filename,
                "error": error or None,
            }
        )
        if progress:
            progress(i + 1, len(points))
    return out
