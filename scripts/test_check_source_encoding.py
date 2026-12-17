"""源码编码检查的回归。

重点是不让「文件被存成 BOM/GBK」这类改动悄悄通过：它不红任何测试，
只会让 diff 失真、让按行首匹配的工具失效。
"""

from __future__ import annotations

import tempfile
from pathlib import Path
import unittest

import check_source_encoding as check


class InspectTests(unittest.TestCase):
    def test_clean_utf8_has_no_issue(self) -> None:
        self.assertEqual(check.inspect_bytes("a.vue", "<template>星夜</template>".encode("utf-8")), [])

    def test_bom_is_reported(self) -> None:
        issues = check.inspect_bytes("a.vue", b"\xef\xbb\xbf<script setup>\n</script>")
        self.assertEqual([i["code"] for i in issues], ["bom"])
        self.assertEqual(issues[0]["file"], "a.vue")

    def test_bom_is_not_reported_twice_as_bad_utf8(self) -> None:
        # BOM 本身是合法 UTF-8，只应报一条
        self.assertEqual(len(check.inspect_bytes("a.ts", b"\xef\xbb\xbfconst a = 1")), 1)

    def test_acp_gbk_bytes_are_rejected(self) -> None:
        issues = check.inspect_bytes("a.md", "星夜英伦".encode("gbk"))
        self.assertEqual([i["code"] for i in issues], ["not_utf8"])
        self.assertIn("UTF-8", issues[0]["detail"])

    def test_empty_file_passes(self) -> None:
        self.assertEqual(check.inspect_bytes("empty.ts", b""), [])


class CollectTests(unittest.TestCase):
    def test_scan_walks_roots_and_skips_excluded_parts(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "src" / "components").mkdir(parents=True)
            (root / "src" / "components" / "Ok.vue").write_bytes("<template/>".encode("utf-8"))
            (root / "src" / "components" / "Bad.vue").write_bytes(b"\xef\xbb\xbf<template/>")
            (root / "src" / "note.txt").write_bytes(b"ignored suffix")
            (root / "node_modules" / "pkg").mkdir(parents=True)
            (root / "node_modules" / "pkg" / "x.ts").write_bytes(b"\xef\xbb\xbfbad")
            (root / "docs" / "evidence" / "2026-11-10").mkdir(parents=True)
            (root / "docs" / "evidence" / "2026-11-10" / "r.md").write_bytes(b"\xef\xbb\xbfbad")

            result = check.scan(root)

        self.assertEqual(result["scannedFiles"], 2)
        self.assertEqual([i["file"] for i in result["issues"]], ["src/components/Bad.vue"])


if __name__ == "__main__":
    unittest.main()
