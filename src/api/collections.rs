//! 合集接口：CRUD JSON + 批量总结/问答 SSE。

use std::sync::Arc;

use axum::extract::{Extension, Path as AxPath, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::StreamExt;
use serde_json::{json, Value};

use crate::api::space::SpaceId;
use crate::api::videos::canonical_url;
use crate::domain::opts::{
    clean_ai, clean_cookie, clean_language, clean_messages, default_summary_options,
};
use crate::error::{AppError, AppResult};
use crate::integrations::bibigpt;
use crate::repositories::collection as repo;
use crate::repositories::content as content_repo;
use crate::services::{extractor, summarizer};
use crate::sse;
use crate::state::AppState;
use crate::urlnorm;

/// 合集不属于这一页时按不存在处理。管理口令可以操作任意合集。
async fn ensure_owner(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    id: &str,
    space: &str,
) -> AppResult<()> {
    match repo::owner_of(&state.db, id).await? {
        Some(owner) if owner == space || crate::api::auth::is_admin(state, headers) => Ok(()),
        _ => Err(AppError::NotFound("合集不存在".into())),
    }
}

/// GET /api/v1/collections
pub async fn list(
    State(state): State<Arc<AppState>>,
    Extension(space): Extension<SpaceId>,
) -> AppResult<Json<Value>> {
    Ok(Json(json!({
        "collections": repo::list_collections_for(&state.db, space.as_str()).await?,
    })))
}

/// POST /api/v1/collections
pub async fn create(
    State(state): State<Arc<AppState>>,
    Extension(space): Extension<SpaceId>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if name.is_empty() {
        return Err(AppError::InvalidInput("请输入合集名称".into()));
    }
    let created = repo::create_collection(&state.db, &name, space.as_str()).await?;
    Ok(Json(created).into_response())
}

/// GET /api/v1/collections/{id}
pub async fn get_one(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Extension(space): Extension<SpaceId>,
    AxPath(id): AxPath<String>,
) -> AppResult<Response> {
    ensure_owner(&state, &headers, &id, space.as_str()).await?;
    match repo::get_collection(&state.db, &id).await? {
        Some(c) => Ok(Json(c).into_response()),
        None => Err(AppError::NotFound("合集不存在".into())),
    }
}

/// DELETE /api/v1/collections/{id}
///
/// 只删这一页的合集。管理页带 `X-Purge: 1` 时，才清掉不再被引用的转写缓存和下载文件。
pub async fn delete(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Extension(space): Extension<SpaceId>,
    AxPath(id): AxPath<String>,
) -> AppResult<Json<Value>> {
    ensure_owner(&state, &headers, &id, space.as_str()).await?;
    let purge = crate::api::auth::is_admin(&state, &headers)
        && headers.get("x-purge").and_then(|value| value.to_str().ok()) == Some("1");
    let urls = if purge {
        repo::get_collection(&state.db, &id)
            .await?
            .and_then(|c| c.get("items").and_then(Value::as_array).cloned())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|item| item.get("url").and_then(Value::as_str).map(str::to_string))
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    repo::delete_collection(&state.db, &id).await?;
    let mut purged_urls = Vec::new();
    let mut skipped_urls = Vec::new();
    if purge {
        let still_used = repo::all_item_urls(&state.db).await?;
        for url in urls {
            if still_used.contains(&url) {
                continue;
            }
            if crate::api::videos::purge_cached_video(&state, &url).await {
                purged_urls.push(url);
            } else {
                skipped_urls.push(url);
            }
        }
    }
    Ok(Json(json!({
        "ok": true,
        "purged": purged_urls.len(),
        "purgedUrls": purged_urls,
        "skipped": skipped_urls,
    })))
}

/// DELETE /api/v1/space —— 离开页面时丢掉这一页的合集。
pub async fn drop_space(
    State(state): State<Arc<AppState>>,
    Extension(space): Extension<SpaceId>,
) -> AppResult<Response> {
    repo::delete_owner(&state.db, space.as_str()).await?;
    Ok(axum::http::StatusCode::NO_CONTENT.into_response())
}

/// 合集条目的元信息，对应 `app._collection_item_meta`。
async fn item_meta(state: &Arc<AppState>, url: &str, cookie: &str) -> Value {
    if let Ok(Some(cached)) = content_repo::get(&state.db, url).await {
        let c = &cached.content;
        return json!({
            "title": c.get("title").and_then(Value::as_str).unwrap_or(""),
            "author": c.get("author").and_then(Value::as_str).unwrap_or(""),
            "cover": c.get("cover").and_then(Value::as_str).unwrap_or(""),
            "duration": c.get("duration").and_then(Value::as_i64).unwrap_or_default(),
        });
    }
    if let Ok(info) = bibigpt::content_info(&state.http, url).await {
        let title = info.get("title").and_then(Value::as_str).unwrap_or("");
        if !title.is_empty() {
            return json!({
                "title": title,
                "author": info.get("author").and_then(Value::as_str).unwrap_or(""),
                "cover": info.get("cover").and_then(Value::as_str).unwrap_or(""),
                "duration": info.get("duration").and_then(Value::as_i64).unwrap_or_default(),
            });
        }
    }
    let content = extractor::extract(state, url, cookie)
        .await
        .unwrap_or(Value::Null);
    json!({
        "title": content.get("title").and_then(Value::as_str).unwrap_or(""),
        "author": content.get("author").and_then(Value::as_str).unwrap_or(""),
        "cover": content.get("cover").and_then(Value::as_str).unwrap_or(""),
        "duration": content.get("duration").and_then(Value::as_i64).unwrap_or_default(),
    })
}

/// POST /api/v1/collections/import —— 用选集名称建合集，并把所选分集放进去。
pub async fn import_items(
    State(state): State<Arc<AppState>>,
    Extension(space): Extension<SpaceId>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if name.is_empty() {
        return Err(AppError::InvalidInput("请输入合集名称".into()));
    }
    let raw_items = body
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| AppError::InvalidInput("请选择要放进合集的视频".into()))?;
    if raw_items.is_empty() {
        return Err(AppError::InvalidInput("请选择要放进合集的视频".into()));
    }
    if raw_items.len() > 200 {
        return Err(AppError::InvalidInput("一次最多放入 200 个视频".into()));
    }
    let fallback_author = body
        .get("author")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let fallback_cover = body
        .get("cover")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    // 先把条目全部解析好，避免链接全都无效时留下一个空合集。
    let mut seen = std::collections::HashSet::new();
    let mut items = Vec::new();
    for item in raw_items {
        let normalized =
            urlnorm::normalize_url(item.get("url").and_then(Value::as_str).unwrap_or(""));
        if normalized.is_empty() {
            continue;
        }
        let url = urlnorm::stable_url(&normalized);
        if url.is_empty() || !seen.insert(url.clone()) {
            continue;
        }
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .unwrap_or(&url)
            .to_string();
        let author = item
            .get("author")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .unwrap_or(fallback_author.as_str())
            .to_string();
        let cover = item
            .get("cover")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .unwrap_or(fallback_cover.as_str())
            .to_string();
        let duration = item.get("duration").and_then(Value::as_i64).unwrap_or(0);
        items.push(repo::CollectionItemInput {
            url,
            title,
            author,
            cover,
            duration,
        });
    }
    if items.is_empty() {
        return Err(AppError::InvalidInput(
            "没有识别到要放进合集的视频链接".into(),
        ));
    }
    // 同名合集只能被一个导入请求创建，避免并发导入各建一个同名合集。
    let name_lock = state
        .lock_for(&format!("collection|{}|{name}", space.as_str()))
        .clone();
    let _name_guard = name_lock.lock().await;
    let id = match repo::find_collection_by_name(&state.db, &name, space.as_str()).await? {
        Some(id) => id,
        None => repo::create_collection(&state.db, &name, space.as_str())
            .await?
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    };
    if id.is_empty() {
        return Err(AppError::Internal("无法创建合集".into()));
    }
    repo::add_collection_items(&state.db, &id, &items).await?;
    Ok(Json(
        repo::get_collection(&state.db, &id)
            .await?
            .unwrap_or(Value::Null),
    )
    .into_response())
}

/// POST /api/v1/collections/{id}/items
pub async fn add_item(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Extension(space): Extension<SpaceId>,
    AxPath(id): AxPath<String>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    let url = urlnorm::normalize_url(body.get("url").and_then(Value::as_str).unwrap_or(""));
    if url.is_empty() {
        return Err(AppError::InvalidInput("没有识别到视频链接".into()));
    }
    ensure_owner(&state, &headers, &id, space.as_str()).await?;
    if repo::get_collection(&state.db, &id).await?.is_none() {
        return Err(AppError::NotFound("合集不存在".into()));
    }
    let url = canonical_url(&state, &url).await;
    let url = urlnorm::stable_url(&url);
    let cookie = clean_cookie(body.get("cookie"));
    let meta = item_meta(&state, &url, &cookie).await;
    repo::add_collection_item(
        &state.db,
        &id,
        &url,
        meta.get("title")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .unwrap_or(&url),
        meta.get("author").and_then(Value::as_str).unwrap_or(""),
        meta.get("cover").and_then(Value::as_str).unwrap_or(""),
        meta.get("duration")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
    )
    .await?;
    Ok(Json(
        repo::get_collection(&state.db, &id)
            .await?
            .unwrap_or(Value::Null),
    )
    .into_response())
}

/// DELETE /api/v1/collections/{id}/items
pub async fn remove_item(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Extension(space): Extension<SpaceId>,
    AxPath(id): AxPath<String>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    ensure_owner(&state, &headers, &id, space.as_str()).await?;
    let url = urlnorm::normalize_url(body.get("url").and_then(Value::as_str).unwrap_or(""));
    if url.is_empty() {
        return Err(AppError::InvalidInput("没有识别到视频链接".into()));
    }
    let url = canonical_url(&state, &url).await;
    let url = urlnorm::stable_url(&url);
    repo::remove_collection_item(&state.db, &id, &url).await?;
    Ok(Json(
        repo::get_collection(&state.db, &id)
            .await?
            .unwrap_or(Value::Null),
    )
    .into_response())
}

/// POST /api/v1/collections/{id}/summarize —— 批量总结 SSE。
pub async fn summarize(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Extension(space): Extension<SpaceId>,
    AxPath(id): AxPath<String>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    ensure_owner(&state, &headers, &id, space.as_str()).await?;
    let refresh = body
        .get("refresh")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let ai = clean_ai(body.get("ai"));
    let language = clean_language(body.get("language"));
    let stream = async_stream::stream! {
        let t0 = std::time::Instant::now();
        let lock = state.lock_for(&format!("{id}|collection")).clone();
        let _guard = lock.lock().await;

        let collection = match repo::get_collection(&state.db, &id).await.ok().flatten() {
            Some(c) => c,
            None => {
                yield sse::error("合集不存在");
                return;
            }
        };
        let items = collection.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
        if items.is_empty() {
            yield sse::error("合集里还没有视频");
            return;
        }

        let total = items.len();
        for (index, item) in items.iter().enumerate() {
            let item_url = item.get("url").and_then(Value::as_str).unwrap_or("").to_string();
            if item.get("status").and_then(Value::as_str) == Some("ready")
                && !item.get("summary").and_then(Value::as_str).unwrap_or("").is_empty()
                && !refresh
            {
                yield sse::event("progress", json!({ "done": index + 1, "total": total }));
                continue;
            }
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
                .unwrap_or(&item_url)
                .to_string();
            yield sse::event(
                "stage",
                json!({ "stage": "item", "message": format!("正在处理 {}/{total}：{title}", index + 1) }),
            );
            let _ = repo::update_collection_item(&state.db, &id, &item_url, None, Some("summarizing"), Some("")).await;

            let mut summary = String::new();
            if let Ok(pub_data) = bibigpt::cached_summary(&state.http, &item_url, "zh-CN").await {
                summary = pub_data.get("summary").and_then(Value::as_str).unwrap_or("").to_string();
            }

            if summary.is_empty() {
                let attempt: AppResult<String> = async {
                    let content = crate::services::ensure_content(&state, &item_url, "").await?;
                    if content.get("subtitles").and_then(Value::as_array).map(|a| a.is_empty()).unwrap_or(true) {
                        return Err(AppError::NotFound("没有可用字幕".into()));
                    }
                    let s = summarizer::stream_summary(&state, &content, ai.clone(), &default_summary_options()).await?;
                    let mut s = std::pin::pin!(s);
                    let mut out = String::new();
                    while let Some(piece) = s.next().await {
                        out.push_str(&piece?);
                    }
                    Ok(out.trim().to_string())
                }
                .await;
                match attempt {
                    Ok(s) => summary = s,
                    Err(exc) => {
                        let msg = exc.user_message();
                        let _ = repo::update_collection_item(
                            &state.db, &id, &item_url, None, Some("error"),
                            Some(&msg.chars().take(300).collect::<String>()),
                        ).await;
                        yield sse::event("item", json!({
                            "url": item_url, "status": "error", "summary": "",
                            "error": format!("总结失败：{msg}"),
                        }));
                        yield sse::event("progress", json!({ "done": index + 1, "total": total }));
                        continue;
                    }
                }
            }

            if !summary.is_empty() {
                let _ = repo::update_collection_item(
                    &state.db, &id, &item_url, Some(&summary), Some("ready"), Some(""),
                ).await;
                yield sse::event("item", json!({
                    "url": item_url, "status": "ready", "summary": summary, "error": "",
                }));
            }
            yield sse::event("progress", json!({ "done": index + 1, "total": total }));
        }

        let collection = repo::get_collection(&state.db, &id).await.ok().flatten().unwrap_or(Value::Null);
        let ready: Vec<Value> = collection
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|i| {
                i.get("status").and_then(Value::as_str) == Some("ready")
                    && !i.get("summary").and_then(Value::as_str).unwrap_or("").is_empty()
            })
            .collect();
        if ready.is_empty() {
            yield sse::error("没有可用的视频总结，无法生成合集总结");
            return;
        }

        yield sse::stage("aggregate", "正在生成合集总结…");
        let mut parts = String::new();
        let s = match crate::services::collections::aggregate_stream(&state, &collection, ai.clone(), &language).await {
            Ok(s) => s,
            Err(exc) => {
                yield sse::error(format!("合集总结失败：{}", exc.user_message()));
                return;
            }
        };
        let mut s = std::pin::pin!(s);
        while let Some(piece) = s.next().await {
            match piece {
                Ok(text) => {
                    parts.push_str(&text);
                    yield sse::delta(&text);
                }
                Err(exc) => {
                    yield sse::error(format!("合集总结失败：{}", exc.user_message()));
                    return;
                }
            }
        }
        let summary = parts.trim().to_string();
        if summary.is_empty() {
            yield sse::error("模型没有返回合集总结");
            return;
        }
        let _ = repo::save_collection_summary(&state.db, &id, &summary).await;
        yield sse::event("summary", json!({ "text": summary }));
        yield sse::event("done", json!({ "elapsed": sse::elapsed_since(t0) }));
    };
    Ok(sse::response(stream))
}

/// POST /api/v1/collections/{id}/chat —— 合集问答 SSE。
pub async fn chat(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Extension(space): Extension<SpaceId>,
    AxPath(id): AxPath<String>,
    Json(body): Json<Value>,
) -> AppResult<Response> {
    ensure_owner(&state, &headers, &id, space.as_str()).await?;
    let messages = clean_messages(body.get("messages"));
    if messages.is_empty() {
        return Err(AppError::InvalidInput("请输入问题".into()));
    }
    let ai = clean_ai(body.get("ai"));
    let stream = async_stream::stream! {
        let collection = match repo::get_collection(&state.db, &id).await.ok().flatten() {
            Some(c) => c,
            None => {
                yield sse::error("合集不存在");
                return;
            }
        };
        if collection.get("items").and_then(Value::as_array).map(|a| a.is_empty()).unwrap_or(true) {
            yield sse::error("合集里还没有视频");
            return;
        }
        let s = match crate::services::collections::chat_stream(&state, &collection, &messages, ai.clone()).await {
            Ok(s) => s,
            Err(exc) => {
                yield sse::error(format!("合集问答失败：{}", exc.user_message()));
                return;
            }
        };
        let mut s = std::pin::pin!(s);
        while let Some(piece) = s.next().await {
            match piece {
                Ok(text) => yield sse::delta(&text),
                Err(exc) => {
                    yield sse::error(format!("合集问答失败：{}", exc.user_message()));
                    return;
                }
            }
        }
        yield sse::done(None);
    };
    Ok(sse::response(stream))
}
