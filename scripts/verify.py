"""无需 npm/bash 的本地基线检查；只运行构建与测试，不启动客户端或模型。"""
from __future__ import annotations

import datetime as dt
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parent.parent


def capture(*args: str) -> str:
    try:
        return subprocess.check_output(args, cwd=ROOT, stderr=subprocess.STDOUT).decode("utf-8", "replace").strip()
    except (OSError, subprocess.CalledProcessError):
        return "unknown"


def main() -> int:
    now = dt.datetime.now(dt.timezone(dt.timedelta(hours=8)))
    out = ROOT / "docs" / "evidence" / now.strftime("%Y-%m-%d") / now.strftime("A00-verify-%Y%m%dT%H%M%S%f")
    out.mkdir(parents=True, exist_ok=False)
    env = {**os.environ, "NO_COLOR": "1", "CARGO_TERM_COLOR": "never"}
    env.pop("FORCE_COLOR", None)
    node = shutil.which("node") or "node"
    cargo = shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo.exe")
    specs = [
        ("A01", "TypeScript 类型检查", ROOT, [node, "node_modules/vue-tsc/bin/vue-tsc.js", "--noEmit"]),
        ("A02", "前端生产构建", ROOT, [node, "node_modules/vite/bin/vite.js", "build"]),
        ("A03", "前端单元测试", ROOT, [node, "node_modules/vitest/vitest.mjs", "run"]),
        ("A04", "Rust 单元测试", ROOT / "src-tauri", [cargo, "test", "--locked", "--offline"]),
        # sidecar 协议是纯 stdlib，不依赖 sherpa-onnx，可以进基线
        ("A06", "Sidecar 协议单测", ROOT, [sys.executable, "-m", "unittest", "backend.common.test_protocol"]),
        # speech sidecar 的 WAV 校验/健康映射/协议版本，同样只用标准库
        ("A07", "语音 sidecar 单测", ROOT, [sys.executable, "-m", "unittest", "backend.speech.test_speech"]),
        # 可取消采集会话（N4.3）：纯内存 FakeCapture，不碰真实麦克风
        ("A08", "采集会话单测", ROOT, [sys.executable, "-m", "unittest", "backend.speech.test_capture"]),
        # 维护脚本的纯函数（性能采样器解析/归一/分段/判定、依赖归类）：
        # 只测算术与口径，不启动应用、不采真实显存、不写证据目录
        ("A10", "脚本纯函数单测", ROOT, [sys.executable, "-m", "unittest", "discover", "-s", "scripts", "-p", "test_*.py"]),
        # Q10：运行时依赖与验证工具不许混放（puppeteer-core 曾被写进 dependencies）
        ("A11", "依赖归类检查", ROOT, [sys.executable, "scripts/check_dependency_hygiene.py"]),
        # 2026-11-10：编辑器把 8 个 .vue 存成 UTF-8 with BOM，不红任何测试，只有 diff 变脏
        ("A12", "源码编码检查", ROOT, [sys.executable, "scripts/check_source_encoding.py"]),
    ]
    # A09：真实 sidecar 子进程 + FakeCapture 的协议端到端（不碰真实麦克风）。
    # 依赖 .venv-speech，因此缺环境时记 not-run 而不是 fail——它是本地基线，不是可移植套件。
    venv_py = ROOT / ".venv-speech" / "Scripts" / "python.exe"
    if venv_py.is_file():
        specs.append(
            (
                "A09",
                "采集协议端到端（sidecar 子进程 + FakeCapture）",
                ROOT,
                [sys.executable, "scripts/verify_capture_protocol.py", "--no-record"],
            )
        )
    fixture = os.environ.get("QDC_LONGPATH_FIXTURE")
    if fixture:
        specs.append(("A05", "长路径夹具", ROOT / "src-tauri", [cargo, "test", "--locked", "--offline", "long_path_fixture_hit", "--", "--ignored"]))
    cases = []
    for case_id, name, cwd, argv in specs:
        print(f"检查 {case_id}：{name}", flush=True)
        started = time.monotonic()
        log = out / f"{case_id}.log"
        try:
            proc = subprocess.run(argv, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=900)
            raw, code = proc.stdout, proc.returncode
        except subprocess.TimeoutExpired as exc:
            raw, code = (exc.stdout or b"") + b"\nCHECK TIMEOUT\n", 124
        except OSError as exc:
            raw, code = str(exc).encode("utf-8"), 127
        text = re.sub(r"\x1b\[[0-9;]*m", "", raw.decode("utf-8", "replace"))
        log.write_text(text, encoding="utf-8")
        frontend = re.search(r"Tests\s+(\d+) passed", text)
        rust = re.search(r"test result: ok\. (\d+) passed; \d+ failed; (\d+) ignored", text)
        unittest_count = re.search(r"Ran (\d+) tests?", text)
        check_count = re.search(r"Ran (\d+) checks, (\d+) failed", text)
        status = "pass" if code == 0 else "fail"
        # ignored 夹具不能因 0 个匹配用例而误报通过。
        if case_id == "A05" and (not rust or int(rust[1]) != 1):
            status = "fail"
        item = {"caseId": case_id, "name": name, "status": status, "exitCode": code,
                "command": argv[1:], "actual": f"exit={code}", "log": log.name,
                "durationSeconds": round(time.monotonic() - started, 2)}
        if frontend:
            item["passedTests"] = int(frontend[1])
        if rust:
            item["passedTests"], item["ignoredTests"] = int(rust[1]), int(rust[2])
        if unittest_count:
            item["passedTests"] = int(unittest_count[1])
        if check_count:
            item["passedTests"] = int(check_count[1]) - int(check_count[2])
            item["failedTests"] = int(check_count[2])
            # 脚本自己会以 0 退出即使用例失败？不会——但计数不符时也不能算过
            if int(check_count[2]) != 0:
                status = "fail"
                item["status"] = "fail"
        cases.append(item)
        print(f"  {status}，{item['durationSeconds']} 秒", flush=True)
        if status == "fail":
            print("\n".join(text.splitlines()[-12:]), flush=True)
    if not fixture:
        cases.append({"caseId": "A05", "status": "not-run", "actual": "未设置 QDC_LONGPATH_FIXTURE，不计为通过"})
    if not venv_py.is_file():
        cases.append({"caseId": "A09", "status": "not-run", "actual": "缺少 .venv-speech，协议端到端未执行"})
    tracked = subprocess.check_output(["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z"], cwd=ROOT).decode("utf-8").split("\0")
    fingerprints = {}
    for rel in tracked:
        path = ROOT / rel
        if rel and path.is_file() and not rel.startswith("docs/evidence/"):
            fingerprints[rel] = hashlib.sha256(path.read_bytes()).hexdigest()
    (out / "tracked-files.sha256.json").write_text(json.dumps(fingerprints, ensure_ascii=False, indent=2), encoding="utf-8")
    failed = sum(c["status"] == "fail" for c in cases)
    result = {
        "schemaVersion": 1, "caseId": "A00-verify", "commit": capture("git", "rev-parse", "HEAD"),
        "dirtyWorktree": bool(capture("git", "status", "--porcelain", "--", ".", ":!docs/evidence")),
        "ranAt": now.isoformat(), "environment": {"os": sys.platform, "node": capture(node, "--version"), "cargo": capture(cargo, "--version"), "python": sys.version.split()[0]},
        "status": "fail" if failed else "pass", "scope": "自动检查；不代表第三方端到端、性能或发布验收",
        "totals": {"frontendTests": next((c.get("passedTests", 0) for c in cases if c["caseId"] == "A03"), 0),
                   "rustTests": next((c.get("passedTests", 0) for c in cases if c["caseId"] == "A04"), 0),
                   "protocolTests": next((c.get("passedTests", 0) for c in cases if c["caseId"] == "A06"), 0),
                   "speechTests": next((c.get("passedTests", 0) for c in cases if c["caseId"] == "A07"), 0),
                   "captureTests": next((c.get("passedTests", 0) for c in cases if c["caseId"] == "A08"), 0),
                   "scriptUnitTests": next((c.get("passedTests", 0) for c in cases if c["caseId"] == "A10"), 0),
                   "captureProtocolChecks": next((c.get("passedTests", 0) for c in cases if c["caseId"] == "A09"), 0),
                   "failedChecks": failed, "notRunChecks": sum(c["status"] == "not-run" for c in cases)},
        "cases": cases, "evidencePaths": [c["log"] for c in cases if "log" in c] + ["tracked-files.sha256.json"],
    }
    (out / "result.json").write_text(json.dumps(result, ensure_ascii=False, indent=2), encoding="utf-8")
    print(f"结果：{result['status']}；证据：{out.relative_to(ROOT)}", flush=True)
    return int(bool(failed))


if __name__ == "__main__":
    raise SystemExit(main())
