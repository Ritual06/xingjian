"""离线 ASR 实现（sherpa-onnx + Paraformer 中文小模型）。

只做「WAV 文件 → 文本」。麦克风采集（N4.3）不在这里，也不在这里做隐式重采样：
采样率/声道/位宽不符直接报错，避免"能跑但识别质量莫名变差"的隐性失真。

模型加载是惰性的：`health` 只检查文件在不在，第一次真正转写才 build recognizer。
这样健康轮询不会把几百 MB 的 ONNX 反复读进内存。
"""
from __future__ import annotations

import array
import os
import sys
import threading
import time
import wave
from dataclasses import dataclass
from pathlib import Path
from typing import Any

#: 只接受 16 kHz 单声道（与 Paraformer 训练输入一致）
SAMPLE_RATE = 16000
#: 录音上限 15 s + 余量的硬边界，防止误传长音频把 CPU 占满
MAX_SECONDS = 30.0
#: 与时长上限等价的字节上限（含 WAV 头与余量）。先看文件大小，再开波形头，最后才读 PCM。
MAX_WAV_BYTES = int(MAX_SECONDS * SAMPLE_RATE * 2) + 64 * 1024
#: 模型文件相对目录（与 Rust `services/speech.rs::MODEL_DIR` 对应）
DEFAULT_MODEL_DIR = ".models/sherpa-onnx-paraformer-zh-small-2024-03-09"


class AsrError(RuntimeError):
    """可预期错误：参数不对、模型缺失、音频格式不符。"""


@dataclass(frozen=True)
class ModelFiles:
    model: Path
    tokens: Path

    def missing(self) -> list[Path]:
        return [p for p in (self.model, self.tokens) if not p.is_file()]


def resolve_model_files(model_dir: str | Path | None) -> ModelFiles:
    """模型目录解析顺序（**打包后不再依赖当前工作目录**）：

    1. 显式 `--model-dir`；
    2. 环境变量 `QDC_ASR_MODEL_DIR`；
    3. 冻结（PyInstaller）形态：`<exe 所在目录>/model`；
    4. 开发形态：仓库内 `.models/sherpa-onnx-paraformer-zh-small-2024-03-09`。

    第 4 条只对源码运行有效。旧实现无条件用相对路径，打包后从别的目录启动会
    「碰巧」读到仓库模型（在开发机上测不出来），换个工作目录就变成缺模型。
    """
    if model_dir:
        base = Path(model_dir)
    elif os.environ.get("QDC_ASR_MODEL_DIR"):
        base = Path(os.environ["QDC_ASR_MODEL_DIR"])
    elif getattr(sys, "frozen", False):
        base = Path(sys.executable).resolve().parent / "model"
    else:
        base = Path(DEFAULT_MODEL_DIR)
    return ModelFiles(model=base / "model.int8.onnx", tokens=base / "tokens.txt")


def read_wav(path: str | Path) -> tuple[list[float], int, float]:
    """读取 PCM WAV，返回 (采样点, 采样率, 时长秒)。

    顺序很重要（N4.1b）：**文件大小 → 波形头 → 帧数/时长 → 最后才读 PCM**。
    旧实现先 `readframes(全部)` 再检查采样率，等于把一个几百 MB 的文件整块读进内存
    才发现「采样率不对」，既慢又可能把进程撑爆。
    """
    wav_path = Path(path)
    if not wav_path.is_file():
        raise AsrError(f"音频文件不存在：{wav_path}")

    # 1. 先看文件大小：明显超限的连头都不用解析
    size = wav_path.stat().st_size
    if size > MAX_WAV_BYTES:
        raise AsrError(
            f"音频文件 {size / 1024 / 1024:.1f} MB 超过 {MAX_WAV_BYTES / 1024 / 1024:.1f} MB 上限"
        )

    # 2. 只读头，不读 PCM
    try:
        with wave.open(str(wav_path), "rb") as wav:
            channels = wav.getnchannels()
            width = wav.getsampwidth()
            rate = wav.getframerate()
            frames = wav.getnframes()
    except (wave.Error, OSError) as exc:
        raise AsrError(f"不是可读的 WAV：{exc}") from exc

    # 3. 参数与时长在这里就拒绝，PCM 还没进内存
    if channels != 1:
        raise AsrError(f"只支持单声道，收到 {channels} 声道")
    if width != 2:
        raise AsrError(f"只支持 16-bit PCM，收到 {width * 8}-bit")
    if rate != SAMPLE_RATE:
        raise AsrError(f"需要 {SAMPLE_RATE} Hz，收到 {rate} Hz；请先转换，不在识别里重采样")
    if frames <= 0:
        raise AsrError("音频为空（帧数为 0）")

    duration = frames / rate
    if duration > MAX_SECONDS:
        raise AsrError(f"音频 {duration:.1f}s 超过 {MAX_SECONDS:.0f}s 上限")

    expected = frames * channels * width
    if expected > MAX_WAV_BYTES:
        raise AsrError(f"声明帧数 {frames} 与文件大小不符（预期 {expected} 字节）")

    # 4. 参数都通过后才读 PCM
    try:
        with wave.open(str(wav_path), "rb") as wav:
            raw = wav.readframes(frames)
    except (wave.Error, OSError) as exc:
        raise AsrError(f"读取 PCM 失败：{exc}") from exc

    samples = array.array("h")
    samples.frombytes(raw)
    if sys.byteorder == "big":
        samples.byteswap()
    if not samples:
        raise AsrError("音频为空")

    return [s / 32768.0 for s in samples], rate, duration


class Recognizer:
    """惰性加载的识别器；同一进程内复用，避免每次请求重建 ONNX 会话。"""

    def __init__(self, model_dir: str | Path | None, threads: int = 2) -> None:
        self.files = resolve_model_files(model_dir)
        self.threads = max(1, int(threads))
        self._lock = threading.Lock()
        self._engine: Any = None
        self._engine_version = "unknown"
        self._load_error: str | None = None
        self._load_ms: int | None = None

    @property
    def engine_version(self) -> str:
        return self._engine_version

    @property
    def loaded(self) -> bool:
        """模型是否已在本进程内加载（health 用它回答 modelLoaded）。"""
        return self._engine is not None

    @property
    def load_error(self) -> str | None:
        return self._load_error

    @property
    def load_ms(self) -> int | None:
        return self._load_ms

    def availability(self) -> tuple[bool, str]:
        """不加载模型，只回答「现在能不能转写」。"""
        missing = self.files.missing()
        if missing:
            return False, "缺少模型文件：" + "、".join(p.name for p in missing)
        try:
            import sherpa_onnx
        except Exception as exc:  # noqa: BLE001 - 缺依赖要变成可读原因
            return False, f"sherpa-onnx 不可用：{exc}"
        # 版本在导入时就已知：不必等模型加载完，health 也要能说出引擎版本
        self._engine_version = getattr(sherpa_onnx, "__version__", "unknown")
        return True, ""

    def ensure_loaded(self) -> Any:
        with self._lock:
            if self._engine is not None:
                return self._engine
            ready, reason = self.availability()
            if not ready:
                self._load_error = reason
                raise AsrError(reason)

            import sherpa_onnx

            started = time.monotonic()
            try:
                self._engine = sherpa_onnx.OfflineRecognizer.from_paraformer(
                    paraformer=str(self.files.model),
                    tokens=str(self.files.tokens),
                    num_threads=self.threads,
                    sample_rate=SAMPLE_RATE,
                    feature_dim=80,
                    decoding_method="greedy_search",
                    debug=False,
                )
            except Exception as exc:  # noqa: BLE001 - 模型损坏/版本不符
                self._load_error = f"加载模型失败：{exc}"
                raise AsrError(self._load_error) from exc

            self._engine_version = getattr(sherpa_onnx, "__version__", "unknown")
            self._load_ms = round((time.monotonic() - started) * 1000)
            self._load_error = None
            return self._engine

    def transcribe(self, path: str | Path) -> dict[str, Any]:
        samples, rate, duration = read_wav(path)
        engine = self.ensure_loaded()

        started = time.monotonic()
        stream = engine.create_stream()
        stream.accept_waveform(rate, samples)
        engine.decode_stream(stream)
        text = (stream.result.text or "").strip()
        elapsed_ms = round((time.monotonic() - started) * 1000)

        return {
            "text": text,
            "empty": not text,
            "durationMs": round(duration * 1000),
            "elapsedMs": elapsed_ms,
            "engine": f"sherpa-onnx {self._engine_version}",
            "model": self.files.model.name,
            "sampleRate": rate,
        }

    def transcribe_samples(self, samples: list[float], sample_rate: int = SAMPLE_RATE) -> dict[str, Any]:
        """直接对内存采样转写（采集不落盘）。

        与 `transcribe` 共享同一识别器，但输入是浮点采样而非 WAV 路径。
        空采样/采样率不符直接报错，不做隐式重采样。
        """
        if sample_rate != SAMPLE_RATE:
            raise AsrError(f"需要 {SAMPLE_RATE} Hz，收到 {sample_rate} Hz")
        if not samples:
            raise AsrError("没有可转写的音频")

        engine = self.ensure_loaded()
        started = time.monotonic()
        stream = engine.create_stream()
        stream.accept_waveform(sample_rate, samples)
        engine.decode_stream(stream)
        text = (stream.result.text or "").strip()
        elapsed_ms = round((time.monotonic() - started) * 1000)

        return {
            "text": text,
            "empty": not text,
            "durationMs": round(len(samples) / sample_rate * 1000),
            "elapsedMs": elapsed_ms,
            "engine": f"sherpa-onnx {self._engine_version}",
            "model": self.files.model.name,
            "sampleRate": sample_rate,
        }
