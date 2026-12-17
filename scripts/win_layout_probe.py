#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""窗口布局验收探针：只做「读窗口矩形 / 移动窗口」，不注入键鼠。

用途：自动复现 W1-LAYOUT-* 用例。移动等价于用户拖动结束后的位置，
因此可以验证尾沿防抖与重启恢复，而不需要真的按住鼠标。

用法：
    python scripts/win_layout_probe.py list
    python scripts/win_layout_probe.py rect --title "Qwen 助手"
    python scripts/win_layout_probe.py move --title "Qwen 助手" --x 300 --y 200
    python scripts/win_layout_probe.py sweep --title "Qwen 助手" --x 300 --y 200 \
        --steps 10 --interval 0.2

坐标系：全部是**物理**像素。进程启动时声明 per-monitor DPI aware，
否则 Windows 会把坐标虚拟化，150% 屏上读到的数字会差 1.5 倍。

注意：只操作本程序自己的窗口，不触碰其他进程。
"""

import argparse
import ctypes
import json
import sys
import time
from ctypes import wintypes

user32 = ctypes.WinDLL("user32", use_last_error=True)

SWP_NOZORDER = 0x0004
SWP_NOACTIVATE = 0x0010

WNDENUMPROC = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)


def set_dpi_aware():
    try:
        ctypes.windll.shcore.SetProcessDpiAwareness(2)  # per-monitor
    except Exception:
        try:
            user32.SetProcessDPIAware()
        except Exception:
            pass


def window_text(hwnd):
    n = user32.GetWindowTextLengthW(hwnd)
    buf = ctypes.create_unicode_buffer(n + 1)
    user32.GetWindowTextW(hwnd, buf, n + 1)
    return buf.value


def window_pid(hwnd):
    pid = wintypes.DWORD()
    user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
    return pid.value


def window_rect(hwnd):
    r = wintypes.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    return {"x": r.left, "y": r.top, "w": r.right - r.left, "h": r.bottom - r.top}


def pids_of(name):
    """按进程名取 pid，避免依赖第三方库。"""
    import subprocess

    out = subprocess.run(
        ["tasklist", "/FI", f"IMAGENAME eq {name}", "/FO", "CSV", "/NH"],
        capture_output=True,
        text=True,
        encoding="mbcs",
        errors="replace",
    ).stdout
    pids = []
    for line in out.splitlines():
        parts = [p.strip('"') for p in line.split('","')]
        if len(parts) > 1 and parts[0].lower() == name.lower():
            try:
                pids.append(int(parts[1]))
            except ValueError:
                pass
    return pids


def visible_windows(pids):
    found = []

    def cb(hwnd, _):
        if not user32.IsWindowVisible(hwnd):
            return True
        if window_pid(hwnd) not in pids:
            return True
        title = window_text(hwnd)
        if not title:
            return True
        found.append({"hwnd": hwnd, "title": title, **window_rect(hwnd)})
        return True

    user32.EnumWindows(WNDENUMPROC(cb), 0)
    return found


def find(title, pids):
    for w in visible_windows(pids):
        if w["title"] == title:
            return w
    return None


def move(hwnd, x, y, w=None, h=None):
    cur = window_rect(hwnd)
    user32.SetWindowPos(
        hwnd,
        0,
        int(x),
        int(y),
        int(w if w is not None else cur["w"]),
        int(h if h is not None else cur["h"]),
        SWP_NOZORDER | SWP_NOACTIVATE,
    )


def monitors():
    """枚举显示器：物理矩形、工作区、是否主屏。用于多屏用例取证。"""
    found = []
    MONITORINFOF_PRIMARY = 0x1

    class MONITORINFOEXW(ctypes.Structure):
        _fields_ = [
            ("cbSize", wintypes.DWORD),
            ("rcMonitor", wintypes.RECT),
            ("rcWork", wintypes.RECT),
            ("dwFlags", wintypes.DWORD),
            ("szDevice", wintypes.WCHAR * 32),
        ]

    MONITORENUMPROC = ctypes.WINFUNCTYPE(
        wintypes.BOOL, wintypes.HMONITOR, wintypes.HDC, ctypes.POINTER(wintypes.RECT), wintypes.LPARAM
    )

    def cb(hmon, hdc, lprc, lparam):
        info = MONITORINFOEXW()
        info.cbSize = ctypes.sizeof(MONITORINFOEXW)
        if user32.GetMonitorInfoW(hmon, ctypes.byref(info)):
            found.append({
                "device": info.szDevice,
                "primary": bool(info.dwFlags & MONITORINFOF_PRIMARY),
                "monitor": [info.rcMonitor.left, info.rcMonitor.top, info.rcMonitor.right, info.rcMonitor.bottom],
                "work": [info.rcWork.left, info.rcWork.top, info.rcWork.right, info.rcWork.bottom],
                "width": info.rcMonitor.right - info.rcMonitor.left,
                "height": info.rcMonitor.bottom - info.rcMonitor.top,
            })
        return True

    user32.EnumDisplayMonitors(None, None, MONITORENUMPROC(cb), 0)
    return found


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("action", choices=["list", "rect", "move", "sweep", "monitors"])
    ap.add_argument("--process", default="qwen-desktop-companion.exe")
    ap.add_argument("--title")
    ap.add_argument("--x", type=int)
    ap.add_argument("--y", type=int)
    ap.add_argument("--w", type=int)
    ap.add_argument("--h", type=int)
    ap.add_argument("--steps", type=int, default=10)
    ap.add_argument("--interval", type=float, default=0.2)
    args = ap.parse_args()

    set_dpi_aware()
    pids = pids_of(args.process)
    if not pids:
        print(json.dumps({"error": f"进程未运行：{args.process}"}, ensure_ascii=False))
        return 1

    if args.action == "monitors":
        print(json.dumps(monitors(), ensure_ascii=False, indent=2))
        return 0

    if args.action == "list":
        print(json.dumps({"pids": pids, "windows": visible_windows(pids)}, ensure_ascii=False))
        return 0

    if not args.title:
        print(json.dumps({"error": "需要 --title"}, ensure_ascii=False))
        return 1

    target = find(args.title, pids)
    if not target:
        print(json.dumps({"error": f"找不到窗口：{args.title}"}, ensure_ascii=False))
        return 1

    if args.action == "rect":
        print(json.dumps({k: v for k, v in target.items() if k != "hwnd"}, ensure_ascii=False))
        return 0

    if args.x is None or args.y is None:
        print(json.dumps({"error": "move/sweep 需要 --x --y"}, ensure_ascii=False))
        return 1

    if args.action == "move":
        move(target["hwnd"], args.x, args.y, args.w, args.h)
        time.sleep(0.05)
        print(json.dumps(window_rect(target["hwnd"]), ensure_ascii=False))
        return 0

    # sweep：从当前位置线性移动到目标位置，模拟一次真实拖动（多帧位移动）
    start = window_rect(target["hwnd"])
    for i in range(1, args.steps + 1):
        nx = start["x"] + (args.x - start["x"]) * i / args.steps
        ny = start["y"] + (args.y - start["y"]) * i / args.steps
        move(target["hwnd"], round(nx), round(ny), args.w, args.h)
        time.sleep(args.interval)
    print(json.dumps(window_rect(target["hwnd"]), ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
