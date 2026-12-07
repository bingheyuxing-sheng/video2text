"""运行配置。支持任意 OpenAI 兼容接口（OpenAI / DeepSeek / Ollama / Pollinations）。"""
from __future__ import annotations

import os
from dataclasses import dataclass


def _load_dotenv() -> None:
    path = os.path.join(os.path.dirname(os.path.dirname(__file__)), ".env")
    if not os.path.isfile(path):
        return
    with open(path, encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if not line or line.startswith("#") or "=" not in line:
                continue
            key, value = line.split("=", 1)
            key, value = key.strip(), value.strip().strip('"').strip("'")
            os.environ.setdefault(key, value)


_load_dotenv()


def _env(*names: str, default: str = "") -> str:
    for name in names:
        value = os.getenv(name)
        if value:
            return value.strip()
    return default


@dataclass(frozen=True)
class Settings:
    openai_api_key: str
    openai_base_url: str
    model: str
    whisper_model: str
    asr_model: str
    asr_workers: int
    bilibili_cookie: str
    douyin_cookie: str
    free_fallback: bool
    reuse_remote_cache: bool
    db_path: str
    host: str
    port: int


def load_settings() -> Settings:
    key = _env("OPENAI_API_KEY", "LLM_API_KEY", "DEEPSEEK_API_KEY")
    base = _env("OPENAI_BASE_URL", "LLM_BASE_URL")
    model = _env("OPENAI_MODEL", "LLM_MODEL")
    if key and not base:
        base = "https://api.openai.com/v1"
    if key and not model:
        model = "gpt-4o-mini"
    # 无 Key 时退化为免费的 Pollinations 接口，方便开箱即用
    free_fallback = not key
    if not key:
        base = base or "https://text.pollinations.ai/openai"
        model = model or "openai-fast"
    return Settings(
        openai_api_key=key,
        openai_base_url=base,
        model=model,
        whisper_model=_env("WHISPER_MODEL", default="whisper-1"),
        asr_model=_env("ASR_MODEL", default="small"),
        asr_workers=int(_env("ASR_WORKERS", default="0")),
        bilibili_cookie=_env("BILIBILI_COOKIE"),
        douyin_cookie=_env("DOUYIN_COOKIE"),
        free_fallback=free_fallback,
        reuse_remote_cache=_env("REUSE_REMOTE_CACHE", default="1") not in ("0", "false", "False"),
        db_path=_env("DB_PATH", default=os.path.join(os.path.dirname(os.path.dirname(__file__)), "cache.db")),
        # 用 APP_HOST 而不是 HOST，避免被系统环境变量 HOST 意外覆盖
        host=_env("APP_HOST", default="0.0.0.0"),
        port=int(_env("APP_PORT", "PORT", default="8000")),
    )


settings = load_settings()
