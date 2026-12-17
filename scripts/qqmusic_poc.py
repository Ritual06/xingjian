#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""QQ 音乐精准点歌 POC：UI 行号 + 标题回读。

三条关分别对应：
    关一  read     读出「我喜欢」当前**显示顺序**的前 N 行（标题/歌手/屏幕行号）
    关二  identity 说明能拿到什么身份（本机只有标题+歌手，没有 songmid）
    关三  play     点击第 N 行 → 读窗口标题回读，确认是否真的换了曲目

为什么不走别的路：
    - 客户端只监听 4 个高位回环端口，是 CEF 自连接，不是可调用的服务；
    - %APPDATA%\\Tencent\\QQMusic\\qmlist64.db 是加密库（sqlite 打开报 not a database）；
    - UIA 里导航项与列表行都是自绘控件，没有 Invoke/SelectionItem 模式，
      只能用坐标点击触发（本脚本用 SendInput）。

依赖：comtypes（仅 POC 用，不进产品依赖）+ 已登录的 QQ 音乐客户端。

用法：
    python scripts/qqmusic_poc.py read  --limit 10
    python scripts/qqmusic_poc.py play  --index 2 --limit 3
    python scripts/qqmusic_poc.py all   --out docs/evidence/<日期>/W3-MUSIC/result.json
"""

import argparse
import ctypes
import json
import os
import subprocess
import sys
import time
from ctypes import wintypes

MAIN_CLASS = "TXGuiFoundation"
NAV_NAME = "喜欢"  # 实际名形如「喜欢·452」，按前缀匹配


def ensure_comtypes():
    try:
        import comtypes.client  # noqa: F401
        return True
    except ImportError:
        lib = os.path.join(os.environ.get("TEMP", ""), "pylibs")
        if os.path.isdir(lib):
            sys.path.insert(0, lib)
            try:
                import comtypes.client  # noqa: F401
                return True
            except ImportError:
                return False
        return False


def uia():
    import comtypes.client
    comtypes.client.GetModule(os.path.join(os.environ["WINDIR"], "System32", "UIAutomationCore.dll"))
    from comtypes.gen import UIAutomationClient as UIA
    api = comtypes.client.CreateObject(UIA.CUIAutomation, interface=UIA.IUIAutomation)
    return api, UIA


def find_main_window(pid=None):
    """找 QQ 音乐主窗口：TXGuiFoundation 且面积最大（标题是当前曲目，会变）。"""
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    proc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    best = None

    def cb(hwnd, _):
        nonlocal best
        if not user32.IsWindowVisible(hwnd):
            return True
        cls = ctypes.create_unicode_buffer(256)
        user32.GetClassNameW(hwnd, cls, 256)
        if cls.value != MAIN_CLASS:
            return True
        wp = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(wp))
        if pid and wp.value != pid:
            return True
        r = wintypes.RECT()
        user32.GetWindowRect(hwnd, ctypes.byref(r))
        area = (r.right - r.left) * (r.bottom - r.top)
        if area > 200000 and (best is None or area > best[0]):
            best = (area, hwnd)
        return True

    user32.EnumWindows(proc(cb), 0)
    return best[1] if best else None


def qqmusic_pid():
    import psutil
    for p in psutil.process_iter(["pid", "name"]):
        if (p.info["name"] or "").lower() == "qqmusic.exe":
            return p.info["pid"]
    return None


def window_title(hwnd):
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    n = user32.GetWindowTextLengthW(hwnd)
    buf = ctypes.create_unicode_buffer(n + 1)
    user32.GetWindowTextW(hwnd, buf, n + 1)
    return buf.value.strip()


def click(x, y, hwnd=None, double=True):
    """客户端是自绘列表，**单击只选中、双击才播放**（实测）。"""
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    user32.SetProcessDPIAware()
    if hwnd:
        user32.ShowWindow(hwnd, 9)  # SW_RESTORE
        user32.SetForegroundWindow(hwnd)
        time.sleep(0.45)
    user32.SetCursorPos(int(x), int(y))
    time.sleep(0.12)
    clicks = 2 if double else 1
    for _ in range(clicks):
        user32.mouse_event(0x0002, 0, 0, 0, 0)  # LEFTDOWN
        time.sleep(0.03)
        user32.mouse_event(0x0004, 0, 0, 0, 0)  # LEFTUP
        time.sleep(0.06)


def read_rows(api, UIA, root, limit):
    """按屏幕 y 排序还原显示顺序：每行 = 标题(y) + 歌手(y+32)，行距约 87。"""
    cond = api.CreatePropertyCondition(UIA.UIA_ControlTypePropertyId, UIA.UIA_HyperlinkControlTypeId)
    items = root.FindAll(UIA.TreeScope_Descendants, cond)
    raw = []
    for i in range(items.Length):
        e = items.GetElement(i)
        name = (e.CurrentName or "").strip()
        if not name:
            continue
        r = e.CurrentBoundingRectangle
        raw.append({"y": r.top, "x": r.left, "name": name})

    if not raw:
        return []

    # 以 y 聚成行：相差小于 40px 视为同一行
    raw.sort(key=lambda d: (d["y"], d["x"]))
    rows, cur = [], None
    for it in raw:
        if cur is None or it["y"] - cur["y"] > 40:
            cur = {"y": it["y"], "cells": [it]}
            rows.append(cur)
        else:
            cur["cells"].append(it)

    out = []
    for idx, row in enumerate(rows[:limit]):
        cells = sorted(row["cells"], key=lambda c: c["x"])
        title = cells[0]["name"]
        artist = cells[1]["name"] if len(cells) > 1 else ""
        out.append({
            "displayedIndex": idx + 1,
            "title": title,
            "artist": artist,
            "screenY": row["y"],
            "click": {"x": cells[0]["x"] + 20, "y": row["y"] + 20},
        })
    return out


def open_likes(api, UIA, hwnd, root):
    """点左侧「喜欢·N」导航；找不到说明界面没暴露，返回 None。"""
    all_el = root.FindAll(UIA.TreeScope_Descendants, api.CreateTrueCondition())
    for i in range(all_el.Length):
        e = all_el.GetElement(i)
        name = (e.CurrentName or "").strip()
        if name.startswith(NAV_NAME) and "·" in name:
            r = e.CurrentBoundingRectangle
            click((r.left + r.right) // 2, (r.top + r.bottom) // 2, hwnd)
            time.sleep(2.5)
            return name
    return None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("action", choices=["read", "play", "all", "info"])
    ap.add_argument("--limit", type=int, default=10)
    ap.add_argument("--index", type=int, default=1, help="点击第几行（1 起）")
    ap.add_argument("--out", default="")
    args = ap.parse_args()

    # 必须在任何 UIA/COM 调用之前声明 DPI 感知：
    # 否则 UIA 返回的是被虚拟化的逻辑坐标，而 SetCursorPos 按物理像素解释，
    # 点击会落到完全不同的位置（实测偏了 1800px，像「点了但没反应」）。
    ctypes.WinDLL("user32").SetProcessDPIAware()

    if not ensure_comtypes():
        print("缺少 comtypes；POC 环境未就绪", file=sys.stderr)
        return 2

    pid = qqmusic_pid()
    hwnd = find_main_window(pid)
    if not hwnd:
        print("找不到 QQ 音乐主窗口（可能最小化到托盘了）", file=sys.stderr)
        return 3

    api, UIA = uia()
    root = api.ElementFromHandle(hwnd)
    result = {
        "ranAt": time.strftime("%Y-%m-%dT%H:%M:%S"),
        "pid": pid,
        "hwnd": hwnd,
        "windowTitleBefore": window_title(hwnd),
    }

    if args.action == "info":
        print(json.dumps(result, ensure_ascii=False, indent=2))
        return 0

    if args.action in ("read", "all"):
        nav = open_likes(api, UIA, hwnd, root)
        result["navigatedTo"] = nav
        root = api.ElementFromHandle(hwnd)
        rows = read_rows(api, UIA, root, args.limit)
        result["rows"] = rows
        result["readAt"] = time.strftime("%Y-%m-%dT%H:%M:%S")

    if args.action in ("play", "all"):
        index = args.index
        root = api.ElementFromHandle(hwnd)
        if args.action == "play":
            rows = read_rows(api, UIA, root, max(index, args.limit))
            result["rows"] = rows
        else:
            rows = result.get("rows", [])
        if not rows or index > len(rows):
            result["playError"] = f"第 {index} 行不在当前可见范围内（可见 {len(rows)} 行）"
        else:
            target = rows[index - 1]
            before = window_title(hwnd)

            # 页面切换动画期间读到的坐标会偏：点之前确认它确实落在窗口内，
            # 不在就等一拍重读一次，避免「点了没反应」被记成功能不可用
            import ctypes as _ct
            rect = wintypes.RECT()
            _ct.WinDLL("user32").GetWindowRect(hwnd, _ct.byref(rect))
            cx, cy = target["click"]["x"], target["click"]["y"]
            if not (rect.left <= cx <= rect.right and rect.top <= cy <= rect.bottom):
                time.sleep(1.5)
                rows = read_rows(api, UIA, api.ElementFromHandle(hwnd), max(index, args.limit))
                target = rows[index - 1]
                cx, cy = target["click"]["x"], target["click"]["y"]

            click(cx, cy, hwnd)
            time.sleep(2.5)
            after = window_title(hwnd)
            result["play"] = {
                "targetDisplayedIndex": index,
                "targetTitle": target["title"],
                "targetArtist": target["artist"],
                "titleBefore": before,
                "titleAfter": after,
                # 只有当回读标题与目标行标题一致时才敢说「确认」
                "identityConfirmed": target["title"] in after,
                "observedAt": time.strftime("%Y-%m-%dT%H:%M:%S"),
            }

    text = json.dumps(result, ensure_ascii=False, indent=2)
    if args.out:
        os.makedirs(os.path.dirname(args.out) or ".", exist_ok=True)
        with open(args.out, "w", encoding="utf-8") as f:
            f.write(text)
    print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
