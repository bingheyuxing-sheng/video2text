//! SQLite 仓储层。表结构与 Python `core/store.py` 对齐，
//! 使用带版本号的迁移（记录在 `app_meta.schema_version`），启动时幂等执行。

pub mod collection;
pub mod content;

use sqlx::Row;
use sqlx::SqlitePool;

const SCHEMA_V1: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS contents (
        url TEXT PRIMARY KEY,
        content TEXT NOT NULL,
        summary TEXT DEFAULT '',
        chapters TEXT DEFAULT '[]',
        updated_at REAL NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS features (
        url TEXT NOT NULL,
        kind TEXT NOT NULL,
        key TEXT NOT NULL,
        value TEXT NOT NULL,
        updated_at REAL NOT NULL,
        PRIMARY KEY (url, kind, key)
    )",
    "CREATE TABLE IF NOT EXISTS collections (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        summary TEXT DEFAULT '',
        created_at REAL NOT NULL,
        updated_at REAL NOT NULL,
        owner TEXT NOT NULL DEFAULT ''
    )",
    "CREATE TABLE IF NOT EXISTS app_meta (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS collection_items (
        collection_id TEXT NOT NULL,
        url TEXT NOT NULL,
        title TEXT DEFAULT '',
        author TEXT DEFAULT '',
        cover TEXT DEFAULT '',
        duration INTEGER DEFAULT 0,
        summary TEXT DEFAULT '',
        status TEXT DEFAULT 'pending',
        error TEXT DEFAULT '',
        added_at REAL NOT NULL,
        updated_at REAL NOT NULL,
        PRIMARY KEY (collection_id, url)
    )",
];

pub const LATEST_SCHEMA_VERSION: i64 = 2;

pub async fn init(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    sqlx::query("CREATE TABLE IF NOT EXISTS app_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
        .execute(pool)
        .await?;
    let version = schema_version(pool).await?;
    if version < 1 {
        migrate_v1(pool).await?;
        // 旧库没有 owner 的合集收进待认领空间，避免升级后对公网继续公开。
        collection::park_legacy(pool).await?;
    }
    if version < 2 {
        migrate_v2(pool).await?;
    }
    Ok(())
}

pub async fn schema_version(pool: &SqlitePool) -> Result<i64, sqlx::Error> {
    let raw: Option<String> =
        sqlx::query_scalar("SELECT value FROM app_meta WHERE key = 'schema_version'")
            .fetch_optional(pool)
            .await?;
    Ok(raw
        .and_then(|value| value.trim().parse::<i64>().ok())
        .unwrap_or(0))
}

/// v1：基础表结构 + 旧库补 `owner` 列。
async fn migrate_v1(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    for ddl in SCHEMA_V1 {
        sqlx::query(ddl).execute(&mut *tx).await?;
    }
    // 旧库的 collections 没有 owner。补列后，原有行的 owner 仍是空字符串，
    // 由 `park_legacy` 收进待认领空间。
    let rows = sqlx::query("PRAGMA table_info(collections)")
        .fetch_all(&mut *tx)
        .await?;
    let exists = rows
        .iter()
        .any(|row| row.get::<String, _>("name") == "owner");
    if !exists {
        sqlx::query("ALTER TABLE collections ADD COLUMN owner TEXT NOT NULL DEFAULT ''")
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("CREATE INDEX IF NOT EXISTS idx_collections_owner ON collections(owner)")
        .execute(&mut *tx)
        .await?;
    set_version(&mut tx, 1).await?;
    tx.commit().await?;
    Ok(())
}

/// v2：补齐按 URL 反查合集、管理页按更新时间排序所需的索引。
async fn migrate_v2(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("CREATE INDEX IF NOT EXISTS idx_collection_items_url ON collection_items(url)")
        .execute(&mut *tx)
        .await?;
    sqlx::query("CREATE INDEX IF NOT EXISTS idx_contents_updated_at ON contents(updated_at)")
        .execute(&mut *tx)
        .await?;
    sqlx::query("CREATE INDEX IF NOT EXISTS idx_features_updated_at ON features(updated_at)")
        .execute(&mut *tx)
        .await?;
    set_version(&mut tx, 2).await?;
    tx.commit().await?;
    Ok(())
}

async fn set_version(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    version: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO app_meta(key, value) VALUES('schema_version', ?) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(version.to_string())
    .execute(&mut **tx)
    .await?;
    Ok(())
}
