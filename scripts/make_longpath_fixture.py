r"""构造 A05 长路径夹具，供 `QDC_LONGPATH_FIXTURE` 使用。

Windows 的常规 API 对超过 260 字符的路径会直接返回 FileNotFoundError，
因此创建和读取都必须带 `\\?\` 前缀。本脚本只碰 `%TEMP%` 下的专用目录，
不读写用户资料区。

用法：
    python scripts/make_longpath_fixture.py            # 创建并打印路径
    python scripts/make_longpath_fixture.py --levels 31
    python scripts/make_longpath_fixture.py --cleanup  # 删除夹具目录

设置环境变量后再跑自动基线，A05 才会真跑而不是记 not-run：
    QDC_LONGPATH_FIXTURE='<上面打印的路径>' python scripts/verify.py
"""

from __future__ import annotations

import argparse
import os
import shutil
import sys
import tempfile

DEFAULT_LEVELS = 31
LEAF_NAME = "深层报告.docx"
LONG_PREFIX = "\\\\?\\"


def fixture_root() -> str:
    return os.path.join(tempfile.gettempdir(), "qdc-longpath-fixture")


def as_long_path(path: str) -> str:
    r"""把普通绝对路径换成 `\\?\` 形式；已带前缀时原样返回。"""
    if path.startswith(LONG_PREFIX):
        return path
    return LONG_PREFIX + os.path.abspath(path)


def build(levels: int) -> str:
    """按层创建目录并写入叶子文件，返回带前缀的完整文件路径。"""
    current = as_long_path(fixture_root())
    os.makedirs(current, exist_ok=True)
    for index in range(1, levels + 1):
        current = os.path.join(current, f"第{index:02d}层目录")
        os.makedirs(current, exist_ok=True)
    target = os.path.join(current, LEAF_NAME)
    with open(target, "wb") as handle:
        handle.write(b"long path fixture")
    return target


def cleanup() -> None:
    root = as_long_path(fixture_root())
    if os.path.isdir(root):
        shutil.rmtree(root, ignore_errors=True)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="构造或清理 A05 长路径夹具")
    parser.add_argument("--levels", type=int, default=DEFAULT_LEVELS, help="目录层数")
    parser.add_argument("--cleanup", action="store_true", help="删除夹具目录后退出")
    args = parser.parse_args(argv)

    if args.cleanup:
        cleanup()
        print("已删除夹具目录: " + fixture_root())
        return 0

    target = build(args.levels)
    length = len(target)
    if not os.path.exists(target):
        print(f"夹具创建后仍不可见: {target}", file=sys.stderr)
        return 1
    print(target)
    print(f"# 长度 {length} 字符（>260 才真正压到长路径分支）", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
