//! Video2Text —— Rust 后端入口。

use std::sync::Arc;

use tracing_subscriber::EnvFilter;
use video2text::{api, repositories, state};

#[tokio::main]
async fn main() {
    // 日志：默认 info，可用 RUST_LOG 覆盖
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    // /tmp 只剩十几兆时，语音识别和下载改用项目下的 data/tmp。
    tracing::info!(dir = %video2text::util::scratch_dir().display(), "临时目录已就绪");

    let state = Arc::new(
        state::AppState::new()
            .await
            .expect("无法初始化 SQLite 连接池"),
    );
    repositories::init(&state.db)
        .await
        .expect("无法初始化数据库表");

    if state.auth_token.is_empty() {
        tracing::info!("仅本机监听，删除不需要管理口令");
    } else if std::env::var("APP_TOKEN")
        .ok()
        .is_some_and(|value| !value.trim().is_empty())
    {
        tracing::info!("删除和清空需要管理口令（来自 APP_TOKEN）");
    } else {
        tracing::info!("删除和清空需要管理口令，见 data/app.token");
    }
    let app = api::router(state.clone());
    let addr = format!("{}:{}", state.settings.host, state.settings.port);
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|e| panic!("无法监听 {addr}: {e}"));
    tracing::info!("video2text 已启动: http://{addr}");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await
    .expect("服务异常退出");
}
