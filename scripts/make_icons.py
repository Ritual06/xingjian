"""生成 Tauri 需要的图标：圆角深海底 + 蓝紫晶体标记。"""
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "src-tauri" / "icons"
OUT.mkdir(parents=True, exist_ok=True)

S = 1024


def gradient(size: int) -> Image.Image:
    y, x = np.mgrid[0:size, 0:size].astype(np.float32) / size
    t = np.clip(0.62 * y + 0.38 * (1 - x) * 0.55, 0, 1)
    top = np.array([35, 56, 104], dtype=np.float32)
    bottom = np.array([8, 15, 32], dtype=np.float32)
    rgb = top[None, None, :] * (1 - t[..., None]) + bottom[None, None, :] * t[..., None]
    # 左上角柔光
    glow = np.clip(1 - np.sqrt((x - 0.28) ** 2 + (y - 0.18) ** 2) / 0.55, 0, 1) ** 2
    rgb = rgb + glow[..., None] * np.array([70, 90, 170], dtype=np.float32)
    return Image.fromarray(np.clip(rgb, 0, 255).astype(np.uint8), "RGB")


base = gradient(S).convert("RGBA")

# 圆角遮罩
mask = Image.new("L", (S, S), 0)
d = ImageDraw.Draw(mask)
d.rounded_rectangle([0, 0, S - 1, S - 1], radius=int(S * 0.23), fill=255)
base.putalpha(mask)

draw = ImageDraw.Draw(base)
cx = cy = S / 2
outer = S * 0.33
inner = S * 0.19

# 外菱形（描边）
def diamond(r: float):
    return [(cx, cy - r), (cx + r * 0.86, cy), (cx, cy + r), (cx - r * 0.86, cy)]


draw.line(diamond(outer) + [diamond(outer)[0]], fill=(166, 181, 245, 235), width=int(S * 0.022), joint="curve")
# 内菱形（实心）
inner_pts = diamond(inner)
inner_layer = Image.new("RGBA", (S, S), (0, 0, 0, 0))
ImageDraw.Draw(inner_layer).polygon(inner_pts, fill=(126, 148, 232, 215))
base.alpha_composite(inner_layer)
# 中心圆点（用背景色挖空，形成「Q」的视觉焦点）
draw.ellipse(
    [cx - S * 0.052, cy - S * 0.052, cx + S * 0.052, cy + S * 0.052],
    fill=(10, 18, 38, 255),
)
draw.line(
    [(cx + S * 0.030, cy + S * 0.030), (cx + S * 0.098, cy + S * 0.098)],
    fill=(10, 18, 38, 255),
    width=int(S * 0.024),
)

if __name__ == "__main__":
    sizes = {"32x32.png": 32, "128x128.png": 128, "128x128@2x.png": 256, "icon.png": 512}
    for name, size in sizes.items():
        base.resize((size, size), Image.LANCZOS).save(OUT / name, optimize=True)

    ico_sizes = [(16, 16), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)]
    base.resize((256, 256), Image.LANCZOS).save(
        OUT / "icon.ico", sizes=ico_sizes
    )
    print("icons ->", OUT)
