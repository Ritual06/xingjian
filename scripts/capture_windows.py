"""按物理矩形截取本程序各窗口（Per-Monitor DPI aware），只截应用窗口不截整屏。

用法: python -I build/capture_windows.py <输出目录> <前缀>
输出: <前缀>-<窗口标题>.png 与 <前缀>-rects.json
"""
import ctypes
import json
import pathlib
import subprocess
import sys

ctypes.windll.shcore.SetProcessDpiAwareness(2)
from PIL import ImageGrab  # noqa: E402  需在 DPI 声明之后导入

out = pathlib.Path(sys.argv[1])
prefix = sys.argv[2]
out.mkdir(parents=True, exist_ok=True)
probe = pathlib.Path(__file__).resolve().parent.parent / "scripts" / "win_layout_probe.py"
raw = subprocess.run([sys.executable, "-I", str(probe), "list"], capture_output=True)
try:
    text = raw.stdout.decode("utf-8")
except UnicodeDecodeError:
    text = raw.stdout.decode("gbk", errors="replace")
data = json.loads(text)
sys.stdout.reconfigure(encoding="utf-8")
safe = {"Qwen": "pet", "Qwen 助手": "main", "QQ 音乐": "music"}
saved = []
for w in data.get("windows", []):
    name = safe.get(w["title"], "win-" + str(w["hwnd"]))
    box = (w["x"], w["y"], w["x"] + w["w"], w["y"] + w["h"])
    img = ImageGrab.grab(bbox=box, all_screens=True)
    path = out / f"{prefix}-{name}.png"
    img.save(path)
    saved.append({"name": name, "title": w["title"], "rect": [w["x"], w["y"], w["w"], w["h"]], "file": path.name})
(out / f"{prefix}-rects.json").write_text(json.dumps(saved, ensure_ascii=False, indent=2), encoding="utf-8")
print(json.dumps(saved, ensure_ascii=False))
