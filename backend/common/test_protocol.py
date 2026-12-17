"""协议健壮性单测：不需要 sherpa-onnx、不需要麦克风，纯 stdin/stdout 逻辑。

运行：python -m unittest backend.common.test_protocol -v
"""
from __future__ import annotations

import io
import json
import unittest
from contextlib import redirect_stdout
from typing import Any

from backend.common import protocol


def run(lines: list[str], handler=None) -> list[dict[str, Any]]:
    """把 lines 当 stdin 跑一遍 serve()，返回解析后的 stdout 消息。"""
    if handler is None:

        def handler(method: str, params: dict[str, Any]) -> dict[str, Any]:
            return {"method": method, "params": params}

    buf = io.StringIO()
    with redirect_stdout(buf):
        protocol.serve(handler, stream=iter(lines))
    out = [json.loads(line) for line in buf.getvalue().splitlines() if line.strip()]
    return out


class ParseRequestTests(unittest.TestCase):
    def test_rejects_non_object_toplevel(self) -> None:
        # 旧实现会在 list/null 上调用 .get 直接崩溃
        for raw in ("[]", "null", "42", '"text"'):
            with self.assertRaises(ValueError):
                protocol.parse_request(raw)

    def test_rejects_missing_id_or_method(self) -> None:
        with self.assertRaises(ValueError):
            protocol.parse_request('{"method":"asr.transcribe"}')
        with self.assertRaises(ValueError):
            protocol.parse_request('{"id":"a"}')
        with self.assertRaises(ValueError):
            protocol.parse_request('{"id":"  ","method":"x"}')

    def test_rejects_bad_params(self) -> None:
        with self.assertRaises(ValueError):
            protocol.parse_request('{"id":"a","method":"x","params":[1,2]}')
        with self.assertRaises(ValueError):
            protocol.parse_request('{"id":"a","method":"x","params":"str"}')

    def test_defaults_params_to_object(self) -> None:
        self.assertEqual(protocol.parse_request('{"id":"a","method":"x"}'), ("a", "x", {}))

    def test_rejects_oversized_line(self) -> None:
        raw = json.dumps({"id": "a", "method": "x", "params": {"pad": "y" * protocol.MAX_LINE_BYTES}})
        with self.assertRaises(ValueError):
            protocol.parse_request(raw)


class ServeTests(unittest.TestCase):
    def test_replies_and_continues_after_errors(self) -> None:
        lines = [
            "[]",  # 顶层数组
            '{"id":"1","method":"ping"}',
            'not json',
            '{"id":"2","method":"boom"}',
            '{"id":"3","method":"ping","params":{"k":1}}',
        ]

        def handler(method: str, params: dict[str, Any]) -> dict[str, Any]:
            if method == "boom":
                raise RuntimeError("炸了")
            return {"pong": params}

        out = run(lines, handler)
        by_id = {msg.get("id"): msg for msg in out if msg.get("id")}

        self.assertFalse(out[0]["ok"], "顶层数组必须回 ok=false 而不是崩溃")
        self.assertTrue(by_id["1"]["ok"])
        self.assertFalse(by_id["2"]["ok"], "handler 异常只影响这一条")
        self.assertIn("炸了", by_id["2"]["error"])
        self.assertEqual(by_id["3"]["result"], {"pong": {"k": 1}})
        # 空 id 的错误响应至少要有 error，便于宿主记录
        empty = [m for m in out if m.get("id") == ""]
        self.assertTrue(all("error" in m for m in empty))

    def test_duplicate_id_is_rejected(self) -> None:
        out = run(['{"id":"same","method":"ping"}', '{"id":"same","method":"ping"}'])
        self.assertEqual(len(out), 2)
        self.assertTrue(out[0]["ok"])
        self.assertFalse(out[1]["ok"])
        self.assertIn("重复", out[1]["error"])

    def test_non_dict_result_is_an_error(self) -> None:
        out = run(['{"id":"a","method":"ping"}'], handler=lambda method, params: ["not", "dict"])
        self.assertFalse(out[0]["ok"])
        self.assertIn("dict", out[0]["error"])

    def test_blank_lines_are_ignored(self) -> None:
        out = run(["", "   ", '{"id":"a","method":"ping"}'])
        self.assertEqual(len(out), 1)


if __name__ == "__main__":
    unittest.main(verbosity=2)
