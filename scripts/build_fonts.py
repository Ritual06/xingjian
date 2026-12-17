"""把随包字体裁成 woff2，放进 public/fonts/（工作计划 15.7.2g，方案 A）。

用法：
    py -3.13 scripts/build_fonts.py --noto <NotoSerifSC-VF.ttf> --bodoni <BodoniModa-Italic[opsz,wght].ttf>
        --plex-regular <IBMPlexMono-Regular.ttf> --plex-bold <IBMPlexMono-Bold.ttf>
        --ofl-bodoni <OFL.txt> --ofl-plex <OFL.txt>

- 中文：GB2312 一级字（3755）+ 源码里实际出现的汉字 + ASCII + 中文标点；缺字由字体栈回退到宋体。
- 西文：Latin-1 + 常用标点（含 · … ‘’“”）+ 箭头。
- 需要 fontTools 与 brotli。只写 public/fonts/，不碰源文件。
"""
from __future__ import annotations

import argparse
import re
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "public" / "fonts"

CJK_PUNCT = "，。、；：？！「」『』（）《》〈〉…—·～“”‘’【】％＋－×÷　"
LATIN = (
    [chr(c) for c in range(0x20, 0x7F)]
    + [chr(c) for c in range(0xA0, 0x100)]
    + [chr(c) for c in range(0x2010, 0x2028)]
    + [chr(c) for c in range(0x2190, 0x2200)]
    + ["™", "€"]
)


def gb2312_level1() -> set[str]:
    out = set()
    for hi in range(0xB0, 0xD8):
        for lo in range(0xA1, 0xFF):
            try:
                out.add(bytes([hi, lo]).decode("gb2312"))
            except UnicodeDecodeError:
                pass
    return out


def source_cjk() -> set[str]:
    """源码与界面文案里实际出现的汉字，保证固定文案不回退。"""
    found = set()
    pat = re.compile(r"[㐀-鿿豈-﫿]")
    for p in (ROOT / "src").rglob("*"):
        if p.suffix in (".vue", ".ts", ".css") and p.is_file():
            found |= set(pat.findall(p.read_text(encoding="utf-8")))
    return found


def build(src: Path, dst: Path, text: str) -> int:
    opts = subset.Options()
    opts.flavor = "woff2"
    opts.layout_features = ["*"]
    opts.name_IDs = ["*"]
    opts.notdef_outline = True
    font = TTFont(src)
    sub = subset.Subsetter(opts)
    sub.populate(text=text)
    sub.subset(font)
    font.flavor = "woff2"
    font.save(dst)
    return dst.stat().st_size


def noto_license(noto: Path, ofl_any: Path) -> str:
    """Noto Serif SC 走 OFL 1.1：取字体自带版权行 + OFL 正文。"""
    name = TTFont(noto)["name"]
    copyright_line = name.getDebugName(0) or "Copyright Adobe (http://www.adobe.com/)"
    body = ofl_any.read_text(encoding="utf-8")
    idx = body.find("This Font Software is licensed")
    assert idx > 0, "OFL 正文格式变了"
    return f"{copyright_line}\n\n{body[idx:]}"


def main() -> None:
    ap = argparse.ArgumentParser()
    for k in ("noto", "bodoni", "plex-regular", "plex-bold", "ofl-bodoni", "ofl-plex"):
        ap.add_argument(f"--{k}", type=Path, required=True)
    a = ap.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)

    cjk = gb2312_level1() | source_cjk()
    zh_text = "".join(sorted(cjk)) + CJK_PUNCT + "".join(LATIN)
    latin = "".join(LATIN)

    sizes = {
        "noto-serif-sc.woff2": build(a.noto, OUT / "noto-serif-sc.woff2", zh_text),
        "bodoni-moda-italic.woff2": build(a.bodoni, OUT / "bodoni-moda-italic.woff2", latin),
        "plex-mono-400.woff2": build(a.plex_regular, OUT / "plex-mono-400.woff2", latin),
        "plex-mono-700.woff2": build(a.plex_bold, OUT / "plex-mono-700.woff2", latin),
    }
    (OUT / "OFL-BodoniModa.txt").write_text(a.ofl_bodoni.read_text(encoding="utf-8"), encoding="utf-8")
    (OUT / "OFL-IBMPlexMono.txt").write_text(a.ofl_plex.read_text(encoding="utf-8"), encoding="utf-8")
    (OUT / "OFL-NotoSerifSC.txt").write_text(noto_license(a.noto, a.ofl_bodoni), encoding="utf-8")

    print(f"汉字 {len(cjk)} 个")
    for k, v in sizes.items():
        print(f"{k}\t{v / 1024:.0f} KiB")
    print(f"合计 {sum(sizes.values()) / 1024 / 1024:.2f} MiB")


if __name__ == "__main__":
    main()
