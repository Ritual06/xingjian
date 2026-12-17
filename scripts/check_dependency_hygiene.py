"""依赖归类自检：运行时依赖与验证工具不许混在同一个抽屉里。

Q10 的历史问题是 `puppeteer-core`（只被 `scripts/verify_*.mjs` 用）被写进
`dependencies`，于是「发布运行时依赖」里混进了 CDP 驱动，`npm ci --omit=dev`
之后脚本又不能用。这类错误不会让任何测试变红，只会让依赖清单慢慢失真，
所以单独做成一条可执行的检查。

规则只有两条：

1. `src/**` 里 import 的第三方包必须在 `dependencies`（或两者都有）；
2. 只在 `scripts/**`、`tests/**` 里出现、`src/**` 完全不用的包，必须在 `devDependencies`。

另外输出两类不阻塞的提示：声明了但没人用（unused）、只在 devDependencies 里却
被 `src/**` 引用（那其实是第 1 条的反例，算 error）。

用法：

    python scripts/check_dependency_hygiene.py            # 人看
    python scripts/check_dependency_hygiene.py --json     # 机器读

退出码：0 = 没有 error；1 = 有 error。
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parent.parent

#: Node 内置模块不参与依赖归类（含 `node:` 前缀写法）
BUILTINS = {
    "assert", "buffer", "child_process", "crypto", "events", "fs", "http", "https",
    "module", "net", "os", "path", "perf_hooks", "process", "readline", "stream",
    "string_decoder", "timers", "tls", "tty", "url", "util", "v8", "vm", "worker_threads", "zlib",
}

#: `@/xxx`、`~/xxx` 是 tsconfig 里的路径别名，不是 npm 包
ALIAS_PREFIXES = ("@/", "~/", "#")

#: 这些包只以 CLI 或类型声明的形式存在，本来就不会被 import
NO_IMPORT_PACKAGES = {"typescript", "vue-tsc", "@tauri-apps/cli", "vite"}
NO_IMPORT_PREFIXES = ("@types/",)

#: 只在开发版加载的 src 文件（D36）：它们引用的包按「工具」归类，可以只放 devDependencies。
#: 条件是引用方必须用 `import.meta.env.DEV` 闸住动态 import，发行构建据此整段剔除；
#: 这一点由 `ungated_dev_only_refs` 检查，名单本身要人工维护、靠 review 控制数量。
DEV_ONLY_SRC = {"src/components/PetLive2D.vue"}
DEV_GATE = "import.meta.env.DEV"

#: 单行内匹配 `import x from "pkg"`、`import "pkg"`、`export ... from "pkg"`、
#: `import("pkg")`、`require("pkg")`；不试图解析多行 import 列表，够用且不误判。
SPECIFIER_PATTERNS = (
    re.compile(r"""(?:^|[^\w$.])(?:import|export)\s[^;'"\n]*?from\s*['"]([^'"]+)['"]"""),
    re.compile(r"""(?:^|[^\w$.])import\s*\(\s*['"]([^'"]+)['"]\s*\)"""),
    re.compile(r"""(?:^|[^\w$.])import\s*['"]([^'"]+)['"]"""),
    re.compile(r"""(?:^|[^\w$.])require\s*\(\s*['"]([^'"]+)['"]\s*\)"""),
)


def package_root(specifier: str) -> str | None:
    """把 import 说明符收敛成包名；相对路径、别名与内置模块返回 None。"""
    if not specifier or specifier.startswith((".", "/", "~", "#")):
        return None
    if any(specifier.startswith(prefix) for prefix in ALIAS_PREFIXES):
        return None
    if specifier.startswith("node:"):
        return None
    if specifier.startswith("@"):
        parts = specifier.split("/")
        return "/".join(parts[:2]) if len(parts) >= 2 else None
    name = specifier.split("/")[0]
    if name in BUILTINS:
        return None
    # `vite:xxx`、`virtual:xxx` 这类由构建器解析的伪协议不是依赖
    if ":" in name:
        return None
    return name


def extract_specifiers(text: str) -> set[str]:
    found: set[str] = set()
    for pattern in SPECIFIER_PATTERNS:
        found.update(pattern.findall(text))
    return found


def imports_in(paths: list[Path]) -> dict[str, set[str]]:
    """按包名汇总引用它的文件（相对路径形式，便于报告）。"""
    usage: dict[str, set[str]] = {}
    for path in paths:
        try:
            text = path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        for specifier in extract_specifiers(text):
            name = package_root(specifier)
            if name is None:
                continue
            usage.setdefault(name, set()).add(path.relative_to(ROOT).as_posix())
    return usage


def classify(src_usage: dict[str, set[str]], tool_usage: dict[str, set[str]], deps: set[str], dev_deps: set[str]) -> dict:
    errors: list[dict] = []
    warnings: list[dict] = []

    for name in sorted(src_usage):
        if name in deps:
            continue
        if name in dev_deps:
            errors.append({
                "code": "runtime_in_dev",
                "package": name,
                "detail": f"src 里用了但只声明在 devDependencies：{sorted(src_usage[name])[:3]}",
            })
        else:
            errors.append({
                "code": "runtime_missing",
                "package": name,
                "detail": f"src 里用了但没声明：{sorted(src_usage[name])[:3]}",
            })

    for name in sorted(tool_usage):
        if name in src_usage:
            continue
        if name in deps:
            errors.append({
                "code": "tool_in_runtime",
                "package": name,
                "detail": f"只有验证脚本用（{sorted(tool_usage[name])[:3]}），却声明在 dependencies",
            })

    for name in sorted(deps | dev_deps):
        if name in src_usage or name in tool_usage:
            continue
        if name in NO_IMPORT_PACKAGES or name.startswith(NO_IMPORT_PREFIXES):
            continue
        warnings.append({"code": "unused", "package": name, "detail": "声明了但 src/scripts/tests 里都没引用"})

    return {"errors": errors, "warnings": warnings}


def ungated_dev_only_refs(texts: dict[str, str], dev_only: set[str]) -> list[dict]:
    """开发版专属文件的引用方必须带 DEV 闸门；名单里的文件不存在也算错（名单过期）。

    只做文本判断：引用方出现了专属文件的 `组件目录/文件名`，就要求同一文件里有
    `import.meta.env.DEV`。看不出闸门是否真的包住了那条 import，这一点留给 review。
    """
    errors: list[dict] = []
    for target in sorted(dev_only):
        if target not in texts:
            errors.append({"code": "dev_only_missing", "package": target, "detail": "开发版专属名单里的文件不存在"})
            continue
        needle = target.removeprefix("src/")
        for path, text in sorted(texts.items()):
            if path in dev_only or needle not in text:
                continue
            if DEV_GATE not in text:
                errors.append({
                    "code": "dev_only_ungated",
                    "package": target,
                    "detail": f"{path} 引用了开发版专属文件，却没有 {DEV_GATE} 闸门",
                })
    return errors


def collect(paths_root: Path, patterns: tuple[str, ...]) -> list[Path]:
    files: list[Path] = []
    for pattern in patterns:
        files.extend(p for p in paths_root.rglob(pattern) if p.is_file())
    return files


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="检查 dependencies/devDependencies 是否与实际引用一致")
    parser.add_argument("--json", action="store_true", help="输出 JSON")
    args = parser.parse_args(argv)

    manifest = json.loads((ROOT / "package.json").read_text(encoding="utf-8"))
    deps = set(manifest.get("dependencies") or {})
    dev_deps = set(manifest.get("devDependencies") or {})

    src_files = [p for p in collect(ROOT / "src", ("*.ts", "*.vue")) if "node_modules" not in p.parts]
    tool_files = collect(ROOT / "scripts", ("*.mjs", "*.js", "*.mts"))
    tool_files += collect(ROOT / "tests", ("*.ts", "*.mts", "*.js"))
    # 构建器配置也 import 插件（如 @vitejs/plugin-vue），漏掉它们会误报 unused
    tool_files += [p for p in ROOT.glob("*.config.*") if p.is_file()]

    texts = {
        p.relative_to(ROOT).as_posix(): p.read_text(encoding="utf-8", errors="replace") for p in src_files
    }
    dev_only_files = [p for p in src_files if p.relative_to(ROOT).as_posix() in DEV_ONLY_SRC]
    runtime_files = [p for p in src_files if p not in dev_only_files]
    result = classify(imports_in(runtime_files), imports_in(tool_files + dev_only_files), deps, dev_deps)
    result["errors"].extend(ungated_dev_only_refs(texts, DEV_ONLY_SRC))
    payload = {
        "dependencies": sorted(deps),
        "devDependencies": sorted(dev_deps),
        "srcFiles": len(src_files),
        "toolFiles": len(tool_files),
        **result,
    }
    if args.json:
        print(json.dumps(payload, ensure_ascii=False, indent=2))
    else:
        for item in result["errors"]:
            print(f"[error] {item['package']}  {item['code']}  {item['detail']}")
        for item in result["warnings"]:
            print(f"[warn ] {item['package']}  {item['code']}  {item['detail']}")
        print(
            f"{len(result['errors'])} error / {len(result['warnings'])} warning；"
            f"扫了 {len(src_files)} 个 src 文件、{len(tool_files)} 个脚本/测试文件"
        )
    return 0 if not result["errors"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
