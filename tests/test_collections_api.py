"""合集 API 单元测试：CRUD、批量总结与合集问答（不访问网络/模型）。"""
from __future__ import annotations

import json
import os
import tempfile
import unittest
from types import SimpleNamespace
from unittest import mock
from unittest.mock import AsyncMock

from fastapi.testclient import TestClient

import app as app_module
from core import store


class CollectionApiTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.db_path = os.path.join(self.tmp.name, "test.db")
        self.settings_patcher = mock.patch.object(
            store, "settings", SimpleNamespace(db_path=self.db_path)
        )
        self.settings_patcher.start()
        self.addCleanup(self.settings_patcher.stop)

        self.meta_patcher = mock.patch.object(
            app_module,
            "_collection_item_meta",
            new=AsyncMock(
                return_value={
                    "title": "测试视频",
                    "author": "测试作者",
                    "cover": "https://example.com/cover.jpg",
                    "duration": 120,
                }
            ),
        )
        self.meta_patcher.start()
        self.addCleanup(self.meta_patcher.stop)

        self.canonical_patcher = mock.patch.object(
            app_module, "canonical_url", new=AsyncMock(side_effect=lambda url: url)
        )
        self.canonical_patcher.start()
        self.addCleanup(self.canonical_patcher.stop)

        self.source_patcher = mock.patch.object(
            app_module.source_api,
            "cached_summary",
            new=AsyncMock(return_value={"summary": "公开总结"}),
        )
        self.source_patcher.start()
        self.addCleanup(self.source_patcher.stop)

        self.client = TestClient(app_module.app)

    def _create(self, name: str = "API 合集") -> str:
        resp = self.client.post("/api/collections", json={"name": name})
        self.assertEqual(resp.status_code, 200)
        return resp.json()["id"]

    def _add(self, cid: str, url: str) -> None:
        resp = self.client.post(
            f"/api/collections/{cid}/items", json={"url": url}
        )
        self.assertEqual(resp.status_code, 200, resp.text)

    def test_collection_crud(self) -> None:
        cid = self._create()
        listing = self.client.get("/api/collections").json()["collections"]
        self.assertEqual(len(listing), 1)
        self.assertEqual(listing[0]["name"], "API 合集")

        url = "https://www.bilibili.com/video/BV1TEST00001"
        self._add(cid, url)
        detail = self.client.get(f"/api/collections/{cid}").json()
        self.assertEqual(len(detail["items"]), 1)
        self.assertEqual(detail["items"][0]["title"], "测试视频")
        self.assertEqual(detail["items"][0]["duration"], 120)

        resp = self.client.request(
            "DELETE",
            f"/api/collections/{cid}/items",
            json={"url": url},
        )
        self.assertEqual(resp.status_code, 200)
        self.assertEqual(resp.json()["items"], [])

        resp = self.client.delete(f"/api/collections/{cid}")
        self.assertEqual(resp.status_code, 200)
        self.assertEqual(self.client.get(f"/api/collections/{cid}").status_code, 404)

    def test_validation_errors(self) -> None:
        self.assertEqual(
            self.client.post("/api/collections", json={"name": "  "}).status_code,
            400,
        )
        self.assertEqual(self.client.get("/api/collections/missing").status_code, 404)
        cid = self._create()
        self.assertEqual(
            self.client.post(
                "/api/collections/missing/items",
                json={"url": "https://www.bilibili.com/video/BV1TEST00001"},
            ).status_code,
            404,
        )
        self.assertEqual(
            self.client.post(
                f"/api/collections/{cid}/items", json={"url": ""}
            ).status_code,
            400,
        )

    def test_summarize_stream(self) -> None:
        cid = self._create()
        url = "https://www.bilibili.com/video/BV1TEST00001"
        self._add(cid, url)
        store.update_collection_item(
            cid, url, summary="已有视频总结", status="ready", error=""
        )

        async def fake_aggregate(collection, ai=None, language="auto"):
            yield "合集"
            yield "总览测试"

        with mock.patch.object(
            app_module.collections_service,
            "aggregate_summary_stream",
            fake_aggregate,
        ):
            resp = self.client.post(
                f"/api/collections/{cid}/summarize",
                json={"refresh": False, "language": "zh-CN"},
            )

        self.assertEqual(resp.status_code, 200)
        body = resp.text
        self.assertIn("event: progress", body)
        self.assertIn("event: delta", body)
        self.assertIn("event: summary", body)
        self.assertIn("合集总览测试", body)
        self.assertIn("event: done", body)
        self.assertEqual(
            self.client.get(f"/api/collections/{cid}").json()["summary"],
            "合集总览测试",
        )

    def test_summarize_uses_cached_item_summary(self) -> None:
        cid = self._create()
        url = "https://www.bilibili.com/video/BV1TEST00001"
        self._add(cid, url)

        async def fake_aggregate(collection, ai=None, language="auto"):
            yield "合集总览"

        with mock.patch.object(
            app_module.collections_service,
            "aggregate_summary_stream",
            fake_aggregate,
        ):
            resp = self.client.post(
                f"/api/collections/{cid}/summarize",
                json={"refresh": False, "language": "zh-CN"},
            )

        self.assertEqual(resp.status_code, 200)
        body = resp.text
        self.assertIn("event: item", body)
        self.assertIn("公开总结", body)
        detail = self.client.get(f"/api/collections/{cid}").json()
        self.assertEqual(detail["items"][0]["status"], "ready")
        self.assertEqual(detail["items"][0]["summary"], "公开总结")

    def test_summarize_empty_collection_returns_error(self) -> None:
        cid = self._create()
        resp = self.client.post(
            f"/api/collections/{cid}/summarize", json={"refresh": False}
        )
        self.assertIn("event: error", resp.text)
        self.assertIn("还没有视频", resp.text)

    def test_collection_chat_stream(self) -> None:
        cid = self._create()
        self._add(cid, "https://www.bilibili.com/video/BV1TEST00001")
        store.update_collection_item(
            cid,
            "https://www.bilibili.com/video/BV1TEST00001",
            summary="视频总结",
            status="ready",
        )

        async def fake_chat(collection, messages, ai=None):
            assert messages[-1]["content"] == "共同点是什么？"
            yield "回答"
            yield "测试"

        with mock.patch.object(
            app_module.collections_service,
            "collection_chat_stream",
            fake_chat,
        ):
            resp = self.client.post(
                f"/api/collections/{cid}/chat",
                json={
                    "messages": [{"role": "user", "content": "共同点是什么？"}]
                },
            )

        self.assertEqual(resp.status_code, 200)
        body = resp.text
        self.assertIn("event: delta", body)
        deltas = []
        for block in body.split("\n\n"):
            if not block.startswith("event: delta"):
                continue
            payload = block.split("data: ", 1)[1]
            deltas.append(json.loads(payload).get("text", ""))
        self.assertEqual("".join(deltas), "回答测试")
        self.assertIn("event: done", body)

    def test_chat_requires_question(self) -> None:
        cid = self._create()
        resp = self.client.post(f"/api/collections/{cid}/chat", json={"messages": []})
        self.assertEqual(resp.status_code, 400)


if __name__ == "__main__":
    unittest.main()
