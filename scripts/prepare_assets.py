"""从原始立绘生成透明背景角色 PNG（M1 占位素材）。

方案第 12 阶段要求 Live2D 分层重绘；本脚本只做一次性静态抠图，
供桌宠窗口在 Live2D 制作完成前占位，不替代原画分层。

算法：从图像四边向内做「近白背景」连通域泛洪，保留角色内部白色区域，
再对边缘做半透明羽化与白边去除。
"""
from pathlib import Path

import numpy as np
from PIL import Image, ImageFilter
from scipy import ndimage

ROOT = Path(__file__).resolve().parent.parent   # qwen-desktop-companion/
SRC = ROOT.parent / "原始参考图" / "Qwen_角色立绘.jpg"
OUT = ROOT / "public" / "assets" / "qwen-character.png"
OUT_PORTRAIT = ROOT / "public" / "assets" / "qwen-portrait.png"


def main() -> None:
    im = Image.open(SRC).convert("RGB")
    rgb = np.asarray(im).astype(np.float32)
    h, w, _ = rgb.shape

    # 与纯白的距离，越小越像背景
    dist = np.sqrt(((255.0 - rgb) ** 2).sum(axis=2))
    near_white = dist < 26.0

    # 只保留与图像边框相连的白色区域作为背景
    labels, _ = ndimage.label(near_white)
    border_labels = set(labels[0, :]) | set(labels[-1, :]) | set(labels[:, 0]) | set(labels[:, -1])
    border_labels.discard(0)
    background = np.isin(labels, list(border_labels))

    alpha = np.where(background, 0.0, 1.0)

    # 边缘羽化：把紧贴背景的一圈像素按白度换算成半透明
    edge_band = ndimage.binary_dilation(background, iterations=2) & ~background
    soft = np.clip((dist - 6.0) / 34.0, 0.0, 1.0)
    alpha = np.where(edge_band, np.minimum(alpha, soft), alpha)
    alpha = ndimage.gaussian_filter(alpha, sigma=0.8)
    alpha = np.clip((alpha - 0.06) / 0.94, 0.0, 1.0)

    # 去白边：半透明像素按白色背景反预乘
    a = alpha[..., None]
    safe_a = np.maximum(a, 0.02)
    color = np.where(a > 0.01, (rgb - 255.0 * (1.0 - safe_a)) / safe_a, rgb)
    color = np.clip(color, 0.0, 255.0)

    rgba = np.dstack([color, alpha * 255.0]).astype(np.uint8)
    out = Image.fromarray(rgba, mode="RGBA")
    out = out.crop(out.getbbox())

    # 桌宠窗口按高度 1100px 保存，纹理尺寸受控（方案 8.2）
    scale = 1100 / out.height
    pet = out.resize((max(1, round(out.width * scale)), 1100), Image.LANCZOS)
    pet.save(OUT, optimize=True)

    # 主面板问候卡用头像：取上 34%，正方形裁切后加圆角遮罩由 CSS 处理
    portrait_h = int(out.height * 0.34)
    head = out.crop((0, 0, out.width, portrait_h))
    side = min(head.width, head.height)
    cx = head.width // 2
    box = (max(0, cx - side // 2), 0, max(0, cx - side // 2) + side, side)
    head = head.crop(box).resize((360, 360), Image.LANCZOS)
    head.save(OUT_PORTRAIT, optimize=True)

    print(f"character: {pet.size} -> {OUT}")
    print(f"portrait : {head.size} -> {OUT_PORTRAIT}")

    # 壁纸压缩，避免打包体积过大
    wall = Image.open(ROOT.parent / "原始参考图" / "深海鲸鱼壁纸.png").convert("RGB")
    wall.thumbnail((2560, 1440), Image.LANCZOS)
    wall.save(ROOT / "public" / "assets" / "deep-sea.jpg", quality=88, optimize=True)
    print("wallpaper:", wall.size)


if __name__ == "__main__":
    main()
