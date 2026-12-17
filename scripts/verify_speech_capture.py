"""N4.3 采集链路的**宿主层**证据：Rust 门面 + 打包产物，不碰真实麦克风。

与 `verify_capture_protocol.py` 的分工：
- 那个脚本验证「Python sidecar 的 NDJSON 协议」；
- 本脚本验证「Rust 侧能不能把这条链走通」，以及**打包产物是否真的带上了采集依赖**。

三个步骤都只读/不录音：
1. 打包产物 `--devices`：只枚举设备，证明 `_sounddevice_data`（PortAudio）确实打进了产物；
2. `real_sidecar_capture_session_with_fake_source`：注入 FakeCapture 跑
   listen → 幂等 → busy → status → stop(done) → 二次 stop(stale) → cancel；
3. `packaged_sidecar_handshake_from_resource_dir`：真实资源目录握手，
   断言 `microphoneAvailable=true` 且 `reason=missing_model`（产物默认不含模型）。

真实麦克风的录音质量、拔麦、权限拒绝都是**人工验收项**（N4.3-MIC），
本脚本不会打开输入流，也不会产生任何录音。

用法：python scripts/verify_speech_capture.py
"""
from __future__ import annotations

import datetime as dt
import hashlib
import json
import shutil
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CARGO = shutil.which("cargo") or str(Path.home() / ".cargo" / "bin" / "cargo.exe")
SIDECAR_DIR = ROOT / "src-tauri" / "resources" / "speech-sidecar"
SIDECAR_EXE = SIDECAR_DIR / "speech-sidecar.exe"


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def run(argv: list[str], cwd: Path, timeout: int = 900) -> dict:
    started = time.monotonic()
    try:
        proc = subprocess.run(argv, cwd=str(cwd), capture_output=True, timeout=timeout)
        code, out, err = proc.returncode, proc.stdout, proc.stderr
    except subprocess.TimeoutExpired as exc:
        code = 124
        out = exc.stdout or b""
        err = (exc.stderr or b"") + b"\nTIMEOUT"
    except OSError as exc:
        code = 127
        out, err = b"", str(exc).encode("utf-8")
    return {
        "exitCode": code,
        "elapsedMs": round((time.monotonic() - started) * 1000),
        "stdout": out.decode("utf-8", "replace"),
        "stderr": err.decode("utf-8", "replace"),
    }


def tail(text: str, limit: int = 1200) -> str:
    text = text.strip()
    return text[-limit:]


def main() -> int:
    if not SIDECAR_EXE.is_file():
        print(f"缺少打包产物：{SIDECAR_EXE}\n先运行 python scripts/build_speech_sidecar.py")
        return 2

    cases: list[dict] = []

    # 1. 打包产物能否枚举到输入设备（不打开输入流）
    devices = run([str(SIDECAR_EXE), "--devices"], ROOT, timeout=120)
    device_payload: dict = {}
    try:
        device_payload = json.loads(devices["stdout"].strip().splitlines()[-1])
    except (ValueError, IndexError):
        device_payload = {}
    input_count = device_payload.get("inputCount", 0)
    cases.append(
        {
            "case": "packaged_sidecar_sees_input_devices",
            "status": "pass" if devices["exitCode"] == 0 and input_count > 0 else "fail",
            "elapsedMs": devices["elapsedMs"],
            "inputCount": input_count,
            "defaultInput": device_payload.get("defaultInput"),
            "firstDevices": [d.get("name") for d in device_payload.get("inputs", [])[:3]],
            "detail": "只枚举设备，不打开输入流；证明 PortAudio 已打进产物",
            "output": tail(devices["stdout"]) if devices["exitCode"] != 0 else "",
            "error": tail(devices["stderr"]) if devices["exitCode"] != 0 else "",
        }
    )

    # 2. Rust 门面的会话链（FakeCapture 注入，不碰真实麦克风）
    capture = run(
        [CARGO, "test", "--locked", "--offline", "real_sidecar_capture_session_with_fake_source", "--", "--ignored", "--nocapture"],
        ROOT / "src-tauri",
    )
    cases.append(
        {
            "case": "rust_facade_capture_session_with_fake_source",
            "status": "pass" if capture["exitCode"] == 0 and "1 passed" in capture["stdout"] else "fail",
            "elapsedMs": capture["elapsedMs"],
            "detail": "listen → 幂等 → busy → status → stop(done) → 二次 stop(stale) → cancel",
            "output": tail(capture["stdout"]),
            "error": tail(capture["stderr"]) if capture["exitCode"] != 0 else "",
        }
    )

    # 3. 打包产物 + 资源解析 + 采集依赖
    packaged = run(
        [CARGO, "test", "--locked", "--offline", "packaged_sidecar_handshake_from_resource_dir", "--", "--ignored", "--nocapture"],
        ROOT / "src-tauri",
    )
    cases.append(
        {
            "case": "packaged_sidecar_handshake_and_mic_dependency",
            "status": "pass" if packaged["exitCode"] == 0 and "1 passed" in packaged["stdout"] else "fail",
            "elapsedMs": packaged["elapsedMs"],
            "detail": "onedir 定位 + cwd + 协议握手 + microphoneAvailable=true + reason=missing_model",
            "output": tail(packaged["stdout"]),
            "error": tail(packaged["stderr"]) if packaged["exitCode"] != 0 else "",
        }
    )

    failed = [c["case"] for c in cases if c["status"] != "pass"]
    now = dt.datetime.now(dt.timezone(dt.timedelta(hours=8)))
    commit = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True).stdout.decode().strip()
    dirty = bool(
        subprocess.run(
            ["git", "status", "--porcelain", "--", ".", ":!docs/evidence"], cwd=ROOT, capture_output=True
        ).stdout.strip()
    )

    payload = {
        "caseId": "N4-CAPTURE-HOST",
        "commit": commit,
        "dirtyWorktree": dirty,
        "ranAt": now.isoformat(timespec="seconds"),
        "environment": {
            "os": sys.platform,
            "cargo": CARGO,
            "sidecar": str(SIDECAR_EXE),
            "sidecarExeSha256": sha256(SIDECAR_EXE),
            "capture": "FakeCapture（注入）/ --devices（仅枚举）",
            "layer": "Rust 门面 + 打包产物（无真实录音）",
        },
        "expected": "打包产物能枚举输入设备；Rust 门面的 listen/stop/cancel 语义正确；产物带采集依赖",
        "actual": f"{len(cases) - len(failed)}/{len(cases)} 通过；失败 {failed or '无'}；输入设备 {input_count} 个",
        "status": "pass" if not failed else "fail",
        "evidencePaths": ["result.json"],
        "notes": (
            "真实麦克风录音（音质、延迟、拔麦、权限拒绝）仍是人工验收项 N4.3-MIC；"
            "FakeCapture 只证明会话协议与宿主门面接通，不代表录音可用。"
        ),
        "cases": cases,
    }

    out = ROOT / "docs" / "evidence" / now.strftime("%Y-%m-%d") / now.strftime("N4-CAPTURE-HOST-%Y%m%dT%H%M%S")
    out.mkdir(parents=True, exist_ok=False)
    (out / "result.json").write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")
    for case in cases:
        print(f"{case['status']:4} {case['case']:46} {case['elapsedMs']:>6}ms")
    print(f"status={payload['status']} 证据：{out.relative_to(ROOT)}")
    return 0 if not failed else 1


if __name__ == "__main__":
    sys.exit(main())
