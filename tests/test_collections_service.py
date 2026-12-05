"""合集服务层单元测试：上下文拼接、聚合总结与合集问答。"""
from __future__ import annotations

import asyncio
import unittest
from unittest import mock

from core import collections as collections_service


def _collection() -> dict:
    return {
        "id": "c1",
        "name": "合集 A",
        "summary": "",
        "items": [
            {
                "url": "https://example.com/1",
                "title": "视频一",
                "author": "作者一",
                "summary": "总结一",
                "status": "ready",
            },
            {
                "url": "https://example.com/2",
                "title": "视频二",
                "author": "作者二",
                "summary": "",
                "status": "pending",
            },
        ],
    }


def _collect(agen) -> str:
    async def run() -> str:
        return "".join([piece async for piece in agen])

    return asyncio.run(run())


class CollectionServiceTest(unittest.TestCase):
    def test_context_includes_titles_and_missing_summary(self) -> None:
        context = collections_service._context(_collection())
        self.assertIn("视频一", context)
        self.assertIn("总结一", context)
        self.assertIn("视频二", context)
        self.assertIn("暂无总结", context)

    def test_context_truncates(self) -> None:
        collection = {
            "name": "长合集",
            "items": [
                {"title": "长视频", "author": "作者", "summary": "总结" * 2000}
            ],
        }
        context = collections_service._context(collection, limit=500)
        self.assertLessEqual(len(context), 520)
        self.assertIn("省略", context)

    def test_aggregate_summary_stream_uses_collection_context(self) -> None:
        captured = []

        async def fake_stream(messages, **kwargs):
            captured.append(messages)
            for piece in ["合集", "总览"]:
                yield piece

        with mock.patch.object(
            collections_service.llm, "stream_chat", fake_stream
        ):
            result = _collect(
                collections_service.aggregate_summary_stream(
                    _collection(), language="zh-CN"
                )
            )

        self.assertEqual(result, "合集总览")
        self.assertEqual(captured[0][0]["role"], "system")
        self.assertIn("研究助理", captured[0][0]["content"])
        user_text = captured[0][1]["content"]
        self.assertIn("合集 A", user_text)
        self.assertIn("视频一", user_text)
        self.assertIn("总结一", user_text)

    def test_collection_chat_keeps_last_ten_messages(self) -> None:
        captured = []

        async def fake_stream(messages, **kwargs):
            captured.append(messages)
            yield "回答"

        messages = [
            {"role": "user" if i % 2 else "assistant", "content": f"m{i}"}
            for i in range(1, 13)
        ]
        with mock.patch.object(
            collections_service.llm, "stream_chat", fake_stream
        ):
            result = _collect(
                collections_service.collection_chat_stream(_collection(), messages)
            )

        self.assertEqual(result, "回答")
        conv = captured[0]
        self.assertEqual(conv[0]["role"], "system")
        self.assertIn("合集 A", conv[0]["content"])
        self.assertIn("视频一", conv[0]["content"])
        # 系统消息 + 最近 10 条
        self.assertEqual(len(conv), 11)
        joined = "\n".join(m["content"] for m in conv)
        self.assertNotIn("m2", joined)
        self.assertIn("m3", joined)
        self.assertIn("m12", joined)

    def test_chat_without_history_still_has_collection_context(self) -> None:
        captured = []

        async def fake_stream(messages, **kwargs):
            captured.append(messages)
            yield "回答"

        with mock.patch.object(
            collections_service.llm, "stream_chat", fake_stream
        ):
            result = _collect(
                collections_service.collection_chat_stream(_collection(), [])
            )

        self.assertEqual(result, "回答")
        self.assertEqual(len(captured[0]), 1)
        self.assertEqual(captured[0][0]["role"], "system")
        self.assertIn("合集 A", captured[0][0]["content"])


if __name__ == "__main__":
    unittest.main()
