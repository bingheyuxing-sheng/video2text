"""合集存储层单元测试：增删改查、计数、级联删除。"""
from __future__ import annotations

import os
import tempfile
import unittest
from types import SimpleNamespace
from unittest import mock

from core import store


class CollectionStoreTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.db_path = os.path.join(self.tmp.name, "test.db")
        self.patcher = mock.patch.object(
            store, "settings", SimpleNamespace(db_path=self.db_path)
        )
        self.patcher.start()
        self.addCleanup(self.patcher.stop)

    def test_create_list_and_get(self) -> None:
        created = store.create_collection("  AI 学习  ")
        self.assertEqual(created["name"], "AI 学习")
        self.assertTrue(created["id"])

        collections = store.list_collections()
        self.assertEqual(len(collections), 1)
        self.assertEqual(collections[0]["id"], created["id"])
        self.assertEqual(collections[0]["itemCount"], 0)
        self.assertEqual(collections[0]["readyCount"], 0)

        detail = store.get_collection(created["id"])
        self.assertIsNotNone(detail)
        self.assertEqual(detail["name"], "AI 学习")
        self.assertEqual(detail["items"], [])

    def test_add_update_remove_item(self) -> None:
        cid = store.create_collection("合集 A")["id"]
        url1 = "https://www.bilibili.com/video/BV1TEST00001"
        url2 = "https://www.bilibili.com/video/BV1TEST00002"
        store.add_collection_item(cid, url1, "视频一", "作者一", "cover1", 120)
        store.add_collection_item(cid, url2, "视频二", "作者二", "cover2", 300)

        detail = store.get_collection(cid)
        self.assertEqual(len(detail["items"]), 2)
        first = detail["items"][0]
        self.assertEqual(first["title"], "视频一")
        self.assertEqual(first["author"], "作者一")
        self.assertEqual(first["duration"], 120)
        self.assertEqual(first["status"], "pending")

        counts = store.list_collections()[0]
        self.assertEqual(counts["itemCount"], 2)
        self.assertEqual(counts["readyCount"], 0)

        store.update_collection_item(cid, url1, summary="视频一总结", status="ready", error="")
        detail = store.get_collection(cid)
        first = [i for i in detail["items"] if i["url"] == url1][0]
        self.assertEqual(first["summary"], "视频一总结")
        self.assertEqual(first["status"], "ready")
        self.assertEqual(store.list_collections()[0]["readyCount"], 1)

        # 重复加入同一 URL 应更新元信息而不是新增一行，且保留已有总结
        store.add_collection_item(cid, url1, "视频一（新标题）", "作者一", "cover1", 120)
        detail = store.get_collection(cid)
        self.assertEqual(len(detail["items"]), 2)
        first = [i for i in detail["items"] if i["url"] == url1][0]
        self.assertEqual(first["title"], "视频一（新标题）")
        self.assertEqual(first["summary"], "视频一总结")

        store.remove_collection_item(cid, url1)
        detail = store.get_collection(cid)
        self.assertEqual([i["url"] for i in detail["items"]], [url2])

    def test_save_collection_summary(self) -> None:
        cid = store.create_collection("合集 B")["id"]
        store.save_collection_summary(cid, "这是合集总览")
        self.assertEqual(store.get_collection(cid)["summary"], "这是合集总览")

    def test_delete_collection_cascades_items(self) -> None:
        cid = store.create_collection("合集 C")["id"]
        store.add_collection_item(cid, "https://www.bilibili.com/video/BV1TEST00003", "视频三")
        store.delete_collection(cid)
        self.assertIsNone(store.get_collection(cid))
        self.assertEqual(store.list_collections(), [])

    def test_unknown_collection(self) -> None:
        self.assertIsNone(store.get_collection("not-exist"))
        store.delete_collection("not-exist")  # 不应抛异常


if __name__ == "__main__":
    unittest.main()
