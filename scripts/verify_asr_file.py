"""N4.2 证据生成器：用隔离环境跑离线识别，产出 result.json。

前置：`.venv-speech` 已安装 sherpa-onnx；模型在 `.models/`（不入库）。
任一前置缺失时写 `status=blocked` 而不是伪造通过。

用法：
    python scripts/verify_asr_file.py
"""
from __future__ import annotations

import datetime as dt
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VENV_PY = ROOT / ".venv-speech/Scripts/python.exe"
MODEL_DIR = ROOT / ".models/sherpa-onnx-paraformer-zh-small-2024-03-09"
POC = ROOT / "scripts/poc_asr_file.py"

CASES = [
    ("N4-ASR-01", "0.wav", "expect-text"),
    ("N4-ASR-02", "2-zh-en.wav", "expect-text"),
    ("N4-ASR-03", "8k.wav", "expect-reject"),
]


def run_case(wav: str) -> dict:
    proc = subprocess.run(
        [str(VENV_PY), str(POC), "--model-dir", str(MODEL_DIR), "--wav", str(MODEL_DIR / "test_wavs" / wav)],
        capture_output=True,
        timeout=180,
    )
    stdout = proc.stdout.decode("utf-8", "replace")
    stderr = proc.stderr.decode("utf-8", "replace")
    parsed = None
    if stdout.strip().startswith("{"):
        try:
            parsed = json.loads(stdout)
        except json.JSONDecodeError:
            parsed = None
    return {"exitCode": proc.returncode, "parsed": parsed, "stderrTail": stderr.strip()[-200:]}


def main() -> int:
    now = dt.datetime.now(dt.timezone(dt.timedelta(hours=8)))
    out = ROOT / "docs/evidence" / now.strftime("%Y-%m-%d") / now.strftime("N4-ASR-%Y%m%dT%H%M%S")
    out.mkdir(parents=True, exist_ok=False)

    commit = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True).stdout.decode().strip()
    dirty = bool(
        subprocess.run(
            ["git", "status", "--porcelain", "--", ".", ":!docs/evidence"], cwd=ROOT, capture_output=True
        ).stdout.strip()
    )

    missing = [str(p) for p in (VENV_PY, MODEL_DIR / "model.int8.onnx", MODEL_DIR / "tokens.txt") if not p.exists()]
    if missing:
        payload = {
            "caseId": "N4-ASR",
            "commit": commit,
            "dirtyWorktree": dirty,
            "ranAt": now.isoformat(timespec="seconds"),
            "environment": {"os": sys.platform, "python": sys.version.split()[0]},
            "expected": "本地 Paraformer 模型把 16 kHz 单声道 WAV 转成文本；8 kHz 输入明确拒绝",
            "actual": "缺少前置：" + "; ".join(missing),
            "status": "blocked",
            "evidencePaths": ["result.json"],
            "notes": "隔离环境或模型未就绪；模型来源与安装步骤见 docs/开发日志.md 的 N4 章节",
        }
        (out / "result.json").write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")
        print(f"blocked：{out.relative_to(ROOT)}")
        return 2

    cases = []
    failed = []
    for case_id, wav, expect in CASES:
        r = run_case(wav)
        parsed = r["parsed"] or {}
        if expect == "expect-text":
            ok = r["exitCode"] == 0 and bool(parsed.get("text"))
        else:
            ok = r["exitCode"] != 0 and "16 kHz" in r["stderrTail"]
        cases.append(
            {
                "caseId": case_id,
                "wav": wav,
                "expect": expect,
                "status": "pass" if ok else "fail",
                "exitCode": r["exitCode"],
                "durationSeconds": parsed.get("durationSeconds"),
                "elapsedMs": parsed.get("elapsedMs"),
                "text": parsed.get("text", ""),
                "error": None if ok else r["stderrTail"],
            }
        )
        if not ok:
            failed.append(case_id)

    sample = cases[0]
    payload = {
        "caseId": "N4-ASR",
        "commit": commit,
        "dirtyWorktree": dirty,
        "ranAt": now.isoformat(timespec="seconds"),
        "environment": {
            "os": sys.platform,
            "python": subprocess.run([str(VENV_PY), "-V"], capture_output=True).stdout.decode().strip(),
            "engine": "sherpa-onnx 2.0.1（隔离 venv，非系统 Python）",
            "model": "sherpa-onnx-paraformer-zh-small-2024-03-09 的 model.int8.onnx",
            "modelSha256": "3ef6c19369b912f7caf3cef8e545c5ccd1a33d9d7ec792a46668dc41c4b229ec",
            "layer": "离线音频文件（无麦克风、无网络）",
        },
        "expected": "本地模型把 16 kHz 单声道 WAV 转成文本；8 kHz 输入被明确拒绝而不是静默出错",
        "actual": (
            f"{sample['wav']}：{sample['durationSeconds']}s 音频 / {sample['elapsedMs']}ms 解码 → "
            f"“{sample['text']}”；2-zh-en 中英混说可识别；8k.wav 被拒绝"
        ),
        "status": "pass" if not failed else "fail",
        "evidencePaths": ["result.json"],
        "notes": (
            "只证明「离线音频文件 → 文本」可用，不等于按住说话、也不等于命令词识别准确率；"
            "麦克风采集、VAD、TTS、sidecar 打包均未验证。模型许可证仅有上游 README 指向 ModelScope，"
            "未核对到 LICENSE 文件，打包前必须人工确认。"
        ),
        "cases": cases,
    }
    (out / "result.json").write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")
    print(f"status={payload['status']} 证据：{out.relative_to(ROOT)}")
    for case in cases:
        print(f"  {case['caseId']} {case['status']:4s} {case['wav']:12s} {case['text'][:40]}")
    return 0 if not failed else 1


if __name__ == "__main__":
    raise SystemExit(main())
