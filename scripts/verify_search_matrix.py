#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""W2 搜索矩阵：用官方 es.exe 对真实索引跑用例，逐条比对文件系统。

不写业务代码、不改索引配置；只在 Documents/QDC搜索测试 下建/移夹具。
输出 JSON 到 --out，结论按 pass/fail/blocked/not-run 分级。

用法：
    python scripts/verify_search_matrix.py --out docs/evidence/<日期>/W2-SEARCH/result.json
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import time
import uuid
from datetime import datetime, timedelta

ES = os.path.join(os.environ.get("LOCALAPPDATA", ""), "Programs", "EverythingCLI", "es.exe")
BASE = os.path.join(os.environ["USERPROFILE"], "Documents", "QDC搜索测试")


def es(args):
    """调用 es.exe。输出是 GBK，返回 (exit_code, lines)。"""
    proc = subprocess.run([ES] + args, capture_output=True)
    raw = proc.stdout if proc.stdout.strip() else proc.stderr
    text = raw.decode("gbk", errors="replace")
    return proc.returncode, [x.strip() for x in text.splitlines() if x.strip()]


def query(q, limit=50):
    """按应用的实现分词：每个词一个 argv（es.exe 只在多参数时做 AND，
    单个参数里的空格是字面量，实测 0 命中）。"""
    terms = [t.strip('"') for t in q.split() if t.strip('"')]
    return es(["-n", str(limit)] + terms)


def wait_until(pred, timeout=10.0, step=0.5):
    """索引更新有延迟：轮询到条件成立，返回耗时；超时返回 None。
    直接把「等 1.5 秒」写死会在慢盘/重建索引时误判成功能缺陷。"""
    t0 = time.time()
    while time.time() - t0 < timeout:
        if pred():
            return round(time.time() - t0, 2)
        time.sleep(step)
    return None


def exists(p):
    return os.path.exists("\\\\?\\" + p)


def case(cid, name, status, expected, actual, notes=""):
    return {
        "caseId": cid,
        "name": name,
        "status": status,
        "expected": expected,
        "actual": actual,
        "notes": notes,
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default="")
    args = ap.parse_args()

    results = []
    if not os.path.isfile(ES):
        print("找不到 es.exe", file=sys.stderr)
        return 2
    if not os.path.isdir(BASE):
        print(f"夹具目录不存在：{BASE}", file=sys.stderr)
        return 2

    # ---------- S1 中文 ----------
    code, lines = query("会议纪要")
    want = [
        os.path.join(BASE, "个人笔记", "2025", "会议纪要.txt"),
        os.path.join(BASE, "项目A", "资料", "会议纪要.txt"),
        os.path.join(BASE, "项目B", "归档", "会议纪要.txt"),
    ]
    hit = [w for w in want if w in lines]
    results.append(case(
        "W2-S1", "中文关键词 + 真实索引",
        "pass" if code == 0 and len(hit) == 3 else "fail",
        "查询「会议纪要」返回 3 个已知夹具，且路径与文件系统一致",
        f"exit={code}，命中 {len(hit)}/3，返回 {len(lines)} 条",
    ))

    # ---------- S2 空格 = AND ----------
    # 说明：本机 Everything 默认只匹配文件名（不含完整路径），
    # 因此两个搜索词都必须是文件名片段，不能用目录名做第二个词。
    code, lines = query("人工智能 报告")
    pos_ok = code == 0 and any("人工智能数学基础报告.docx" in l for l in lines)
    code_neg, lines_neg = query("人工智能 不存在的片段xyz")
    neg_ok = code_neg == 0 and not lines_neg
    results.append(case(
        "W2-S2", "含空格的多词查询（AND 语义）",
        "pass" if pos_ok and neg_ok else "fail",
        "「人工智能 报告」命中夹具；「人工智能 不存在的片段xyz」为 0 条",
        f"正向 exit={code} 命中夹具={pos_ok}（{len(lines)} 条）；负向 exit={code_neg} 条数={len(lines_neg)}",
        "分词后每个词单独一个 argv 才会生效；整串放进一个参数实测恒为 0 条",
    ))

    # ---------- S3 索引覆盖的盘符 ----------
    code, lines = query("ext:txt", 2000)
    drives = sorted({os.path.splitdrive(l)[0].upper() for l in lines if os.path.splitdrive(l)[0]})
    results.append(case(
        "W2-S3", "索引覆盖盘符",
        "pass" if "C:" in drives else "fail",
        "至少覆盖 C:（夹具所在盘）",
        f"ext:txt 返回 {len(lines)} 条，涉及盘符 {drives}",
        "" if len(drives) > 1 else "D:/E: 未出现在结果里：需在 Everything 选项里确认索引范围，不是应用缺陷",
    ))

    # ---------- S4 同名不同目录 ----------
    code, lines = query("会议纪要.txt")
    got = [w for w in want if w in lines]
    all_exist = all(exists(w) for w in got)
    results.append(case(
        "W2-S4", "同名不同目录（3 个已知文件）",
        "pass" if len(got) == 3 and all_exist else "fail",
        "三条完整路径都出现且都存在于磁盘",
        f"命中 {len(got)}/3，全部可 stat：{all_exist}",
    ))

    # ---------- S5 长路径 ----------
    # 不硬编码层数：直接沿目录往下找夹具文件，路径长度由实测决定
    deep = None
    cur = os.path.join(BASE, "长路径测试")
    for _ in range(20):
        try:
            entries = list(os.scandir("\\\\?\\" + cur))
        except OSError:
            break
        files = [e for e in entries if not e.is_dir()]
        subdirs = [e for e in entries if e.is_dir()]
        if files:
            deep = os.path.join(cur, files[0].name)
            break
        if not subdirs:
            break
        cur = os.path.join(cur, subdirs[0].name)

    code, lines = query("深层报告")
    got_deep = [l for l in lines if l.endswith("深层报告.docx")]
    ok = bool(deep) and code == 0 and got_deep and got_deep[0] == deep and exists(deep)
    results.append(case(
        "W2-S5", "长路径（>260 字符）经 Everything 返回",
        "pass" if ok else "fail",
        "返回完整路径且路径存在（不截断）",
        f"夹具长度 {len(deep) if deep else '未找到'}；exit={code}，返回 {len(got_deep)} 条，"
        f"首条长度 {len(got_deep[0]) if got_deep else 0}，路径完全一致={bool(got_deep and deep and got_deep[0] == deep)}",
    ))

    # ---------- S6 扩展名正反样本 ----------
    code1, l1 = query("ext:docx 人工智能")
    code2, l2 = query("ext:pdf 人工智能")
    docx_hit = any("人工智能数学基础报告.docx" in l for l in l1)
    pdf_wrong = any("人工智能数学基础报告.docx" in l for l in l2)
    results.append(case(
        "W2-S6", "扩展名过滤（正反样本）",
        "pass" if docx_hit and not pdf_wrong else "fail",
        "ext:docx 命中 docx；ext:pdf 不返回该 docx",
        f"docx 命中={docx_hit}，pdf 误返回={pdf_wrong}",
    ))

    # ---------- S7 修改日期 ----------
    # 名字必须唯一：同名文件会被 WorkBuddy 等工具备份到别处，导致日期过滤误命中
    # 名称用中文+十六进制，避免 "-" 被 Everything 当成运算符
    token = uuid.uuid4().hex[:6]
    dated = os.path.join(BASE, f"qdc日期样本{token}.txt")
    with open(dated, "w", encoding="utf-8") as f:
        f.write("date fixture\n")
    old = (datetime.now() - timedelta(days=400)).timestamp()
    os.utime(dated, (old, old))
    indexed_after = wait_until(lambda: any(dated in l for l in query(f"qdc日期样本{token}")[1]))
    c_old, l_old = query(f"qdc日期样本{token} dm:>=2020-01-01")
    c_new, l_new = query(f"qdc日期样本{token} dm:>=2026-01-01")
    old_hit = any(dated in l for l in l_old)
    new_hit = any(dated in l for l in l_new)
    results.append(case(
        "W2-S7", "修改日期过滤（dm:>=YYYY-MM-DD）",
        "pass" if old_hit and not new_hit else "fail",
        "400 天前的文件命中 dm:>=2020-01-01，不命中 dm:>=2026-01-01",
        f"索引可见耗时={indexed_after}s；>=2020 命中={old_hit}（{len(l_old)} 条），>=2026 命中={new_hit}（{len(l_new)} 条）",
        "dm:2020-2025 这种区间写法在本机不生效，应用使用的是 >= 形式",
    ))

    # ---------- S8 路径消失 ----------
    vanish_dir = os.path.join(BASE, "会消失的文件")
    src = os.path.join(vanish_dir, "临时文件待删除.txt")
    moved = os.path.join(BASE, "已移走-临时文件待删除.txt")
    moved_ok = False
    c_miss, l_miss = 1, []
    gone_after = None
    if os.path.isfile(src):
        shutil.move(src, moved)
        moved_ok = True
        gone_after = wait_until(
            lambda: not any(l == src for l in query("临时文件待删除")[1]), timeout=12
        )
        c_miss, l_miss = query("临时文件待删除")
        shutil.move(moved, src)  # 复原
        wait_until(lambda: any(l == src for l in query("临时文件待删除")[1]), timeout=8)
    stale = [l for l in l_miss if l == src]
    results.append(case(
        "W2-S8", "文件移走后索引的即时表现",
        "pass" if moved_ok and not stale else ("not-run" if not moved_ok else "fail"),
        "移走并等 1.5s 后，查询不再返回旧路径",
        f"移动成功={moved_ok}，索引失效耗时={gone_after}s，仍返回旧路径={bool(stale)}" if moved_ok else "夹具不存在，跳过",
        "新路径可能短暂出现；关键是不能继续返回已不存在的路径",
    ))

    # ---------- S9 真零命中 + 金丝雀 ----------
    ghost = "zzz-不存在-" + uuid.uuid4().hex[:8]
    c0, l0 = query(ghost)
    c1, l1 = query("desktop.ini", 1)
    results.append(case(
        "W2-S9", "真零命中 vs 后端无响应",
        "pass" if c0 == 0 and not l0 and c1 == 0 and l1 else "fail",
        "随机关键词 0 条且 exit=0；金丝雀 desktop.ini 有结果 → 可判定为「真的没有」",
        f"随机词 exit={c0} 条数={len(l0)}；金丝雀 exit={c1} 条数={len(l1)}",
    ))

    # ---------- S10 权限不足 ----------
    results.append(case(
        "W2-S10", "受限目录（权限不足）",
        "not-run",
        "受限目录里的文件返回候选级原因，不冒充空结果",
        "未执行：需要修改 ACL，可能影响系统目录，风险高于本轮收益",
    ))

    # ---------- S11 OneDrive 占位 ----------
    onedrive = os.path.join(os.environ["USERPROFILE"], "OneDrive")
    has_od = os.path.isdir(onedrive)
    results.append(case(
        "W2-S11", "OneDrive 占位文件",
        "blocked" if not has_od else "not-run",
        "占位文件只取元数据时给出合理提示，不触发下载",
        "未发现 OneDrive 同步目录" if not has_od else "存在 OneDrive 目录但未构造占位样本",
    ))

    summary = {
        "caseId": "W2-SEARCH-MATRIX",
        "ranAt": datetime.now().isoformat(timespec="seconds"),
        "environment": {
            "es": ES,
            "esVersion": subprocess.run([ES, "-version"], capture_output=True, text=True).stdout.strip(),
            "fixtureRoot": BASE,
            "indexedDrives": drives,
        },
        "status": "pass" if all(r["status"] in ("pass", "not-run", "blocked") for r in results)
                  and any(r["status"] == "pass" for r in results) else "fail",
        "cases": results,
    }

    text = json.dumps(summary, ensure_ascii=False, indent=2)
    if args.out:
        os.makedirs(os.path.dirname(args.out) or ".", exist_ok=True)
        with open(args.out, "w", encoding="utf-8") as f:
            f.write(text)
    print(text)
    return 0 if summary["status"] == "pass" else 1


if __name__ == "__main__":
    sys.exit(main())
