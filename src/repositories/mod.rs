//! SQLite 仓储层。表结构与 Python `core/store.py` 对齐，
//! 启动时幂等建表，并为旧库补上合集所属的浏览器空间。

pub mod collection;
pub mod content;

use sqlx::Row;
use sqlx::SqlitePool;

const SCHEMA: &[&str] = &[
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

pub async fn init(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    for ddl in SCHEMA {
        sqlx::query(ddl).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    ensure_owner_column(pool).await?;
    sqlx::query("CREATE INDEX IF NOT EXISTS idx_collections_owner ON collections(owner)")
        .execute(pool)
        .await?;
    collection::park_legacy(pool).await
}

/// 旧库的 collections 没有 owner。补列后，原有行的 owner 仍是空字符串，
/// 由 `park_legacy` 收进待认领空间，避免一升级就对公网继续公开。
async fn ensure_owner_column(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let rows = sqlx::query("PRAGMA table_info(collections)")
        .fetch_all(pool)
        .await?;
    let exists = rows
        .iter()
        .any(|row| row.get::<String, _>("name") == "owner");
    if exists {
        return Ok(());
    }
    sqlx::query("ALTER TABLE collections ADD COLUMN owner TEXT NOT NULL DEFAULT ''")
        .execute(pool)
        .await?;
    Ok(())
}
