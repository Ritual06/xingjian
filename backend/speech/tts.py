"""本地神经网络播报：sherpa-onnx Matcha（标贝中文女声）+ Vocos 声码器。

一句话一个进程：宿主「打断」= 杀进程，与 SAPI 路径语义一致。
文本只从环境变量 QDC_TTS_TEXT（base64 UTF-8）读入，不进命令行、不进日志。
"""
from __future__ import annotations

import base64
import os
from dataclasses import dataclass
from pathlib import Path

ACOUSTIC_DIR = "matcha-icefall-zh-baker"
VOCODER = "vocos-22khz-univ.onnx"


@dataclass(frozen=True)
class TtsFiles:
    root: Path

    @property
    def acoustic(self) -> Path:
        return self.root / ACOUSTIC_DIR / "model-steps-3.onnx"

    @property
    def vocoder(self) -> Path:
        return self.root / VOCODER

    def missing(self) -> list[str]:
        need = [
            self.acoustic,
            self.vocoder,
            self.root / ACOUSTIC_DIR / "tokens.txt",
            self.root / ACOUSTIC_DIR / "lexicon.txt",
        ]
        return [str(p.relative_to(self.root)) for p in need if not p.is_file()]


def decode_text(raw: str | None) -> str:
    if not raw:
        return ""
    try:
        return base64.b64decode(raw).decode("utf-8").strip()
    except Exception:  # noqa: BLE001 - 坏输入当空文本，不抛给用户
        return ""


def parse_volume(raw: str | None) -> float:
    """宿主传 0–100；缺省 100。"""
    try:
        value = float(raw) if raw else 100.0
    except ValueError:
        value = 100.0
    return min(max(value, 0.0), 100.0) / 100.0


def _short_path(p: Path) -> str | None:
    """Windows 8.3 短路径（盘上开着短文件名时是纯 ASCII）；拿不到返回 None。"""
    if os.name != "nt":
        return None
    import ctypes  # noqa: PLC0415

    buf = ctypes.create_unicode_buffer(32768)
    n = ctypes.windll.kernel32.GetShortPathNameW(str(p), buf, len(buf))
    return buf.value if 0 < n < len(buf) else None


def ascii_root(root: Path) -> Path:
    """sherpa-onnx 读规则文件（.fst，经 kaldifst）用的是窄字符路径：路径里有中文就打不开。
    安装到「星笺」目录、中文用户名都会碰上，所以：
    1. 路径本来就是 ASCII → 原样用；
    2. 8.3 短路径是 ASCII → 用短路径（不复制）；
    3. 否则把模型复制到 %ProgramData%\\xingjian-tts 一次（按文件大小判断是否已是最新），从那里读。
    """
    if str(root).isascii():
        return root
    short = _short_path(root)
    if short and short.isascii():
        return Path(short)
    import shutil  # noqa: PLC0415

    base = Path(os.environ.get("ProgramData") or "C:\\ProgramData") / "xingjian-tts"
    if not str(base).isascii():
        return root
    for src in [p for p in root.rglob("*") if p.is_file()]:
        dst = base / src.relative_to(root)
        if not dst.is_file() or dst.stat().st_size != src.stat().st_size:
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(src, dst)
    return base


def build(root: Path, threads: int = 2):
    import sherpa_onnx as so  # noqa: PLC0415

    root = ascii_root(root)
    d = root / ACOUSTIC_DIR
    fsts = ",".join(str(d / f) for f in ("phone.fst", "date.fst", "number.fst") if (d / f).is_file())
    cfg = so.OfflineTtsConfig(
        model=so.OfflineTtsModelConfig(
            matcha=so.OfflineTtsMatchaModelConfig(
                acoustic_model=str(d / "model-steps-3.onnx"),
                vocoder=str(root / VOCODER),
                lexicon=str(d / "lexicon.txt"),
                tokens=str(d / "tokens.txt"),
                data_dir="",
                dict_dir=str(d / "dict"),
            ),
            num_threads=threads,
        ),
        rule_fsts=fsts,
    )
    return so.OfflineTts(cfg)


def speak_main(model_dir: str) -> int:
    """返回码：0 播完；3 缺模型；4 合成/播放失败。"""
    import sys  # noqa: PLC0415

    files = TtsFiles(Path(model_dir))
    missing = files.missing()
    if missing:
        print(f"缺少播报模型文件：{', '.join(missing)}", file=sys.stderr)
        return 3
    text = decode_text(os.environ.get("QDC_TTS_TEXT"))
    if not text:
        return 0
    volume = parse_volume(os.environ.get("QDC_TTS_VOLUME"))
    try:
        import numpy as np  # noqa: PLC0415

        audio = build(files.root).generate(text, sid=0, speed=1.0)
        samples = np.clip(np.asarray(audio.samples, dtype=np.float32) * volume, -1.0, 1.0)
        wav = os.environ.get("QDC_TTS_WAV")
        if wav:
            import wave  # noqa: PLC0415

            with wave.open(wav, "wb") as out:
                out.setnchannels(1)
                out.setsampwidth(2)
                out.setframerate(audio.sample_rate)
                out.writeframes((samples * 32767).astype("<i2").tobytes())
            return 0
        import sounddevice as sd  # noqa: PLC0415

        sd.play(samples, audio.sample_rate)
        sd.wait()
    except Exception as exc:  # noqa: BLE001
        print(f"播报失败：{exc}", file=sys.stderr)
        return 4
    return 0
