"""在指定物理矩形放一块「高对比文字背景」并压到 Z 序最底层，用于检查窗口是否透字（Q16-F1）。

用法: python -I scripts/backdrop_probe.py <x> <y> <w> <h> [秒]
只创建本进程自己的窗口，到时自动关闭；不碰其他程序。
"""
import ctypes
import sys
import tkinter as tk

ctypes.windll.shcore.SetProcessDpiAwareness(2)
x, y, w, h = (int(v) for v in sys.argv[1:5])
seconds = float(sys.argv[5]) if len(sys.argv) > 5 else 60

root = tk.Tk()
root.overrideredirect(True)
root.configure(bg="#000000")
root.geometry(f"{w}x{h}+{x}+{y}")
text = "\n".join(["透字检测 BACKDROP 75 KB 否 2026/9/2 11:42"] * 40)
tk.Label(root, text=text, fg="#ffffff", bg="#000000", font=("Microsoft YaHei UI", 22, "bold"), justify="left").pack(anchor="nw")
root.update()
root.lower()
root.after(int(seconds * 1000), root.destroy)
root.mainloop()
