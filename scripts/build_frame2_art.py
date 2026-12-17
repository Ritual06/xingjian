"""把 GPT 出的第二批星盘素材（assets/art-src/batch2/）处理成原型用的成品，并测出几何写成 JSON。

输入（用户用 GPT 按效果图画风生成，2026-11-14）：
  frame-ring.png       圆框：左半圈框带宽（放钮的月牙形轨道），右半圈窄，左右各一枚菱形饰件
  ornament-top.png     顶部饰件：四角星芒 + 蓝宝石 + 两道轨道环 + 两颗珍珠
  ornament-bottom.png  底部饰件：月牙 + 星芒 + 水晶坠子
  button.png           空圆钮
输出：public/assets/stage/frame2-*.webp，以及 src/components/stage/frame-geometry.json（页面按它摆放）。

几何全由脚本测：外沿圆与内孔圆各自用最小二乘拟合（圆心、半径、残差），
饰件的锚点取中心那颗深蓝宝石的质心——页面把它对准外圈的正上 / 正下，生成图本身摆歪了也不要紧。
用法：py -3.13 scripts/build_frame2_art.py
"""
from __future__ import annotations

import json
import math
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "assets" / "art-src" / "batch2"
OUT = ROOT / "public" / "assets" / "stage"
GEO = ROOT / "src" / "components" / "stage" / "frame-geometry.json"

#: 页面上外沿半径（px）。效果图里外沿约 392 px、人物高约 870 px，桌宠高 500 px → 约 225 px
DISPLAY_R = 225
#: 成品按 2 倍出图，高分屏也清楚
HIDPI = 2


def fit_circle(points: list[tuple[float, float]]) -> tuple[float, float, float, float]:
    rows = [(x, y, 1.0, -(x * x + y * y)) for x, y in points]
    n = 3
    ata = [[sum(r[i] * r[j] for r in rows) for j in range(n)] for i in range(n)]
    atb = [sum(r[i] * r[3] for r in rows) for i in range(n)]
    m = [ata[i] + [atb[i]] for i in range(n)]
    for i in range(n):
        piv = max(range(i, n), key=lambda k: abs(m[k][i]))
        m[i], m[piv] = m[piv], m[i]
        for k in range(n):
            if k != i:
                f = m[k][i] / m[i][i]
                m[k] = [m[k][j] - f * m[i][j] for j in range(n + 1)]
    d, e, f = [m[i][n] / m[i][i] for i in range(n)]
    cx, cy = -d / 2, -e / 2
    r = math.sqrt(cx * cx + cy * cy - f)
    res = max(abs(math.hypot(x - cx, y - cy) - r) for x, y in points)
    return cx, cy, r, res


def ring_geometry(im: Image.Image) -> dict:
    a = im.getchannel("A").load()
    w, h = im.size
    c0 = (w / 2, h / 2)
    outer, inner = [], []
    for deg in range(0, 360, 3):
        if min(deg % 360, abs(deg - 180), 360 - deg) < 14:
            continue  # 左右菱形会把外沿顶出去
        t = math.radians(deg)
        for r in range(int(w / 2) + 20, 50, -1):
            x, y = int(c0[0] + math.cos(t) * r), int(c0[1] + math.sin(t) * r)
            if 0 <= x < w and 0 <= y < h and a[x, y] > 128:
                outer.append((x, y))
                break
        # 内孔边：由里往外第一段连续 6 像素不透明（跳过刻度环上的细刺）
        for r in range(60, int(w / 2)):
            if all(
                0 <= int(c0[0] + math.cos(t) * (r + k)) < w
                and 0 <= int(c0[1] + math.sin(t) * (r + k)) < h
                and a[int(c0[0] + math.cos(t) * (r + k)), int(c0[1] + math.sin(t) * (r + k))] > 128
                for k in range(6)
            ):
                inner.append((c0[0] + math.cos(t) * r, c0[1] + math.sin(t) * r))
                break
    ocx, ocy, o_r, ores = fit_circle(outer)
    icx, icy, i_r, ires = fit_circle(inner)
    print(f"outer c=({ocx:.1f},{ocy:.1f}) R={o_r:.1f} res≤{ores:.1f}; inner c=({icx:.1f},{icy:.1f}) r={i_r:.1f} res≤{ires:.1f}")
    return {"outer": [ocx, ocy, o_r], "inner": [icx, icy, i_r]}


def sapphire_center(im: Image.Image, y_max: int | None = None) -> tuple[float, float]:
    """深蓝宝石的质心：够蓝、红分量低、不透明。y_max 用来排除底部浅紫色的水晶坠子"""
    px = im.load()
    sx = sy = n = 0
    for y in range(im.height if y_max is None else y_max):
        for x in range(im.width):
            r, g, b, a = px[x, y]
            if a > 200 and b > 150 and r < 120 and b - r > 70:
                sx += x
                sy += y
                n += 1
    assert n > 50, "没找到蓝宝石"
    return sx / n, sy / n


def save(im: Image.Image, name: str, q: int = 90) -> None:
    p = OUT / f"{name}.webp"
    im.save(p, "WEBP", quality=q, method=6)
    print(f"{name:20} {im.width}x{im.height} {p.stat().st_size / 1024:6.1f} KB")


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    ring = Image.open(SRC / "frame-ring.png").convert("RGBA")
    g = ring_geometry(ring)
    s = DISPLAY_R / g["outer"][2]  # 原图像素 → 页面像素
    k = s * HIDPI
    save(ring.resize((round(ring.width * k), round(ring.height * k)), Image.LANCZOS), "frame2-ring")

    geo: dict = {
        "displayR": DISPLAY_R,
        "scale": s,
        "ring": {"size": ring.width * s, "outer": [v * s for v in g["outer"]], "inner": [v * s for v in g["inner"]]},
    }

    # 饰件：先裁到不透明外接框，再按目标显示宽度缩；锚点（蓝宝石）一并换算
    for key, file, width_px, y_max in (("top", "ornament-top", 150, None), ("bottom", "ornament-bottom", 92, 700)):
        im = Image.open(SRC / f"{file}.png").convert("RGBA")
        gx, gy = sapphire_center(im, y_max)
        box = im.getchannel("A").point(lambda v: 255 if v > 24 else 0).getbbox()
        im = im.crop(box)
        f = width_px / im.width
        save(im.resize((round(im.width * f * HIDPI), round(im.height * f * HIDPI)), Image.LANCZOS), f"frame2-{key}")
        geo[key] = {"w": im.width * f, "h": im.height * f, "anchor": [(gx - box[0]) * f, (gy - box[1]) * f]}
        print(f"  {key}: gem at crop ({gx - box[0]:.0f},{gy - box[1]:.0f})")

    btn = Image.open(SRC / "button.png").convert("RGBA")
    box = btn.getchannel("A").point(lambda v: 255 if v > 24 else 0).getbbox()
    btn = btn.crop(box)
    side = max(btn.size)
    sq = Image.new("RGBA", (side, side), (0, 0, 0, 0))
    sq.paste(btn, ((side - btn.width) // 2, (side - btn.height) // 2))
    save(sq.resize((70 * HIDPI, 70 * HIDPI), Image.LANCZOS), "frame2-button")

    GEO.write_text(json.dumps(geo, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print("geometry ->", GEO.relative_to(ROOT))


if __name__ == "__main__":
    main()
