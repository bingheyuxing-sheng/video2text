//! LLM 流式客户端测试：用本地 mock HTTP 服务验证重试、成功与错误传播。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use video2text::config::Settings;
use video2text::services::llm;
use video2text::state::AppState;

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// 启动一个按顺序回放响应的 mock 服务；请求超出列表时重复最后一条。
async fn spawn_mock(responses: Vec<(u16, String)>) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let counter = Arc::new(AtomicUsize::new(0));
    let hits = counter.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let index = hits.fetch_add(1, Ordering::SeqCst);
            let (status, body) = responses
                .get(index)
                .cloned()
                .unwrap_or_else(|| responses.last().cloned().unwrap());
            tokio::spawn(async move {
                // 读到完整请求头和 Content-Length 指定的正文
                let mut data = Vec::new();
                let mut buf = [0u8; 1024];
                loop {
                    let n = match socket.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    data.extend_from_slice(&buf[..n]);
                    if let Some(pos) = find_subslice(&data, b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&data[..pos]).to_ascii_lowercase();
                        let length = headers
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length:"))
                            .and_then(|value| value.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if data.len() >= pos + 4 + length {
                            break;
                        }
                    }
                }
                let reason = match status {
                    200 => "OK",
                    500 => "Internal Server Error",
                    503 => "Service Unavailable",
                    429 => "Too Many Requests",
                    _ => "Error",
                };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    (format!("http://{addr}/v1"), counter)
}

async fn test_state(base_url: &str) -> (Arc<AppState>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let cfg = Settings {
        db_path: dir.path().join("llm.db").to_string_lossy().into_owned(),
        host: "127.0.0.1".into(),
        openai_base_url: base_url.to_string(),
        openai_api_key: "test-key".into(),
        model: "test-model".into(),
        free_fallback: false,
        reuse_remote_cache: false,
        rate_limit_per_minute: 0,
        ..Settings::default()
    };
    let state = Arc::new(AppState::from_settings(cfg).await.unwrap());
    video2text::repositories::init(&state.db).await.unwrap();
    (state, dir)
}

fn sse_chunks(pieces: &[&str]) -> String {
    let mut body = String::new();
    for piece in pieces {
        body.push_str(&format!(
            "data: {}\n\n",
            json!({"choices":[{"delta":{"content": piece}}]})
        ));
    }
    body.push_str("data: [DONE]\n\n");
    body
}

#[tokio::test]
async fn retries_transient_500_then_streams_content() {
    let body = sse_chunks(&["你", "好"]);
    let (base, hits) = spawn_mock(vec![
        (500, r#"{"error":"upstream overloaded"}"#.to_string()),
        (200, body),
    ])
    .await;
    let (state, _dir) = test_state(&base).await;

    let stream = llm::stream_chat(
        &state,
        vec![json!({"role":"user","content":"hi"})],
        0.2,
        1,
        None,
    )
    .await
    .unwrap();
    let mut stream = std::pin::pin!(stream);
    let mut out = String::new();
    while let Some(piece) = stream.next().await {
        out.push_str(&piece.expect("重试后应成功"));
    }
    assert_eq!(out, "你好");
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn persistent_http_error_is_reported_not_swallowed() {
    let (base, _hits) = spawn_mock(vec![(503, r#"{"error":"down"}"#.to_string())]).await;
    let (state, _dir) = test_state(&base).await;

    let stream = llm::stream_chat(
        &state,
        vec![json!({"role":"user","content":"hi"})],
        0.2,
        0,
        None,
    )
    .await
    .unwrap();
    let mut stream = std::pin::pin!(stream);
    let err = match stream.next().await {
        Some(Err(err)) => err,
        other => panic!("应返回错误事件，实际: {:?}", other.map(|r| r.is_ok())),
    };
    assert!(
        err.user_message().contains("503"),
        "错误信息应包含状态码: {}",
        err.user_message()
    );
}

#[tokio::test]
async fn empty_completion_is_reported_after_retries() {
    // 模型返回 [DONE] 但没有内容，重试次数用尽后必须报错而不是静默成功
    let (base, hits) = spawn_mock(vec![(200, "data: [DONE]\n\n".to_string())]).await;
    let (state, _dir) = test_state(&base).await;

    let stream = llm::stream_chat(
        &state,
        vec![json!({"role":"user","content":"hi"})],
        0.2,
        1,
        None,
    )
    .await
    .unwrap();
    let mut stream = std::pin::pin!(stream);
    let err = match stream.next().await {
        Some(Err(err)) => err,
        other => panic!("应返回错误事件，实际: {:?}", other.map(|r| r.is_ok())),
    };
    assert!(
        err.user_message().contains("模型未返回内容"),
        "{}",
        err.user_message()
    );
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    tokio::time::sleep(Duration::from_millis(10)).await;
}
