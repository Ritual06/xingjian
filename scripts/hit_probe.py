"""查询当前鼠标位置下的顶层窗口与前台窗口（物理坐标，Per-Monitor DPI aware）。"""
import ctypes
import json
import sys
from ctypes import wintypes

ctypes.windll.shcore.SetProcessDpiAwareness(2)
u = ctypes.WinDLL("user32", use_last_error=True)
u.WindowFromPoint.argtypes = [wintypes.POINT]
u.WindowFromPoint.restype = wintypes.HWND
u.GetAncestor.restype = wintypes.HWND
u.GetForegroundWindow.restype = wintypes.HWND


def describe(h):
    if not h:
        return None
    title = ctypes.create_unicode_buffer(256)
    cls = ctypes.create_unicode_buffer(256)
    u.GetWindowTextW(h, title, 256)
    u.GetClassNameW(h, cls, 256)
    pid = wintypes.DWORD()
    u.GetWindowThreadProcessId(h, ctypes.byref(pid))
    ex = u.GetWindowLongW(h, -20)
    return {"hwnd": int(h), "title": title.value, "class": cls.value, "pid": pid.value,
            "exTransparent": bool(ex & 0x20)}


pt = wintypes.POINT()
u.GetCursorPos(ctypes.byref(pt))
under = u.GetAncestor(u.WindowFromPoint(pt), 2)  # GA_ROOT
sys.stdout.reconfigure(encoding="utf-8")
print(json.dumps({"cursor": [pt.x, pt.y], "under": describe(under),
                  "foreground": describe(u.GetForegroundWindow())}, ensure_ascii=False))
