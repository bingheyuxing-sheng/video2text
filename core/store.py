"""基于 sqlite 的本地缓存。"""
from __future__ import annotations

import json
import sqlite3
import threading
import time
import uuid
from contextlib import contextmanager
from typing import Any

from .config import settings

_lock = threading.Lock()


def _conn() -> sqlite3.Connection:
    conn = sqlite3.connect(settings.db_path)
    conn.execute(
        """
        CREATE TABLE IF NOT EXISTS contents (
            url TEXT PRIMARY KEY,
            content TEXT NOT NULL,
            summary TEXT DEFAULT '',
            chapters TEXT DEFAULT '[]',
            updated_at REAL NOT NULL
        )
        """
    )
    conn.execute(
        """
        CREATE TABLE IF NOT EXISTS features (
            url TEXT NOT NULL,
            kind TEXT NOT NULL,
            key TEXT NOT NULL,
            value TEXT NOT NULL,
            updated_at REAL NOT NULL,
            PRIMARY KEY (url, kind, key)
        )
        """
    )
    conn.execute(
        """
        CREATE TABLE IF NOT EXISTS collections (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            summary TEXT DEFAULT '',
            created_at REAL NOT NULL,
            updated_at REAL NOT NULL
        )
        """
    )
    conn.execute(
        """
        CREATE TABLE IF NOT EXISTS collection_items (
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
        )
        """
    )
    return conn


@contextmanager
def _db():
    """提交事务并确保关闭连接，避免测试/长进程中的连接泄漏。"""
    conn = _conn()
    try:
        with conn:
            yield conn
    finally:
        conn.close()


def get(url: str) -> dict[str, Any] | None:
    with _lock, _db() as conn:
        row = conn.execute(
            "SELECT content, summary, chapters, updated_at FROM contents WHERE url = ?", (url,)
        ).fetchone()
    if not row:
        return None
    content, summary, chapters, updated_at = row
    return {
        "content": json.loads(content),
        "summary": summary or "",
        "chapters": json.loads(chapters or "[]"),
        "updatedAt": updated_at,
    }


def save_content(content: dict[str, Any]) -> None:
    with _lock, _db() as conn:
        conn.execute(
            "INSERT INTO contents(url, content, updated_at) VALUES(?, ?, ?) "
            "ON CONFLICT(url) DO UPDATE SET content=excluded.content, updated_at=excluded.updated_at",
            (content["url"], json.dumps(content, ensure_ascii=False), time.time()),
        )


def get_feature(url: str, kind: str, key: str) -> Any | None:
    with _lock, _db() as conn:
        row = conn.execute(
            "SELECT value FROM features WHERE url = ? AND kind = ? AND key = ?",
            (url, kind, key),
        ).fetchone()
    if not row:
        return None
    try:
        return json.loads(row[0])
    except json.JSONDecodeError:
        return None


def save_feature(url: str, kind: str, key: str, value: Any) -> None:
    with _lock, _db() as conn:
        conn.execute(
            "INSERT INTO features(url, kind, key, value, updated_at) VALUES(?, ?, ?, ?, ?) "
            "ON CONFLICT(url, kind, key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
            (url, kind, key, json.dumps(value, ensure_ascii=False), time.time()),
        )


def clear(url: str) -> None:
    with _lock, _db() as conn:
        conn.execute("DELETE FROM contents WHERE url = ?", (url,))
        conn.execute("DELETE FROM features WHERE url = ?", (url,))


# ---------- 合集 / 知识库 ----------

def _collection_row(row: Any) -> dict[str, Any]:
    return {
        "id": row[0],
        "name": row[1],
        "summary": row[2] or "",
        "createdAt": row[3],
        "updatedAt": row[4],
    }


def list_collections() -> list[dict[str, Any]]:
    with _lock, _db() as conn:
        rows = conn.execute(
            """
            SELECT c.id, c.name, c.summary, c.created_at, c.updated_at,
                   COUNT(i.url) AS item_count,
                   COALESCE(SUM(CASE WHEN i.status = 'ready' THEN 1 ELSE 0 END), 0) AS ready_count
            FROM collections c
            LEFT JOIN collection_items i ON i.collection_id = c.id
            GROUP BY c.id
            ORDER BY c.updated_at DESC
            """
        ).fetchall()
    out = []
    for row in rows:
        item = _collection_row(row)
        item["itemCount"] = int(row[5] or 0)
        item["readyCount"] = int(row[6] or 0)
        out.append(item)
    return out


def create_collection(name: str) -> dict[str, Any]:
    now = time.time()
    cid = uuid.uuid4().hex[:12]
    with _lock, _db() as conn:
        conn.execute(
            "INSERT INTO collections(id, name, created_at, updated_at) VALUES(?, ?, ?, ?)",
            (cid, name.strip()[:80] or "未命名合集", now, now),
        )
    return {"id": cid, "name": name.strip()[:80] or "未命名合集", "summary": "", "createdAt": now, "updatedAt": now}


def delete_collection(collection_id: str) -> None:
    with _lock, _db() as conn:
        conn.execute("DELETE FROM collection_items WHERE collection_id = ?", (collection_id,))
        conn.execute("DELETE FROM collections WHERE id = ?", (collection_id,))


def get_collection(collection_id: str) -> dict[str, Any] | None:
    with _lock, _db() as conn:
        row = conn.execute(
            "SELECT id, name, summary, created_at, updated_at FROM collections WHERE id = ?",
            (collection_id,),
        ).fetchone()
        if not row:
            return None
        items = conn.execute(
            """
            SELECT url, title, author, cover, duration, summary, status, error, added_at, updated_at
            FROM collection_items WHERE collection_id = ? ORDER BY added_at ASC
            """,
            (collection_id,),
        ).fetchall()
    data = _collection_row(row)
    data["items"] = [
        {
            "url": item[0],
            "title": item[1] or "",
            "author": item[2] or "",
            "cover": item[3] or "",
            "duration": int(item[4] or 0),
            "summary": item[5] or "",
            "status": item[6] or "pending",
            "error": item[7] or "",
            "addedAt": item[8],
            "updatedAt": item[9],
        }
        for item in items
    ]
    return data


def add_collection_item(
    collection_id: str,
    url: str,
    title: str = "",
    author: str = "",
    cover: str = "",
    duration: int = 0,
) -> None:
    now = time.time()
    with _lock, _db() as conn:
        conn.execute(
            """
            INSERT INTO collection_items(collection_id, url, title, author, cover, duration, added_at, updated_at)
            VALUES(?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(collection_id, url) DO UPDATE SET
                title=excluded.title, author=excluded.author, cover=excluded.cover,
                duration=excluded.duration, updated_at=excluded.updated_at
            """,
            (collection_id, url, title[:300], author[:200], cover[:500], int(duration or 0), now, now),
        )
        conn.execute(
            "UPDATE collections SET updated_at = ? WHERE id = ?", (now, collection_id)
        )


def remove_collection_item(collection_id: str, url: str) -> None:
    with _lock, _db() as conn:
        conn.execute(
            "DELETE FROM collection_items WHERE collection_id = ? AND url = ?",
            (collection_id, url),
        )
        conn.execute(
            "UPDATE collections SET updated_at = ? WHERE id = ?",
            (time.time(), collection_id),
        )


def update_collection_item(
    collection_id: str,
    url: str,
    summary: str | None = None,
    status: str | None = None,
    error: str | None = None,
) -> None:
    fields = []
    values: list[Any] = []
    if summary is not None:
        fields.append("summary = ?")
        values.append(summary)
    if status is not None:
        fields.append("status = ?")
        values.append(status)
    if error is not None:
        fields.append("error = ?")
        values.append(error)
    if not fields:
        return
    fields.append("updated_at = ?")
    values.append(time.time())
    values.extend([collection_id, url])
    with _lock, _db() as conn:
        conn.execute(
            f"UPDATE collection_items SET {', '.join(fields)} WHERE collection_id = ? AND url = ?",
            values,
        )


def save_collection_summary(collection_id: str, summary: str) -> None:
    with _lock, _db() as conn:
        conn.execute(
            "UPDATE collections SET summary = ?, updated_at = ? WHERE id = ?",
            (summary, time.time(), collection_id),
        )
