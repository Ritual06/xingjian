"""N4.2 最小 POC：离线音频文件 → 文本（sherpa-onnx + Paraformer 中文模型）。

只做一件事：读一个 16 kHz 单声道 WAV，用本地模型转写，输出 JSON。
不碰麦克风、不启动 UI、不联网。运行环境是 .venv-speech（见 docs/开发日志.md）。

用法：
    .venv-speech/Scripts/python.exe scripts/poc_asr_file.py \
        --model-dir .models/sherpa-onnx-paraformer-zh-small-2024-03-09 \
        --wav .models/sherpa-onnx-paraformer-zh-small-2024-03-09/test_wavs/0.wav
"""
from __future__ import annotations

import argparse
import hashlib
import json
import sys
import time
import wave
from pathlib import Path


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def read_wav(path: Path) -> tuple[list[float], int]:
    """只接受 16-bit PCM；采样率不是 16k 时明确失败，不偷偷重采样。"""
    with wave.open(str(path), "rb") as wav:
        channels = wav.getnchannels()
        width = wav.getsampwidth()
        rate = wav.getframerate()
        frames = wav.readframes(wav.getnframes())

    if channels != 1:
        raise SystemExit(f"只支持单声道，收到 {channels} 声道")
    if width != 2:
        raise SystemExit(f"只支持 16-bit PCM，收到 {width * 8}-bit")

    import array

    samples = array.array("h")
    samples.frombytes(frames)
    if sys.byteorder == "big":
        samples.byteswap()
    return [s / 32768.0 for s in samples], rate


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--model-dir", required=True)
    parser.add_argument("--wav", required=True)
    parser.add_argument("--threads", type=int, default=2)
    args = parser.parse_args()

    model_dir = Path(args.model_dir)
    wav_path = Path(args.wav)
    model = model_dir / "model.int8.onnx"
    tokens = model_dir / "tokens.txt"
    for path in (model, tokens, wav_path):
        if not path.is_file():
            raise SystemExit(f"缺少文件：{path}")

    import sherpa_onnx

    samples, rate = read_wav(wav_path)
    duration = len(samples) / rate if rate else 0.0
    if rate != 16000:
        raise SystemExit(f"需要 16 kHz 音频，收到 {rate} Hz；请先转换，不在识别里隐式重采样")

    started = time.monotonic()
    recognizer = sherpa_onnx.OfflineRecognizer.from_paraformer(
        paraformer=str(model),
        tokens=str(tokens),
        num_threads=args.threads,
        sample_rate=16000,
        feature_dim=80,
        decoding_method="greedy_search",
        debug=False,
    )
    stream = recognizer.create_stream()
    stream.accept_waveform(16000, samples)
    recognizer.decode_stream(stream)
    text = stream.result.text.strip()
    elapsed = round((time.monotonic() - started) * 1000)

    payload = {
        "engine": "sherpa-onnx",
        "engineVersion": sherpa_onnx.__version__,
        "model": model.name,
        "modelSha256": sha256(model),
        "tokensSha256": sha256(tokens),
        "wav": wav_path.name,
        "sampleRate": rate,
        "durationSeconds": round(duration, 2),
        "elapsedMs": elapsed,
        "text": text,
        "empty": not text,
    }
    print(json.dumps(payload, ensure_ascii=False, indent=2))
    return 0 if text else 1


if __name__ == "__main__":
    raise SystemExit(main())
