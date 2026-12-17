"""源码编码自检：文件必须是**无 BOM 的 UTF-8**。

为什么值得单独一条检查：2026-11-10 的美术升级里有 8 个 `.vue` 被编辑器存成了
UTF-8 with BOM。这类改动不会让任何测试变红——Vite 能编译、`vue-tsc` 也能过，
但 `git diff` 会把整个文件当成改动首行，`<script setup>` 前面多出的三字节还会
让按行首匹配的工具（`grep '^<script'`、部分 lint 规则）静默失效。

第二条规则是严格 UTF-8 解码：中文 Windows 上编辑器以 ACP(936) 写出的文件，
在他人机器上读出来是乱码，而 TypeScript 会照常编译，只有肉眼看得见。
这里只做「能被严格 UTF-8 解开」这一件事，不做编码猜测（见 D25）。

用法：

    python scripts/check_source_encoding.py           # 人看
    python scripts/check_source_encoding.py --json    # 机器读

退出码：0 = 没有 error；1 = 有 error。
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parent.parent

#: 参与检查的目录与后缀。刻意不扫 node_modules、target、build 与证据目录。
SCAN_ROOTS = ("src", "tests", "scripts", "docs")
SCAN_SUFFIXES = {".vue", ".ts", ".mts", ".js", ".mjs", ".css", ".py", ".md"}
SKIP_PARTS = {"node_modules", "target", "build", ".venv-speech", "__pycache__", "evidence"}

#: UTF-8 BOM 的字节
BOM = b"\xef\xbb\xbf"


def inspect_bytes(name: str, data: bytes) -> list[dict]:
    """对单个文件的字节做判定，返回 issue 列表（纯函数，便于单测）。"""
    issues: list[dict] = []
    if data.startswith(BOM):
        issues.append({"file": name, "code": "bom", "detail": "文件以 UTF-8 BOM 开头"})
    try:
        data.decode("utf-8")
    except UnicodeDecodeError as exc:
        issues.append(
            {
                "file": name,
                "code": "not_utf8",
                "detail": f"第 {exc.start} 字节起不是合法 UTF-8（疑似 ACP/GBK 写出）",
            }
        )
    return issues


def collect(root: Path) -> list[Path]:
    files: list[Path] = []
    for name in SCAN_ROOTS:
        base = root / name
        if not base.is_dir():
            continue
        for path in base.rglob("*"):
            if not path.is_file() or path.suffix.lower() not in SCAN_SUFFIXES:
                continue
            if SKIP_PARTS & set(path.parts):
                continue
            files.append(path)
    return sorted(files)


def scan(root: Path) -> dict:
    files = collect(root)
    issues: list[dict] = []
    for path in files:
        issues.extend(inspect_bytes(path.relative_to(root).as_posix(), path.read_bytes()))
    return {"scannedFiles": len(files), "issues": issues}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="检查源码是否为无 BOM 的 UTF-8")
    parser.add_argument("--json", action="store_true", help="输出 JSON")
    args = parser.parse_args(argv)

    result = scan(ROOT)
    if args.json:
        print(json.dumps(result, ensure_ascii=False, indent=2))
    else:
        for item in result["issues"]:
            print(f"[error] {item['file']}  {item['code']}  {item['detail']}")
        print(f"{len(result['issues'])} error；扫了 {result['scannedFiles']} 个文本文件")
    return 0 if not result["issues"] else 1


if __name__ == "__main__":
    sys.exit(main())
