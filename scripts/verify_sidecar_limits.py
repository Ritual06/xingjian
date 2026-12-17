"""N4.1b 边界矩阵驱动：跑 Rust 侧 `sidecar_limits_*`（含故障注入），产出证据。

为什么要一个 Python 驱动而不是直接 `cargo test`：
- 需要把每个用例的**真实耗时**、关键计数解析成结构化证据；
- 需要在测试进程退出后检查**有没有残留的 fake sidecar 进程**，Rust 测试内看不到全局；
- 需要在坏路径上仍然记录 commit/dirty/环境，保证证据可追溯。

用法：
    python scripts/verify_sidecar_limits.py
    python scripts/verify_sidecar_limits.py --keep-going   # 用例失败也继续（默认即继续，仅影响退出码）
"""
from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FAKE = ROOT / "scripts" / "fixtures" / "fake_sidecar.py"
TEST_FILTER = "sidecar_limits"


def python_for_fake() -> Path:
    """优先用隔离的语音 venv；没有就用当前解释器（fake 只用标准库）。"""
    venv = ROOT / ".venv-speech" / "Scripts" / "python.exe"
    return venv if venv.is_file() else Path(sys.executable)


def leftover_fake_processes() -> list[int]:
    """列出命令行里带 fake_sidecar.py 的 Python 进程（测试后必须为 0）。"""
    script = (
        "Get-CimInstance Win32_Process -Filter \"Name='python.exe' or Name='pythonw.exe'\" | "
        "Where-Object { $_.CommandLine -like '*fake_sidecar.py*' } | "
        "ForEach-Object { $_.ProcessId }"
    )
    powershell = shutil.which("powershell") or "powershell"
    try:
        out = subprocess.run(
            [powershell, "-NoProfile", "-NonInteractive", "-Command", script],
            capture_output=True,
            timeout=30,
        ).stdout.decode("utf-8", "replace")
    except (OSError, subprocess.SubprocessError):
        return []
    return [int(tok) for tok in out.split() if tok.strip().isdigit()]


def parse_cases(text: str) -> list[dict]:
    cases = []
    for line in text.splitlines():
        # --nocapture 会把 println 拼在 "test <name> ... " 同一行，不能只认行首
        marker = line.find("CASE|")
        if marker < 0:
            continue
        parts = line[marker:].split("|", 4)
        if len(parts) < 5:
            continue
        _, name, elapsed, status, detail = parts
        cases.append(
            {
                "case": name,
                "elapsedMs": int(elapsed),
                "status": status,
                "detail": detail.strip(),
            }
        )
    return cases


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--timeout", type=int, default=600)
    args = parser.parse_args()

    if not FAKE.is_file():
        print(f"缺少故障注入脚本：{FAKE}")
        return 2

    python = python_for_fake()
    before = leftover_fake_processes()

    env = {
        **os.environ,
        "QDC_FAKE_PYTHON": str(python),
        "QDC_FAKE_SIDECAR": str(FAKE),
        "RUST_BACKTRACE": "0",
    }
    cargo = shutil.which("cargo") or str(Path.home() / ".cargo" / "bin" / "cargo.exe")
    started = dt.datetime.now(dt.timezone(dt.timedelta(hours=8)))

    proc = subprocess.run(
        [
            cargo,
            "test",
            "--locked",
            "--offline",
            TEST_FILTER,
            "--",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ],
        cwd=ROOT / "src-tauri",
        env=env,
        capture_output=True,
        timeout=args.timeout,
    )
    text = (proc.stdout + proc.stderr).decode("utf-8", "replace")
    cases = parse_cases(text)
    after = leftover_fake_processes()

    failed = [case["case"] for case in cases if case["status"] != "pass"]
    # 进程残留是硬失败：即使所有断言通过，也必须证明没留下孤儿
    clean = not after and not before
    ok = not failed and len(cases) >= 8 and clean

    commit = subprocess.run(
        ["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True
    ).stdout.decode().strip()
    dirty = bool(
        subprocess.run(
            ["git", "status", "--porcelain", "--", ".", ":!docs/evidence"],
            cwd=ROOT,
            capture_output=True,
        ).stdout.strip()
    )

    payload = {
        "caseId": "N4-SIDECAR-LIMITS",
        "commit": commit,
        "dirtyWorktree": dirty,
        "ranAt": started.isoformat(timespec="seconds"),
        "environment": {
            "os": sys.platform,
            "python": str(python),
            "fakeSidecar": str(FAKE),
            "layer": "Rust supervisor + 真实子进程（故障注入替身）",
            "testThreads": 1,
        },
        "expected": "无换行洪水/响应洪泛/错误 id/并发 health/连续超时/重复 force/退出回收 均在预算内结束，且不留子进程",
        "actual": (
            f"用例 {len(cases)} 个，失败 {failed or '无'}；"
            f"测试后残留 fake sidecar 进程 {after or '无'}（跑前 {before or '无'}）；"
            f"cargo exit={proc.returncode}"
        ),
        "status": "pass" if ok else "fail",
        "evidencePaths": ["result.json", "cargo-test.log"],
        "notes": (
            "故障注入由 scripts/fixtures/fake_sidecar.py 提供，不属于产品代码；"
            "本轮不覆盖真实麦克风、TTS 与安装包形态。"
        ),
        "cases": cases,
        "leftoverPids": after,
        "cargoExitCode": proc.returncode,
        "cargoTestSeconds": None,
    }

    out = ROOT / "docs" / "evidence" / started.strftime("%Y-%m-%d") / started.strftime(
        "N4-SIDECAR-LIMITS-%Y%m%dT%H%M%S"
    )
    out.mkdir(parents=True, exist_ok=False)
    (out / "cargo-test.log").write_text(text, encoding="utf-8")
    (out / "result.json").write_text(
        json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8"
    )

    for case in cases:
        print(f"{case['status']:4} {case['case']:22} {case['elapsedMs']:>5}ms  {case['detail']}")
    if not cases:
        print(text[-2000:])
    print(f"残留 fake sidecar：{after or '无'}（跑前 {before or '无'}）")
    print(f"status={payload['status']} 证据：{out.relative_to(ROOT)}")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
