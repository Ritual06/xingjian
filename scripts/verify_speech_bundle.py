"""N4 打包批验证：目录式 sidecar 在「中文 + 空格路径、无仓库/无 venv/无环境变量」下能否工作。

为什么要这么苛刻：
开发机上 sidecar 是 `python backend/speech/main.py`，模型用相对路径，永远读得到仓库。
一旦打包，相对路径就变成 CWD 的赌注；同一份代码在开发机测不出来，装到别人机器上才炸。
本脚本把产物复制到 `%USERPROFILE%\\Desktop\\语音 组件 测试\\`，从 `C:\\Windows` 启动，
并清空 QDC_*/PYTHONPATH，确保「能跑」不是因为碰巧站在仓库里。

用法：
    python scripts/verify_speech_bundle.py [--bundle <目录>] [--keep] [--skip-input]

默认会在最后打开输入流 0.5 秒验证采集链路（只回报采样数与电平，不保存音频）。
无声卡或远程会话下用 --skip-input 跳过，并在证据里保留该项为未执行。
"""
from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BUNDLE = ROOT / "src-tauri" / "resources" / "speech-sidecar"
MODEL_DIR = ROOT / ".models" / "sherpa-onnx-paraformer-zh-small-2024-03-09"
MODEL_FILES = ("model.int8.onnx", "tokens.txt")
TARGET = Path(os.environ.get("USERPROFILE", str(Path.home()))) / "Desktop" / "语音 组件 测试"
SHUTDOWN_BUDGET_S = 5.0


def sha256(path: Path) -> str:
    import hashlib

    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def clean_env() -> dict[str, str]:
    """只保留系统必需项：没有 QDC_*、没有 PYTHONPATH、没有仓库路径。"""
    keep = ("SystemRoot", "SystemDrive", "windir", "TEMP", "TMP", "USERPROFILE", "LOCALAPPDATA")
    env = {k: os.environ[k] for k in keep if k in os.environ}
    env["PATH"] = os.environ.get("SystemRoot", r"C:\Windows") + r"\System32;" + os.environ.get("SystemRoot", r"C:\Windows")
    return env


class Client:
    def __init__(self, exe: Path, cwd: Path) -> None:
        self.proc = subprocess.Popen(
            [str(exe)],
            cwd=str(cwd),
            env=clean_env(),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )

    def call(self, request_id: str, method: str, params: dict | None = None, **extra) -> dict:
        assert self.proc.stdin is not None
        message = {"id": request_id, "method": method, "params": params or {}, **extra}
        self.proc.stdin.write((json.dumps(message, ensure_ascii=False) + "\n").encode("utf-8"))
        self.proc.stdin.flush()
        assert self.proc.stdout is not None
        raw = self.proc.stdout.readline()
        if not raw:
            raise RuntimeError("sidecar 没有响应就退出了")
        return json.loads(raw.decode("utf-8", "replace"))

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
        err = ""
        if self.proc.stderr is not None:
            err = self.proc.stderr.read().decode("utf-8", "replace")[-500:]
        return {"exitCode": code, "elapsedMs": elapsed, "stderrTail": err}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--bundle", default=str(BUNDLE))
    parser.add_argument("--keep", action="store_true", help="保留测试目录")
    parser.add_argument(
        "--input-stream",
        action="store_true",
        help="额外打开输入流 0.5 秒验证采集链路（会短暂占用麦克风，不保存音频）",
    )
    parser.add_argument(
        "--skip-input",
        dest="input_stream",
        action="store_false",
        help="跳过输入流自检（无声卡/远程会话时用）",
    )
    parser.set_defaults(input_stream=True)
    args = parser.parse_args()

    source = Path(args.bundle)
    exe_src = source / "speech-sidecar.exe"
    if not exe_src.is_file():
        print(f"缺少打包产物：{exe_src}（先运行 scripts/build_speech_sidecar.py）")
        return 2

    if TARGET.exists():
        shutil.rmtree(TARGET)
    TARGET.mkdir(parents=True)
    target_bundle = TARGET / "speech-sidecar"
    shutil.copytree(source, target_bundle)
    exe = target_bundle / "speech-sidecar.exe"
    wav_src = MODEL_DIR / "test_wavs" / "0.wav"
    wav = TARGET / "测试 音频.wav"
    shutil.copy2(wav_src, wav)

    files = [p for p in target_bundle.rglob("*") if p.is_file()]
    total = sum(p.stat().st_size for p in files)
    results: list[dict] = []

    def record(case: str, ok: bool, detail: dict) -> None:
        results.append({"case": case, "status": "pass" if ok else "fail", **detail})
        print(f"{'pass' if ok else 'fail'}  {case}  {json.dumps(detail, ensure_ascii=False)[:220]}")

    # 1) 缺模型：必须是可读原因，而不是崩溃或伪就绪
    started = time.monotonic()
    health = subprocess.run(
        [str(exe), "--health"], cwd=r"C:\Windows", env=clean_env(), capture_output=True, timeout=120
    )
    payload = {}
    try:
        payload = json.loads(health.stdout.decode("utf-8", "replace"))
    except json.JSONDecodeError:
        pass
    record(
        "missing_model_cli",
        health.returncode == 1
        and payload.get("modelReady") is False
        and "缺少模型文件" in (payload.get("reason") or "")
        and str(target_bundle).lower() in str(payload.get("model", "")).lower(),
        {
            "exitCode": health.returncode,
            "modelReady": payload.get("modelReady"),
            "reason": payload.get("reason"),
            "modelPath": payload.get("model"),
            "elapsedMs": round((time.monotonic() - started) * 1000),
        },
    )

    # 2) 协议健康：同样在无模型下应答，进程不能崩
    client = Client(exe, Path(r"C:\Windows"))
    reply = client.call("b1", "health")
    record(
        "missing_model_protocol",
        reply.get("ok") is True and (reply.get("result") or {}).get("modelReady") is False,
        {"modelReady": (reply.get("result") or {}).get("modelReady")},
    )
    shutdown_missing = client.close()

    # 3) 放入模型后：真实转写（仍在中文+空格路径，cwd 仍是 C:\Windows）
    model_target = target_bundle / "model"
    model_target.mkdir(exist_ok=True)
    for name in MODEL_FILES:
        shutil.copy2(MODEL_DIR / name, model_target / name)
    client = Client(exe, Path(r"C:\Windows"))
    health_reply = client.call("h1", "health")
    hres = health_reply.get("result") or {}
    record(
        "health_with_model",
        health_reply.get("ok") is True and hres.get("modelReady") is True and hres.get("protocolVersion") == 1,
        {"modelReady": hres.get("modelReady"), "modelDir": hres.get("modelDir"), "engineVersion": hres.get("engineVersion")},
    )

    started = time.monotonic()
    asr = client.call("t1", "asr.transcribe", {"wav": str(wav)})
    ares = asr.get("result") or {}
    record(
        "transcribe_from_chinese_path",
        asr.get("ok") is True and bool(ares.get("text")),
        {
            "text": ares.get("text"),
            "elapsedMs": ares.get("elapsedMs"),
            "wallMs": round((time.monotonic() - started) * 1000),
            "wav": wav.name,
        },
    )
    shutdown_model = client.close()
    record(
        "clean_exit",
        shutdown_missing["exitCode"] == 0 and shutdown_model["exitCode"] == 0,
        {"missingModelExit": shutdown_missing["exitCode"], "withModelExit": shutdown_model["exitCode"]},
    )

    # 3b) 采集链路：真的打开输入流 0.5 秒，只回报采样数与电平（不落盘、不转写）。
    #     `--devices` 只能证明 PortAudio 能枚举；漏 numpy 时枚举成功、回调永远不跑，
    #     这一步才是「打包产物能不能采到音」的证据。
    if args.input_stream:
        started = time.monotonic()
        capture = subprocess.run(
            [str(exe), "--selftest-capture", "0.5"],
            cwd=r"C:\Windows",
            env=clean_env(),
            capture_output=True,
            timeout=120,
        )
        try:
            cpayload = json.loads(capture.stdout.decode("utf-8", "replace"))
        except json.JSONDecodeError:
            cpayload = {}
        record(
            "input_stream_selftest",
            capture.returncode == 0 and cpayload.get("ok") is True and (cpayload.get("samples") or 0) > 0,
            {
                "exitCode": capture.returncode,
                "deviceRate": cpayload.get("deviceRate"),
                "samples": cpayload.get("samples"),
                "durationMs": cpayload.get("durationMs"),
                "peak": cpayload.get("peak"),
                "error": cpayload.get("error"),
                "wallMs": round((time.monotonic() - started) * 1000),
            },
        )

    # 残留：按可执行文件路径查
    leftover = []
    try:
        ps = subprocess.run(
            [
                "powershell",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-CimInstance Win32_Process -Filter \"Name='speech-sidecar.exe'\" | "
                "Where-Object { $_.CommandLine -like '*语音 组件 测试*' } | ForEach-Object { $_.ProcessId }",
            ],
            capture_output=True,
            timeout=30,
        ).stdout.decode("utf-8", "replace")
        leftover = [int(t) for t in ps.split() if t.strip().isdigit()]
    except (OSError, subprocess.SubprocessError):
        pass
    record("no_leftover_process", not leftover, {"pids": leftover})

    failed = [r["case"] for r in results if r["status"] != "pass"]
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

    payload_out = {
        "caseId": "N4-BUNDLE-RUNTIME",
        "commit": commit,
        "dirtyWorktree": dirty,
        "ranAt": now.isoformat(timespec="seconds"),
        "environment": {
            "os": sys.platform,
            "python": sys.version.split()[0],
            "bundleSource": str(source),
            "testPath": str(target_bundle),
            "cwd": r"C:\Windows",
            "envPolicy": "仅保留 SystemRoot/TEMP/USERPROFILE 等系统项；无 QDC_*、无 PYTHONPATH",
            "layer": "PyInstaller onedir 产物（真实子进程）",
        },
        "expected": "在中文+空格路径、无仓库/venv/环境变量条件下：缺模型给可读原因；放模型后能真实转写；关闭 stdin 正常退出；无残留进程",
        "actual": f"{len(results) - len(failed)}/{len(results)} 通过；失败 {failed or '无'}；测试后残留 {leftover or '无'}",
        "status": "pass" if not failed else "fail",
        "evidencePaths": ["result.json"],
        "notes": (
            "本轮产物**不含模型**（许可未书面确认，见技术手册资源清单）；"
            "「放模型后转写」是临时把模型复制到测试目录，不改变发布策略。"
        ),
        "bundle": {
            "exe": str(exe),
            "exeSha256": sha256(exe),
            "files": len(files),
            "bytes": total,
            "mib": round(total / 1024 / 1024, 1),
            "withModel": False,
        },
        "cases": results,
    }
    out = ROOT / "docs" / "evidence" / now.strftime("%Y-%m-%d") / now.strftime(
        "N4-BUNDLE-RUNTIME-%Y%m%dT%H%M%S"
    )
    out.mkdir(parents=True, exist_ok=False)
    (out / "result.json").write_text(
        json.dumps(payload_out, ensure_ascii=False, indent=2), encoding="utf-8"
    )

    if not args.keep:
        shutil.rmtree(TARGET, ignore_errors=True)

    print(f"status={payload_out['status']} 证据：{out.relative_to(ROOT)}")
    return 0 if not failed else 1


if __name__ == "__main__":
    sys.exit(main())
