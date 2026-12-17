"""N4.3 可取消采集协议端到端：真实 sidecar 进程 + 注入 FakeCapture（不碰真实麦克风）。

验证点（对应用户要求）：
- listen 立即返回、采集在后台（stop/cancel 不被阻塞）；
- listen → stop 返回会话状态（转写因 FakeCapture 输出非语音，可能 empty，但协议要通）；
- listen → cancel 丢弃、不转写；
- 重复 listen 同 id 幂等；不同 id 且活跃 → busy；
- 15s 上限（用很小 maxSeconds 注入验证超时路径）；
- 旧会话结果不覆盖新会话（sessionId 区分）；
- 关闭 stdin 后进程在预算内退出。

真实麦克风采集是**验收项**，这里用 FakeCapture 注入，不自行启动真实录音。

用法：
    python scripts/verify_capture_protocol.py              # 独立运行并写自己的证据目录
    python scripts/verify_capture_protocol.py --no-record  # 由 A00 基线调用：证据只记在 A00 里

退出码：0 全过 / 1 有用例失败 / 2 缺少 .venv-speech。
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
PYTHON = ROOT / ".venv-speech" / "Scripts" / "python.exe"
SIDECAR = ROOT / "backend" / "speech" / "main.py"
SHUTDOWN_BUDGET_S = 5.0


class Client:
    def __init__(self, argv: list[str], env: dict[str, str]) -> None:
        self.proc = subprocess.Popen(
            argv, cwd=str(ROOT), env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE
        )
        self.seq = 0

    def send_raw(self, line: str) -> None:
        assert self.proc.stdin is not None
        self.proc.stdin.write((line + "\n").encode("utf-8"))
        self.proc.stdin.flush()

    def read(self, timeout: float = 30.0) -> dict:
        assert self.proc.stdout is not None
        # 采集事件（emit_event，id="" 带 event 字段）与响应混在 stdout；
        # 只取「带 id 的响应」，事件行跳过。这正是 Rust classify 已处理的场景。
        while True:
            raw = self.proc.stdout.readline()
            if not raw:
                raise RuntimeError("stdout 关闭，没有响应")
            message = json.loads(raw.decode("utf-8", "replace"))
            if message.get("event"):
                continue  # 事件，不是响应
            return message

    def call(self, method: str, params: dict | None = None, **extra) -> dict:
        self.seq += 1
        request_id = f"c-{self.seq}"
        self.send_raw(json.dumps({"id": request_id, "method": method, "params": params or {}, **extra}, ensure_ascii=False))
        reply = self.read()
        assert reply.get("id") == request_id, f"响应 id 不匹配：{reply.get('id')} != {request_id}"
        return reply

    def close(self) -> dict:
        assert self.proc.stdin is not None
        self.proc.stdin.close()
        started = time.monotonic()
        try:
            code = self.proc.wait(timeout=SHUTDOWN_BUDGET_S)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            code = -1
        return {"exitCode": code, "elapsedMs": round((time.monotonic() - started) * 1000)}


def case(name: str, fn) -> dict:
    started = time.monotonic()
    try:
        detail = fn()
        ok = bool(detail.pop("ok", True))
        error = ""
    except Exception as exc:  # noqa: BLE001
        detail, ok, error = {}, False, f"{type(exc).__name__}: {exc}"
    return {"case": name, "status": "pass" if ok else "fail", "elapsedMs": round((time.monotonic() - started) * 1000), "error": error, **detail}


def main(argv: list[str] | None = None) -> int:
    import argparse

    parser = argparse.ArgumentParser(description="可取消采集协议端到端（FakeCapture）")
    parser.add_argument("--no-record", action="store_true", help="不写自己的证据目录（由 A00 汇总）")
    parser.add_argument("--sidecar-exe", type=Path, help="使用指定的发布版语音组件")
    args = parser.parse_args(argv)

    sidecar_exe = args.sidecar_exe.resolve() if args.sidecar_exe else None
    if sidecar_exe is not None and not sidecar_exe.is_file():
        print(f"找不到发布版语音组件：{sidecar_exe}")
        return 2
    if sidecar_exe is None and not PYTHON.is_file():
        print(f"缺少 .venv-speech：{PYTHON}")
        return 2

    env = {**os.environ, "QDC_CAPTURE_FAKE": "1"}
    command = [str(sidecar_exe)] if sidecar_exe else [str(PYTHON), str(SIDECAR)]
    client = Client([*command, "--model-dir", "nonexistent-for-protocol-test"], env)
    results: list[dict] = []

    def listen_stop() -> dict:
        listen = client.call("asr.listen", {"sessionId": "s1", "maxSeconds": 2})
        assert listen.get("ok") is True, listen
        started = listen["result"].get("started")
        time.sleep(0.2)
        stop = client.call("asr.stop", {"sessionId": "s1"})
        stop_result = stop.get("result") or {}
        # FakeCapture 输出锯齿波，转写可能 empty；关键是协议状态是 done，不报错
        return {
            "ok": started and stop_result.get("state") == "done",
            "state": stop_result.get("state"),
            "hasText": "text" in stop_result,
            "text": (stop_result.get("text") or "")[:40],
        }

    results.append(case("listen_stop", listen_stop))

    def listen_cancel() -> dict:
        listen = client.call("asr.listen", {"sessionId": "s2", "maxSeconds": 2})
        time.sleep(0.2)
        cancel = client.call("asr.cancel", {"sessionId": "s2"})
        cancel_result = cancel.get("result") or {}
        return {
            "ok": cancel_result.get("state") == "cancelled" and "text" not in cancel_result,
            "state": cancel_result.get("state"),
        }

    results.append(case("listen_cancel", listen_cancel))

    def duplicate_listen_idempotent() -> dict:
        client.call("asr.listen", {"sessionId": "s3", "maxSeconds": 3})
        second = client.call("asr.listen", {"sessionId": "s3", "maxSeconds": 3})
        second_result = second.get("result") or {}
        client.call("asr.cancel", {"sessionId": "s3"})
        return {"ok": second_result.get("started") is False and second_result.get("reason") == "已在采集", "reason": second_result.get("reason")}

    results.append(case("duplicate_listen_idempotent", duplicate_listen_idempotent))

    def busy_on_different_session() -> dict:
        client.call("asr.listen", {"sessionId": "s4", "maxSeconds": 3})
        second = client.call("asr.listen", {"sessionId": "s5", "maxSeconds": 3})
        second_result = second.get("result") or {}
        client.call("asr.cancel", {"sessionId": "s4"})
        return {"ok": second_result.get("started") is False and second_result.get("reason") == "busy", "activeSessionId": second_result.get("activeSessionId")}

    results.append(case("busy_on_different_session", busy_on_different_session))

    def status_reports_capturing() -> dict:
        client.call("asr.listen", {"sessionId": "s6", "maxSeconds": 3})
        status = client.call("asr.status")
        status_result = status.get("result") or {}
        capturing = status_result.get("capturing")
        client.call("asr.cancel", {"sessionId": "s6"})
        return {"ok": capturing is True, "session": (status_result.get("session") or {}).get("sessionId")}

    results.append(case("status_reports_capturing", status_reports_capturing))

    def stale_stop_unknown_session() -> dict:
        stop = client.call("asr.stop", {"sessionId": "nonexistent"})
        result = stop.get("result") or {}
        return {"ok": result.get("state") == "stale", "state": result.get("state")}

    results.append(case("stale_stop_unknown_session", stale_stop_unknown_session))

    def missing_session_id_rejected() -> dict:
        listen = client.call("asr.listen", {})
        return {"ok": listen.get("ok") is False and "sessionId" in (listen.get("error") or ""), "error": listen.get("error")}

    results.append(case("missing_session_id_rejected", missing_session_id_rejected))

    def timeout_auto_finishes() -> dict:
        listen = client.call("asr.listen", {"sessionId": "s7", "maxSeconds": 0.3})
        time.sleep(0.6)
        status = client.call("asr.status")
        capturing = (status.get("result") or {}).get("capturing")
        return {"ok": capturing is False, "stillCapturing": capturing}

    results.append(case("timeout_auto_finishes", timeout_auto_finishes))

    shutdown = client.close()
    results.append({
        "case": "clean_exit",
        "status": "pass" if shutdown["exitCode"] == 0 else "fail",
        "elapsedMs": shutdown["elapsedMs"],
        "error": "",
        "exitCode": shutdown["exitCode"],
    })

    failed = [r["case"] for r in results if r["status"] != "pass"]
    now = dt.datetime.now(dt.timezone(dt.timedelta(hours=8)))
    commit = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True).stdout.decode().strip()
    dirty = bool(subprocess.run(["git", "status", "--porcelain", "--", ".", ":!docs/evidence"], cwd=ROOT, capture_output=True).stdout.strip())

    payload = {
        "caseId": "N4-CAPTURE-PROTOCOL",
        "commit": commit,
        "dirtyWorktree": dirty,
        "ranAt": now.isoformat(timespec="seconds"),
        "environment": {"os": sys.platform, "command": command, "capture": "FakeCapture（注入，不碰真实麦克风）", "layer": "真实子进程 + NDJSON 协议"},
        "expected": "listen 立即返回、stop/cancel 不阻塞；幂等/busy/超时/过期语义正确；关 stdin 后退出",
        "actual": f"{len(results) - len(failed)}/{len(results)} 通过；失败 {failed or '无'}；关 stdin exit={shutdown['exitCode']}",
        "status": "pass" if not failed else "fail",
        "evidencePaths": ["result.json"],
        "notes": "真实麦克风采集是验收项，本脚本用 FakeCapture 注入，不自行启动真实录音。转写文本因锯齿波可能是 empty，但协议状态必须正确。",
        "cases": results,
    }

    for r in results:
        print(f"{r['status']:4} {r['case']:28} {r['elapsedMs']:>5}ms  {r.get('error') or ''}")

    if not args.no_record:
        out = ROOT / "docs" / "evidence" / now.strftime("%Y-%m-%d") / now.strftime("N4-CAPTURE-PROTOCOL-%Y%m%dT%H%M%S")
        out.mkdir(parents=True, exist_ok=False)
        (out / "result.json").write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")
        print(f"status={payload['status']} 证据：{out.relative_to(ROOT)}")
    else:
        print(f"status={payload['status']}（--no-record：证据由调用方汇总）")

    # 供 A00 解析用例数：格式固定，改动时同步 scripts/verify.py 的正则
    print(f"Ran {len(results)} checks, {len(failed)} failed")
    return 0 if not failed else 1


if __name__ == "__main__":
    sys.exit(main())
