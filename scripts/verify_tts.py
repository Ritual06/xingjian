"""N4.4 语音播报证据：只证明「能合成」，不播放、不用耳朵验收。

三个层次分开：
1. 纯函数单测：base64、文本不进入命令行、音量映射、字符截断、关闭/空文本；
2. 真实渲染：同一段脚本把一句中文合成成 WAV 文件（`QDC_TTS_WAV`），
   **不经过扬声器**，断言 wav 尺寸合理；
3. 未运行：音量/语速/中文发音是否自然、被打断时是否立刻静音——只能人工听。

用法：python scripts/verify_tts.py
"""
from __future__ import annotations

import datetime as dt
import json
import shutil
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CARGO = shutil.which("cargo") or str(Path.home() / ".cargo" / "bin" / "cargo.exe")


def run(argv: list[str], cwd: Path, timeout: int = 600) -> dict:
    started = time.monotonic()
    try:
        proc = subprocess.run(argv, cwd=str(cwd), capture_output=True, timeout=timeout)
        code, out, err = proc.returncode, proc.stdout, proc.stderr
    except subprocess.TimeoutExpired as exc:
        code = 124
        out, err = exc.stdout or b"", (exc.stderr or b"") + b"\nTIMEOUT"
    except OSError as exc:
        code, err = 127, str(exc).encode("utf-8")
    return {
        "exitCode": code,
        "elapsedMs": round((time.monotonic() - started) * 1000),
        "stdout": out.decode("utf-8", "replace"),
        "stderr": err.decode("utf-8", "replace"),
    }


def tail(text: str, limit: int = 800) -> str:
    return text.strip()[-limit:]


def main() -> int:
    cases: list[dict] = []

    unit = run([CARGO, "test", "--locked", "--offline", "services::tts"], ROOT / "src-tauri")
    passed = "6 passed" in unit["stdout"]
    cases.append(
        {
            "case": "tts_unit_tests",
            "status": "pass" if unit["exitCode"] == 0 and passed else "fail",
            "elapsedMs": unit["elapsedMs"],
            "detail": "base64 / 文本不进命令行 / 音量映射 / 截断 / 关闭与空文本",
            "output": tail(unit["stdout"]),
            "error": tail(unit["stderr"]) if unit["exitCode"] != 0 else "",
        }
    )

    render = run(
        [CARGO, "test", "--locked", "--offline", "real_sapi_renders_wav_without_audio", "--", "--ignored", "--nocapture"],
        ROOT / "src-tauri",
    )
    cases.append(
        {
            "case": "sapi_renders_wav_without_audio",
            "status": "pass" if render["exitCode"] == 0 and "1 passed" in render["stdout"] else "fail",
            "elapsedMs": render["elapsedMs"],
            "detail": "同一段脚本把「语音播报自检」合成成 wav，断言 >1 KiB；不经扬声器",
            "output": tail(render["stdout"]),
            "error": tail(render["stderr"]) if render["exitCode"] != 0 else "",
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
        "caseId": "N4-TTS",
        "commit": commit,
        "dirtyWorktree": dirty,
        "ranAt": now.isoformat(timespec="seconds"),
        "environment": {"os": sys.platform, "cargo": CARGO, "layer": "Rust 服务 + 本机 SAPI（不播放）"},
        "expected": "播报脚本可运行、文本不进入命令行、关闭/空文本不启动进程、能合成 wav",
        "actual": f"{len(cases) - len(failed)}/{len(cases)} 通过；失败 {failed or '无'}",
        "status": "pass" if not failed else "fail",
        "evidencePaths": ["result.json"],
        "notes": (
            "没有播放声音，也没有做人耳验收：音量/语速/中文发音是否自然、"
            "打断后是否立刻静音（kill 子进程）都需要人在场听。"
            "播报是可选能力，关闭或失败时界面退回纯文本，不算指令失败。"
        ),
        "cases": cases,
    }

    out = ROOT / "docs" / "evidence" / now.strftime("%Y-%m-%d") / now.strftime("N4-TTS-%Y%m%dT%H%M%S")
    out.mkdir(parents=True, exist_ok=False)
    (out / "result.json").write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")
    for case in cases:
        print(f"{case['status']:4} {case['case']:32} {case['elapsedMs']:>6}ms")
    print(f"status={payload['status']} 证据：{out.relative_to(ROOT)}")
    return 0 if not failed else 1


if __name__ == "__main__":
    sys.exit(main())
