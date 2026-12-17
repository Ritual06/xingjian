"""speech sidecar 单测：只用标准库，不加载 sherpa、不需要麦克风。

运行：python -m unittest backend.speech.test_speech -v
"""
from __future__ import annotations

import array
import json
import math
import tempfile
import unittest
import wave
from pathlib import Path

from backend.common import protocol
from backend.speech import asr, main as sidecar


def write_wav(
    path: Path,
    *,
    seconds: float = 0.5,
    rate: int = 16000,
    channels: int = 1,
    width: int = 2,
) -> Path:
    frames = int(rate * seconds)
    samples = array.array("h", (int(3000 * math.sin(i / 20.0)) for i in range(frames * channels)))
    with wave.open(str(path), "wb") as wav:
        wav.setnchannels(channels)
        wav.setsampwidth(width)
        wav.setframerate(rate)
        wav.writeframes(samples.tobytes())
    return path


class ReadWavTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def test_accepts_16k_mono_16bit(self) -> None:
        samples, rate, duration = asr.read_wav(write_wav(self.dir / "ok.wav"))
        self.assertEqual(rate, 16000)
        self.assertAlmostEqual(duration, 0.5, places=2)
        self.assertTrue(samples)

    def test_rejects_missing_file(self) -> None:
        with self.assertRaises(asr.AsrError):
            asr.read_wav(self.dir / "nope.wav")

    def test_rejects_wrong_sample_rate_instead_of_resampling(self) -> None:
        path = write_wav(self.dir / "44k.wav", rate=44100)
        with self.assertRaises(asr.AsrError) as ctx:
            asr.read_wav(path)
        self.assertIn("16000", str(ctx.exception))

    def test_rejects_stereo_and_8bit(self) -> None:
        with self.assertRaises(asr.AsrError):
            asr.read_wav(write_wav(self.dir / "stereo.wav", channels=2))
        with self.assertRaises(asr.AsrError):
            asr.read_wav(write_wav(self.dir / "8bit.wav", width=1))

    def test_rejects_over_long_audio(self) -> None:
        path = write_wav(self.dir / "long.wav", seconds=asr.MAX_SECONDS + 1)
        with self.assertRaises(asr.AsrError) as ctx:
            asr.read_wav(path)
        self.assertIn("上限", str(ctx.exception))

    def test_oversized_file_is_rejected_before_parsing(self) -> None:
        # 只写大小、不写合法 WAV 头：如果实现先解析头再判断大小，这里会得到
        # 「不是可读的 WAV」而不是「超过上限」。
        path = self.dir / "huge.wav"
        path.write_bytes(b"RIFF" + b"\0" * (asr.MAX_WAV_BYTES + 1))
        with self.assertRaises(asr.AsrError) as ctx:
            asr.read_wav(path)
        self.assertIn("上限", str(ctx.exception))

    def test_long_duration_comes_from_header_without_reading_pcm(self) -> None:
        # 文件只有几百字节，但头里声明 10 分钟：必须在读 PCM 前按帧数拒绝
        path = self.dir / "liar.wav"
        frames = 16000 * 600
        header = (
            b"RIFF"
            + (36).to_bytes(4, "little")
            + b"WAVEfmt "
            + (16).to_bytes(4, "little")
            + (1).to_bytes(2, "little")
            + (1).to_bytes(2, "little")
            + (16000).to_bytes(4, "little")
            + (32000).to_bytes(4, "little")
            + (2).to_bytes(2, "little")
            + (16).to_bytes(2, "little")
            + b"data"
            + (frames * 2).to_bytes(4, "little")
            + b"\0" * 320
        )
        path.write_bytes(header)
        with self.assertRaises(asr.AsrError) as ctx:
            asr.read_wav(path)
        self.assertIn("超过", str(ctx.exception))

    def test_non_wav_is_a_readable_error(self) -> None:
        path = self.dir / "fake.wav"
        path.write_bytes(b"not a wave file")
        with self.assertRaises(asr.AsrError):
            asr.read_wav(path)


class EncodingTests(unittest.TestCase):
    def test_chinese_path_survives_utf8_roundtrip(self) -> None:
        # 请求行按 UTF-8 编解码后，路径必须逐字不变（cp936 会把生僻字符吃掉）
        path = r"D://测试 目录//会议 纪要.wav"
        line = json.dumps({"id": "a", "method": "asr.transcribe", "params": {"wav": path}}, ensure_ascii=False)
        request_id, method, params = protocol.parse_request(line)
        self.assertEqual(request_id, "a")
        self.assertEqual(method, "asr.transcribe")
        self.assertEqual(params["wav"], path)


class HealthAndHandlerTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        # 空模型目录：health 必须如实说不可用，而不是假装 ready
        sidecar.configure(str(self.dir), 1)

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def test_health_reports_protocol_and_missing_model(self) -> None:
        payload = sidecar.handler("health", {})
        self.assertEqual(payload["protocolVersion"], protocol.PROTOCOL_VERSION)
        self.assertFalse(payload["modelLoaded"])
        self.assertFalse(payload["modelReady"])
        self.assertIn("缺少模型文件", payload["reason"])

    def test_transcribe_requires_wav_param(self) -> None:
        with self.assertRaises(ValueError):
            sidecar.handler("asr.transcribe", {})
        with self.assertRaises(ValueError):
            sidecar.handler("asr.transcribe", {"wav": "   "})

    def test_transcribe_without_model_is_readable_error(self) -> None:
        wav = write_wav(self.dir / "ok.wav")
        with self.assertRaises(asr.AsrError) as ctx:
            sidecar.handler("asr.transcribe", {"wav": str(wav)})
        self.assertIn("缺少模型文件", str(ctx.exception))

    def test_unimplemented_methods_are_explicit(self) -> None:
        # asr.listen 已在 N4.3 实现，缺 sessionId 应给明确 ValueError 而非 NotImplemented
        with self.assertRaises(ValueError):
            sidecar.handler("asr.listen", {})
        with self.assertRaises(NotImplementedError):
            sidecar.handler("tts.speak", {"text": "你好"})
        with self.assertRaises(ValueError):
            sidecar.handler("nope", {})


class ProtocolVersionTests(unittest.TestCase):
    def test_matching_version_is_accepted(self) -> None:
        raw = f'{{"id":"a","method":"health","protocol":{protocol.PROTOCOL_VERSION}}}'
        self.assertEqual(protocol.parse_request(raw), ("a", "health", {}))

    def test_mismatched_version_is_rejected(self) -> None:
        raw = f'{{"id":"a","method":"health","protocol":{protocol.PROTOCOL_VERSION + 1}}}'
        with self.assertRaises(ValueError) as ctx:
            protocol.parse_request(raw)
        self.assertIn("协议版本", str(ctx.exception))

    def test_non_integer_version_is_rejected(self) -> None:
        for value in ('"1"', "true", "1.5"):
            raw = f'{{"id":"a","method":"health","protocol":{value}}}'
            with self.assertRaises(ValueError):
                protocol.parse_request(raw)


class TtsAsciiPathTests(unittest.TestCase):
    """sherpa-onnx 读 .fst 规则文件不认中文路径（安装到「星笺」目录就会碰上）"""

    def test_ascii_path_is_used_as_is(self) -> None:
        from backend.speech import tts

        p = Path("C:/models/tts-model")
        self.assertEqual(tts.ascii_root(p), p)

    def test_non_ascii_path_becomes_ascii(self) -> None:
        import os

        from backend.speech import tts

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "星笺模型"
            (root / tts.ACOUSTIC_DIR).mkdir(parents=True)
            (root / tts.ACOUSTIC_DIR / "phone.fst").write_bytes(b"x")
            prev = os.environ.get("ProgramData")
            os.environ["ProgramData"] = tmp if tmp.isascii() else "C:\\ProgramData"
            try:
                got = tts.ascii_root(root)
            finally:
                if prev is None:
                    os.environ.pop("ProgramData", None)
                else:
                    os.environ["ProgramData"] = prev
            self.assertTrue(str(got).isascii(), got)
            self.assertTrue((got / tts.ACOUSTIC_DIR / "phone.fst").is_file())


if __name__ == "__main__":
    unittest.main(verbosity=2)
