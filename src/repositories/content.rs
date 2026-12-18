//! 内容与功能缓存仓储（contents / features 表）。

use serde_json::Value;
use sqlx::Row;
use sqlx::SqlitePool;

use crate::util::now_ts;

pub struct CachedContent {
    pub content: Value,
    pub summary: String,
    pub chapters: Value,
    pub updated_at: f64,
}

/// 读取缓存内容，等价于 Python `store.get`。
pub async fn get(pool: &SqlitePool, url: &str) -> Result<Option<CachedContent>, sqlx::Error> {
    let url = crate::urlnorm::cache_key(url);
    let row =
        sqlx::query("SELECT content, summary, chapters, updated_at FROM contents WHERE url = ?")
            .bind(&url)
            .fetch_optional(pool)
            .await?;
    let Some(row) = row else { return Ok(None) };
    let content: String = row.try_get("content")?;
    let summary: Option<String> = row.try_get("summary")?;
    let chapters: Option<String> = row.try_get("chapters")?;
    let updated_at: f64 = row.try_get("updated_at")?;
    Ok(Some(CachedContent {
        content: serde_json::from_str(&content).unwrap_or(Value::Null),
        summary: summary.unwrap_or_default(),
        chapters: chapters
            .and_then(|c| serde_json::from_str(&c).ok())
            .unwrap_or_else(|| Value::Array(vec![])),
        updated_at,
    }))
}

/// 保存内容（不覆盖 summary/chapters 列），等价于 `store.save_content`。
pub async fn save_content(pool: &SqlitePool, content: &Value) -> Result<(), sqlx::Error> {
    let url = crate::urlnorm::cache_key(content.get("url").and_then(Value::as_str).unwrap_or(""));
    sqlx::query(
        "INSERT INTO contents(url, content, updated_at) VALUES(?, ?, ?) \
         ON CONFLICT(url) DO UPDATE SET content=excluded.content, updated_at=excluded.updated_at",
    )
    .bind(&url)
    .bind(serde_json::to_string(content).unwrap_or_default())
    .bind(now_ts())
    .execute(pool)
    .await?;
    Ok(())
}

/// 读取功能缓存，等价于 `store.get_feature`。
pub async fn get_feature(
    pool: &SqlitePool,
    url: &str,
    kind: &str,
    key: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let url = crate::urlnorm::cache_key(url);
    let row = sqlx::query("SELECT value FROM features WHERE url = ? AND kind = ? AND key = ?")
        .bind(&url)
        .bind(kind)
        .bind(key)
        .fetch_optional(pool)
        .await?;
    Ok(row
        .and_then(|r| r.try_get::<String, _>("value").ok())
        .and_then(|v| serde_json::from_str(&v).ok()))
}

/// 保存功能缓存，等价于 `store.save_feature`。
pub async fn save_feature(
    pool: &SqlitePool,
    url: &str,
    kind: &str,
    key: &str,
    value: &Value,
) -> Result<(), sqlx::Error> {
    let url = crate::urlnorm::cache_key(url);
    sqlx::query(
        "INSERT INTO features(url, kind, key, value, updated_at) VALUES(?, ?, ?, ?, ?) \
         ON CONFLICT(url, kind, key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
    )
    .bind(&url)
    .bind(kind)
    .bind(key)
    .bind(serde_json::to_string(value).unwrap_or_default())
    .bind(now_ts())
    .execute(pool)
    .await?;
    Ok(())
}

/// 管理页用的缓存索引。只返回标题和地址，不带字幕正文。
/// 直接让 SQLite 取出需要的字段，避免把每条完整 JSON 都读进内存再解析。
pub async fn list_briefs(pool: &SqlitePool) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT url, \
                json_extract(content, '$.title') AS title, \
                json_extract(content, '$.author') AS author, \
                updated_at \
         FROM contents ORDER BY updated_at DESC LIMIT 500",
    )
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let url: String = row.try_get("url")?;
        let title: Option<String> = row.try_get("title").ok().flatten();
        let author: Option<String> = row.try_get("author").ok().flatten();
        let title = title
            .unwrap_or_default()
            .chars()
            .take(80)
            .collect::<String>();
        let author = author
            .unwrap_or_default()
            .chars()
            .take(40)
            .collect::<String>();
        out.push(serde_json::json!({
            "url": url,
            "title": title,
            "author": author,
            "updatedAt": row.try_get::<f64, _>("updated_at")?,
        }));
    }
    Ok(out)
}

/// 清除某个 URL 的全部内容/功能缓存，等价于 `store.clear`。
pub async fn clear(pool: &SqlitePool, url: &str) -> Result<(), sqlx::Error> {
    let url = crate::urlnorm::cache_key(url);
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM contents WHERE url = ?")
        .bind(&url)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM features WHERE url = ?")
        .bind(&url)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// 删除 `updated_at` 早于 `cutoff`（Unix 秒）的内容与功能缓存，返回删除的行数。
pub async fn prune_older_than(pool: &SqlitePool, cutoff: f64) -> Result<u64, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let contents = sqlx::query("DELETE FROM contents WHERE updated_at < ?")
        .bind(cutoff)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    let features = sqlx::query("DELETE FROM features WHERE updated_at < ?")
        .bind(cutoff)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    tx.commit().await?;
    Ok(contents + features)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    async fn pool() -> (SqlitePool, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("content.db");
        let options = SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();
        crate::repositories::init(&pool).await.unwrap();
        (pool, dir)
    }

    #[tokio::test]
    async fn list_briefs_extracts_title_and_author_from_json() {
        let (pool, _dir) = pool().await;
        let content = serde_json::json!({
            "url": "https://www.bilibili.com/video/BV1xx411c7mD",
            "title": "标题",
            "author": "作者",
            "subtitles": [{"start": 0.0, "end": 1.0, "text": "不应读取"}],
        });
        save_content(&pool, &content).await.unwrap();
        let briefs = list_briefs(&pool).await.unwrap();
        assert_eq!(briefs.len(), 1);
        assert_eq!(briefs[0]["title"], "标题");
        assert_eq!(briefs[0]["author"], "作者");
    }

    #[tokio::test]
    async fn prune_removes_only_old_rows() {
        let (pool, _dir) = pool().await;
        let url = "https://www.bilibili.com/video/BV1xx411c7mD";
        save_content(
            &pool,
            &serde_json::json!({ "url": url, "title": "旧", "author": "" }),
        )
        .await
        .unwrap();
        save_feature(
            &pool,
            url,
            "summary",
            "k",
            &serde_json::json!({"summary": "旧"}),
        )
        .await
        .unwrap();
        sqlx::query("UPDATE contents SET updated_at = 100")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE features SET updated_at = 100")
            .execute(&pool)
            .await
            .unwrap();
        let removed = prune_older_than(&pool, 200.0).await.unwrap();
        assert_eq!(removed, 2);
        assert!(get(&pool, url).await.unwrap().is_none());
        assert!(get_feature(&pool, url, "summary", "k")
            .await
            .unwrap()
            .is_none());
    }
}
