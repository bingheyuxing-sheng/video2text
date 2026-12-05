"""极简 OpenAI 兼容客户端（流式 + 非流式），不依赖官方 SDK。

支持按请求覆盖模型配置：前端设置面板把配置随请求带进来，
服务端只在本次调用中使用，不写数据库、不落盘。
"""
from __future__ import annotations

import asyncio
import json
import re
from dataclasses import dataclass
from typing import Any, AsyncIterator

import httpx

from .config import settings


class LLMError(RuntimeError):
    pass


@dataclass
class LLMConfig:
    base_url: str
    api_key: str
    model: str
    free_fallback: bool


def resolve(override: dict[str, Any] | None = None) -> LLMConfig:
    """合并服务端默认配置与请求里的临时配置。"""
    cfg = LLMConfig(
        base_url=settings.openai_base_url,
        api_key=settings.openai_api_key,
        model=settings.model,
        free_fallback=settings.free_fallback,
    )
    if not override:
        return cfg
    base = str(override.get("baseUrl") or "").strip()
    key = str(override.get("apiKey") or "").strip()
    model = str(override.get("model") or "").strip()
    if not (base or key or model):
        return cfg
    cfg.base_url = base or ("https://api.openai.com/v1" if key else cfg.base_url)
    cfg.api_key = key
    cfg.model = model or cfg.model
    cfg.free_fallback = "pollinations" in cfg.base_url.lower()
    return cfg


def transcript_limit(override: dict[str, Any] | None = None) -> int:
    """免费通道单次请求上限约 1.6 万字符，付费模型可放宽。"""
    return 11000 if resolve(override).free_fallback else 48000


def _endpoint(cfg: LLMConfig) -> str:
    base = cfg.base_url.rstrip("/")
    if base.endswith("/chat/completions"):
        return base
    return f"{base}/chat/completions"


def _headers(cfg: LLMConfig) -> dict[str, str]:
    headers = {"content-type": "application/json"}
    if cfg.api_key:
        headers["authorization"] = f"Bearer {cfg.api_key}"
    return headers


def _payload(
    cfg: LLMConfig, messages: list[dict[str, str]], stream: bool, temperature: float
) -> dict:
    payload = {
        "model": cfg.model,
        "messages": messages,
        "stream": stream,
        "temperature": temperature,
    }
    if cfg.free_fallback:
        payload["referrer"] = "bibigpt-clone"
    return payload


async def stream_chat(
    messages: list[dict[str, str]],
    temperature: float = 0.4,
    max_retries: int = 3,
    override: dict[str, Any] | None = None,
) -> AsyncIterator[str]:
    """逐段产出模型文本。"""
    cfg = resolve(override)
    last_error = ""
    for attempt in range(max_retries + 1):
        produced = False
        retry_wait = 5.0
        try:
            async with httpx.AsyncClient(timeout=httpx.Timeout(300.0, connect=15.0)) as client:
                async with client.stream(
                    "POST",
                    _endpoint(cfg),
                    headers=_headers(cfg),
                    json=_payload(cfg, messages, True, temperature),
                ) as resp:
                    if resp.status_code >= 400:
                        body = (await resp.aread()).decode("utf-8", "ignore")[:300]
                        if resp.status_code in (429, 500, 502, 503, 504) and attempt < max_retries:
                            last_error = f"模型接口 HTTP {resp.status_code}"
                            m = re.search(r"Retry after (\d+)", body)
                            retry_wait = min(60.0, int(m.group(1)) + 2) if m else 8.0
                            break
                        raise LLMError(f"模型接口 HTTP {resp.status_code}: {body}")
                    async for line in resp.aiter_lines():
                        if not line or not line.startswith("data:"):
                            continue
                        data = line[5:].strip()
                        if data == "[DONE]":
                            return
                        try:
                            chunk = json.loads(data)
                        except json.JSONDecodeError:
                            continue
                        choices = chunk.get("choices") or []
                        if not choices:
                            continue
                        delta = choices[0].get("delta") or {}
                        piece = delta.get("content")
                        if piece:
                            produced = True
                            yield piece
            if produced:
                return
            if not last_error.startswith("模型接口 HTTP"):
                last_error = "模型未返回内容"
        except LLMError:
            raise
        except Exception as exc:  # noqa: BLE001
            last_error = f"{type(exc).__name__}: {exc}"
        if attempt < max_retries:
            await asyncio.sleep(retry_wait)
            continue
    raise LLMError(last_error or "模型调用失败")


async def complete(
    messages: list[dict[str, str]],
    temperature: float = 0.2,
    override: dict[str, Any] | None = None,
    max_retries: int = 3,
) -> str:
    parts: list[str] = []
    async for piece in stream_chat(
        messages, temperature=temperature, max_retries=max_retries, override=override
    ):
        parts.append(piece)
    return "".join(parts)
