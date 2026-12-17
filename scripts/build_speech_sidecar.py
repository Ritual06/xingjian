"""构建目录式（onedir）speech sidecar（N4.1/N4.2 打包批）。

为什么是 onedir 而不是 onefile：
- onefile 每次启动都要把几百 MB 解压到临时目录，冷启动 5–10 秒，健康探测直接超时；
- onedir 的 `_internal` 目录与 exe 同级，启动接近普通 Python 进程。

产物布局（Rust 侧 `packaged_program` 按这个顺序找）：

    src-tauri/resources/speech-sidecar/speech-sidecar.exe
    src-tauri/resources/speech-sidecar/_internal/...

模型**默认不打包**：本机模型的 ONNX 再分发许可尚未书面确认（见 docs/技术手册.md「资源清单」）。
需要时用 `--with-model` 显式加入，且必须由人确认许可后再用于分发。

用法：
    python scripts/build_speech_sidecar.py                # 只打 sidecar（不含模型）
    python scripts/build_speech_sidecar.py --with-model   # 含模型（仅限已确认许可的环境）
    python scripts/build_speech_sidecar.py --out D:/tmp/sidecar
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VENV_PY = ROOT / ".venv-speech" / "Scripts" / "python.exe"
ENTRY = ROOT / "backend" / "speech" / "main.py"
REQUIREMENTS = ROOT / "backend" / "speech" / "requirements.txt"
DEFAULT_OUT = ROOT / "src-tauri" / "resources" / "speech-sidecar"
MODEL_DIR = ROOT / ".models" / "sherpa-onnx-paraformer-zh-small-2024-03-09"
MODEL_FILES = ("model.int8.onnx", "tokens.txt")

#: 构建前必须能在隔离环境里导入的模块。漏任何一个都会「文件转写照常、麦克风静默不可用」，
#: 而这种缺陷只在打包后才暴露，所以必须在构建前拦住。
REQUIRED_MODULES = ("sherpa_onnx", "sounddevice", "numpy")
#: 产物里必须真的存在的包（onedir 布局下在 _internal/）。
#: 单文件模块（如 sounddevice.py）不会生成同名目录，所以判定要同时认三种形态。
REQUIRED_PACKAGES = ("numpy", "sounddevice", "sherpa_onnx")
MODULE_DIST = {"sherpa_onnx": "sherpa-onnx", "sounddevice": "sounddevice", "numpy": "numpy"}

DEPENDENCY_PROBE = (
    "import json, importlib.metadata as md\n"
    "mods = {}\n"
    "for name in " + repr(REQUIRED_MODULES) + ":\n"
    "    try:\n"
    "        __import__(name)\n"
    "        mods[name] = 'ok'\n"
    "    except Exception as exc:  # noqa: BLE001\n"
    "        mods[name] = f'{type(exc).__name__}: {exc}'\n"
    "dists = {}\n"
    "for dist in ('sherpa-onnx', 'sounddevice', 'numpy', 'pyinstaller'):\n"
    "    try:\n"
    "        dists[dist] = md.version(dist)\n"
    "    except Exception:  # noqa: BLE001\n"
    "        dists[dist] = None\n"
    "print(json.dumps({'modules': mods, 'dists': dists}))\n"
)


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def tree_size(path: Path) -> tuple[int, int]:
    files = [p for p in path.rglob("*") if p.is_file()]
    return len(files), sum(p.stat().st_size for p in files)


def pinned_requirements() -> dict[str, str]:
    """读 requirements.txt 里的 `name==version` 锁定项（注释与范围约束跳过）。"""
    pins: dict[str, str] = {}
    if not REQUIREMENTS.is_file():
        return pins
    for line in REQUIREMENTS.read_text(encoding="utf-8").splitlines():
        text = line.split("#", 1)[0].strip()
        if not text or "==" not in text:
            continue
        name, _, version = text.partition("==")
        pins[name.strip()] = version.strip()
    return pins


def check_dependencies(*, allow_drift: bool) -> tuple[bool, dict]:
    """构建前依赖检查：缺模块直接拒绝构建，版本漂移默认也拒绝。

    为什么必须前置：`.venv-speech` 是手工维护的，漏装 numpy 时
    PyInstaller 照样能构建成功，产物也能转写音频文件——问题要等到
    「用户按住说话」那一刻才出现，而那时开发机已经不在手边了。
    """
    proc = subprocess.run(
        [str(VENV_PY), "-c", DEPENDENCY_PROBE], capture_output=True, text=True, timeout=120
    )
    if proc.returncode != 0:
        print(f"依赖探测失败：{(proc.stderr or proc.stdout).strip()[:800]}")
        return False, {}
    try:
        info = json.loads(proc.stdout.strip().splitlines()[-1])
    except (ValueError, IndexError):
        print(f"依赖探测输出不可解析：{proc.stdout.strip()[:400]}")
        return False, {}

    missing = {name: state for name, state in info["modules"].items() if state != "ok"}
    if missing:
        for name, state in missing.items():
            print(f"缺少运行依赖 {name}：{state}")
        print(f"修复：{VENV_PY} -m pip install -r {REQUIREMENTS.relative_to(ROOT)}")
        return False, info

    pins = pinned_requirements()
    drift = {
        name: (pins[name], info["dists"].get(name))
        for name in pins
        if info["dists"].get(name) != pins[name]
    }
    if drift:
        for name, (want, got) in drift.items():
            print(f"版本与锁定不一致：{name} 期望 {want}，实际 {got}")
        if not allow_drift:
            print("如需带着漂移构建（不推荐），加 --allow-version-drift")
            return False, info

    print(
        "依赖自检通过："
        + ", ".join(
            f"{MODULE_DIST.get(name, name)}={info['dists'].get(MODULE_DIST.get(name, name))}"
            for name in REQUIRED_MODULES
        )
    )
    return True, info


def _package_present(internal: Path, name: str) -> bool:
    """包是否进了产物：目录、单文件模块、dist-info 三种形态任一即可。"""
    return (
        (internal / name).exists()
        or (internal / f"{name}.py").exists()
        or any(internal.glob(f"{name}-*.dist-info"))
    )


def check_artifact(out: Path, exe: Path) -> tuple[bool, dict]:
    """产物检查：依赖是否真的进了 _internal，以及 `--devices` 能否报告依赖版本。"""
    internal = out / "_internal"
    present = {name: _package_present(internal, name) for name in REQUIRED_PACKAGES}
    report: dict = {"internal": str(internal), "packages": present}

    # 用产物自己回答「我带了什么」：这一步会真正执行打包进去的 Python 代码，
    # 比在磁盘上找目录更能证明依赖可用（找得到目录但导入失败的情况真实存在）。
    env = {k: os.environ[k] for k in ("SystemRoot", "SystemDrive", "windir", "TEMP", "TMP") if k in os.environ}
    env["PATH"] = os.environ.get("SystemRoot", r"C:\Windows") + r"\System32"
    probe = subprocess.run([str(exe), "--devices"], capture_output=True, timeout=180, env=env)
    text = probe.stdout.decode("utf-8", "replace").strip()
    report["devicesExit"] = probe.returncode
    try:
        payload = json.loads(text.splitlines()[-1]) if text else {}
    except ValueError:
        payload = {}
    report["deps"] = payload.get("deps", {})
    report["inputCount"] = payload.get("inputCount", 0)
    if payload.get("error"):
        report["error"] = payload["error"]

    deps = report["deps"]
    bad = [name for name, state in (deps or {}).items() if str(state).startswith("missing")]
    ok = all(present.values()) and not bad and bool(deps)
    if bad:
        print(f"产物内依赖不可导入：{bad}")
    if not all(present.values()):
        print(f"产物缺少包：{[n for n, v in present.items() if not v]}")
    return ok, report


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", default=str(DEFAULT_OUT))
    parser.add_argument("--with-model", action="store_true", help="把识别模型一起放进 sidecar 目录（model/）")
    parser.add_argument(
        "--with-tts-model",
        action="store_true",
        help="把本地播报模型（Matcha 标贝 + Vocos）放进 sidecar 目录（tts-model/），D60",
    )
    parser.add_argument("--clean", action="store_true", help="先删除已有产物")
    parser.add_argument(
        "--allow-version-drift",
        action="store_true",
        help="允许依赖版本与 requirements.txt 锁定值不一致（默认拒绝，便于复现）",
    )
    parser.add_argument(
        "--skip-checks",
        action="store_true",
        help="跳过构建前后检查（仅排障用；跳过后产物不能当候选）",
    )
    args = parser.parse_args()

    if not VENV_PY.is_file():
        print(f"缺少独立环境：{VENV_PY}（构建 sidecar 不能依赖系统 Python）")
        return 2
    if not ENTRY.is_file():
        print(f"缺少入口：{ENTRY}")
        return 2

    dependency_report: dict = {}
    if not args.skip_checks:
        ok, dependency_report = check_dependencies(allow_drift=args.allow_version_drift)
        if not ok:
            print("构建前依赖检查未通过，已中止（不要跳过这一步去打候选包）。")
            return 3

    try:
        version = subprocess.run(
            [str(VENV_PY), "-m", "PyInstaller", "--version"],
            capture_output=True,
            text=True,
            timeout=60,
        ).stdout.strip()
    except (OSError, subprocess.SubprocessError) as exc:
        print(f"PyInstaller 不可用：{exc}")
        return 2
    if not version:
        print("PyInstaller 未安装：.venv-speech/Scripts/python.exe -m pip install pyinstaller")
        return 2

    out = Path(args.out).resolve()
    if args.clean and out.exists():
        shutil.rmtree(out)
    out.parent.mkdir(parents=True, exist_ok=True)

    # 工作目录按时间戳新建：PyInstaller 自己会清理它，预删旧目录既慢又容易
    # 与文件锁/杀软扫描冲突（Windows 上尤其明显），所以这里不再 rmtree。
    work = ROOT / "build" / f"speech-sidecar-work-{int(time.time())}"
    work.mkdir(parents=True, exist_ok=True)

    started = time.monotonic()
    argv = [
        str(VENV_PY),
        "-m",
        "PyInstaller",
        "--noconfirm",
        "--clean",
        "--onedir",
        "--console",
        "--name",
        "speech-sidecar",
        "--distpath",
        str(out.parent),
        "--workpath",
        str(work),
        "--specpath",
        str(work),
        "--paths",
        str(ROOT / "backend"),
        # sherpa-onnx 带 onnxruntime 的 DLL 与数据文件，必须整包收集
        "--collect-all",
        "sherpa_onnx",
        "--hidden-import",
        "sherpa_onnx",
        # N4.3：麦克风采集依赖 sounddevice 的 PortAudio 二进制（_sounddevice_data），
        # 只收 .py 会在运行时报「找不到 PortAudio DLL」——必须整包
        "--collect-all",
        "sounddevice",
        "--hidden-import",
        "sounddevice",
        str(ENTRY),
    ]
    proc = subprocess.run(argv, cwd=ROOT, capture_output=True, timeout=1800)
    log = (proc.stdout + proc.stderr).decode("utf-8", "replace")
    if proc.returncode != 0:
        print(log[-4000:])
        print(f"构建失败：exit={proc.returncode}")
        return 1

    # PyInstaller 的 distpath 会再套一层名字；统一成固定布局
    produced = out.parent / "speech-sidecar"
    if produced != out:
        if out.exists():
            shutil.rmtree(out)
        produced.rename(out)

    exe = out / "speech-sidecar.exe"
    if not exe.is_file():
        print(f"构建产物缺少 exe：{exe}")
        return 1

    included_model = False
    if args.with_model:
        missing = [name for name in MODEL_FILES if not (MODEL_DIR / name).is_file()]
        if missing:
            print(f"模型目录缺少文件：{missing}")
            return 2
        target = out / "model"
        target.mkdir(exist_ok=True)
        for name in MODEL_FILES:
            shutil.copy2(MODEL_DIR / name, target / name)
        readme = MODEL_DIR / "README.md"
        if readme.is_file():
            shutil.copy2(readme, target / "README.md")
        included_model = True

    included_tts = False
    if args.with_tts_model:
        models = ROOT / ".models"
        acoustic = models / "matcha-icefall-zh-baker"
        vocoder = models / "vocos-22khz-univ.onnx"
        need = [acoustic / "model-steps-3.onnx", acoustic / "tokens.txt", acoustic / "lexicon.txt", vocoder]
        missing = [str(p) for p in need if not p.is_file()]
        if missing:
            print(f"播报模型缺少文件：{missing}")
            return 2
        target = out / "tts-model"
        if target.exists():
            shutil.rmtree(target)
        shutil.copytree(acoustic, target / acoustic.name)
        shutil.copy2(vocoder, target / vocoder.name)
        included_tts = True

    files, size = tree_size(out)
    elapsed = round(time.monotonic() - started, 1)

    artifact_ok = True
    artifact_report: dict = {}
    if not args.skip_checks:
        artifact_ok, artifact_report = check_artifact(out, exe)
        if not artifact_ok:
            print("产物检查未通过：这个目录不能当候选包（缺依赖或依赖导入失败）。")

    print(
        json.dumps(
            {
                "out": str(out),
                "pyinstaller": version,
                "layout": "onedir",
                "exe": str(exe),
                "exeSha256": sha256(exe),
                "files": files,
                "bytes": size,
                "mib": round(size / 1024 / 1024, 1),
                "withModel": included_model,
                "withTtsModel": included_tts,
                "buildSeconds": elapsed,
                "dependencyCheck": dependency_report.get("dists", {}),
                "artifactCheck": artifact_report,
            },
            ensure_ascii=False,
            indent=2,
        )
    )

    # 缺失模型的提示必须可读：直接跑一次 --health，退出码非 0 是预期
    health = subprocess.run([str(exe), "--health"], capture_output=True, timeout=120)
    print("health exit:", health.returncode)
    print("health stdout:", health.stdout.decode("utf-8", "replace").strip()[:400])
    return 0 if artifact_ok else 3


if __name__ == "__main__":
    sys.exit(main())
