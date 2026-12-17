"""Everything CLI 测试工具（阶段 5 验收用）。

用法：
    python scripts/archive/everything_legacy.py "人工智能数学" -n 10
    python scripts/archive/everything_legacy.py "人工智能数学" --es "C:/Program Files/Everything/es.exe"
"""
from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
from datetime import datetime
from pathlib import Path


def resolve_es(configured: str | None) -> str | None:
    if configured:
        p = Path(configured)
        if p.is_file():
            return str(p)
    return shutil.which("es.exe")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("query")
    ap.add_argument("-n", "--limit", type=int, default=20)
    ap.add_argument("--es", default=None)
    args = ap.parse_args()

    es = resolve_es(args.es)
    if not es:
        print("未找到 es.exe：请安装 Everything，或通过 --es 指定完整路径", file=sys.stderr)
        return 2

    proc = subprocess.run(
        [es, "-n", str(args.limit), args.query],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if proc.returncode != 0:
        print(proc.stderr.strip() or f"es.exe 退出码 {proc.returncode}", file=sys.stderr)
        return 1

    hits = []
    for line in proc.stdout.splitlines():
        line = line.strip()
        if not line:
            continue
        path = Path(line)
        if not path.exists():
            # 索引过期：文件已移动或删除
            continue
        stat = path.stat()
        hits.append(
            {
                "name": path.name,
                "path": str(path),
                "extension": path.suffix.lstrip(".").lower(),
                "kind": "folder" if path.is_dir() else "file",
                "sizeBytes": None if path.is_dir() else stat.st_size,
                "modifiedAt": datetime.fromtimestamp(stat.st_mtime).isoformat(timespec="seconds"),
            }
        )

    print(json.dumps(hits, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
