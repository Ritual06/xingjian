"""把 assets/art-src/ 里的原图切成舞台窗口用的成品（public/assets/stage/*.webp）。

产出：dial-face-plain、dial-pointer、panel-frame、panel-crown、ticket-*、seal-*、clip、medallion、paper。
已弃用、不再产出（成品也已从 public/ 移除）：dial-rim、dial-rim-thin、dial-face（带刻度盘面）、dial-rete；
dial-pointer 仍要从 dial-rete 原图里切，所以只读取、不保存网环。
只读原图、只写成品目录；坐标是对 batch1 原图实测的（见开发日志 R1 美术接入一节），换图要重新量。
用法：py -3.13 scripts/build_stage_art.py
"""
from __future__ import annotations

import math
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "assets" / "art-src"
OUT = ROOT / "public" / "assets" / "stage"
TH = 24  # alpha 阈值：低于它算透明


def load(name: str) -> Image.Image:
    return Image.open(SRC / "batch1" / f"{name}.png").convert("RGBA")


def bbox(im: Image.Image) -> tuple[int, int, int, int]:
    box = im.getchannel("A").point(lambda v: 255 if v > TH else 0).getbbox()
    assert box, "整张透明"
    return box


def save(im: Image.Image, name: str, quality: int = 88) -> None:
    path = OUT / f"{name}.webp"
    im.save(path, "WEBP", quality=quality, method=6)
    print(f"{name:16} {im.width}x{im.height}  {path.stat().st_size / 1024:6.1f} KB")


def square_fit(im: Image.Image, size: int) -> Image.Image:
    """按不透明内容裁出再拉成正方形：顺带纠正原图轻微的椭圆与偏心"""
    return im.crop(bbox(im)).resize((size, size), Image.LANCZOS)


def pointer_only(rete_square: Image.Image) -> Image.Image:
    """从网环图（以轴钉为中心的 1200 方块）里只切出指针与轴钉，并把指针转成水平（右端=0°）。

    实测：两端轴线约在 328.4° 与 148.7°（图像坐标，y 向下）；杆身半宽在环带内只有约 7，
    两枚圆饰处约 37，矛尖约 20。环带（半径约 410–515）里只取窄窄一条，免得把十二宫浮雕带出来。
    """
    w = rete_square.width
    c = w / 2
    axes = [math.radians(328.4), math.radians(148.7)]
    mask = Image.new("L", rete_square.size, 0)
    mp = mask.load()
    for y in range(w):
        for x in range(w):
            dx, dy = x + 0.5 - c, y + 0.5 - c
            r = math.hypot(dx, dy)
            if r <= 64:
                mp[x, y] = 255
                continue
            # 取离得近的那一端的轴线，量垂直距离
            best = min(axes, key=lambda t: abs(math.atan2(math.sin(math.atan2(dy, dx) - t), math.cos(math.atan2(dy, dx) - t))))
            along = dx * math.cos(best) + dy * math.sin(best)
            off = abs(-dx * math.sin(best) + dy * math.cos(best))
            if along <= 0:
                continue
            half_w = 5 if 395 <= r <= 528 else 40
            if off > half_w:
                continue
            # 尾端（148.7° 那头）只留一小截配重，110–150 之间渐隐；否则两头一样长，看不出哪头在指
            if best == axes[1]:
                if r > 150:
                    continue
                if r > 110:
                    mp[x, y] = int(255 * (150 - r) / 40)
                    continue
            mp[x, y] = 255
    out = rete_square.copy()
    out.putalpha(Image.composite(out.getchannel("A"), Image.new("L", out.size, 0), mask))
    # 图像坐标 328.4° 即视觉上「右上 31.6°」；顺时针转 31.6° 让这一端指向正右
    return out.rotate(-(360 - 328.4), resample=Image.BICUBIC, center=(c, c))


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)

    # ---------- 星盘：素面盘面 + 指针（盘沿 / 带刻度盘面 / 网环成品已弃用，不再产出） ----------
    save(square_fit(load("dial-face-plain"), 720), "dial-face-plain")
    # 指针要从网环原图里切：按中心轴钉（实测约在 660,600）取正方形，旋转中心才是轴钉；网环本身不再保存
    rete = load("dial-rete")
    cx, cy, half = 660, 600, 600
    rete_sq = rete.crop((cx - half, cy - half, cx + half, cy + half))
    # 单独的指针：跟着鼠标转
    save(pointer_only(rete_sq).resize((512, 512), Image.LANCZOS), "dial-pointer")

    # ---------- 面板：去掉顶部冠饰得到可拉伸的边框，冠饰单独出 ----------
    panel = load("panel")
    crown = panel.crop((440, 15, 1020, 172))
    frame = panel.copy()
    clean = panel.crop((300, 0, 301, 180))  # 顶边直线段的一列（冠饰之外）
    for x in range(446, 1016):
        frame.paste(clean, (x, 0))
    frame = frame.crop((11, 139, 1439, 1049))  # 去掉四周透明留白
    half_size = (frame.width // 2, frame.height // 2)
    save(frame.resize(half_size, Image.LANCZOS), "panel-frame")
    save(crown.resize((crown.width // 2, crown.height // 2), Image.LANCZOS), "panel-crown")

    # ---------- 票据 / 火漆 / 长尾夹 ----------
    tickets = load("tickets")
    parts = {
        "ticket-file": (72, 40, 1056, 352),  # 浑天仪
        "ticket-app": (72, 384, 1056, 664),  # 云与星
        "ticket-music": (72, 704, 1056, 984),  # 月相
        "seal-red": (1144, 48, 1456, 352),
        "seal-green": (1152, 376, 1456, 672),
        "clip": (1144, 696, 1464, 968),
    }
    for name, rough in parts.items():
        piece = tickets.crop(rough)
        piece = piece.crop(bbox(piece))
        if name.startswith("ticket"):
            piece = piece.resize((piece.width // 2, piece.height // 2), Image.LANCZOS)
        else:
            k = 160 / max(piece.size)
            piece = piece.resize((round(piece.width * k), round(piece.height * k)), Image.LANCZOS)
        save(piece, name)

    # ---------- 圆钮：六枚一样，取第一枚 ----------
    medal = load("medallions").crop((44, 32, 491, 480))
    save(medal.resize((192, 192), Image.LANCZOS), "medallion")

    # ---------- 本地生成的旧纸（不透明，提示条底纹） ----------
    paper = SRC / "local" / "paper.png"
    if paper.exists():
        save(Image.open(paper).convert("RGB").resize((512, 512), Image.LANCZOS), "paper", quality=82)


if __name__ == "__main__":
    main()
