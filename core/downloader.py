"""视频/音频下载：从 B 站播放流下载并用 ffmpeg 合并。"""
from __future__ import annotations

import os
import re
import shutil
import subprocess
import tempfile
from typing import Any, Callable

import httpx

from . import source_api

_UA = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
    "(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
)
_ROOT = os.path.join(os.path.dirname(os.path.dirname(__file__)), "static", "downloads")


class DownloadError(RuntimeError):
    pass


def _streams(url: str) -> dict[str, Any]:
    bvid = source_api.bvid_of(url)
    if not bvid:
        raise DownloadError("目前仅支持哔哩哔哩视频下载")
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
            raise DownloadError(view.get("message") or "无法获取视频信息")
        data = view["data"]
        pages = data.get("pages") or []
        cid = pages[page_no - 1]["cid"] if 0 < page_no <= len(pages) else data["cid"]
        play = client.get(
            "https://api.bilibili.com/x/player/playurl",
            params={"bvid": bvid, "cid": cid, "fnval": 16, "fourk": 1},
        ).json()
        dash = ((play.get("data") or {}).get("dash")) or {}
        videos = dash.get("video") or []
        audios = dash.get("audio") or []
        if not videos or not audios:
            raise DownloadError("无法获取视频或音频流")
        max_width = 1280
        candidates = [v for v in videos if int(v.get("width") or 0) <= max_width] or videos
        video = max(candidates, key=lambda v: int(v.get("bandwidth") or 0))
        audio = max(audios, key=lambda a: int(a.get("bandwidth") or 0))
        title = str(data.get("title") or bvid)
        return {
            "bvid": bvid,
            "title": title,
            "video": video["baseUrl"],
            "audio": audio["baseUrl"],
            "duration": int(data.get("duration") or 0),
        }


def _download(url: str, path: str, progress: Callable[[int, int], None] | None = None) -> int:
    headers = {"referer": "https://www.bilibili.com", "user-agent": _UA}
    total = 0
    done = 0
    with httpx.Client(headers=headers, timeout=httpx.Timeout(60.0, connect=15.0), follow_redirects=True) as client:
        with client.stream("GET", url) as resp:
            resp.raise_for_status()
            try:
                total = int(resp.headers.get("content-length") or 0)
            except ValueError:
                total = 0
            with open(path, "wb") as fh:
                for chunk in resp.iter_bytes(256 * 1024):
                    if not chunk:
                        continue
                    fh.write(chunk)
                    done += len(chunk)
                    if progress:
                        progress(done, total)
    return done


def _merge(video_path: str, audio_path: str, out_path: str) -> None:
    cmd = [
        "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
        "-i", video_path,
        "-i", audio_path,
        "-c", "copy",
        "-movflags", "+faststart",
        out_path,
    ]
    try:
        subprocess.run(cmd, check=True, capture_output=True, timeout=300)
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired) as exc:
        raise DownloadError(f"合并音视频失败：{exc}") from exc
    if not os.path.exists(out_path) or os.path.getsize(out_path) == 0:
        raise DownloadError("合并后没有生成文件")


def _safe_name(title: str, ext: str) -> str:
    name = re.sub(r'[\\/:*?"<>|]', "_", title).strip() or "video"
    return f"{name[:80]}{ext}"


def prepare(
    url: str,
    kind: str,
    refresh: bool = False,
    progress: Callable[[str, int, str], None] | None = None,
) -> dict[str, Any]:
    """生成可下载文件，返回 {url, filename, size, title}。"""
    kind = "audio" if kind == "audio" else "video"
    info = _streams(url)
    bvid = info["bvid"]
    outdir = os.path.join(_ROOT, re.sub(r"[^A-Za-z0-9_-]", "", bvid))
    os.makedirs(outdir, exist_ok=True)
    ext = ".m4a" if kind == "audio" else ".mp4"
    out_path = os.path.join(outdir, f"{kind}{ext}")
    filename = _safe_name(info["title"], ext)
    if os.path.exists(out_path) and os.path.getsize(out_path) > 0 and not refresh:
        return {
            "url": f"/static/downloads/{bvid}/{kind}{ext}",
            "filename": filename,
            "size": os.path.getsize(out_path),
            "title": info["title"],
        }

    with tempfile.TemporaryDirectory() as tmp:
        if kind == "audio":
            if progress:
                progress("download", 5, "正在下载音频…")
            audio_path = os.path.join(tmp, "audio.m4a")
            _download(
                info["audio"],
                audio_path,
                lambda done, total: progress
                and progress("download", min(95, int(done / total * 90) + 5) if total else 50, "正在下载音频…"),
            )
            shutil.move(audio_path, out_path)
        else:
            video_path = os.path.join(tmp, "video.m4s")
            audio_path = os.path.join(tmp, "audio.m4s")
            if progress:
                progress("download", 3, "正在下载视频画面…")
            _download(
                info["video"],
                video_path,
                lambda done, total: progress
                and progress("download", min(70, int(done / total * 65) + 3) if total else 35, "正在下载视频画面…"),
            )
            if progress:
                progress("download", 72, "正在下载音频…")
            _download(
                info["audio"],
                audio_path,
                lambda done, total: progress
                and progress("download", min(88, 72 + int(done / total * 15)) if total else 80, "正在下载音频…"),
            )
            if progress:
                progress("merge", 92, "正在合并音视频…")
            merged = os.path.join(tmp, "out.mp4")
            _merge(video_path, audio_path, merged)
            shutil.move(merged, out_path)
    return {
        "url": f"/static/downloads/{bvid}/{kind}{ext}",
        "filename": filename,
        "size": os.path.getsize(out_path),
        "title": info["title"],
    }
