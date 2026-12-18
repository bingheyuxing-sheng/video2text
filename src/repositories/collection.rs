//! 合集仓储（collections / collection_items 表）。
//! 输出 JSON 字段命名与 Python `store` 保持一致（camelCase）。

use serde_json::{json, Value};
use sqlx::Row;
use sqlx::SqlitePool;

use crate::util::{now_ts, short_id};

fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// 合集列表（含 itemCount/readyCount）。管理页要看全部空间，不过滤 owner。
pub async fn list_collections(pool: &SqlitePool) -> Result<Value, sqlx::Error> {
    list_collections_where(pool, "", false).await
}

/// 某一台浏览器自己的合集。
pub async fn list_collections_for(pool: &SqlitePool, owner: &str) -> Result<Value, sqlx::Error> {
    list_collections_where(pool, owner, true).await
}

async fn list_collections_where(
    pool: &SqlitePool,
    owner: &str,
    filter_owner: bool,
) -> Result<Value, sqlx::Error> {
    let sql = if filter_owner {
        "SELECT c.id, c.name, c.summary, c.created_at, c.updated_at,
                COUNT(i.url) AS item_count,
                COALESCE(SUM(CASE WHEN i.status = 'ready' THEN 1 ELSE 0 END), 0) AS ready_count
         FROM collections c
         LEFT JOIN collection_items i ON i.collection_id = c.id
         WHERE c.owner = ?
         GROUP BY c.id
         ORDER BY c.updated_at DESC"
    } else {
        "SELECT c.id, c.name, c.summary, c.created_at, c.updated_at,
                COUNT(i.url) AS item_count,
                COALESCE(SUM(CASE WHEN i.status = 'ready' THEN 1 ELSE 0 END), 0) AS ready_count
         FROM collections c
         LEFT JOIN collection_items i ON i.collection_id = c.id
         GROUP BY c.id
         ORDER BY c.updated_at DESC"
    };
    let mut query = sqlx::query(sql);
    if filter_owner {
        query = query.bind(owner);
    }
    let rows = query.fetch_all(pool).await?;
    let out: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.get::<String, _>("id"),
                "name": r.get::<String, _>("name"),
                "summary": r.get::<Option<String>, _>("summary").unwrap_or_default(),
                "createdAt": r.get::<f64, _>("created_at"),
                "updatedAt": r.get::<f64, _>("updated_at"),
                "itemCount": r.get::<i64, _>("item_count"),
                "readyCount": r.get::<i64, _>("ready_count"),
            })
        })
        .collect();
    Ok(Value::Array(out))
}

/// 管理页用的合集条目，不含总结正文。
pub async fn list_item_briefs(pool: &SqlitePool) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT collection_id, url, title, author FROM collection_items ORDER BY added_at DESC",
    )
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let title: String = row
            .try_get::<Option<String>, _>("title")?
            .unwrap_or_default();
        let author: String = row
            .try_get::<Option<String>, _>("author")?
            .unwrap_or_default();
        out.push(json!({
            "collectionId": row.try_get::<String, _>("collection_id")?,
            "url": row.try_get::<String, _>("url")?,
            "title": truncate_chars(&title, 80),
            "author": truncate_chars(&author, 40),
        }));
    }
    Ok(out)
}

/// 创建合集。`owner` 是浏览器空间，不同空间可以有同名合集。
pub async fn create_collection(
    pool: &SqlitePool,
    name: &str,
    owner: &str,
) -> Result<Value, sqlx::Error> {
    let now = now_ts();
    let name = truncate_chars(name.trim(), 80);
    let name = if name.is_empty() {
        "未命名合集".to_string()
    } else {
        name
    };
    let id = short_id();
    sqlx::query(
        "INSERT INTO collections(id, name, owner, created_at, updated_at) VALUES(?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&name)
    .bind(owner)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(json!({
        "id": id, "name": name, "summary": "", "createdAt": now, "updatedAt": now,
    }))
}

/// 按名称找这个空间里最近的合集，避免把选集写进别人的同名合集。
pub async fn find_collection_by_name(
    pool: &SqlitePool,
    name: &str,
    owner: &str,
) -> Result<Option<String>, sqlx::Error> {
    let name = truncate_chars(name.trim(), 80);
    if name.is_empty() {
        return Ok(None);
    }
    let row = sqlx::query(
        "SELECT id FROM collections WHERE name = ? AND owner = ? ORDER BY updated_at DESC LIMIT 1",
    )
    .bind(name)
    .bind(owner)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| r.get::<String, _>("id")))
}

/// 合集属于哪台浏览器。不存在时返回 None。
pub async fn owner_of(pool: &SqlitePool, id: &str) -> Result<Option<String>, sqlx::Error> {
    let row = sqlx::query("SELECT owner FROM collections WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|r| r.get::<String, _>("owner")))
}

/// 升级前就存在、还没有 owner 的合集，收进一个页面拿不到的空间。
/// 公网列表不再出现；管理页仍能看见并删除。已经收过就不动。
pub async fn park_legacy(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let parked: Option<String> =
        sqlx::query_scalar("SELECT value FROM app_meta WHERE key = 'legacy_owner'")
            .fetch_optional(&mut *tx)
            .await?;
    if parked.is_some() {
        tx.commit().await?;
        return Ok(());
    }
    let pending: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM collections WHERE owner = ''")
        .fetch_one(&mut *tx)
        .await?;
    if pending == 0 {
        tx.commit().await?;
        return Ok(());
    }
    let id = crate::util::random_hex(32);
    sqlx::query("UPDATE collections SET owner = ? WHERE owner = ''")
        .bind(&id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO app_meta(key, value) VALUES('legacy_owner', ?)")
        .bind(&id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// 删掉这一页名下的全部合集。转写缓存不动。
pub async fn delete_owner(pool: &SqlitePool, owner: &str) -> Result<u64, sqlx::Error> {
    if owner.is_empty() {
        return Ok(0);
    }
    let mut tx = pool.begin().await?;
    sqlx::query(
        "DELETE FROM collection_items WHERE collection_id IN (SELECT id FROM collections WHERE owner = ?)",
    )
    .bind(owner)
    .execute(&mut *tx)
    .await?;
    let removed = sqlx::query("DELETE FROM collections WHERE owner = ?")
        .bind(owner)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    tx.commit().await?;
    Ok(removed)
}

/// 删除合集及其条目，等价于 `store.delete_collection`。
pub async fn delete_collection(pool: &SqlitePool, id: &str) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM collection_items WHERE collection_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM collections WHERE id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// 读取合集（含 items），等价于 `store.get_collection`。
pub async fn get_collection(pool: &SqlitePool, id: &str) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT id, name, summary, created_at, updated_at FROM collections WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let items = sqlx::query(
        "SELECT url, title, author, cover, duration, summary, status, error, added_at, updated_at
         FROM collection_items WHERE collection_id = ? ORDER BY added_at ASC",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    let items: Vec<Value> = items
        .iter()
        .map(|r| {
            json!({
                "url": r.get::<String, _>("url"),
                "title": r.get::<Option<String>, _>("title").unwrap_or_default(),
                "author": r.get::<Option<String>, _>("author").unwrap_or_default(),
                "cover": r.get::<Option<String>, _>("cover").unwrap_or_default(),
                "duration": r.get::<Option<i64>, _>("duration").unwrap_or(0),
                "summary": r.get::<Option<String>, _>("summary").unwrap_or_default(),
                "status": r.get::<Option<String>, _>("status").unwrap_or_else(|| "pending".into()),
                "error": r.get::<Option<String>, _>("error").unwrap_or_default(),
                "addedAt": r.get::<f64, _>("added_at"),
                "updatedAt": r.get::<f64, _>("updated_at"),
            })
        })
        .collect();
    Ok(Some(json!({
        "id": row.get::<String, _>("id"),
        "name": row.get::<String, _>("name"),
        "summary": row.get::<Option<String>, _>("summary").unwrap_or_default(),
        "createdAt": row.get::<f64, _>("created_at"),
        "updatedAt": row.get::<f64, _>("updated_at"),
        "items": items,
    })))
}

/// 批量写入合集条目时使用的一行。
pub struct CollectionItemInput {
    pub url: String,
    pub title: String,
    pub author: String,
    pub cover: String,
    pub duration: i64,
}

/// 添加/更新合集条目并刷新合集时间，等价于 `store.add_collection_item`。
pub async fn add_collection_item(
    pool: &SqlitePool,
    collection_id: &str,
    url: &str,
    title: &str,
    author: &str,
    cover: &str,
    duration: i64,
) -> Result<(), sqlx::Error> {
    let item = CollectionItemInput {
        url: url.to_string(),
        title: title.to_string(),
        author: author.to_string(),
        cover: cover.to_string(),
        duration,
    };
    add_collection_items(pool, collection_id, &[item]).await
}

/// 在一个事务里写入多行合集条目，避免逐条提交。
pub async fn add_collection_items(
    pool: &SqlitePool,
    collection_id: &str,
    items: &[CollectionItemInput],
) -> Result<(), sqlx::Error> {
    if items.is_empty() {
        return Ok(());
    }
    let now = now_ts();
    let mut tx = pool.begin().await?;
    for item in items {
        sqlx::query(
            "INSERT INTO collection_items(collection_id, url, title, author, cover, duration, added_at, updated_at)
             VALUES(?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(collection_id, url) DO UPDATE SET
                 title=excluded.title, author=excluded.author, cover=excluded.cover,
                 duration=excluded.duration, updated_at=excluded.updated_at",
        )
        .bind(collection_id)
        .bind(&item.url)
        .bind(truncate_chars(&item.title, 300))
        .bind(truncate_chars(&item.author, 200))
        .bind(truncate_chars(&item.cover, 500))
        .bind(item.duration)
        .bind(now)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("UPDATE collections SET updated_at = ? WHERE id = ?")
        .bind(now)
        .bind(collection_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// 从所有合集里去掉这些地址。缓存键和原始链接都删，避免只删掉其中一种写法。
/// 只刷新真正被删掉条目的合集时间，避免无关合集被顶到列表最前面。
pub async fn remove_urls_everywhere(
    pool: &SqlitePool,
    urls: &[String],
) -> Result<u64, sqlx::Error> {
    if urls.is_empty() {
        return Ok(0);
    }
    let mut removed = 0u64;
    let mut touched = std::collections::HashSet::new();
    let mut tx = pool.begin().await?;
    // 分批用 IN (...) 一次处理多条 URL，减少 SQLite 往返次数。
    for chunk in urls.chunks(400) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let select_sql = format!(
            "SELECT DISTINCT collection_id FROM collection_items WHERE url IN ({placeholders})"
        );
        let mut query = sqlx::query(&select_sql);
        for url in chunk {
            query = query.bind(url);
        }
        let rows = query.fetch_all(&mut *tx).await?;
        for row in rows {
            touched.insert(row.get::<String, _>("collection_id"));
        }
        let delete_sql = format!("DELETE FROM collection_items WHERE url IN ({placeholders})");
        let mut delete = sqlx::query(&delete_sql);
        for url in chunk {
            delete = delete.bind(url);
        }
        removed += delete.execute(&mut *tx).await?.rows_affected();
    }
    let now = crate::util::now_ts();
    for id in touched {
        sqlx::query("UPDATE collections SET updated_at = ? WHERE id = ?")
            .bind(now)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(removed)
}

/// 所有合集里出现过的地址，用于判断删除后是否仍被其它合集引用。
pub async fn all_item_urls(
    pool: &SqlitePool,
) -> Result<std::collections::HashSet<String>, sqlx::Error> {
    let rows = sqlx::query("SELECT DISTINCT url FROM collection_items")
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| r.get::<String, _>("url"))
        .collect())
}

/// 移除合集条目，等价于 `store.remove_collection_item`。
pub async fn remove_collection_item(
    pool: &SqlitePool,
    collection_id: &str,
    url: &str,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM collection_items WHERE collection_id = ? AND url = ?")
        .bind(collection_id)
        .bind(url)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE collections SET updated_at = ? WHERE id = ?")
        .bind(now_ts())
        .bind(collection_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// 更新条目状态字段，等价于 `store.update_collection_item`。
pub async fn update_collection_item(
    pool: &SqlitePool,
    collection_id: &str,
    url: &str,
    summary: Option<&str>,
    status: Option<&str>,
    error: Option<&str>,
) -> Result<(), sqlx::Error> {
    let mut fields: Vec<&str> = Vec::new();
    if summary.is_some() {
        fields.push("summary = ?");
    }
    if status.is_some() {
        fields.push("status = ?");
    }
    if error.is_some() {
        fields.push("error = ?");
    }
    if fields.is_empty() {
        return Ok(());
    }
    fields.push("updated_at = ?");
    let sql = format!(
        "UPDATE collection_items SET {} WHERE collection_id = ? AND url = ?",
        fields.join(", ")
    );
    let mut query = sqlx::query(&sql);
    if let Some(v) = summary {
        query = query.bind(v);
    }
    if let Some(v) = status {
        query = query.bind(v);
    }
    if let Some(v) = error {
        query = query.bind(v);
    }
    query = query.bind(now_ts()).bind(collection_id).bind(url);
    query.execute(pool).await?;
    Ok(())
}

/// 保存合集总结，等价于 `store.save_collection_summary`。
pub async fn save_collection_summary(
    pool: &SqlitePool,
    collection_id: &str,
    summary: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE collections SET summary = ?, updated_at = ? WHERE id = ?")
        .bind(summary)
        .bind(now_ts())
        .bind(collection_id)
        .execute(pool)
        .await?;
    Ok(())
}
