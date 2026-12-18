//! 全局应用状态：配置、连接池、HTTP 客户端、并发控制。

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::SqlitePool;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};

use crate::config::Settings;

pub type TaskLock = AsyncMutex<()>;

fn sqlite_options(cfg: &Settings) -> Result<SqliteConnectOptions, sqlx::Error> {
    Ok(SqliteConnectOptions::new()
        .filename(&cfg.db_path)
        .create_if_missing(true)
        // 多个请求同时写缓存时排队等锁，而不是直接抛 database is locked。
        .busy_timeout(Duration::from_secs(15))
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal))
}

/// 重活的全局闸门：同时只允许固定数量的识别 / 下载 / 模型调用，超出的请求排队。
#[derive(Clone)]
pub struct Slots {
    pub asr: Arc<Semaphore>,
    pub download: Arc<Semaphore>,
    pub llm: Arc<Semaphore>,
    pub local_llm: Arc<Semaphore>,
}

fn semaphore(configured: i64, fallback: usize) -> Arc<Semaphore> {
    let permits = if configured > 0 {
        configured as usize
    } else {
        fallback
    };
    Arc::new(Semaphore::new(permits))
}

impl Slots {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            asr: semaphore(settings.asr_workers, 1),
            download: semaphore(settings.download_workers, 2),
            llm: semaphore(settings.llm_workers, 4),
            local_llm: semaphore(settings.local_llm_workers, 1),
        }
    }
}

pub struct AppState {
    pub settings: Settings,
    /// 空字符串表示不校验口令（仅本机监听且未设置 APP_TOKEN）。
    pub auth_token: String,
    pub login_attempts: Mutex<HashMap<IpAddr, (u32, Instant)>>,
    pub rate_limiter: crate::api::ratelimit::RateLimiter,
    pub db: SqlitePool,
    pub http: reqwest::Client,
    pub slots: Slots,
    /// 免费 LLM 通道串行锁（对应 Python 的 `_free_channel_lock`）。
    pub free_lock: Arc<TaskLock>,
    /// 免费通道上一次请求时间（对应 `_last_free_request_at`）。
    pub last_free_request: Arc<AsyncMutex<Option<std::time::Instant>>>,
    /// 按 key 划分的任务锁，等价于 Python 的 `_locks` 字典。
    /// 只存弱引用：任务结束后锁自然回收，公网长时间运行也不会越攒越多。
    locks: Mutex<HashMap<String, Weak<TaskLock>>>,
}

impl AppState {
    pub async fn new() -> Result<AppState, sqlx::Error> {
        Self::from_settings(Settings::load()).await
    }

    /// 使用显式配置初始化，便于测试注入临时数据库与限流参数。
    pub async fn from_settings(cfg: Settings) -> Result<AppState, sqlx::Error> {
        let db = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(sqlite_options(&cfg)?)
            .await?;
        let http = reqwest::Client::builder()
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
            .redirect(crate::netguard::redirect_policy())
            .dns_resolver(crate::netguard::safe_resolver(&cfg))
            .connect_timeout(std::time::Duration::from_secs(3))
            .pool_idle_timeout(std::time::Duration::from_secs(90))
            .tcp_nodelay(true)
            .build()
            .map_err(sqlx::Error::config)?;
        let auth_token = crate::api::auth::load_auth_token(&cfg.host);
        let slots = Slots::from_settings(&cfg);
        let rate_limiter = crate::api::ratelimit::RateLimiter::new(cfg.rate_limit_per_minute);
        Ok(AppState {
            settings: cfg,
            auth_token,
            login_attempts: Mutex::new(HashMap::new()),
            rate_limiter,
            db,
            http,
            slots,
            free_lock: Arc::new(TaskLock::new(())),
            last_free_request: Arc::new(AsyncMutex::new(None)),
            locks: Mutex::new(HashMap::new()),
        })
    }

    /// 获取（或创建）某个 key 的任务锁，行为与 Python `_locks.setdefault` 一致。
    /// 同一个 key 始终拿到同一把锁；弱引用失效后自动重建。
    pub fn lock_for(&self, key: &str) -> Arc<TaskLock> {
        lock_in(&self.locks, key)
    }
}

fn lock_in(map: &Mutex<HashMap<String, Weak<TaskLock>>>, key: &str) -> Arc<TaskLock> {
    let mut map = map.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(lock) = map.get(key).and_then(Weak::upgrade) {
        return lock;
    }
    // 规模过大时先清掉已经没有任务持有的条目，避免公网长期运行后表无限增长。
    if map.len() >= 4096 {
        map.retain(|_, weak| weak.strong_count() > 0);
    }
    let lock = Arc::new(TaskLock::new(()));
    map.insert(key.to_string(), Arc::downgrade(&lock));
    lock
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry() -> Mutex<HashMap<String, Weak<TaskLock>>> {
        Mutex::new(HashMap::new())
    }

    #[test]
    fn the_same_key_always_gets_the_same_lock() {
        let locks = registry();
        let first = lock_in(&locks, "https://example.com/v/1");
        let second = lock_in(&locks, "https://example.com/v/1");
        assert!(Arc::ptr_eq(&first, &second));
        assert!(!Arc::ptr_eq(
            &lock_in(&locks, "https://example.com/v/1"),
            &lock_in(&locks, "https://example.com/v/2")
        ));
    }

    #[test]
    fn released_locks_leave_no_strong_reference_behind() {
        let locks = registry();
        let lock = lock_in(&locks, "https://example.com/v/2");
        assert_eq!(Arc::strong_count(&lock), 1, "锁表不能抓住强引用");
        drop(lock);
        assert_eq!(locks.lock().unwrap().len(), 1, "条目本身还在，但已失效");
        let again = lock_in(&locks, "https://example.com/v/2");
        assert_eq!(Arc::strong_count(&again), 1);
    }

    #[test]
    fn the_registry_is_pruned_before_it_grows_without_bound() {
        let locks = registry();
        for index in 0..4096 {
            lock_in(&locks, &format!("https://example.com/v/{index}"));
        }
        // 上面这些锁都已被释放，下一次插入应当把死条目清掉，而不是继续增长。
        let fresh = lock_in(&locks, "https://example.com/v/fresh");
        assert_eq!(Arc::strong_count(&fresh), 1);
        let size = locks.lock().unwrap().len();
        assert!(size < 4096, "锁表没有被回收，仍有 {size} 条");
    }

    #[test]
    fn slots_use_configured_limits_with_fallback() {
        let cfg = Settings {
            asr_workers: 0,
            download_workers: 3,
            llm_workers: 5,
            local_llm_workers: 0,
            ..Settings::default()
        };
        let slots = Slots::from_settings(&cfg);
        assert_eq!(slots.asr.available_permits(), 1);
        assert_eq!(slots.download.available_permits(), 3);
        assert_eq!(slots.llm.available_permits(), 5);
        assert_eq!(slots.local_llm.available_permits(), 1);
    }
}
