"""采集会话管理器单测（N4.3，纯内存，不碰真实麦克风）。

覆盖用户要求的可取消协议语义：
- 只有一个采集所有者：活跃会话存在时，不同 sessionId 的 listen 返回 busy；
- 重复开始幂等：同 sessionId 重复 listen 返回「已在采集」；
- 松开（stop）正常结束并返回音频；取消（cancel）丢弃、不转写；
- 旧会话结果不得覆盖新会话（sessionId 区分）；
- 15 秒上限自动结束（这里用很小的 maxSeconds 验证超时路径）；
- 采集源抛错（无设备/权限）→ 会话 error，不崩。
"""
from __future__ import annotations

import sys
import time
import unittest

from backend.speech import capture
from backend.speech.capture import CaptureError, FakeCapture, SessionManager, SessionState


class RaisingCapture:
    """模拟无设备/权限拒绝：start 直接抛。"""

    def start(self) -> None:
        raise CaptureError("无法打开麦克风：权限被拒绝")

    def stop(self) -> capture.AudioChunk:
        return capture.AudioChunk(samples=[])

    def cancel(self) -> None:
        pass


class SessionManagerTests(unittest.TestCase):
    def setUp(self) -> None:
        self.manager = SessionManager(source_factory=FakeCapture)

    def test_listen_starts_capturing_and_status_reports_it(self) -> None:
        result = self.manager.listen("s1")
        self.assertTrue(result["started"])
        self.assertTrue(self.manager.is_capturing())
        self.assertEqual(self.manager.status()["session"]["sessionId"], "s1")
        self.manager.cancel("s1")

    def test_duplicate_listen_same_id_is_idempotent(self) -> None:
        first = self.manager.listen("s1")
        second = self.manager.listen("s1")
        self.assertTrue(first["started"])
        self.assertFalse(second["started"])
        self.assertEqual(second["reason"], "已在采集")
        self.manager.cancel("s1")

    def test_different_id_is_busy_when_active(self) -> None:
        self.manager.listen("s1")
        second = self.manager.listen("s2")
        self.assertFalse(second["started"])
        self.assertEqual(second["reason"], "busy")
        self.assertEqual(second["activeSessionId"], "s1")
        self.manager.cancel("s1")

    def test_stop_returns_audio_and_clears_current(self) -> None:
        self.manager.listen("s1")
        time.sleep(0.15)
        result = self.manager.stop("s1")
        self.assertEqual(result["state"], "done")
        self.assertGreater(result["durationMs"], 0)
        self.assertFalse(self.manager.is_capturing())
        self.assertIsNone(self.manager.current())

    def test_cancel_discards_audio(self) -> None:
        self.manager.listen("s1")
        time.sleep(0.15)
        result = self.manager.cancel("s1")
        self.assertEqual(result["state"], "cancelled")
        self.assertEqual(result["durationMs"], 0)
        self.assertFalse(self.manager.is_capturing())

    def test_stale_stop_for_unknown_session(self) -> None:
        result = self.manager.stop("nope")
        self.assertEqual(result["state"], "stale")

    def test_stale_stop_reports_why_the_session_ended(self) -> None:
        # 采集线程里失败（设备打不开）后会话已清空：stop 必须带回真实原因，
        # 否则宿主只能显示"没有活动会话"，用户永远不知道是麦克风的问题。
        manager = SessionManager(source_factory=RaisingCapture)
        manager.listen("boom")
        time.sleep(0.1)
        self.assertEqual(manager.last().state, SessionState.ERROR)

        result = manager.stop("boom")
        self.assertEqual(result["state"], "stale")
        self.assertEqual(result.get("lastState"), "error")
        self.assertIn("权限", result.get("lastError", ""))

    def test_timeout_auto_finishes(self) -> None:
        # maxSeconds 很小，验证「超时按正常结束处理」而非取消
        result = self.manager.listen("s1", max_seconds=0.1)
        self.assertTrue(result["started"])
        time.sleep(0.3)
        session = self.manager.last()
        self.assertIsNotNone(session)
        self.assertEqual(session.state, SessionState.DONE)

    def test_capture_error_marks_session_error(self) -> None:
        manager = SessionManager(source_factory=RaisingCapture)
        manager.listen("s1")
        time.sleep(0.1)
        session = manager.last()
        self.assertIsNotNone(session)
        self.assertEqual(session.state, SessionState.ERROR)
        self.assertIn("权限", session.error or "")

    def test_old_session_result_does_not_clobber_new(self) -> None:
        # 旧会话结束后，新会话的结果是独立的；last() 只反映最新一次
        self.manager.listen("old")
        time.sleep(0.1)
        self.manager.cancel("old")
        old_last = self.manager.last()
        self.manager.listen("new")
        time.sleep(0.1)
        self.manager.stop("new")
        self.assertEqual(self.manager.last().session_id, "new")
        self.assertEqual(old_last.session_id, "old")


class ResampleTests(unittest.TestCase):
    """设备采样率不是 16 kHz 时的兼容路径（很多 WASAPI 输入只支持 44.1 kHz）。"""

    def test_16k_is_identity(self) -> None:
        samples = [0.0, 0.5, -0.5]
        self.assertEqual(capture.resample_to_16k(samples, 16000), samples)

    def test_44k_is_downsampled_to_expected_length(self) -> None:
        samples = [float(i % 100) / 100.0 for i in range(44100)]  # 1 秒
        out = capture.resample_to_16k(samples, 44100)
        self.assertAlmostEqual(len(out), 16000, delta=2)
        self.assertGreater(max(out), 0.9, "重采样后幅度应保留")

    def test_48k_is_downsampled_to_expected_length(self) -> None:
        # 48 kHz 是另一类常见设备默认值（USB 声卡/会议摄像头），单独留回归
        samples = [float(i % 100) / 100.0 for i in range(48000)]
        out = capture.resample_to_16k(samples, 48000)
        self.assertAlmostEqual(len(out), 16000, delta=2)

    def test_empty_and_invalid_rate(self) -> None:
        self.assertEqual(capture.resample_to_16k([], 44100), [])
        self.assertEqual(capture.resample_to_16k([1.0, 2.0], 0), [])

    def test_missing_numpy_raises_instead_of_silently_returning_raw(self) -> None:
        """缺 numpy 时**必须抛错**。

        旧实现 `return list(samples)` 会把 44.1 kHz 采样原样当 16 kHz 交给模型：
        识别"成功"但内容是乱的，比明确失败更难查。
        """
        import sys

        samples = [0.1] * 44100
        previous = sys.modules.get("numpy")
        sys.modules["numpy"] = None  # 让 `import numpy` 抛 ImportError
        try:
            with self.assertRaises(capture.ResampleError) as ctx:
                capture.resample_to_16k(samples, 44100)
            self.assertIn("NumPy", str(ctx.exception))
            self.assertIn("44100", str(ctx.exception))
            # 16 kHz 输入不需要重采样，缺 numpy 也不该报错
            self.assertEqual(capture.resample_to_16k([0.0, 0.5], 16000), [0.0, 0.5])
        finally:
            if previous is None:
                sys.modules.pop("numpy", None)
            else:
                sys.modules["numpy"] = previous


class CaptureDependencyTests(unittest.TestCase):
    """采集依赖与输入设备分开报告（N4.3-MIC 前置）。

    历史上的真实故障：sidecar 打包漏了 numpy 时「文件转写」照常、
    health 只因 `import sounddevice` 成功就报麦克风可用，按住说话必然失败。

    这里不假设跑测试的机器装了音频依赖（CI/系统 Python 常常没有），
    一律用 sys.modules 注入替身，测量的是判定逻辑本身。
    """

    def _inject(self, **modules) -> None:
        self._saved = {}
        for name, value in modules.items():
            self._saved[name] = sys.modules.get(name)
            sys.modules[name] = value

    def tearDown(self) -> None:
        for name, previous in getattr(self, "_saved", {}).items():
            if previous is None:
                sys.modules.pop(name, None)
            else:
                sys.modules[name] = previous
        self._saved = {}

    def test_both_dependencies_present_is_ready(self) -> None:
        self._inject(sounddevice=object(), numpy=object())
        deps = capture.probe_capture_dependencies()
        self.assertTrue(deps.ready, deps.detail)
        self.assertIn("就绪", deps.detail)

    def test_missing_numpy_is_named_in_the_detail(self) -> None:
        self._inject(sounddevice=object(), numpy=None)
        deps = capture.probe_capture_dependencies()
        self.assertFalse(deps.ready)
        self.assertTrue(deps.sounddevice)
        self.assertFalse(deps.numpy)
        self.assertIn("numpy", deps.detail)

    def test_missing_sounddevice_is_named_in_the_detail(self) -> None:
        self._inject(sounddevice=None, numpy=object())
        deps = capture.probe_capture_dependencies()
        self.assertFalse(deps.ready)
        self.assertIn("sounddevice", deps.detail)

    def test_real_capture_refuses_early_when_numpy_missing(self) -> None:
        """缺 numpy 时不进入 sounddevice，直接给出可读原因。

        否则用户看到的会是 "Invalid sample rate" + "No module named 'numpy'"
        这种像采样率问题的报错，误诊成麦克风坏了。
        """
        self._inject(sounddevice=object(), numpy=None)
        with self.assertRaises(capture.CaptureError) as ctx:
            capture.RealCapture()
        message = str(ctx.exception)
        self.assertIn("numpy", message)
        self.assertNotIn("Invalid sample rate", message)

    def test_resample_failure_ends_the_session_with_a_reason(self) -> None:
        """采到了音但重采样失败：会话必须是 error，且原因可见，不能变成 done+空文本。"""

        class BadRateCapture(FakeCapture):
            def stop(self) -> capture.AudioChunk:
                raise capture.ResampleError("缺少 NumPy：无法把 44100 Hz 重采样到 16000 Hz")

        manager = SessionManager(source_factory=BadRateCapture)
        manager.listen("rs")
        time.sleep(0.1)
        result = manager.stop("rs")
        session = manager.last()
        self.assertIsNotNone(session)
        self.assertEqual(session.state, SessionState.ERROR)
        self.assertIn("NumPy", session.error or "")
        # stop 本身也要让人看到真实原因，而不是一句「没有活动会话」
        if result["state"] == "stale":
            self.assertIn("NumPy", result.get("lastError", ""))


class FakeStream:
    def __init__(self, samplerate: float, callback) -> None:
        self.samplerate = samplerate
        self._callback = callback

    def start(self) -> None:
        import numpy as np

        # sounddevice 回调拿到的是二维 ndarray（frames × channels），替身也要一致
        self._callback(np.array([[0.1], [0.2]], dtype=np.float32), 2, None, None)

    def stop(self) -> None:
        pass

    def close(self) -> None:
        pass


class FakeSoundDevice:
    """只实现 RealCapture 用到的那一小块：默认采样率 44.1k，开 16k 会失败。"""

    def __init__(self) -> None:
        self.attempts: list[float | None] = []

    def InputStream(self, **kwargs):  # noqa: N802 - 模仿 sounddevice 接口
        rate = kwargs.get("samplerate")
        self.attempts.append(rate)
        if rate == 16000:
            raise ValueError("Invalid sample rate [PaErrorCode -9997]")
        return FakeStream(rate or 44100.0, kwargs["callback"])


class RealCaptureFallbackTests(unittest.TestCase):
    def test_falls_back_to_device_rate_and_resamples(self) -> None:
        import sys

        fake = FakeSoundDevice()
        previous = sys.modules.get("sounddevice")
        sys.modules["sounddevice"] = fake  # type: ignore[assignment]
        try:
            source = capture.RealCapture()
            source.start()
            self.assertEqual(fake.attempts, [16000, None], "应先试 16k，再退回设备默认")
            self.assertEqual(source.device_rate, 44100)
            self.assertIn("重采样", source.fallback_reason)
            chunk = source.stop()
            self.assertTrue(chunk.samples, "退回默认采样率后仍应拿到音频")
        finally:
            if previous is None:
                sys.modules.pop("sounddevice", None)
            else:
                sys.modules["sounddevice"] = previous

    def test_all_attempts_failing_is_a_readable_error(self) -> None:
        import sys

        class Broken:
            def InputStream(self, **kwargs):  # noqa: N802
                raise OSError("device busy")

        previous = sys.modules.get("sounddevice")
        sys.modules["sounddevice"] = Broken()  # type: ignore[assignment]
        try:
            source = capture.RealCapture()
            with self.assertRaises(capture.CaptureError) as ctx:
                source.start()
            self.assertIn("无法打开麦克风", str(ctx.exception))
            self.assertIn("device busy", str(ctx.exception))
        finally:
            if previous is None:
                sys.modules.pop("sounddevice", None)
            else:
                sys.modules["sounddevice"] = previous


class RecognizerSamplesTests(unittest.TestCase):
    """transcribe_samples 的纯输入校验（不加载模型，只验参数门）。"""

    def test_empty_samples_rejected(self) -> None:
        from backend.speech.asr import AsrError, Recognizer

        recognizer = Recognizer(model_dir=None)
        with self.assertRaises(AsrError):
            recognizer.transcribe_samples([])

    def test_wrong_sample_rate_rejected(self) -> None:
        from backend.speech.asr import AsrError, Recognizer

        recognizer = Recognizer(model_dir=None)
        with self.assertRaises(AsrError):
            recognizer.transcribe_samples([0.0] * 100, sample_rate=8000)


if __name__ == "__main__":
    unittest.main(verbosity=2)
