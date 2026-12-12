//! Video2Text —— Rust 后端入口。

use std::sync::Arc;

use tracing_subscriber::EnvFilter;
use video2text::{api, repositories, state};

fn prefer_writable_tmpdir() {
    let fallback = std::env::current_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .join("data/tmp");
    let _ = std::fs::create_dir_all(&fallback);
    let probe = std::env::temp_dir().join(format!(".v2t-{}", std::process::id()));
    if std::fs::write(&probe, b"ok").is_err() {
        std::env::set_var("TMPDIR", &fallback);
    } else {
        let _ = std::fs::remove_file(probe);
    }
}

#[tokio::main]
async fn main() {
    // /tmp 写满时，语音识别和 ffmpeg 改用家目录下的临时目录。
    prefer_writable_tmpdir();
    // 日志：默认 info，可用 RUST_LOG 覆盖
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let state = Arc::new(
        state::AppState::new()
            .await
            .expect("无法初始化 SQLite 连接池"),
    );
    repositories::init(&state.db)
        .await
        .expect("无法初始化数据库表");

    let app = api::router(state.clone());
    let addr = format!("{}:{}", state.settings.host, state.settings.port);
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|e| panic!("无法监听 {addr}: {e}"));
    tracing::info!("video2text 已启动: http://{addr}");
    axum::serve(listener, app).await.expect("服务异常退出");
}
