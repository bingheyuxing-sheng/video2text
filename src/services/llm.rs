//! OpenAI 兼容 LLM 客户端：流式、退避重试、免费通道串行限流。

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{json, Value};
use url::Url;

use crate::config::Settings;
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
pub fn config_from(settings: &Settings) -> LlmConfig {
    LlmConfig {
        base_url: settings.openai_base_url.clone(),
        api_key: settings.openai_api_key.clone(),
        model: settings.model.clone(),
        free_fallback: settings.free_fallback,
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
    cfg.free_fallback = is_free_endpoint(&cfg.base_url);
    cfg
}

/// 免 Key 的免费通道地址（含旧版 Pollinations，兼容已保存的配置）。
pub fn is_free_endpoint(base_url: &str) -> bool {
    let base = base_url.to_lowercase();
    base.contains("pollinations") || base.contains("apillmfree") || base.contains("freeapiai")
}

/// 免费通道单次请求上限约 1.6 万字符，付费模型可放宽。
pub fn transcript_limit_with(defaults: &LlmConfig, override_ai: Option<&Value>) -> usize {
    if resolve_with(defaults, override_ai).free_fallback {
        11000
    } else {
        48000
    }
}

pub fn transcript_limit_for(settings: &Settings, override_ai: Option<&Value>) -> usize {
    transcript_limit_with(&config_from(settings), override_ai)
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
    if cfg.base_url.to_lowercase().contains("pollinations") {
        p["referrer"] = json!("video2text");
    }
    p
}

/// 页面提交的模型地址必须是公网 https。与服务器 `.env` 里配置的地址相同则放行，
/// 这样本机 Ollama 仍可以写在 OPENAI_BASE_URL 里。
async fn guard_llm_target(
    settings: &Settings,
    endpoint_url: &str,
    override_ai: Option<&Value>,
) -> AppResult<()> {
    let requested = override_ai
        .and_then(|value| value.get("baseUrl"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if requested.is_empty() {
        return Ok(());
    }
    let server = endpoint(&LlmConfig {
        base_url: settings.openai_base_url.clone(),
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

/// 可重试的 HTTP 状态码：限流与上游临时错误。
fn retryable_status(status: u16) -> bool {
    matches!(status, 429 | 500 | 502 | 503 | 504)
}

/// 第 `attempt` 次重试前等待（attempt 从 1 开始）：1s、2s、4s、8s 封顶。
fn retry_delay(attempt: u32) -> Duration {
    let shift = attempt.saturating_sub(1).min(3);
    Duration::from_secs(1u64 << shift)
}

/// 从 SSE 一行里取出增量文本。返回 `Some(Some(text))` 表示文本，
/// `Some(None)` 表示 `[DONE]`，`None` 表示忽略该行。
fn parse_data_line(line: &str) -> Option<Option<String>> {
    let data = line.strip_prefix("data:")?.trim();
    if data == "[DONE]" {
        return Some(None);
    }
    let Ok(chunk) = serde_json::from_str::<Value>(data) else {
        return None;
    };
    let piece = chunk
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c0| c0.get("delta"))
        .and_then(|d| d.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if piece.is_empty() {
        None
    } else {
        Some(Some(piece.to_string()))
    }
}

/// 一次流式尝试的结果：成功产出 / 可重试错误 / 已产出后中断。
enum AttemptEnd {
    Finished,
    Failed(String),
}

/// 流式对话：逐段产出文本，失败时返回明确的错误事件。
/// 免费通道全局排队并保留最小请求间隔（对应 Python `_free_channel_lock`）。
pub async fn stream_chat(
    state: &Arc<AppState>,
    messages: Vec<Value>,
    temperature: f64,
    max_retries: u32,
    override_ai: Option<Value>,
) -> Result<impl futures_util::Stream<Item = AppResult<String>>, AppError> {
    let cfg = resolve_with(&config_from(&state.settings), override_ai.as_ref());
    let free = cfg.free_fallback;
    let http = state.http.clone();
    let url = endpoint(&cfg);
    guard_llm_target(&state.settings, &url, override_ai.as_ref()).await?;
    // 本地模型（Ollama / llama.cpp / 内网网关）同一时刻只能算一个请求，
    // 走比云端更紧的闸门；排队名额在整个流式回答期间一直持有。
    let local = crate::netguard::targets_local_host(&url);
    let body = payload(&cfg, &messages, true, temperature);
    let api_key = cfg.api_key.clone();
    let free_lock = state.free_lock.clone();
    let last_time = state.last_free_request.clone();
    let state_for_slot = state.clone();

    let stream = async_stream::stream! {
        let _model_slot = match crate::services::acquire_model_slot(&state_for_slot, local).await {
            Ok(permit) => permit,
            Err(exc) => {
                yield Err(exc);
                return;
            }
        };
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

        let mut attempt: u32 = 0;
        loop {
            let mut req = http
                .post(&url)
                .header("content-type", "application/json")
                .timeout(Duration::from_secs(300))
                .json(&body);
            if !api_key.is_empty() {
                req = req.bearer_auth(&api_key);
            }
            let failure: Option<String>;
            match req.send().await {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    if status >= 400 {
                        let text = resp.text().await.unwrap_or_default();
                        let snippet: String = text.chars().take(300).collect();
                        let message = format!("模型接口 HTTP {status}: {snippet}");
                        if retryable_status(status) && attempt < max_retries {
                            failure = Some(format!("模型接口 HTTP {status}"));
                        } else {
                            yield Err(AppError::Llm(if snippet.is_empty() {
                                format!("模型接口 HTTP {status}")
                            } else {
                                message
                            }));
                            return;
                        }
                    } else {
                        let mut byte_stream = resp.bytes_stream();
                        let mut buf: Vec<u8> = Vec::new();
                        let mut produced = false;
                        let mut end = AttemptEnd::Failed("模型未返回内容".into());
                        'lines: loop {
                            let next =
                                tokio::time::timeout(Duration::from_secs(180), byte_stream.next())
                                    .await;
                            match next {
                                Err(_) => {
                                    end = AttemptEnd::Failed("TimeoutError: 读取超时".into());
                                    break 'lines;
                                }
                                Ok(None) => break 'lines,
                                Ok(Some(Err(e))) => {
                                    end = AttemptEnd::Failed(format!("请求失败: {e}"));
                                    break 'lines;
                                }
                                Ok(Some(Ok(bytes))) => {
                                    buf.extend_from_slice(&bytes);
                                    while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                                        let line = String::from_utf8_lossy(&buf[..pos])
                                            .trim_end_matches('\r')
                                            .to_string();
                                        buf.drain(..=pos);
                                        match parse_data_line(&line) {
                                            Some(None) => {
                                                end = AttemptEnd::Finished;
                                                break 'lines;
                                            }
                                            Some(Some(piece)) => {
                                                produced = true;
                                                yield Ok(piece);
                                            }
                                            None => {}
                                        }
                                    }
                                }
                            }
                        }
                        match end {
                            AttemptEnd::Finished => {
                                if produced {
                                    return;
                                }
                                failure = Some("模型未返回内容".into());
                            }
                            AttemptEnd::Failed(reason) => {
                                if produced {
                                    if reason == "模型未返回内容" {
                                        // 连接正常关闭且已经产出过内容，视为成功。
                                        return;
                                    }
                                    yield Err(AppError::Llm(format!("模型输出中断: {reason}")));
                                    return;
                                }
                                failure = Some(reason);
                            }
                        }
                    }
                }
                Err(e) => {
                    failure = Some(if e.is_timeout() {
                        format!("TimeoutError: {e}")
                    } else {
                        format!("RequestError: {e}")
                    });
                }
            }
            let Some(reason) = failure else {
                return;
            };
            if attempt >= max_retries {
                yield Err(AppError::Llm(reason));
                return;
            }
            attempt += 1;
            tokio::time::sleep(retry_delay(attempt)).await;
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

#[cfg(test)]
mod tests {
    use super::{parse_data_line, retry_delay, retryable_status};
    use std::time::Duration;

    #[test]
    fn sse_lines_parse_content_done_and_ignore_noise() {
        let line = r#"data: {"choices":[{"delta":{"content":"你好"}}]}"#;
        assert_eq!(parse_data_line(line), Some(Some("你好".into())));
        assert_eq!(parse_data_line("data: [DONE]"), Some(None));
        assert_eq!(parse_data_line("data: {\"choices\":[]}"), None);
        assert_eq!(parse_data_line(": keep-alive"), None);
        assert_eq!(parse_data_line("data: not-json"), None);
    }

    #[test]
    fn transient_statuses_retry_with_backoff() {
        assert!(retryable_status(429));
        assert!(retryable_status(503));
        assert!(!retryable_status(400));
        assert!(!retryable_status(401));
        assert_eq!(retry_delay(1), Duration::from_secs(1));
        assert_eq!(retry_delay(3), Duration::from_secs(4));
        assert_eq!(retry_delay(9), Duration::from_secs(8));
    }
}
