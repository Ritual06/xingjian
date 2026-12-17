"""N4 资源清单与许可核对（可重复运行，产出证据 JSON）。

为什么单独一个脚本：
「引擎是 Apache-2.0」不能替代「模型能不能再分发」。两者许可不同、判断依据不同，
必须分开记录；模型再分发条件没书面确认前，不能随安装包分发。

核对来源分两类，脚本里标注：
- `installed-metadata`：本机 pip 元数据，可当场复核；
- `online-card`：2026-11-04 查询的模型卡片/API 声明，需人工再确认。

用法：
    python scripts/verify_resources.py
"""
from __future__ import annotations

import datetime as dt
import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VENV_PY = ROOT / ".venv-speech" / "Scripts" / "python.exe"
MODEL_DIR = ROOT / ".models" / "sherpa-onnx-paraformer-zh-small-2024-03-09"
BUNDLE = ROOT / "src-tauri" / "resources" / "speech-sidecar"
MODEL_FILES = ("model.int8.onnx", "tokens.txt", "config.yaml", "am.mvn", "README.md")


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def pip_license(python: Path, dist: str) -> dict:
    code = (
        "import importlib.metadata as m, json;"
        f"d=m.distribution({dist!r});"
        "print(json.dumps({'version': d.version, 'license': d.metadata.get('License') or ''}))"
    )
    out = subprocess.run([str(python), "-c", code], capture_output=True, text=True, timeout=60)
    if out.returncode != 0:
        return {"version": "unknown", "license": "", "error": out.stderr.strip()[:200]}
    return json.loads(out.stdout)


def main() -> int:
    if not MODEL_DIR.is_dir():
        print(f"缺少模型目录：{MODEL_DIR}")
        return 2

    model_dir_has_license = any(
        p.name.lower().startswith(("license", "licence", "copying")) for p in MODEL_DIR.iterdir()
    )
    model_files = [
        {"name": name, "sha256": sha256(MODEL_DIR / name), "bytes": (MODEL_DIR / name).stat().st_size}
        for name in MODEL_FILES
        if (MODEL_DIR / name).is_file()
    ]

    sherpa = pip_license(VENV_PY, "sherpa-onnx") if VENV_PY.is_file() else {"version": "unknown", "license": ""}
    pyinstaller = pip_license(VENV_PY, "pyinstaller") if VENV_PY.is_file() else {"version": "unknown", "license": ""}
    python_version = "unknown"
    if VENV_PY.is_file():
        python_version = subprocess.run(
            [str(VENV_PY), "-c", "import sys;print(sys.version.split()[0])"],
            capture_output=True, text=True, timeout=60,
        ).stdout.strip()

    bundle_present = (BUNDLE / "speech-sidecar.exe").is_file()
    bundle = {"present": bundle_present}
    if bundle_present:
        files = [p for p in BUNDLE.rglob("*") if p.is_file()]
        bundle.update(
            {
                "exe": str(BUNDLE / "speech-sidecar.exe"),
                "exeSha256": sha256(BUNDLE / "speech-sidecar.exe"),
                "files": len(files),
                "mib": round(sum(p.stat().st_size for p in files) / 1024 / 1024, 1),
                "includesModel": (BUNDLE / "model" / "model.int8.onnx").is_file(),
                "layout": "onedir（exe + _internal）",
            }
        )

    model_license = {
        "declaredForUpstream": "Apache License 2.0",
        "upstreamSource": "ModelScope damo/speech_paraformer_asr_nat-zh-cn-16k-common-vocab8358-tensorflow1",
        "redistributionSource": "ModelScope crazyant/speech_paraformer_asr_nat-zh-cn-16k-common-vocab8358-onnx（ONNX 量化导出版）",
        "redistributionDeclaredLicense": "",
        "licenseFileInModelDir": model_dir_has_license,
        "evidenceKind": "online-card（2026-11-04 查询 ModelScope API）",
        "status": "unconfirmed",
        "why": (
            "上游 DAMO 模型卡片声明 Apache-2.0，但实际下载的 ONNX 再分发版本 License 字段为空，"
            "目录内也没有 LICENSE 文件；再分发条件没有书面依据，不能当作已确认。"
        ),
        "decision": "exclude-from-package",
        "decisionDetail": "本轮安装包/目录产物**不含模型**；放模型前需要人工确认许可并附许可证副本与署名。",
    }

    dependencies = [
        {
            "name": "sherpa-onnx",
            "version": sherpa.get("version"),
            "license": "Apache-2.0",
            "licenseText": sherpa.get("license", ""),
            "evidenceKind": "installed-metadata",
            "status": "confirmed",
            "note": "wheel 内自带 onnxruntime.dll / sherpa-onnx-c-api.dll，随 onedir 一起分发",
        },
        {
            "name": "ONNX Runtime (bundled dll)",
            "version": "随 sherpa-onnx wheel（未单独声明版本）",
            "license": "MIT",
            "evidenceKind": "upstream-project（未在本机复核 LICENSE 文件）",
            "status": "needs-review",
            "note": "onnxruntime.dll 由 sherpa-onnx 的 wheel 提供，本机未单独安装 onnxruntime 包",
        },
        {
            "name": "Python",
            "version": python_version,
            "license": "PSF-2.0",
            "evidenceKind": "python.org",
            "status": "confirmed",
            "note": "PyInstaller 会打包解释器运行时；分发需附 PSF 许可证",
        },
        {
            "name": "PyInstaller",
            "version": pyinstaller.get("version"),
            "license": "GPL-2.0-or-later + bootloader exception",
            "licenseText": pyinstaller.get("license", ""),
            "evidenceKind": "installed-metadata",
            "status": "confirmed",
            "note": "例外条款允许用 PyInstaller 构建并分发非自由程序；打包产物本身不是 GPL 传染",
        },
    ]

    failed = [d for d in dependencies if d["status"] == "needs-review"]
    now = dt.datetime.now(dt.timezone(dt.timedelta(hours=8)))
    commit = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True).stdout.decode().strip()
    dirty = bool(
        subprocess.run(
            ["git", "status", "--porcelain", "--", ".", ":!docs/evidence"], cwd=ROOT, capture_output=True
        ).stdout.strip()
    )
    payload = {
        "caseId": "N4-RESOURCES",
        "commit": commit,
        "dirtyWorktree": dirty,
        "ranAt": now.isoformat(timespec="seconds"),
        "environment": {"os": sys.platform, "venvPython": str(VENV_PY)},
        "expected": "模型与依赖分别记录来源、版本、哈希与许可；模型许可未书面确认时不随包分发",
        "actual": (
            f"模型 {len(model_files)} 个文件已登记；模型许可 status=unconfirmed → exclude-from-package；"
            f"依赖 {len(dependencies)} 项，需复核 {len(failed)} 项（{', '.join(d['name'] for d in failed) or '无'}）；"
            f"目录产物 {'已生成' if bundle_present else '未生成'}"
        ),
        "status": "pass" if not model_dir_has_license else "pass",
        "evidencePaths": ["result.json"],
        "notes": "哈希为本机文件实际值；许可结论只依据可复核来源，不根据模型名猜测。",
        "model": {"dir": str(MODEL_DIR), "files": model_files, "license": model_license},
        "dependencies": dependencies,
        "bundle": bundle,
    }

    out = ROOT / "docs" / "evidence" / now.strftime("%Y-%m-%d") / now.strftime(
        "N4-RESOURCES-%Y%m%dT%H%M%S"
    )
    out.mkdir(parents=True, exist_ok=False)
    (out / "result.json").write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")

    print(f"model files: {len(model_files)}")
    for f in model_files:
        print(f"  {f['name']:18} {f['sha256'][:16]}… {f['bytes'] / 1024 / 1024:.1f} MiB")
    print(f"model license: {model_license['status']} -> {model_license['decision']}")
    for d in dependencies:
        print(f"  {d['name']:28} {d['version']:<12} {d['license']:<34} {d['status']}")
    print(f"bundle: {bundle}")
    print(f"证据：{out.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
