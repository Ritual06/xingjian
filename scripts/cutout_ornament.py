"""把本地生图（白底）的黄铜饰件抠成透明 webp，并按蓝宝石定位（星盘指针 / 面板顶饰）。

用法：
  py -3.13 scripts/cutout_ornament.py hand  <源png> public/assets/stage/dial-hand.webp
  py -3.13 scripts/cutout_ornament.py crest <源png> public/assets/stage/panel-crest.webp

- 抠底：「中性且很亮」的像素算背景（白底、镂空里透出的白），金色高光偏黄（B 通道低）不会被误抠；
  边缘按白底反算颜色，去掉白边。
- 色调：生图的金偏黄偏艳，往星盘框的旧金拉一点（降饱和、压高光）。
- hand：蓝宝石质心 = 转轴；输出 784×784（显示 392，2 倍清晰度），转轴在画布正中，针尖在半径 TIP_R×2 处、指向 +x。
- crest：蓝宝石质心 = 中心；裁到内容边界后等比缩到宽 400，并把蓝宝石放在竖直正中。
"""
import sys
from pathlib import Path

import numpy as np
from PIL import Image

TIP_R = 168  # 显示坐标下针尖到转轴的距离（与 FrameDial 的指针画布一致）


def cutout(rgb: np.ndarray) -> np.ndarray:
    f = rgb.astype(np.float32)
    mn = f.min(axis=2)
    mx = f.max(axis=2)
    chroma = mx - mn
    # 背景置信度：越亮越中性越像白底
    bright = np.clip((mn - 200.0) / 40.0, 0, 1)
    neutral = np.clip((30.0 - chroma) / 20.0, 0, 1)
    bg = bright * neutral
    alpha = 1.0 - bg
    a = np.clip(alpha, 1e-3, 1)[..., None]
    # 反算颜色：观测 = a*前景 + (1-a)*白
    fg = np.clip((f - (1 - a) * 255.0) / a, 0, 255)
    # 往旧金拉：降饱和 18%，整体压暗一点
    gray = fg.mean(axis=2, keepdims=True)
    fg = gray + (fg - gray) * 0.82
    fg = fg * 0.94
    out = np.concatenate([np.clip(fg, 0, 255), (alpha * 255)[..., None]], axis=2)
    out[..., 3][alpha < 0.04] = 0
    return out.astype(np.uint8)


def sapphire_center(rgb: np.ndarray) -> tuple[float, float]:
    f = rgb.astype(np.int32)
    r, g, b = f[..., 0], f[..., 1], f[..., 2]
    mask = (b > 90) & (b > r + 40) & (b > g + 30)
    ys, xs = np.nonzero(mask)
    assert len(xs) > 30, "没找到蓝宝石"
    return float(xs.mean()), float(ys.mean())


def bbox(alpha: np.ndarray):
    ys, xs = np.nonzero(alpha > 10)
    return xs.min(), ys.min(), xs.max(), ys.max()


def hand(src: Path, dst: Path):
    rgb = np.array(Image.open(src).convert("RGB"))
    cx, cy = sapphire_center(rgb)
    rgba = cutout(rgb)
    x0, y0, x1, y1 = bbox(rgba[..., 3])
    length = x1 - cx  # 转轴到针尖
    scale = (TIP_R * 2) / length
    img = Image.fromarray(rgba, "RGBA")
    w, h = img.size
    img = img.resize((round(w * scale), round(h * scale)), Image.LANCZOS)
    canvas = Image.new("RGBA", (784, 784), (0, 0, 0, 0))
    canvas.paste(img, (round(392 - cx * scale), round(392 - cy * scale)), img)
    canvas.save(dst, "WEBP", quality=92, method=6)
    print(f"hand: pivot=({cx:.0f},{cy:.0f}) tip_x={x1} scale={scale:.4f} -> {dst} {dst.stat().st_size // 1024} KiB")


def crest(src: Path, dst: Path):
    rgb = np.array(Image.open(src).convert("RGB"))
    cx, cy = sapphire_center(rgb)
    rgba = cutout(rgb)
    x0, y0, x1, y1 = bbox(rgba[..., 3])
    half_h = max(cy - y0, y1 - cy) + 2
    half_w = max(cx - x0, x1 - cx) + 2
    box = (round(cx - half_w), round(cy - half_h), round(cx + half_w), round(cy + half_h))
    img = Image.fromarray(rgba, "RGBA").crop(box)
    w = 400
    img = img.resize((w, round(img.height * w / img.width)), Image.LANCZOS)
    img.save(dst, "WEBP", quality=92, method=6)
    print(f"crest: center=({cx:.0f},{cy:.0f}) size={img.size} ratio={img.width / img.height:.2f} -> {dst} {dst.stat().st_size // 1024} KiB")


if __name__ == "__main__":
    kind, src, dst = sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3])
    {"hand": hand, "crest": crest}[kind](src, dst)
