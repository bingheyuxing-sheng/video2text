//! OpenAI 兼容 LLM 客户端：流式、重试、免费通道串行限流。
//! 对齐 `core/llm.py`（含 429 快速失败的原行为）。

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{json, Value};
use url::Url;

use crate::config::settings;
use crate::error::{AppError, AppResult};
use crate::state::AppState;

pub const FREE_CHANNEL_MIN_INTERVAL: f64 = 1.5;

#[derive(Debug, Clone, PartialEq)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub free_fallback: bool,
}

/// 服务端默认配置快照（便于测试注入）。
pub fn defaults() -> LlmConfig {
    let s = settings();
    LlmConfig {
        base_url: s.openai_base_url.clone(),
        api_key: s.openai_api_key.clone(),
        model: s.model.clone(),
        free_fallback: s.free_fallback,
    }
}

fn field(override_ai: &Value, key: &str) -> String {
    override_ai
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// 合并服务端默认配置与请求里的临时配置。
pub fn resolve_with(defaults: &LlmConfig, override_ai: Option<&Value>) -> LlmConfig {
    let mut cfg = defaults.clone();
    let Some(override_ai) = override_ai.filter(|v| !v.is_null()) else {
        return cfg;
    };
    let base = field(override_ai, "baseUrl");
    let key = field(override_ai, "apiKey");
    let model = field(override_ai, "model");
    if base.is_empty() && key.is_empty() && model.is_empty() {
        return cfg;
    }
    cfg.base_url = if base.is_empty() {
        if key.is_empty() {
            cfg.base_url.clone()
        } else {
            "https://api.openai.com/v1".into()
        }
    } else {
        base
    };
    cfg.api_key = key;
    if !model.is_empty() {
        cfg.model = model;
    }
    cfg.free_fallback = cfg.base_url.to_lowercase().contains("pollinations");
    cfg
}

pub fn resolve(override_ai: Option<&Value>) -> LlmConfig {
    resolve_with(&defaults(), override_ai)
}

/// 免费通道单次请求上限约 1.6 万字符，付费模型可放宽。
pub fn transcript_limit(override_ai: Option<&Value>) -> usize {
    if resolve(override_ai).free_fallback {
        11000
    } else {
        48000
    }
}

pub fn transcript_limit_with(defaults: &LlmConfig, override_ai: Option<&Value>) -> usize {
    if resolve_with(defaults, override_ai).free_fallback {
        11000
    } else {
        48000
    }
}

pub fn endpoint(cfg: &LlmConfig) -> String {
    let base = cfg.base_url.trim_end_matches('/');
    if base.ends_with("/chat/completions") {
        base.to_string()
    } else {
        format!("{base}/chat/completions")
    }
}

fn payload(cfg: &LlmConfig, messages: &[Value], stream: bool, temperature: f64) -> Value {
    let mut p = json!({
        "model": cfg.model,
        "messages": messages,
        "stream": stream,
        "temperature": temperature,
    });
    if cfg.free_fallback {
        p["referrer"] = json!("video2text");
    }
    p
}

/// 页面提交的模型地址必须是公网 https。与服务器 `.env` 里配置的地址相同则放行，
/// 这样本机 Ollama 仍可以写在 OPENAI_BASE_URL 里。
async fn guard_llm_target(endpoint_url: &str, override_ai: Option<&Value>) -> AppResult<()> {
    let requested = override_ai
        .and_then(|value| value.get("baseUrl"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if requested.is_empty() {
        return Ok(());
    }
    let server = endpoint(&LlmConfig {
        base_url: settings().openai_base_url.clone(),
        api_key: String::new(),
        model: String::new(),
        free_fallback: false,
    });
    if same_http_target(endpoint_url, &server) {
        return Ok(());
    }
    crate::netguard::ensure_public_https(endpoint_url).await?;
    Ok(())
}

fn same_http_target(left: &str, right: &str) -> bool {
    let Ok(left) = Url::parse(left) else {
        return false;
    };
    let Ok(right) = Url::parse(right) else {
        return false;
    };
    left.scheme() == right.scheme()
        && left.host_str() == right.host_str()
        && left.port_or_known_default() == right.port_or_known_default()
        && left.path().trim_end_matches('/') == right.path().trim_end_matches('/')
}

/// 流式对话：逐段产出文本，出错时返回 Llm 错误。
/// 免费通道全局排队并保留最小请求间隔（对应 Python `_free_channel_lock`）。
pub async fn stream_chat(
    state: &Arc<AppState>,
    messages: Vec<Value>,
    temperature: f64,
    max_retries: u32,
    override_ai: Option<Value>,
) -> Result<impl futures_util::Stream<Item = AppResult<String>>, AppError> {
    let cfg = resolve(override_ai.as_ref());
    let free = cfg.free_fallback;
    let http = state.http.clone();
    let url = endpoint(&cfg);
    guard_llm_target(&url, override_ai.as_ref()).await?;
    let body = payload(&cfg, &messages, true, temperature);
    let api_key = cfg.api_key.clone();
    let free_lock = state.free_lock.clone();
    let last_time = state.last_free_request.clone();

    let stream = async_stream::stream! {
        // 免费通道：全局串行 + 最小间隔，锁在整个流期间持有
        let _guard = if free {
            let guard = free_lock.lock().await;
            let mut last = last_time.lock().await;
            let now = std::time::Instant::now();
            let gap = last
                .map(|prev| FREE_CHANNEL_MIN_INTERVAL - now.duration_since(prev).as_secs_f64())
                .unwrap_or(0.0);
            if gap > 0.0 {
                tokio::time::sleep(Duration::from_secs_f64(gap)).await;
            }
            *last = Some(std::time::Instant::now());
            Some(guard)
        } else {
            None
        };

        let mut last_error = String::new();
        let mut attempt: u32 = 0;
        'attempts: loop {
            let mut produced = false;
            let retry_wait = Duration::from_secs(5);
            let mut req = http
                .post(&url)
                .header("content-type", "application/json")
                .timeout(Duration::from_secs(300))
                .json(&body);
            if !api_key.is_empty() {
                req = req.bearer_auth(&api_key);
            }
            match req.send().await {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    if status >= 400 {
                        let text = resp.text().await.unwrap_or_default();
                        let snippet: String = text.chars().take(300).collect();
                        if matches!(status, 429 | 500 | 502 | 503 | 504) && attempt < max_retries {
                            // 与 Python 一致：break 直接跳出重试循环并报错
                            last_error = format!("模型接口 HTTP {status}");
                            let _ = retry_wait;
                            break 'attempts;
                        }
                        yield Err(AppError::Llm(format!("模型接口 HTTP {status}: {snippet}")));
                        return;
                    }
                    let mut byte_stream = resp.bytes_stream();
                    let mut buf: Vec<u8> = Vec::new();
                    'lines: loop {
                        let next = tokio::time::timeout(Duration::from_secs(180), byte_stream.next()).await;
                        match next {
                            Err(_) => {
                                last_error = "TimeoutError: 读取超时".into();
                                break 'lines;
                            }
                            Ok(None) => break 'lines,
                            Ok(Some(Err(e))) => {
                                last_error = format!("请求失败: {e}");
                                break 'lines;
                            }
                            Ok(Some(Ok(bytes))) => {
                                buf.extend_from_slice(&bytes);
                                while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                                    let line = String::from_utf8_lossy(&buf[..pos]).trim_end_matches('\r').to_string();
                                    buf.drain(..=pos);
                                    let Some(data) = line.strip_prefix("data:") else { continue };
                                    let data = data.trim();
                                    if data == "[DONE]" {
                                        // 正常结束
                                        break 'attempts;
                                    }
                                    let Ok(chunk) = serde_json::from_str::<Value>(data) else { continue };
                                    let Some(piece) = chunk
                                        .get("choices")
                                        .and_then(Value::as_array)
                                        .and_then(|c| c.first())
                                        .and_then(|c0| c0.get("delta"))
                                        .and_then(|d| d.get("content"))
                                        .and_then(Value::as_str)
                                    else {
                                        continue;
                                    };
                                    if !piece.is_empty() {
                                        produced = true;
                                        yield Ok(piece.to_string());
                                    }
                                }
                            }
                        }
                    }
                    if produced {
                        break 'attempts;
                    }
                    if !last_error.starts_with("模型接口 HTTP") {
                        last_error = "模型未返回内容".into();
                    }
                }
                Err(e) => {
                    last_error = if e.is_timeout() {
                        format!("TimeoutError: {e}")
                    } else {
                        format!("RequestError: {e}")
                    };
                }
            }
            if attempt < max_retries {
                attempt += 1;
                tokio::time::sleep(retry_wait).await;
                continue 'attempts;
            }
            break 'attempts;
        }
        if last_error.starts_with("模型接口 HTTP") {
            yield Err(AppError::Llm(last_error));
        }
    };
    Ok(stream)
}

/// 非流式补全。
pub async fn complete(
    state: &Arc<AppState>,
    messages: Vec<Value>,
    temperature: f64,
    max_retries: u32,
    override_ai: Option<Value>,
) -> AppResult<String> {
    let mut out = String::new();
    let stream = stream_chat(state, messages, temperature, max_retries, override_ai).await?;
    let mut stream = std::pin::pin!(stream);
    while let Some(piece) = stream.next().await {
        out.push_str(&piece?);
    }
    Ok(out)
}
