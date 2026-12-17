"""检查本地 Markdown 文件链接与证据引用；历史字段缺口保留为 warning。"""
from __future__ import annotations

import datetime as dt
import argparse
import json
from pathlib import Path
import re
import subprocess
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parent.parent


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--output",
        type=Path,
        help="写入独立结果 JSON（若文件已存在则拒绝覆盖）；省略时使用历史默认路径",
    )
    args = parser.parse_args()
    now = dt.datetime.now(dt.timezone(dt.timedelta(hours=8)))
    output = args.output if args.output else ROOT / 'docs/evidence' / now.strftime('%Y-%m-%d') / 'DOCS-CHECK/result.json'
    if not output.is_absolute():
        output = ROOT / output
    output = output.resolve()
    if args.output and output.exists():
        print(f"拒绝覆盖既有文档检查结果：{output}")
        return 2
    output.parent.mkdir(parents=True, exist_ok=True)
    metadata = {
        'caseId': 'DOCS-' + now.strftime('%Y%m%d'),
        'commit': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT).decode().strip(),
        'dirtyWorktree': bool(subprocess.check_output(['git', 'status', '--porcelain'], cwd=ROOT).strip()),
        'ranAt': now.isoformat(), 'environment': {'scope': 'documentation-only'},
        'expected': '文档本地链接、证据引用与必填字段有效', 'evidencePaths': [],
    }
    if not output.exists():
        output.write_text(json.dumps({**metadata, 'status': 'not-run', 'actual': '检查初始化'}, ensure_ascii=False), encoding='utf-8')
    errors, warnings = [], []
    paths = [*ROOT.glob("*.md")]
    for folder in ("docs", "tests", "backend", "scripts", "assets", "src-tauri/binaries"):
        paths.extend((ROOT / folder).rglob("*.md"))
    paths += [ROOT.parent / "README.md", ROOT.parent / "Qwen_Desktop_Companion_LMStudio_Guide.md"]
    checked_links = 0
    for path in paths:
        if not path.is_file():
            continue
        content = re.sub(r"```[\s\S]*?```", "", path.read_text(encoding="utf-8-sig"))
        for match in re.finditer(r"!?\[[^\]\n]*\]\(([^\)\n]+)\)", content):
            target = match[1].strip().strip("<>")
            if "://" in target or target.startswith(("#", "mailto:")):
                continue
            target = unquote(target.split("#", 1)[0])
            if not target:
                continue
            checked_links += 1
            if not (path.parent / target).exists():
                errors.append({"kind": "broken-link", "file": str(path.relative_to(ROOT.parent)), "target": target})
    evidence_count = 0
    for path in sorted((ROOT / "docs/evidence").rglob("result.json")):
        evidence_count += 1
        relative = path.relative_to(ROOT).as_posix()
        try:
            obj = json.loads(path.read_text(encoding="utf-8-sig"))
            if not isinstance(obj, dict):
                raise ValueError("result 顶层必须是对象")
        except (ValueError, OSError) as exc:
            errors.append({"kind": "invalid-json", "file": relative, "detail": str(exc)})
            continue
        historical = "2026-11-03/" in relative
        destination = warnings if historical else errors
        for key in ("caseId", "commit", "dirtyWorktree", "ranAt", "environment", "status"):
            if key not in obj:
                destination.append({"kind": "missing-field", "file": relative, "field": key})
        stamp = obj.get("ranAt", "")
        if stamp:
            try:
                if dt.datetime.fromisoformat(stamp).tzinfo is None:
                    destination.append({"kind": "missing-timezone", "file": relative})
            except ValueError:
                destination.append({"kind": "invalid-time", "file": relative})
        records = [obj, *obj.get("cases", [])]
        for record in records:
            if record.get("status") not in {"pass", "fail", "blocked", "not-run"}:
                errors.append({"kind": "invalid-status", "file": relative, "caseId": record.get("caseId")})
            refs = list(record.get("evidencePaths", []))
            if record.get("log"):
                refs.append(record["log"])
            for reference in refs:
                if not (path.parent / reference).is_file():
                    if historical and (path.parent.parent / reference).is_file():
                        warnings.append({"kind": "historical-relative-reference", "file": relative,
                                         "target": reference, "resolvedTarget": "../" + reference})
                    else:
                        errors.append({"kind": "missing-evidence", "file": relative, "target": reference})
    report = {
        **metadata,
        'actual': f'errors={len(errors)}, historical warnings={len(warnings)}',
        "status": "fail" if errors else "pass", "markdownFiles": len(paths), "checkedLocalLinks": checked_links,
        "evidenceResults": evidence_count, "errors": errors, "warnings": warnings,
        "limitations": "不检查标题锚点、行内反引号指针、外网链接；历史字段缺口只登记不回填；不验证第三方能力。",
    }
    output.write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
    print(json.dumps({k: report[k] for k in ("status", "markdownFiles", "checkedLocalLinks", "evidenceResults")}, ensure_ascii=False))
    print(f"errors={len(errors)}, historical warnings={len(warnings)}")
    for error in errors:
        print(json.dumps(error, ensure_ascii=False))
    return int(bool(errors))


if __name__ == "__main__":
    raise SystemExit(main())
