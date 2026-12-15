//! 全局应用状态：配置、连接池、HTTP 客户端、并发控制。

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::Instant;

use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqlitePool;
use std::str::FromStr;
use std::sync::Arc;
use tokio::sync::Mutex as AsyncMutex;

use crate::config::{settings, Settings};

pub type TaskLock = AsyncMutex<()>;

pub struct AppState {
    pub settings: Settings,
    /// 空字符串表示不校验口令（仅本机监听且未设置 APP_TOKEN）。
    pub auth_token: String,
    pub login_attempts: Mutex<HashMap<IpAddr, (u32, Instant)>>,
    pub db: SqlitePool,
    pub http: reqwest::Client,
    /// 免费 LLM 通道串行锁（对应 Python 的 `_free_channel_lock`）。
    pub free_lock: Arc<TaskLock>,
    /// 免费通道上一次请求时间（对应 `_last_free_request_at`）。
    pub last_free_request: Arc<AsyncMutex<Option<std::time::Instant>>>,
    /// 按 key 划分的任务锁，等价于 Python 的 `_locks` 字典。
    locks: Mutex<HashMap<String, Arc<TaskLock>>>,
}

impl AppState {
    pub async fn new() -> Result<AppState, sqlx::Error> {
        let cfg = settings();
        let options = SqliteConnectOptions::from_str(&format!("sqlite:{}?mode=rwc", cfg.db_path))?
            .create_if_missing(true);
        let db = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(options)
            .await?;
        let http = reqwest::Client::builder()
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
            .redirect(crate::netguard::redirect_policy())
            .connect_timeout(std::time::Duration::from_secs(3))
            .pool_idle_timeout(std::time::Duration::from_secs(90))
            .tcp_nodelay(true)
            .build()
            .map_err(sqlx::Error::config)?;
        let auth_token = crate::api::auth::load_auth_token(&cfg.host);
        Ok(AppState {
            settings: cfg.clone(),
            auth_token,
            login_attempts: Mutex::new(HashMap::new()),
            db,
            http,
            free_lock: Arc::new(TaskLock::new(())),
            last_free_request: Arc::new(AsyncMutex::new(None)),
            locks: Mutex::new(HashMap::new()),
        })
    }

    /// 获取（或创建）某个 key 的任务锁，行为与 Python `_locks.setdefault` 一致。
    pub fn lock_for(&self, key: &str) -> Arc<TaskLock> {
        let mut map = self.locks.lock().unwrap();
        map.entry(key.to_string())
            .or_insert_with(|| Arc::new(TaskLock::new(())))
            .clone()
    }
}
