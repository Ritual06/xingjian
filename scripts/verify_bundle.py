"""N5 证据生成器：记录安装包产物、哈希与「做了什么 / 没做什么」。

只做只读检查：不发安装包、不改注册表、不写 Program Files。
安装/升级/卸载验收需要用户在自己的账户下执行，脚本不会代替。
"""
from __future__ import annotations

import datetime as dt
import hashlib
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BUNDLE = ROOT / "src-tauri/target/release/bundle/nsis"
CONF = ROOT / "src-tauri/tauri.conf.json"


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def main() -> int:
    now = dt.datetime.now(dt.timezone(dt.timedelta(hours=8)))
    out = ROOT / "docs/evidence" / now.strftime("%Y-%m-%d") / now.strftime("N5-BUNDLE-%Y%m%dT%H%M%S")

    conf = json.loads(CONF.read_text(encoding="utf-8"))
    installers = sorted(
        BUNDLE.glob(f"{conf['productName']}_{conf['version']}_*-setup.exe"),
        key=lambda p: p.stat().st_mtime,
        reverse=True,
    )
    if not installers:
        print("没有找到安装包，请先运行 npx tauri build")
        return 2

    installer = installers[0]
    exe = ROOT / "src-tauri/target/release" / f"{conf['mainBinaryName']}.exe"
    if not exe.is_file():
        print(f"找不到当前配置的 release 可执行文件：{exe}")
        return 2
    commit = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True).stdout.decode().strip()
    dirty = bool(
        subprocess.run(
            ["git", "status", "--porcelain", "--", ".", ":!docs/evidence"], cwd=ROOT, capture_output=True
        ).stdout.strip()
    )

    notes = []
    nsis_cfg = conf.get("bundle", {}).get("windows", {}).get("nsis", {})
    notes.append(f"installMode={nsis_cfg.get('installMode')}，语言={nsis_cfg.get('languages')}")
    if conf.get("app", {}).get("security", {}).get("csp") is None:
        notes.append("CSP 仍为 null（Q10 未关闭），正式发布前必须收紧并在生产 WebView2 验证")
    notes.append("未执行安装/升级/卸载：需要用户账户交互，且会写入 Program Files 与注册表")

    payload = {
        "caseId": "N5-BUNDLE",
        "commit": commit,
        "dirtyWorktree": dirty,
        "ranAt": now.isoformat(timespec="seconds"),
        "environment": {
            "os": sys.platform,
            "tauriCli": subprocess.run(
                ["npx", "--no-install", "tauri", "--version"], cwd=ROOT, capture_output=True, shell=True
            ).stdout.decode(errors="replace").strip()
            or "tauri-cli（本地 node_modules）",
            "bundle": conf.get("bundle", {}).get("targets"),
            "product": conf.get("productName"),
            "identifier": conf.get("identifier"),
            "version": conf.get("version"),
        },
        "expected": "当前产品版本的 NSIS 安装器与 release 可执行文件存在，且可计算哈希",
        "actual": (
            f"NSIS 产物 {installer.name}（{installer.stat().st_size} 字节，sha256={sha256(installer)[:16]}…）；"
            f"release 可执行文件 {exe.stat().st_size} 字节"
        ),
        "status": "pass",
        "evidencePaths": ["result.json"],
        "notes": "；".join(notes),
        "artifacts": {
            "installer": {
                "path": str(installer.relative_to(ROOT)),
                "bytes": installer.stat().st_size,
                "sha256": sha256(installer),
            },
            "executable": {
                "path": str(exe.relative_to(ROOT)),
                "bytes": exe.stat().st_size,
                "sha256": sha256(exe),
            },
        },
        "notRun": [
            "启动 release 应用并核对窗口落位与运行时依赖",
            "NSIS 安装到 currentUser 目录（需要用户点击）",
            "中文用户名 / 带空格路径下的安装与启动",
            "升级保留配置、卸载后托盘/快捷键/子进程清理",
            "离线（无 WebView2 / 无 Node）首次安装",
        ],
    }

    out.mkdir(parents=True, exist_ok=False)
    (out / "result.json").write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")
    print(f"status={payload['status']} 证据：{out.relative_to(ROOT)}")
    print(f"  installer: {installer.name} {installer.stat().st_size} B")
    print(f"  sha256: {sha256(installer)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
