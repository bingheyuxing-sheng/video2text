//! 仓储层测试：与 Python `store` 的行为形状对齐。

use serde_json::Value;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqlitePool;
use std::str::FromStr;
use video2text::repositories;

/// 测试用的浏览器空间号，与页面下发的 64 位十六进制一致。
const OWNER: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

async fn temp_pool() -> (SqlitePool, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.db");
    let options =
        SqliteConnectOptions::from_str(&format!("sqlite:{}?mode=rwc", path.display())).unwrap();
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    repositories::init(&pool).await.unwrap();
    // 幂等：重复建表不报错
    repositories::init(&pool).await.unwrap();
    (pool, dir)
}

#[tokio::test]
async fn content_and_feature_roundtrip() {
    let (pool, _dir) = temp_pool().await;
    let content = serde_json::json!({
        "url": "https://www.bilibili.com/video/BV1xx411c7mD",
        "title": "测试视频",
        "subtitles": [{ "start": 0.0, "end": 2.0, "text": "你好" }],
    });
    assert!(
        repositories::content::get(&pool, content["url"].as_str().unwrap())
            .await
            .unwrap()
            .is_none()
    );
    repositories::content::save_content(&pool, &content)
        .await
        .unwrap();
    let cached = repositories::content::get(&pool, content["url"].as_str().unwrap())
        .await
        .unwrap()
        .expect("保存后应能读回");
    assert_eq!(cached.content["title"], "测试视频");
    assert_eq!(cached.summary, "");

    repositories::content::save_feature(
        &pool,
        content["url"].as_str().unwrap(),
        "summary",
        "ab353aad48",
        &serde_json::json!({ "summary": "内容", "chapters": [] }),
    )
    .await
    .unwrap();
    let feature = repositories::content::get_feature(
        &pool,
        content["url"].as_str().unwrap(),
        "summary",
        "ab353aad48",
    )
    .await
    .unwrap();
    assert_eq!(feature.unwrap()["summary"], "内容");

    repositories::content::clear(&pool, content["url"].as_str().unwrap())
        .await
        .unwrap();
    assert!(
        repositories::content::get(&pool, content["url"].as_str().unwrap())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn collection_flow_matches_python_shape() {
    let (pool, _dir) = temp_pool().await;
    let f: Value = serde_json::from_str(
        &std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/behavior.json"
        ))
        .unwrap(),
    )
    .unwrap();
    let shape = &f["store_shape"];

    let c1 = repositories::collection::create_collection(&pool, "  测试合集  ", OWNER)
        .await
        .unwrap();
    let c2 = repositories::collection::create_collection(&pool, &"x".repeat(100), OWNER)
        .await
        .unwrap();
    let c3 = repositories::collection::create_collection(&pool, "   ", OWNER)
        .await
        .unwrap();
    assert_eq!(c1["name"], shape["create"]["c1_name"]);
    assert_eq!(c2["name"], shape["create"]["c2_name"]);
    assert_eq!(c3["name"], shape["create"]["c3_name"]);
    assert_eq!(c1["id"].as_str().unwrap().chars().count(), 12);
    let mut keys: Vec<&str> = c1.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(
        keys,
        vec!["createdAt", "id", "name", "summary", "updatedAt"]
    );

    let cid = c1["id"].as_str().unwrap();
    repositories::collection::add_collection_item(
        &pool,
        cid,
        "https://b.com/v1",
        "标题1",
        "作者1",
        "cover1",
        100,
    )
    .await
    .unwrap();
    // 重复添加：更新元信息而不是新增行
    repositories::collection::add_collection_item(
        &pool,
        cid,
        "https://b.com/v1",
        "标题1改",
        "作者1",
        "cover1",
        100,
    )
    .await
    .unwrap();
    repositories::collection::add_collection_item(
        &pool,
        cid,
        "https://b.com/v2",
        &"t".repeat(400),
        &"a".repeat(300),
        &"c".repeat(600),
        0,
    )
    .await
    .unwrap();
    repositories::collection::update_collection_item(
        &pool,
        cid,
        "https://b.com/v2",
        Some("总结"),
        Some("ready"),
        Some(""),
    )
    .await
    .unwrap();
    repositories::collection::update_collection_item(
        &pool,
        cid,
        "https://b.com/v2",
        None,
        Some("error"),
        None,
    )
    .await
    .unwrap();

    let got = repositories::collection::get_collection(&pool, cid)
        .await
        .unwrap()
        .unwrap();
    let want = &shape["get"];
    assert_eq!(got["name"], want["name"]);
    assert_eq!(
        got["items"].as_array().unwrap().len(),
        want["items"].as_array().unwrap().len()
    );
    assert_eq!(got["items"][0]["title"], want["items"][0]["title"]);
    // 第二个条目验证截断与状态流转
    assert_eq!(got["items"][1]["title"], want["items"][1]["title"]);
    assert_eq!(
        got["items"][1]["title"].as_str().unwrap().chars().count(),
        300
    );
    assert_eq!(
        got["items"][1]["author"].as_str().unwrap().chars().count(),
        200
    );
    assert_eq!(
        got["items"][1]["cover"].as_str().unwrap().chars().count(),
        500
    );
    assert_eq!(got["items"][1]["status"], want["items"][1]["status"]);
    assert_eq!(got["items"][1]["summary"], want["items"][1]["summary"]);

    let list = repositories::collection::list_collections(&pool)
        .await
        .unwrap();
    assert_eq!(list.as_array().unwrap().len(), 3);
    let first = &list[0];
    assert_eq!(first["itemCount"], 2);
    assert_eq!(first["readyCount"], 0);
    assert!(first.get("createdAt").is_some());

    repositories::collection::save_collection_summary(&pool, cid, "合集总结")
        .await
        .unwrap();
    repositories::collection::remove_collection_item(&pool, cid, "https://b.com/v1")
        .await
        .unwrap();
    let after = repositories::collection::get_collection(&pool, cid)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after["items"].as_array().unwrap().len(), 1);
    assert_eq!(after["summary"], "合集总结");

    assert!(
        repositories::collection::get_collection(&pool, "nonexistent")
            .await
            .unwrap()
            .is_none()
    );

    repositories::collection::delete_collection(&pool, c2["id"].as_str().unwrap())
        .await
        .unwrap();
    let after_delete = repositories::collection::list_collections(&pool)
        .await
        .unwrap();
    assert_eq!(after_delete.as_array().unwrap().len(), 2);
}

/// 从所有合集删除地址时，只刷新真正丢了条目的合集。
#[tokio::test]
async fn forgetting_a_url_only_touches_the_collections_that_hold_it() {
    let (pool, _dir) = temp_pool().await;
    let first = repositories::collection::create_collection(&pool, "合集一", OWNER)
        .await
        .unwrap();
    let second = repositories::collection::create_collection(&pool, "合集二", OWNER)
        .await
        .unwrap();
    let first_id = first["id"].as_str().unwrap();
    let second_id = second["id"].as_str().unwrap();
    repositories::collection::add_collection_item(
        &pool,
        first_id,
        "https://b.com/u1",
        "一",
        "",
        "",
        0,
    )
    .await
    .unwrap();
    repositories::collection::add_collection_item(
        &pool,
        second_id,
        "https://b.com/u2",
        "二",
        "",
        "",
        0,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE collections SET updated_at = ? WHERE id = ?")
        .bind(1000.0)
        .bind(first_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE collections SET updated_at = ? WHERE id = ?")
        .bind(2000.0)
        .bind(second_id)
        .execute(&pool)
        .await
        .unwrap();

    let removed =
        repositories::collection::remove_urls_everywhere(&pool, &["https://b.com/u1".to_string()])
            .await
            .unwrap();
    assert_eq!(removed, 1);
    let first_ts: f64 = sqlx::query_scalar("SELECT updated_at FROM collections WHERE id = ?")
        .bind(first_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let second_ts: f64 = sqlx::query_scalar("SELECT updated_at FROM collections WHERE id = ?")
        .bind(second_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(first_ts > 2000.0, "被删条目的合集应刷新时间");
    assert_eq!(second_ts, 2000.0, "无关合集的时间不能被改写");

    // 重复删除是幂等的
    let again =
        repositories::collection::remove_urls_everywhere(&pool, &["https://b.com/u1".to_string()])
            .await
            .unwrap();
    assert_eq!(again, 0);

    let used = repositories::collection::all_item_urls(&pool)
        .await
        .unwrap();
    assert!(used.contains("https://b.com/u2"));
    assert!(!used.contains("https://b.com/u1"));
}

/// 读取真实旧库副本，验证历史数据兼容。
#[tokio::test]
async fn legacy_db_readable() {
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/cache.db");
    if !std::path::Path::new(source).exists() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("cache.db");
    std::fs::copy(source, &copy).unwrap();
    let options =
        SqliteConnectOptions::from_str(&format!("sqlite:{}?mode=rwc", copy.display())).unwrap();
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    repositories::init(&pool).await.unwrap();

    let rows: Vec<(String,)> = sqlx::query_as("SELECT url FROM contents LIMIT 5")
        .fetch_all(&pool)
        .await
        .unwrap();
    for (url,) in rows {
        let cached = repositories::content::get(&pool, &url).await.unwrap();
        assert!(cached.is_some(), "旧库内容读取失败: {url}");
    }
    let collections = repositories::collection::list_collections(&pool)
        .await
        .unwrap();
    for item in collections.as_array().unwrap() {
        let got = repositories::collection::get_collection(&pool, item["id"].as_str().unwrap())
            .await
            .unwrap();
        assert!(got.is_some());
    }
}
