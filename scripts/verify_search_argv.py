"""Q01 参数隔离的真机只读验证。

只做两件事：用真实 es.exe 跑**只读查询**、记录 Everything 进程是否存活。
不做任何 `-exit` / `-reindex` / `-save-settings` 之类会改客户端状态的操作：
探测开关语义时用的是「不存在的开关」(`-zzprobe`)，它只会返回 Error 6。

用法：python scripts/verify_search_argv.py
"""
from __future__ import annotations

import datetime as dt
import json
import os
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ES = Path(os.environ.get("LOCALAPPDATA", "")) / "Programs/EverythingCLI/es.exe"
FIXTURE = Path.home() / "Desktop" / "qdc-argv-fixture"


def everything_pids() -> list[int]:
    out = subprocess.run(
        ["tasklist", "/FI", "IMAGENAME eq Everything.exe", "/FO", "CSV", "/NH"],
        capture_output=True,
    ).stdout.decode("mbcs", "replace")
    pids = []
    for line in out.splitlines():
        line = line.strip().strip('"')
        if not line or line.startswith("INFO"):
            continue
        parts = [p.strip('"') for p in line.split('","')]
        if len(parts) > 1 and parts[0].lower() == "everything.exe":
            pids.append(int(parts[1]))
    return sorted(pids)


def run(args: list[str]) -> dict:
    started = time.monotonic()
    proc = subprocess.run([str(ES), "-n", "5", *args], capture_output=True, timeout=15)
    elapsed = round((time.monotonic() - started) * 1000)
    stdout = proc.stdout.decode("utf-8", "replace")
    stderr = proc.stderr.decode("mbcs", "replace")
    return {
        "argv": args,
        "exitCode": proc.returncode,
        "stdoutLines": [ln for ln in stdout.splitlines() if ln.strip()][:5],
        "stderr": stderr.strip()[:200],
        "elapsedMs": elapsed,
    }


def main() -> int:
    if not ES.is_file():
        print(f"找不到 es.exe：{ES}")
        return 2
    FIXTURE.mkdir(parents=True, exist_ok=True)
    for name in ("-exit.txt", "-zzprobe.txt", "invoice - 2020.txt", "会议纪要 - 备份.txt"):
        (FIXTURE / name).touch()
    time.sleep(2)  # 等索引追上

    before = everything_pids()
    cases = [
        # 未隔离：选项前缀被当成开关，等于「用户输入控制命令」的入口
        ("N1-ARGV-01", "raw-dash", ["-zzprobe.txt"], "switch-error"),
        # 隔离后：同一个词变成查询数据，能命中真实文件
        ("N1-ARGV-02", "escaped-dash", [r"\-zzprobe.txt"], "hit"),
        ("N1-ARGV-03", "escaped-exit-like", [r"\-exit.txt"], "hit"),
        ("N1-ARGV-04", "escaped-slash", [r"\/ad"], "search-ok"),
        # 普通词与 AND 语义不退化
        ("N1-ARGV-05", "plain-cjk", ["会议纪要"], "hit-any"),
        ("N1-ARGV-06", "and-two-terms", ["invoice", "2020.txt"], "hit"),
        ("N1-ARGV-07", "dash-inside-name", ["2020.txt"], "hit"),
    ]
    results = []
    for case_id, name, argv, expect in cases:
        r = run(argv)
        switch_error = "Unknown switch" in r["stderr"]
        r.update({
            "caseId": case_id,
            "case": name,
            "expected": expect,
            "hitFixture": any("qdc-argv-fixture" in ln for ln in r["stdoutLines"]),
            "searchExecuted": r["exitCode"] == 0 and not switch_error,
            "switchError": switch_error,
        })
        if expect == "switch-error":
            r["status"] = "pass" if switch_error and r["exitCode"] == 6 and not r["hitFixture"] else "fail"
        elif expect == "hit":
            r["status"] = "pass" if r["hitFixture"] else "fail"
        elif expect == "hit-any":
            # 中文旧夹具在 Documents 下，命中任意结果即可证明词没有被吞
            r["status"] = "pass" if r["exitCode"] == 0 and r["stdoutLines"] else "fail"
        else:  # search-ok：不要求命中，只要求没被当成开关
            r["status"] = "pass" if r["searchExecuted"] else "fail"
        results.append(r)
        print(f"{name:20s} exit={r['exitCode']} switchError={switch_error} "
              f"hit={r['hitFixture']} -> {r['status']}")

    time.sleep(0.5)
    after = everything_pids()
    failed = [c["case"] for c in results if c["status"] != "pass"]
    ok = not failed and before == after and bool(before)
    now = dt.datetime.now(dt.timezone(dt.timedelta(hours=8)))
    commit = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True).stdout.decode().strip()
    dirty = bool(subprocess.run(["git", "status", "--porcelain", "--", ".", ":!docs/evidence"],
                                cwd=ROOT, capture_output=True).stdout.strip())
    payload = {
        "caseId": "N1-ARGV",
        "commit": commit,
        "dirtyWorktree": dirty,
        "ranAt": now.isoformat(timespec="seconds"),
        "environment": {
            "os": sys.platform,
            "everythingCli": "1.1.0.27",
            "esPath": str(ES),
            "layer": "CLI（真实 es.exe + 真实索引）",
        },
        "expected": "未隔离的 - 前缀词被 es.exe 当成开关（不搜索）；加 \\ 前缀后同一词被当作查询数据命中真实文件；客户端进程不受影响",
        "actual": (
            "; ".join(
                f"{c['case']}(exit={c['exitCode']},switchErr={c['switchError']},hit={c['hitFixture']})={c['status']}"
                for c in results
            )
            + f"；Everything PID {before} → {after}；失败项 {failed or '无'}"
        ),
        "status": "pass" if ok else "fail",
        "evidencePaths": ["result.json"],
        "notes": "只读查询；未执行 -exit/-reindex/-save-settings，开关语义用不存在的开关 -zzprobe 探测。夹具位于桌面 qdc-argv-fixture，脚本每次重建。",
        "fixture": str(FIXTURE),
        "clientSurvived": before == after,
        "cases": results,
    }
    out = ROOT / "docs/evidence" / now.strftime("%Y-%m-%d") / now.strftime("N1-ARGV-%Y%m%dT%H%M%S")
    out.mkdir(parents=True, exist_ok=False)
    (out / "result.json").write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")
    print(f"客户端存活：{payload['clientSurvived']}（{before} → {after}）")
    print(f"status={payload['status']} 证据：{out.relative_to(ROOT)}")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
