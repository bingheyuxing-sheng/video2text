//! 运行配置：环境变量 → 项目根 `.env` → 内置默认值。
//! 与 Python 版 `core/config.py` 行为对齐。

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

#[derive(Debug, Clone)]
pub struct Settings {
    pub openai_api_key: String,
    pub openai_base_url: String,
    pub model: String,
    pub whisper_model: String,
    pub asr_model: String,
    pub asr_workers: i64,
    pub whisper_cli: String,
    pub whisper_vad_model: String,
    pub bilibili_cookie: String,
    pub douyin_cookie: String,
    /// 抖音原片下载：Chrome DevTools 地址，默认 http://127.0.0.1:18801
    pub douyin_cdp: String,
    /// 抖音原片下载：Chrome/Chromium 可执行文件，留空则自动查找
    pub douyin_chrome: String,
    /// 抖音原片下载：独立用户数据目录，用于保住 Cookie、降低风控
    pub douyin_profile: String,
    pub free_fallback: bool,
    pub reuse_remote_cache: bool,
    pub db_path: String,
    pub host: String,
    pub port: u16,
}

/// 读取项目根 `.env`，语义与 Python 版一致：仅补充未设置的变量。
fn load_dotenv() -> HashMap<String, String> {
    let mut map = HashMap::new();
    let path = Path::new(".env");
    if !path.is_file() {
        return map;
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return map;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_string();
        let value = value
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .to_string();
        map.entry(key).or_insert(value);
    }
    map
}

/// 按顺序取第一个非空环境变量；`.env` 只在进程环境缺失时兜底。
fn env(names: &[&str], dotenv: &HashMap<String, String>, default: &str) -> String {
    for name in names {
        if let Ok(value) = std::env::var(name) {
            let value = value.trim().to_string();
            if !value.is_empty() {
                return value;
            }
        }
        if let Some(value) = dotenv.get(*name) {
            let value = value.trim().to_string();
            if !value.is_empty() {
                return value;
            }
        }
    }
    default.to_string()
}

impl Settings {
    pub fn load() -> Settings {
        let dotenv = load_dotenv();
        let key = env(
            &["OPENAI_API_KEY", "LLM_API_KEY", "DEEPSEEK_API_KEY"],
            &dotenv,
            "",
        );
        let mut base = env(&["OPENAI_BASE_URL", "LLM_BASE_URL"], &dotenv, "");
        let mut model = env(&["OPENAI_MODEL", "LLM_MODEL"], &dotenv, "");
        if !key.is_empty() {
            if base.is_empty() {
                base = "https://api.openai.com/v1".into();
            }
            if model.is_empty() {
                model = "gpt-4o-mini".into();
            }
        }
        // 无 Key 时退化为免费的 Pollinations 接口，方便开箱即用
        let free_fallback = key.is_empty();
        if free_fallback {
            if base.is_empty() {
                base = "https://text.pollinations.ai/openai".into();
            }
            if model.is_empty() {
                model = "openai-fast".into();
            }
        }
        let reuse = env(&["REUSE_REMOTE_CACHE"], &dotenv, "1");
        Settings {
            openai_api_key: key,
            openai_base_url: base,
            model,
            whisper_model: env(&["WHISPER_MODEL"], &dotenv, "whisper-1"),
            asr_model: env(&["ASR_MODEL"], &dotenv, "small"),
            asr_workers: env(&["ASR_WORKERS"], &dotenv, "0").parse().unwrap_or(0),
            whisper_cli: env(&["WHISPER_CLI"], &dotenv, ""),
            whisper_vad_model: env(&["WHISPER_VAD_MODEL"], &dotenv, ""),
            bilibili_cookie: env(&["BILIBILI_COOKIE"], &dotenv, ""),
            douyin_cookie: env(&["DOUYIN_COOKIE"], &dotenv, ""),
            douyin_cdp: env(&["DY_CDP"], &dotenv, "http://127.0.0.1:18801"),
            douyin_chrome: env(&["DY_CHROME"], &dotenv, ""),
            douyin_profile: env(&["DY_PROFILE"], &dotenv, ""),
            free_fallback,
            reuse_remote_cache: !matches!(reuse.as_str(), "0" | "false" | "False"),
            db_path: env(&["DB_PATH"], &dotenv, "cache.db"),
            // 用 APP_HOST 而不是 HOST，避免被系统环境变量 HOST 意外覆盖
            host: env(&["APP_HOST"], &dotenv, "0.0.0.0"),
            port: env(&["APP_PORT", "PORT"], &dotenv, "8000")
                .parse()
                .unwrap_or(8000),
        }
    }
}

/// 全局单例，等价于 Python 的 `settings`。
pub fn settings() -> &'static Settings {
    static SETTINGS: OnceLock<Settings> = OnceLock::new();
    SETTINGS.get_or_init(Settings::load)
}
