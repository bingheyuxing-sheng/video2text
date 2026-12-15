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
pub async fn list_briefs(pool: &SqlitePool) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT url, content, updated_at FROM contents ORDER BY updated_at DESC LIMIT 500",
    )
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let url: String = row.try_get("url")?;
        let raw: String = row.try_get("content")?;
        let content: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
        let title = content
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(80)
            .collect::<String>();
        let author = content
            .get("author")
            .and_then(Value::as_str)
            .unwrap_or("")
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
    sqlx::query("DELETE FROM contents WHERE url = ?")
        .bind(&url)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM features WHERE url = ?")
        .bind(&url)
        .execute(pool)
        .await?;
    Ok(())
}
