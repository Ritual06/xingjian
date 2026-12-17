"""每 200 ms 采样一次本程序各顶层窗口的可见性与前台窗口，持续 N 秒。"""
import ctypes
import json
import sys
import time
from ctypes import wintypes

u = ctypes.WinDLL("user32")
u.GetForegroundWindow.restype = wintypes.HWND
PID = int(sys.argv[1])
SECONDS = float(sys.argv[2]) if len(sys.argv) > 2 else 6


def windows():
    found = {}

    @ctypes.WINFUNCTYPE(ctypes.c_bool, wintypes.HWND, wintypes.LPARAM)
    def cb(h, _):
        pid = wintypes.DWORD()
        u.GetWindowThreadProcessId(h, ctypes.byref(pid))
        if pid.value == PID:
            buf = ctypes.create_unicode_buffer(64)
            u.GetWindowTextW(h, buf, 64)
            if buf.value:
                found[buf.value] = bool(u.IsWindowVisible(h))
        return True

    u.EnumWindows(cb, 0)
    return found


sys.stdout.reconfigure(encoding="utf-8")
start = time.time()
last = None
while time.time() - start < SECONDS:
    state = windows()
    fg = u.GetForegroundWindow()
    buf = ctypes.create_unicode_buffer(64)
    u.GetWindowTextW(fg, buf, 64)
    snap = (json.dumps(state, ensure_ascii=False, sort_keys=True), buf.value)
    if snap != last:
        print(f"{time.time() - start:5.2f}s visible={snap[0]} foreground={snap[1]!r}", flush=True)
        last = snap
    time.sleep(0.2)
