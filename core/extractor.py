"""把视频链接解析成统一的 Content 结构（元信息 + 字幕）。"""
from __future__ import annotations

import asyncio
import json
import os
import re
import tempfile
import threading
import time
import urllib.parse as urllib_parse
from typing import Any, Callable

import httpx

from . import source_api
from .config import settings

_UA = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
    "(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
)


class ExtractError(RuntimeError):
    pass


def _empty_content(url: str, platform: str) -> dict[str, Any]:
    return {
        "url": url,
        "platform": platform,
        "videoId": "",
        "title": "",
        "cover": "",
        "author": "",
        "duration": 0,
        "publishedDate": "",
        "description": "",
        "chapters": [],
        "subtitles": [],
        "subtitleSource": "",
    }


def _cookie_path(cookie: str, tmp: str) -> str:
    """把浏览器复制的一整串 Cookie 转成 yt-dlp 需要的 Netscape 文件。"""
    lines = ["# Netscape HTTP Cookie File"]
    for part in cookie.split(";"):
        part = part.strip()
        if not part or "=" not in part:
            continue
        name, value = part.split("=", 1)
        lines.append(f".douyin.com\tTRUE\t/\tFALSE\t0\t{name.strip()}\t{value.strip()}")
    path = os.path.join(tmp, "cookies.txt")
    with open(path, "w", encoding="utf-8") as fh:
        fh.write("\n".join(lines) + "\n")
    return path


def _ytdlp_opts(tmp: str, cookie: str = "") -> dict[str, Any]:
    opts: dict[str, Any] = {
        "quiet": True,
        "no_warnings": True,
        "skip_download": True,
        "noplaylist": True,
        "socket_timeout": 20,
        "http_headers": {
            "user-agent": _UA,
            "referer": "https://www.douyin.com/",
        },
    }
    if cookie:
        opts["cookiefile"] = _cookie_path(cookie, tmp)
        opts["impersonate"] = "chrome"
    return opts


async def extract(url: str, cookie: str = "") -> dict[str, Any]:
    url = await source_api.expand_url(url)
    platform = source_api.platform_of(url)
    cookie = (cookie or settings.douyin_cookie or "").strip()

    # 支持内容页链接：/content/<uuid>
    m = re.search(r"bibigpt\.cn/content/([0-9a-f-]{36})", url)
    if m:
        info = await source_api.content_info_by_id(m.group(1))
        if info.get("url"):
            url = info["url"]
            platform = source_api.platform_of(url)

    if platform != "bilibili":
        raise ExtractError("目前仅支持哔哩哔哩视频链接，请粘贴 bilibili.com 或 b23.tv 的链接")

    if platform == "bilibili":
        content: dict[str, Any] = {}
        try:
            content = await _from_remote_cache(url)
        except Exception:  # noqa: BLE001
            content = _empty_content(url, "bilibili")

        # 参考站未收录的新视频需要登录，回退到哔哩哔哩官方接口
        if not content.get("title") or not content.get("subtitles"):
            try:
                native = await asyncio.to_thread(_bili_native, url)
                for key in ("title", "cover", "author", "duration", "description", "videoId"):
                    if not content.get(key) and native.get(key):
                        content[key] = native[key]
                if not content.get("chapters") and native.get("chapters"):
                    content["chapters"] = native["chapters"]
                if not content.get("subtitles") and native.get("subtitles"):
                    content["subtitles"] = native["subtitles"]
                    content["subtitleSource"] = native.get("subtitleSource") or "bilibili"
            except Exception:  # noqa: BLE001
                pass

        if not content.get("subtitles") and not content.get("title"):
            try:
                fallback = await asyncio.to_thread(_from_ytdlp, url)
                content["subtitles"] = fallback.get("subtitles") or []
                content["subtitleSource"] = fallback.get("subtitleSource") or ""
            except Exception:  # noqa: BLE001
                pass
        if not content.get("title"):
            raise ExtractError("无法解析该视频，请确认链接可公开访问")
        content["url"] = content.get("url") or url
        return content

    # 其他平台统一走 yt-dlp
    try:
        content = await asyncio.to_thread(_from_ytdlp, url, cookie)
    except Exception as exc:  # noqa: BLE001
        if platform == "douyin":
            if cookie:
                raise ExtractError(
                    "抖音 Cookie 已失效：请重新打开 douyin.com 播放该视频，复制最新 Cookie 到右上角设置"
                ) from exc
            raise ExtractError(
                "抖音解析需要 Cookie：先打开 douyin.com 播放任意视频，"
                "从开发者工具复制完整 Cookie（含 __ac_signature）到右上角设置"
            ) from exc
        raise ExtractError("无法解析该链接，请确认链接可公开访问") from exc
    if not content.get("title"):
        if platform == "douyin":
            raise ExtractError(
                "抖音解析失败：可能触发了风控，请在设置里更新一份新鲜的 douyin.com Cookie 后重试"
            )
        raise ExtractError("无法解析该链接，请确认链接可公开访问")
    return content


async def _from_remote_cache(url: str) -> dict[str, Any]:
    info = await source_api.content_info(url)
    if not info:
        raise ExtractError("参考站接口未返回视频信息")

    chapters = []
    for ch in info.get("chapters") or []:
        chapters.append(
            {
                "start": float(ch.get("from", 0)),
                "end": float(ch.get("to", 0)),
                "title": ch.get("content") or "",
                "imgUrl": ch.get("imgUrl") or "",
            }
        )

    subtitles: list[dict[str, Any]] = []
    subtitle_url = info.get("subtitleUrl") or ""
    if subtitle_url:
        try:
            subtitles = await source_api.fetch_subtitle_json(subtitle_url)
        except Exception:  # noqa: BLE001
            subtitles = []
    if not subtitles:
        try:
            subtitles = await source_api.cached_subtitles(info.get("url") or url)
        except Exception:  # noqa: BLE001
            subtitles = []

    return {
        "url": info.get("url") or url,
        "platform": info.get("type") or "bilibili",
        "videoId": info.get("id") or "",
        "title": info.get("title") or "",
        "cover": info.get("cover") or "",
        "author": info.get("author") or "",
        "duration": int(info.get("duration") or 0),
        "publishedDate": info.get("publishedDate") or "",
        "description": info.get("descriptionText") or "",
        "chapters": chapters,
        "subtitles": subtitles,
        "subtitleSource": "bilibili" if subtitles else "",
        "dbId": info.get("dbId") or "",
        "embedId": info.get("embedId") or "",
        "pageId": info.get("pageId") or "",
    }


_WBI_MIXIN = [
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49,
    33, 9, 42, 19, 29, 28, 14, 39, 12, 38, 41, 13, 37, 48, 7, 16, 24, 55, 40, 61,
    26, 17, 0, 1, 60, 51, 30, 4, 22, 25, 54, 21, 56, 59, 6, 63, 57, 62, 11, 36,
    20, 34, 44, 52,
]


def _bili_headers() -> dict[str, str]:
    headers = {"referer": "https://www.bilibili.com", "user-agent": _UA}
    if settings.bilibili_cookie:
        headers["cookie"] = settings.bilibili_cookie
    return headers


def _wbi_params(params: dict[str, Any]) -> dict[str, Any]:
    import hashlib
    import time

    try:
        with httpx.Client(headers=_bili_headers(), timeout=15) as client:
            nav = client.get("https://api.bilibili.com/x/web-interface/nav").json()["data"]["wbi_img"]
        img = nav["img_url"].rsplit("/", 1)[-1].split(".")[0]
        sub = nav["sub_url"].rsplit("/", 1)[-1].split(".")[0]
        raw = img + sub
        mixin = "".join(raw[i] for i in _WBI_MIXIN)[:32]
        signed = {**params, "wts": int(time.time())}
        query = urllib_parse.urlencode(sorted(signed.items()))
        signed["w_rid"] = hashlib.md5((query + mixin).encode()).hexdigest()
        return signed
    except Exception:  # noqa: BLE001
        return params


def _bili_native(url: str) -> dict[str, Any]:
    """哔哩哔哩官方接口兜底：元信息 + 章节 + 字幕（字幕需登录 Cookie）。"""
    from urllib.parse import parse_qs, urlparse

    qs = parse_qs(urlparse(url).query)
    bvid = source_api.bvid_of(url)
    aid = (qs.get("aid") or [None])[0]
    params: dict[str, Any] = {"bvid": bvid} if bvid else {"aid": aid or ""}

    with httpx.Client(headers=_bili_headers(), timeout=20, follow_redirects=True) as client:
        view = client.get("https://api.bilibili.com/x/web-interface/view", params=params).json()
        if view.get("code") != 0:
            raise ExtractError(view.get("message") or "哔哩哔哩接口解析失败")
        data = view["data"]

        page_no = int((qs.get("p") or ["1"])[0])
        pages = data.get("pages") or []
        page = pages[page_no - 1] if 0 < page_no <= len(pages) else None
        cid = (page or {}).get("cid") or data.get("cid")

        chapters = []
        subtitles: list[dict[str, Any]] = []
        try:
            player = client.get(
                "https://api.bilibili.com/x/player/wbi/v2",
                params=_wbi_params({"bvid": data["bvid"], "cid": cid}),
            ).json()
            pdata = player.get("data") or {}
            for ch in pdata.get("view_points") or []:
                chapters.append(
                    {
                        "start": float(ch.get("from", 0)),
                        "end": float(ch.get("to", 0)),
                        "title": ch.get("content") or "",
                        "imgUrl": ch.get("imgUrl") or "",
                    }
                )
            tracks = (pdata.get("subtitle") or {}).get("subtitles") or []
            track = _pick_bili_track(tracks)
            if track:
                sub_url = track.get("subtitle_url") or ""
                if sub_url.startswith("//"):
                    sub_url = "https:" + sub_url
                rows = client.get(sub_url).json().get("body") or []
                subtitles = [
                    {
                        "start": round(float(r.get("from", 0)), 2),
                        "end": round(float(r.get("to", 0)), 2),
                        "text": (r.get("content") or "").strip(),
                    }
                    for r in rows
                    if (r.get("content") or "").strip()
                ]
        except Exception:  # noqa: BLE001
            pass

        return {
            "url": data.get("bvid") and f"https://www.bilibili.com/video/{data['bvid']}" or url,
            "platform": "bilibili",
            "videoId": data.get("bvid") or "",
            "title": data.get("title") or "",
            "cover": data.get("pic") or "",
            "author": (data.get("owner") or {}).get("name") or "",
            "duration": int(data.get("duration") or 0),
            "publishedDate": str(data.get("pubdate") or ""),
            "description": data.get("desc") or "",
            "chapters": chapters,
            "subtitles": subtitles,
            "subtitleSource": "bilibili" if subtitles else "",
        }


def _pick_bili_track(tracks: list[dict[str, Any]]):
    if not tracks:
        return None
    for lang in ("zh-CN", "zh-Hans", "ai-zh", "zh"):
        for track in tracks:
            if track.get("lan") == lang:
                return track
    return tracks[0]


def _from_ytdlp(url: str, cookie: str = "") -> dict[str, Any]:
    from yt_dlp import YoutubeDL

    with tempfile.TemporaryDirectory() as tmp:
        opts = _ytdlp_opts(tmp, cookie)
        with YoutubeDL(opts) as ydl:
            info = ydl.extract_info(url, download=False)
    if not info:
        raise ExtractError("yt-dlp 未能解析该链接")
    if "entries" in info:
        info = next((e for e in info["entries"] if e), info)

    subtitles: list[dict[str, Any]] = []
    source = ""
    sub_map = info.get("subtitles") or {}
    auto_map = info.get("automatic_captions") or {}
    chosen = _pick_caption(sub_map) or _pick_caption(auto_map)
    if chosen:
        lang, tracks = chosen
        tracks = sorted(tracks, key=lambda t: 0 if t.get("ext") == "json3" else 1)
        track = tracks[0]
        try:
            subtitles = _download_caption(track.get("url", ""), track.get("ext", "vtt"))
            source = f"youtube:{lang}" if "youtube" in url else f"caption:{lang}"
        except Exception:  # noqa: BLE001
            subtitles = []

    chapters = []
    for ch in info.get("chapters") or []:
        chapters.append(
            {
                "start": float(ch.get("start_time", 0)),
                "end": float(ch.get("end_time", 0)),
                "title": ch.get("title") or "",
                "imgUrl": "",
            }
        )

    return {
        "url": info.get("webpage_url") or url,
        "platform": source_api.platform_of(url),
        "videoId": info.get("id") or "",
        "title": info.get("title") or "",
        "cover": info.get("thumbnail") or "",
        "author": info.get("uploader") or info.get("channel") or "",
        "duration": int(info.get("duration") or 0),
        "publishedDate": info.get("upload_date") or "",
        "description": (info.get("description") or "")[:2000],
        "chapters": chapters,
        "subtitles": subtitles,
        "subtitleSource": source,
    }


def _pick_caption(caption_map: dict[str, list[dict[str, Any]]]):
    if not caption_map:
        return None
    preferred = ["zh-Hans", "zh-CN", "zh", "zh-Hant", "zh-TW", "en", "en-US"]
    for lang in preferred:
        for key, tracks in caption_map.items():
            if key == lang or key.startswith(lang + "-"):
                return key, tracks
    key = next(iter(caption_map))
    return key, caption_map[key]


def _download_caption(url: str, ext: str) -> list[dict[str, Any]]:
    if not url:
        return []
    resp = httpx.get(url, headers={"user-agent": _UA}, timeout=30, follow_redirects=True)
    resp.raise_for_status()
    text = resp.text
    if ext == "json3" or text.lstrip().startswith("{"):
        return _parse_json3(text)
    return _parse_vtt(text)


def _parse_json3(text: str) -> list[dict[str, Any]]:
    data = json.loads(text)
    out = []
    for ev in data.get("events") or []:
        segs = ev.get("segs") or []
        content = "".join(s.get("utf8", "") for s in segs).strip()
        if not content:
            continue
        start = (ev.get("tStartMs") or 0) / 1000
        dur = (ev.get("dDurationMs") or 0) / 1000
        out.append({"start": round(start, 2), "end": round(start + dur, 2), "text": content})
    return _merge(out)


def _parse_vtt(text: str) -> list[dict[str, Any]]:
    out = []
    blocks = re.split(r"\n\s*\n", text)
    for block in blocks:
        lines = [l.strip() for l in block.splitlines() if l.strip()]
        time_line = next((l for l in lines if "-->" in l), None)
        if not time_line:
            continue
        m = re.match(r"([\d:.]+)\s*-->\s*([\d:.]+)", time_line)
        if not m:
            continue
        start = _ts(m.group(1))
        end = _ts(m.group(2))
        content = " ".join(l for l in lines if l != time_line and not l.isdigit())
        content = re.sub(r"<[^>]+>", "", content).strip()
        if content:
            out.append({"start": round(start, 2), "end": round(end, 2), "text": content})
    return _merge(out)


def _ts(value: str) -> float:
    parts = value.replace(",", ".").split(":")
    try:
        parts = [float(p) for p in parts]
    except ValueError:
        return 0.0
    if len(parts) == 3:
        return parts[0] * 3600 + parts[1] * 60 + parts[2]
    if len(parts) == 2:
        return parts[0] * 60 + parts[1]
    return parts[0]


def _merge(rows: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """合并过短、重复的字幕行，便于阅读与喂给模型。"""
    merged: list[dict[str, Any]] = []
    for row in rows:
        text = row["text"].strip()
        if not text:
            continue
        if merged and text == merged[-1]["text"]:
            merged[-1]["end"] = row["end"]
            continue
        if merged and len(text) < 6 and row["start"] - merged[-1]["end"] < 0.6:
            merged[-1]["text"] += text
            merged[-1]["end"] = row["end"]
            continue
        merged.append(row)
    return merged


ProgressFn = Callable[[int, str, float | None], None]


def _report(
    progress: ProgressFn | None, pct: int, message: str = "", eta: float | None = None
) -> None:
    """把转写进度和预计剩余秒数回传给调用方（运行在工作线程里）。"""
    if not progress:
        return
    try:
        progress(max(0, min(100, int(pct))), message, eta)
    except Exception:  # noqa: BLE001
        pass


def _fmt_clock(seconds: float) -> str:
    seconds = max(0, int(seconds))
    return f"{seconds // 60:02d}:{seconds % 60:02d}"


async def transcribe_if_needed(
    content: dict[str, Any], progress: ProgressFn | None = None, cookie: str = ""
) -> dict[str, Any]:
    """没有字幕时转写音频：优先云端 Whisper，其次本地 faster-whisper。"""
    if content.get("subtitles"):
        return content
    cookie = cookie or settings.douyin_cookie
    if settings.openai_api_key:
        try:
            _report(progress, 52, "正在上传音频到云端转写…")
            content["subtitles"] = await asyncio.to_thread(
                _whisper_transcribe, content["url"], cookie
            )
            content["subtitleSource"] = "whisper"
            _report(progress, 94, "云端转写完成")
            return content
        except Exception:  # noqa: BLE001
            pass
    try:
        content["subtitles"] = await asyncio.to_thread(
            _local_transcribe, content["url"], progress, cookie
        )
        content["subtitleSource"] = f"asr:{settings.asr_model}"
    except Exception:  # noqa: BLE001
        pass
    return content


_ASR_MODELS: dict[int, Any] = {}
_ASR_LOCK = threading.Lock()
_ASR_PAD = 0.8


def _asr_model_dir() -> str:
    return os.path.join(os.path.dirname(os.path.dirname(__file__)), "models")


def _asr_model_ready() -> bool:
    try:
        return any(os.scandir(_asr_model_dir()))
    except OSError:
        return False


def _load_asr(workers: int = 1):
    """按并发路数缓存模型；num_workers 让同一模型可被多个线程同时解码。"""
    key = max(1, int(workers))
    cached = _ASR_MODELS.get(key)
    if cached is not None:
        return cached
    with _ASR_LOCK:
        cached = _ASR_MODELS.get(key)
        if cached is None:
            os.environ.setdefault("HF_ENDPOINT", "https://hf-mirror.com")
            from faster_whisper import WhisperModel

            cores = os.cpu_count() or 4
            threads = max(1, cores // key)
            model_dir = _asr_model_dir()
            os.makedirs(model_dir, exist_ok=True)
            cached = WhisperModel(
                settings.asr_model,
                device="cpu",
                compute_type="int8",
                download_root=model_dir,
                cpu_threads=threads,
                num_workers=key,
            )
            _ASR_MODELS[key] = cached
    return cached


def _asr_workers(duration: float, override: int = 0) -> int:
    """按 CPU 核数与音频时长决定并行路数，每段至少 90 秒。"""
    if override > 0:
        return max(1, min(8, override))
    cores = os.cpu_count() or 4
    by_cpu = max(1, min(6, cores // 3))
    by_len = max(1, int(duration // 90)) if duration > 0 else 1
    return max(1, min(by_cpu, by_len, 6))


def _probe_duration(path: str) -> float:
    import subprocess

    try:
        out = subprocess.run(
            ["ffprobe", "-v", "error", "-show_entries", "format=duration",
             "-of", "default=nw=1:nk=1", path],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
        return float(out)
    except Exception:  # noqa: BLE001
        return 0.0


def _transcribe_range(
    model: Any,
    src_wav: str,
    chunk_start: float,
    chunk_end: float,
    is_last: bool,
    tmp: str,
    idx: int,
    on_advance: Callable[[int, float], None] | None = None,
) -> list[dict[str, Any]]:
    """转写音频的一段，时间戳偏移回整段音频；带少量前后余量并由中点裁决归属。"""
    import subprocess

    span = max(0.001, chunk_end - chunk_start)
    if chunk_start <= 0.001 and is_last:
        path = src_wav
        cut_start = 0.0
    else:
        cut_start = max(0.0, chunk_start - _ASR_PAD)
        cut_end = chunk_end + (0.0 if is_last else _ASR_PAD)
        path = os.path.join(tmp, f"chunk_{idx}.wav")
        subprocess.run(
            [
                "ffmpeg", "-y",
                "-ss", f"{cut_start:.3f}",
                "-t", f"{max(0.1, cut_end - cut_start):.3f}",
                "-i", src_wav,
                "-ac", "1", "-ar", "16000", "-f", "wav", path,
            ],
            check=True,
            capture_output=True,
        )

    segments, _info = model.transcribe(
        path,
        vad_filter=True,
        beam_size=5,
        condition_on_previous_text=False,
        initial_prompt="以下是普通话内容，请使用简体中文，并添加标点符号。",
    )
    rows: list[dict[str, Any]] = []
    for seg in segments:
        abs_start = float(seg.start) + cut_start
        abs_end = float(seg.end) + cut_start
        if on_advance:
            # 上报本段已处理到的音频位置（含静音区间），用于进度与 ETA
            on_advance(idx, max(0.0, min(span, abs_end - chunk_start)))

        text = (seg.text or "").strip()
        if not text:
            continue
        mid = (abs_start + abs_end) / 2
        if mid < chunk_start or (not is_last and mid >= chunk_end):
            continue
        if text[-1] not in "。！？!?…":
            text += "。"
        rows.append({"start": round(abs_start, 2), "end": round(abs_end, 2), "text": text})
    if on_advance:
        on_advance(idx, span)
    return rows


def _local_transcribe(
    url: str, progress: ProgressFn | None = None, cookie: str = ""
) -> list[dict[str, Any]]:
    import subprocess
    from concurrent.futures import ThreadPoolExecutor

    with tempfile.TemporaryDirectory() as tmp:
        _report(progress, 42, "正在下载音频…")
        audio = _fetch_audio(url, tmp, cookie)
        _report(progress, 45, "正在转换音频…")
        wav = os.path.join(tmp, "audio.wav")
        subprocess.run(
            ["ffmpeg", "-y", "-i", audio, "-vn", "-ac", "1", "-ar", "16000", "-f", "wav", wav],
            check=True,
            capture_output=True,
        )

        duration = _probe_duration(wav)
        workers = _asr_workers(duration, settings.asr_workers)
        # 粗略速度基线：单路约 1.4 倍实时，多路并行约 4 倍实时
        speed_guess = 1.4 if workers <= 1 else 4.0
        rough_eta = duration / speed_guess if duration > 0 else None
        # 短视频不展示粗估，等真实吞吐出来再显示，避免估得离谱
        early_eta = rough_eta if duration >= 300 else None
        first_time = not _asr_model_ready()
        if first_time:
            hint = "正在下载语音模型（首次约 1–2 分钟）…"
        else:
            hint = f"正在加载语音模型（{workers} 路并行）…" if workers > 1 else "正在加载语音模型…"
        _report(progress, 47, hint, early_eta)
        model = _load_asr(workers)
        _report(progress, 50, "正在识别语音…", early_eta)

        total = duration if duration > 0 else 1.0
        state = {"pct": 50, "first": None}
        positions: dict[int, float] = {}
        lock = threading.Lock()

        def advance(idx: int, pos: float) -> None:
            with lock:
                if pos > positions.get(idx, 0.0):
                    positions[idx] = pos
                processed = sum(positions.values())
                pct = 50 + int(min(1.0, processed / total) * 44)
                if pct <= state["pct"]:
                    return
                state["pct"] = pct
                now = time.monotonic()
                if state["first"] is None:
                    state["first"] = now
                # 用「首句产出后」的稳定吞吐估算，避免把模型预热算进去
                elapsed = now - state["first"]
                remaining = max(0.0, total - processed)
                if elapsed >= 2 and processed > 0:
                    speed = processed / elapsed
                    eta = min(total, remaining / speed) if speed > 0 else rough_eta
                elif total >= 300:
                    eta = rough_eta
                else:
                    eta = None
                _report(
                    progress,
                    pct,
                    f"正在识别语音（{_fmt_clock(processed)} / {_fmt_clock(total)}）",
                    eta,
                )

        if workers <= 1 or duration <= 0:
            rows = _transcribe_range(model, wav, 0.0, duration, True, tmp, 0, advance)
        else:
            chunk_len = duration / workers
            bounds = []
            for i in range(workers):
                cs = i * chunk_len
                ce = duration if i == workers - 1 else (i + 1) * chunk_len
                if ce - cs >= 1:
                    bounds.append((cs, ce))
            rows = []
            with ThreadPoolExecutor(max_workers=len(bounds), thread_name_prefix="asr") as pool:
                futures = [
                    pool.submit(
                        _transcribe_range, model, wav, cs, ce,
                        i == len(bounds) - 1, tmp, i, advance,
                    )
                    for i, (cs, ce) in enumerate(bounds)
                ]
                for future in futures:
                    rows.extend(future.result())
            rows.sort(key=lambda r: r["start"])
    _report(progress, 95, "语音识别完成")
    return _merge(rows)


def _fetch_audio(url: str, tmp: str, cookie: str = "") -> str:
    """下载视频音频轨，返回本地文件路径。"""
    platform = source_api.platform_of(url)
    if platform == "bilibili":
        try:
            return _fetch_bili_audio(url, tmp)
        except Exception:  # noqa: BLE001
            pass

    from yt_dlp import YoutubeDL

    opts = _ytdlp_opts(tmp, cookie)
    opts.update(
        {
            "skip_download": False,
            "format": "bestaudio/best",
            "outtmpl": f"{tmp}/audio.%(ext)s",
        }
    )
    with YoutubeDL(opts) as ydl:
        info = ydl.extract_info(url, download=True)
    return ydl.prepare_filename(info)


def _fetch_bili_audio(url: str, tmp: str) -> str:
    """哔哩哔哩 DASH 音频流，免登录。"""
    from urllib.parse import parse_qs, urlparse

    qs = parse_qs(urlparse(url).query)
    bvid = source_api.bvid_of(url)
    with httpx.Client(headers=_bili_headers(), timeout=30, follow_redirects=True) as client:
        view = client.get(
            "https://api.bilibili.com/x/web-interface/view", params={"bvid": bvid}
        ).json()
        data = view["data"]
        page_no = int((qs.get("p") or ["1"])[0])
        pages = data.get("pages") or []
        cid = pages[page_no - 1]["cid"] if 0 < page_no <= len(pages) else data["cid"]
        play = client.get(
            "https://api.bilibili.com/x/player/playurl",
            params={"bvid": bvid, "cid": cid, "fnval": 16, "fourk": 1},
        ).json()
        dash = (play.get("data") or {}).get("dash") or {}
        audios = sorted(dash.get("audio") or [], key=lambda a: a.get("bandwidth", 0))
        if not audios:
            raise ExtractError("无法获取音频流")
        audio_url = audios[-1]["baseUrl"]
        path = os.path.join(tmp, "audio.m4s")
        with client.stream("GET", audio_url) as resp:
            resp.raise_for_status()
            with open(path, "wb") as fh:
                for chunk in resp.iter_bytes():
                    fh.write(chunk)
    return path


def _whisper_transcribe(url: str, cookie: str = "") -> list[dict[str, Any]]:
    from yt_dlp import YoutubeDL

    with tempfile.TemporaryDirectory() as tmp:
        opts = _ytdlp_opts(tmp, cookie)
        opts.update(
            {
                "skip_download": False,
                "format": "bestaudio/best",
                "outtmpl": f"{tmp}/audio.%(ext)s",
            }
        )
        with YoutubeDL(opts) as ydl:
            info = ydl.extract_info(url, download=True)
        path = ydl.prepare_filename(info)
        with open(path, "rb") as fh:
            resp = httpx.post(
                f"{settings.openai_base_url.rstrip('/')}/audio/transcriptions",
                headers={"Authorization": f"Bearer {settings.openai_api_key}"},
                files={"file": (path.split("/")[-1], fh, "application/octet-stream")},
                data={"model": settings.whisper_model, "response_format": "verbose_json"},
                timeout=600,
            )
        resp.raise_for_status()
        data = resp.json()
    out = []
    for seg in data.get("segments") or []:
        out.append(
            {
                "start": round(float(seg.get("start", 0)), 2),
                "end": round(float(seg.get("end", 0)), 2),
                "text": (seg.get("text") or "").strip(),
            }
        )
    return out
