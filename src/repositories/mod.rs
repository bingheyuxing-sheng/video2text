//! SQLite 仓储层。表结构与 Python `core/store.py` 完全一致，
//! 启动时幂等建表，不改动既有数据。

pub mod collection;
pub mod content;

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
        updated_at REAL NOT NULL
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
    tx.commit().await
}
