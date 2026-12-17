"""N4.1/N4.2 真实进程端到端：用 .venv-speech 拉起 speech-sidecar，按 NDJSON 协议对话。

覆盖的不是「函数能不能调」，而是**宿主会遇到的真实失败面**：
握手版本、正常转写、未知方法、缺参数、协议版本不匹配、重复 id、超长行、
非 JSON、畸形输入之后进程是否还活着、关闭 stdin 后是否在预算内退出。

默认还会跑 Rust 宿主侧那条 `#[ignore]` 联调用例（真实 spawn + 握手 + 转写），
把「Rust supervisor 能不能带起 Python sidecar」也记进同一份证据；
`--no-host` 可跳过（例如机器上没有编译环境）。

用法：
    python scripts/verify_speech_sidecar.py
    python scripts/verify_speech_sidecar.py --wav <自定义 16k 单声道 wav> --no-host
"""
from __future__ import annotations

import argparse
import datetime as dt
import json
import shutil
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PYTHON = ROOT / ".venv-speech" / "Scripts" / "python.exe"
SIDECAR = ROOT / "backend" / "speech" / "main.py"
MODEL_DIR = ROOT / ".models" / "sherpa-onnx-paraformer-zh-small-2024-03-09"
DEFAULT_WAV = MODEL_DIR / "test_wavs" / "0.wav"
SHUTDOWN_BUDGET_S = 5.0


class Client:
    """最小 NDJSON 客户端：只做这一份协议，不引入第三方依赖。"""

    def __init__(self, argv: list[str]) -> None:
        self.proc = subprocess.Popen(
            argv,
            cwd=str(ROOT),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        self.seq = 0

    def send_raw(self, line: str) -> None:
        assert self.proc.stdin is not None
        self.proc.stdin.write((line + "\n").encode("utf-8"))
        self.proc.stdin.flush()

    def read(self, timeout: float = 30.0) -> dict:
        assert self.proc.stdout is not None
        started = time.monotonic()
        # readline 阻塞且没有超时参数；sidecar 正常都很短，超时由外层进程超时兜底。
        raw = self.proc.stdout.readline()
        elapsed = round((time.monotonic() - started) * 1000)
        if not raw:
            raise RuntimeError("stdout 已关闭，没有响应")
        try:
            payload = json.loads(raw.decode("utf-8", "replace"))
        except json.JSONDecodeError as exc:
            raise RuntimeError(f"响应不是 JSON：{raw[:200]!r}（{exc}）") from exc
        payload["_elapsedMs"] = elapsed
        return payload

    def call(self, method: str, params: dict | None = None, **extra) -> dict:
        self.seq += 1
        request_id = f"e2e-{self.seq}"
        message = {"id": request_id, "method": method, "params": params or {}, **extra}
        self.send_raw(json.dumps(message, ensure_ascii=False))
        reply = self.read()
        if reply.get("id") != request_id:
            raise RuntimeError(f"响应 id 不匹配：期望 {request_id}，收到 {reply.get('id')}")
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
        elapsed = round((time.monotonic() - started) * 1000)
        stderr = ""
        if self.proc.stderr is not None:
            stderr = self.proc.stderr.read().decode("utf-8", "replace")
        return {"exitCode": code, "elapsedMs": elapsed, "stderrTail": stderr[-800:]}


def case(case_id: str, expectation: str, fn) -> dict:
    started = time.monotonic()
    try:
        detail = fn()
        ok = bool(detail.pop("ok", True))
        error = ""
    except Exception as exc:  # noqa: BLE001 - 失败要进证据，不能让脚本中断
        detail, ok, error = {}, False, f"{type(exc).__name__}: {exc}"
    elapsed = round((time.monotonic() - started) * 1000)
    return {
        "case": case_id,
        "expectation": expectation,
        "status": "pass" if ok else "fail",
        "elapsedMs": elapsed,
        "error": error,
        **detail,
    }


def rust_host_case() -> dict:
    """Rust 宿主侧联调：真实 spawn + 握手 + 转写，验证 supervisor 本身（而非 Python 直连）。"""
    cargo = shutil.which("cargo") or str(Path.home() / ".cargo" / "bin" / "cargo.exe")
    started = time.monotonic()
    transcript = ""
    try:
        proc = subprocess.run(
            [
                cargo,
                "test",
                "--locked",
                "--offline",
                "real_sidecar",
                "--",
                "--ignored",
                "--nocapture",
            ],
            cwd=ROOT / "src-tauri",
            capture_output=True,
            timeout=900,
        )
        text = (proc.stdout + proc.stderr).decode("utf-8", "replace")
        ok = proc.returncode == 0 and "1 passed" in text
        error = "" if ok else text[-600:]
        for line in text.splitlines():
            if line.startswith("转写：") or "模型未就绪" in line:
                transcript = line.strip()
    except Exception as exc:  # noqa: BLE001 - 编译环境缺失要进证据而不是中断
        ok, error = False, f"{type(exc).__name__}: {exc}"

    return {
        "case": "RUST-HOST",
        "expectation": "Rust supervisor 拉起真实 sidecar：握手通过、协议版本一致、WAV 转写有文本",
        "status": "pass" if ok else "fail",
        "elapsedMs": round((time.monotonic() - started) * 1000),
        "error": error,
        "transcript": transcript,
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--wav", default=str(DEFAULT_WAV))
    parser.add_argument(
        "--no-host",
        action="store_true",
        help="跳过 Rust 宿主侧的 ignore 联调用例（没有编译环境时使用）",
    )
    args = parser.parse_args()

    if not PYTHON.is_file():
        print(f"缺少 .venv-speech：{PYTHON}")
        return 2
    if not SIDECAR.is_file():
        print(f"缺少 sidecar 入口：{SIDECAR}")
        return 2

    wav = Path(args.wav)
    client = Client([str(PYTHON), str(SIDECAR), "--model-dir", str(MODEL_DIR)])
    results: list[dict] = []

    def health() -> dict:
        reply = client.call("health")
        result = reply.get("result", {})
        return {
            "ok": bool(reply.get("ok"))
            and result.get("protocolVersion") == 1
            and isinstance(result.get("modelReady"), bool),
            "protocolVersion": result.get("protocolVersion"),
            "modelReady": result.get("modelReady"),
            "modelLoaded": result.get("modelLoaded"),
            "engineVersion": result.get("engineVersion"),
            "reason": result.get("reason"),
        }

    results.append(
        case("HEALTH", "health 返回 protocolVersion=1 与模型状态（不加载模型）", health)
    )

    def transcribe() -> dict:
        if not wav.is_file():
            raise FileNotFoundError(f"缺少测试音频：{wav}")
        reply = client.call("asr.transcribe", {"wav": str(wav)})
        result = reply.get("result", {})
        return {
            "ok": bool(reply.get("ok")) and bool(result.get("text")),
            "text": result.get("text"),
            "durationMs": result.get("durationMs"),
            "elapsedMs": result.get("elapsedMs"),
            "engine": result.get("engine"),
        }

    results.append(
        case("TRANSCRIBE", "真实 WAV → 非空文本，并回报耗时", transcribe)
    )

    def health_after_load() -> dict:
        result = client.call("health").get("result", {})
        return {
            "ok": result.get("modelLoaded") is True,
            "modelLoaded": result.get("modelLoaded"),
            "loadMs": result.get("loadMs"),
        }

    results.append(
        case("HEALTH-LOADED", "转写后 health 的 modelLoaded 转为 true", health_after_load)
    )

    def unknown_method() -> dict:
        reply = client.call("asr.nope")
        return {"ok": reply.get("ok") is False and bool(reply.get("error")), "error": reply.get("error")}

    results.append(case("UNKNOWN", "未知方法返回 ok=false，进程继续服务", unknown_method))

    def missing_param() -> dict:
        reply = client.call("asr.transcribe", {})
        return {"ok": reply.get("ok") is False and bool(reply.get("error")), "error": reply.get("error")}

    results.append(case("NO-PARAM", "缺少 wav 参数返回 ok=false", missing_param))

    def bad_version() -> dict:
        # 版本不匹配时 sidecar 在 parse 阶段就拒绝，拿不到 id，因此回 id=""。
        # 这正是协议约定的行为：无法归属的错误也要回一条，而不是静默丢包。
        client.send_raw(
            json.dumps({"id": "ver-1", "method": "health", "params": {}, "protocol": 999})
        )
        reply = client.read()
        return {
            "ok": reply.get("ok") is False and "协议版本" in (reply.get("error") or ""),
            "replyId": reply.get("id"),
            "error": reply.get("error"),
        }

    results.append(case("VERSION", "协议版本不匹配被拒绝", bad_version))

    def duplicate_id() -> dict:
        message = json.dumps({"id": "dup-1", "method": "health", "params": {}})
        client.send_raw(message)
        first = client.read()
        client.send_raw(message)
        second = client.read()
        return {
            "ok": first.get("ok") is True and second.get("ok") is False,
            "secondError": second.get("error"),
        }

    results.append(case("DUP-ID", "重复 id 第二次被拒绝", duplicate_id))

    def oversized() -> dict:
        client.send_raw(json.dumps({"id": "huge", "method": "health", "params": {"pad": "y" * (1 << 20)}}))
        reply = client.read()
        return {"ok": reply.get("ok") is False, "error": reply.get("error")}

    results.append(case("OVERSIZE", "超过 1 MiB 的行被拒绝而不是吃满内存", oversized))

    def malformed() -> dict:
        client.send_raw("not json at all")
        reply = client.read()
        return {
            "ok": reply.get("ok") is False and reply.get("id") == "",
            "error": reply.get("error"),
        }

    results.append(case("MALFORMED", "非 JSON 行回 ok=false 且 id 为空", malformed))

    def still_alive() -> dict:
        reply = client.call("health")
        return {"ok": reply.get("ok") is True, "protocolVersion": reply.get("result", {}).get("protocolVersion")}

    results.append(
        case("SURVIVED", "连续畸形输入后进程仍在服务（不崩、不错位）", still_alive)
    )

    shutdown = client.close()

    if not args.no_host:
        results.append(rust_host_case())

    failed = [r["case"] for r in results if r["status"] != "pass"]
    ok = not failed and shutdown["exitCode"] == 0
    now = dt.datetime.now(dt.timezone(dt.timedelta(hours=8)))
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
        "caseId": "N4-SIDECAR-E2E",
        "commit": commit,
        "dirtyWorktree": dirty,
        "ranAt": now.isoformat(timespec="seconds"),
        "environment": {
            "os": sys.platform,
            "python": str(PYTHON),
            "sidecar": str(SIDECAR),
            "modelDir": str(MODEL_DIR),
            "layer": "真实子进程 + NDJSON 协议；含 Rust 宿主 spawn 用例",
        },
        "expected": "握手/转写/错误语义/畸形输入全部按协议返回，进程不崩，关闭 stdin 后 5 秒内退出；Rust 宿主能真实拉起同一 sidecar 并完成转写",
        "actual": f"通过 {len(results) - len(failed)}/{len(results)}；失败项 {failed or '无'}；关闭 stdin 后 exit={shutdown['exitCode']}，用时 {shutdown['elapsedMs']}ms",
        "status": "pass" if ok else "fail",
        "evidencePaths": ["result.json"],
        "notes": "只验证文件转写与协议边界；麦克风采集（N4.3）、TTS（N4.4）、PyInstaller 打包、安装包内 sidecar 定位仍未做。",
        "wav": str(wav),
        "shutdown": shutdown,
        "cases": results,
    }

    out = ROOT / "docs/evidence" / now.strftime("%Y-%m-%d") / now.strftime(
        "N4-SIDECAR-E2E-%Y%m%dT%H%M%S"
    )
    out.mkdir(parents=True, exist_ok=False)
    (out / "result.json").write_text(
        json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8"
    )

    for item in results:
        print(f"{item['status']:4} {item['case']:14} {item['elapsedMs']:>6}ms {item.get('error', '')}")
    print(f"关闭 stdin：exit={shutdown['exitCode']}，{shutdown['elapsedMs']}ms")
    print(f"status={payload['status']} 证据：{out.relative_to(ROOT)}")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
