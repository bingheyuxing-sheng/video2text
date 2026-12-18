//! 运行配置：环境变量 → 项目根 `.env` → 内置默认值。
//! 配置在启动时加载一次，挂到 `AppState` 上，测试可注入自定义配置。

use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct Settings {
    pub openai_api_key: String,
    pub openai_base_url: String,
    pub model: String,
    pub whisper_model: String,
    pub asr_model: String,
    pub asr_workers: i64,
    pub download_workers: i64,
    pub llm_workers: i64,
    pub local_llm_workers: i64,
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
    /// 下载目录按时间过期（小时，0 表示不按 TTL 清理）
    pub disk_downloads_ttl_hours: u64,
    /// 下载目录总量上限（MB，0 表示不限）
    pub disk_downloads_max_mb: u64,
    /// Chrome profile 整体过期（小时，0 表示不按 TTL 清理）
    pub disk_profile_ttl_hours: u64,
    /// Chrome profile 总量上限（MB，0 表示不限）
    pub disk_profile_max_mb: u64,
    /// 后台周期回收间隔（分钟，0 表示只在启动时回收一次）
    pub disk_cleanup_interval_minutes: u64,
    /// 缓存（contents/features）保留天数，0 表示不按时间清理
    pub cache_ttl_days: u64,
    /// 是否信任反向代理传来的 X-Forwarded-For / X-Real-IP / X-Forwarded-Proto
    pub trust_proxy: bool,
    /// 每个客户端每分钟允许调用高成本接口的次数，0 表示不限
    pub rate_limit_per_minute: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            openai_api_key: String::new(),
            openai_base_url: "https://api.apillmfree.com/v1".into(),
            model: "free-ai".into(),
            whisper_model: "whisper-1".into(),
            asr_model: "small".into(),
            asr_workers: 0,
            download_workers: 2,
            llm_workers: 4,
            local_llm_workers: 1,
            whisper_cli: String::new(),
            whisper_vad_model: String::new(),
            bilibili_cookie: String::new(),
            douyin_cookie: String::new(),
            douyin_cdp: "http://127.0.0.1:18801".into(),
            douyin_chrome: String::new(),
            douyin_profile: String::new(),
            free_fallback: true,
            reuse_remote_cache: true,
            db_path: "cache.db".into(),
            host: "0.0.0.0".into(),
            port: 8000,
            disk_downloads_ttl_hours: 168,
            disk_downloads_max_mb: 2048,
            disk_profile_ttl_hours: 336,
            disk_profile_max_mb: 512,
            disk_cleanup_interval_minutes: 60,
            cache_ttl_days: 30,
            trust_proxy: false,
            rate_limit_per_minute: 60,
        }
    }
}

/// 读取项目根 `.env`，语义与 Python 版一致：仅补充未设置的变量。
/// 支持可选的 `export ` 前缀与行内 ` #` 注释。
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
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_string();
        if key.is_empty() {
            continue;
        }
        let stripped = strip_inline_comment(value);
        let value = stripped
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .to_string();
        map.entry(key).or_insert(value);
    }
    map
}

fn strip_inline_comment(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('"') || trimmed.starts_with('\'') {
        // 引号包裹的值原样保留，避免把引号里的 # 当注释
        return trimmed.to_string();
    }
    match trimmed.find(" #") {
        Some(index) => trimmed[..index].to_string(),
        None => trimmed.to_string(),
    }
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

fn env_u64(names: &[&str], dotenv: &HashMap<String, String>, default: u64) -> u64 {
    env(names, dotenv, &default.to_string())
        .parse()
        .unwrap_or(default)
}

fn env_bool(names: &[&str], dotenv: &HashMap<String, String>, default: bool) -> bool {
    match env(names, dotenv, if default { "1" } else { "0" })
        .to_lowercase()
        .as_str()
    {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "no" | "off" => false,
        _ => default,
    }
}

impl Settings {
    pub fn load() -> Settings {
        let dotenv = load_dotenv();
        let defaults = Settings::default();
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
        // 无 Key 时退化为免 Key 的免费通道，方便开箱即用
        let free_fallback = key.is_empty();
        if free_fallback {
            if base.is_empty() {
                base = defaults.openai_base_url.clone();
            }
            if model.is_empty() {
                model = defaults.model.clone();
            }
        }
        let reuse = env(&["REUSE_REMOTE_CACHE"], &dotenv, "1");
        Settings {
            openai_api_key: key,
            openai_base_url: base,
            model,
            whisper_model: env(&["WHISPER_MODEL"], &dotenv, &defaults.whisper_model),
            asr_model: env(&["ASR_MODEL"], &dotenv, &defaults.asr_model),
            asr_workers: env(&["ASR_WORKERS"], &dotenv, "0").parse().unwrap_or(0),
            download_workers: env(&["DOWNLOAD_WORKERS"], &dotenv, "2")
                .parse()
                .unwrap_or(2),
            // 云端模型可以并发几路；本地模型（127.0.0.1 / 内网）默认只放一路。
            llm_workers: env(&["LLM_WORKERS"], &dotenv, "4").parse().unwrap_or(4),
            local_llm_workers: env(&["LOCAL_LLM_WORKERS"], &dotenv, "1")
                .parse()
                .unwrap_or(1),
            whisper_cli: env(&["WHISPER_CLI"], &dotenv, ""),
            whisper_vad_model: env(&["WHISPER_VAD_MODEL"], &dotenv, ""),
            bilibili_cookie: env(&["BILIBILI_COOKIE"], &dotenv, ""),
            douyin_cookie: env(&["DOUYIN_COOKIE"], &dotenv, ""),
            douyin_cdp: env(&["DY_CDP"], &dotenv, &defaults.douyin_cdp),
            douyin_chrome: env(&["DY_CHROME"], &dotenv, ""),
            douyin_profile: env(&["DY_PROFILE"], &dotenv, ""),
            free_fallback,
            reuse_remote_cache: !matches!(reuse.as_str(), "0" | "false" | "False"),
            db_path: env(&["DB_PATH"], &dotenv, &defaults.db_path),
            // 用 APP_HOST 而不是 HOST，避免被系统环境变量 HOST 意外覆盖
            host: env(&["APP_HOST"], &dotenv, "0.0.0.0"),
            port: env(&["APP_PORT", "PORT"], &dotenv, "8000")
                .parse()
                .unwrap_or(8000),
            disk_downloads_ttl_hours: env_u64(&["DISK_DOWNLOADS_TTL_HOURS"], &dotenv, 168),
            disk_downloads_max_mb: env_u64(&["DISK_DOWNLOADS_MAX_MB"], &dotenv, 2048),
            disk_profile_ttl_hours: env_u64(&["DISK_PROFILE_TTL_HOURS"], &dotenv, 336),
            disk_profile_max_mb: env_u64(&["DISK_PROFILE_MAX_MB"], &dotenv, 512),
            disk_cleanup_interval_minutes: env_u64(&["DISK_CLEANUP_INTERVAL_MINUTES"], &dotenv, 60),
            cache_ttl_days: env_u64(&["CACHE_TTL_DAYS"], &dotenv, defaults.cache_ttl_days),
            trust_proxy: env_bool(&["TRUST_PROXY"], &dotenv, false),
            rate_limit_per_minute: env_u64(&["RATE_LIMIT_PER_MINUTE"], &dotenv, 60)
                .min(u32::MAX as u64) as u32,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::strip_inline_comment;

    #[test]
    fn inline_comments_are_stripped_only_when_unquoted() {
        assert_eq!(strip_inline_comment("60 # 一分钟上限").trim(), "60");
        assert_eq!(strip_inline_comment("\"a # b\"").trim(), "\"a # b\"");
        assert_eq!(
            strip_inline_comment("https://x.test/#hash").trim(),
            "https://x.test/#hash"
        );
    }
}
