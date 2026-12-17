#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""Everything 只读诊断：按固定间隔记录客户端是否存活、IPC 是否可用、查询延迟。

只观察，不重启客户端、不改配置——重启会把「客户端被谁结束」的证据一起抹掉。

用法：
    python scripts/diag_everything.py --seconds 600 --interval 1 \\
        --out docs/evidence/<日期>/W2-DIAG-01/diag.csv

输出列（CSV，UTF-8）：
    ts, client_pid, ipc_ok, exit_code, latency_ms, first_line

判定：
    client_pid 为空      → 客户端进程不在（只装了服务也会是这样）
    exit_code = 8        → 客户端在但 IPC 窗口找不到（启动中/多实例）
    exit_code = 0 且 ipc → 正常
    latency 持续升高     → 索引重建或磁盘压力
"""

import argparse
import csv
import os
import subprocess
import sys
import time
from datetime import datetime

ES_DEFAULT = os.path.join(os.environ.get("LOCALAPPDATA", ""), "Programs", "EverythingCLI", "es.exe")


def client_pids():
    out = subprocess.run(
        ["tasklist", "/FI", "IMAGENAME eq Everything.exe", "/FO", "CSV", "/NH"],
        capture_output=True, text=True, encoding="mbcs", errors="replace",
    ).stdout
    pids = []
    for line in out.splitlines():
        parts = [p.strip('"') for p in line.split('","')]
        # 服务实例的会话名是 Services，不算交互客户端
        if len(parts) >= 3 and parts[0].lower() == "everything.exe" and parts[2].lower() != "services":
            pids.append(parts[1])
    return pids


def probe(es, query="desktop.ini"):
    started = time.perf_counter()
    proc = subprocess.run(
        [es, "-n", "1", query],
        capture_output=True,
    )
    latency = (time.perf_counter() - started) * 1000
    stdout = proc.stdout.decode("utf-8", errors="replace").strip()
    stderr = proc.stderr.decode("utf-8", errors="replace").strip()
    first = (stdout or stderr).splitlines()[0] if (stdout or stderr) else ""
    return proc.returncode, round(latency, 1), first, bool(stdout)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--seconds", type=int, default=600)
    ap.add_argument("--interval", type=float, default=1.0)
    ap.add_argument("--es", default=ES_DEFAULT)
    ap.add_argument("--out", default="")
    args = ap.parse_args()

    if not os.path.isfile(args.es):
        print(f"找不到 es.exe：{args.es}", file=sys.stderr)
        return 2

    rows = []
    ok = 0
    first_absent = None
    deadline = time.time() + args.seconds
    while time.time() < deadline:
        pids = client_pids()
        code, latency, first, has_out = probe(args.es)
        ts = datetime.now().strftime("%Y-%m-%d %H:%M:%S")
        ipc_ok = code == 0 and has_out
        if ipc_ok:
            ok += 1
        if not pids and first_absent is None:
            first_absent = ts
        row = [ts, "|".join(pids), int(ipc_ok), code, latency, first[:160]]
        rows.append(row)
        print(",".join(str(c) for c in row), flush=True)
        time.sleep(max(0.0, args.interval - 0.0))

    if args.out:
        os.makedirs(os.path.dirname(args.out) or ".", exist_ok=True)
        with open(args.out, "w", newline="", encoding="utf-8-sig") as f:
            w = csv.writer(f)
            w.writerow(["ts", "client_pid", "ipc_ok", "exit_code", "latency_ms", "first_line"])
            w.writerows(rows)

    lat = [r[4] for r in rows]
    if not lat:
        print("没有采集到样本")
        return 1
    print(
        f"\n汇总：样本 {len(rows)}，IPC 成功 {ok}，"
        f"延迟 min/avg/max = {min(lat):.1f}/{sum(lat)/len(lat):.1f}/{max(lat):.1f} ms，"
        f"客户端缺失首次出现：{first_absent or '未出现'}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
