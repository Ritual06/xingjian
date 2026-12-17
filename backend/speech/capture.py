"""麦克风采集与可取消会话（N4.3）。

设计要点（对应工作计划 §6 / 用户「先设计可取消协议」的要求）：

1. **采集线程与 stdin 读取解耦**。旧式「`asr.listen` 阻塞采集、完成后才回」会让
   `asr.stop`/`asr.cancel` 永远读不到——单线程逐行处理 stdin 时，采集占住 handler，
   后续控制消息进不来。所以 `listen` **立即返回**，采集在独立线程里跑，
   控制消息通过会话状态对象协调。

2. **只有一个采集所有者**。`SessionManager` 用一把锁 + 一个 `current` 会话；
   已有一个活跃会话时，新 `listen` 要么幂等（同 sessionId 重复按下），要么拒绝
   （不同 sessionId，返回 busy）。

3. **明确的 sessionId 与 start/stop/cancel 语义**：
   - `listen {sessionId, maxSeconds}` 幂等：同 sessionId 重复调用返回同一会话；
   - `stop {sessionId}` 正常结束（松开）：等待采集收尾并转写，返回文本；
   - `cancel {sessionId}` 取消：立即丢弃，不转写、不返回文本；
   - 旧会话的结果**不能覆盖新会话**（结果带 sessionId，宿主按 id 丢弃过期）。

4. **上限与生命周期**：最长 15 秒，超时自动 stop；失焦/拔麦/权限拒绝由 Rust 侧触发
   `cancel`。音频只在内存，默认不落盘；调试落盘显式开启。

5. **采集器可注入**。生产用 sounddevice，测试/CI 用 `FakeCapture`（纯内存），
   不依赖真实麦克风，也不启动真实录音——真实录音是验收项，不是单测项。
"""
from __future__ import annotations

import threading
import time
from dataclasses import dataclass, field
from enum import Enum
from typing import Any, Callable, Protocol


#: 与 Rust 侧 `services/speech.rs` 一致的采集上限
MAX_CAPTURE_SECONDS = 15.0
#: 采样率：Paraformer 训练输入
SAMPLE_RATE = 16000


class CaptureError(RuntimeError):
    """可预期的采集错误：无设备、权限拒绝、已被占用等。"""


class ResampleError(CaptureError):
    """非 16 kHz 输入无法转换（例如缺 NumPy）。

    单独一类是因为它与「麦克风打不开」不同：音频明明采到了，只是送不进识别器。
    宿主应该结束本次转写并给出可读原因，而不是把 44.1 kHz 的采样冒充 16 kHz
    送进模型（那会得到一段看似成功、实际是噪声的文本）。
    """


#: 采集依赖的检查结论：**依赖就绪**与**有输入设备**是两件事，
#: 合并成一个布尔值会让人分不清「没装 numpy」和「没插麦克风」。
@dataclass
class CaptureDeps:
    sounddevice: bool
    numpy: bool
    detail: str

    @property
    def ready(self) -> bool:
        return self.sounddevice and self.numpy


def _module_available(name: str) -> bool:
    """模块能否导入（只查 spec，不真的导入，避免健康检查变慢）。

    `sys.modules[name]` 已经存在时以它为准：显式登记为 `None` 表示被屏蔽（缺依赖），
    登记成别的对象表示测试注入的替身（可用）。直接看 spec 会在替身场景抛 ValueError。
    """
    import importlib.util
    import sys

    if name in sys.modules:
        return sys.modules[name] is not None
    try:
        return importlib.util.find_spec(name) is not None
    except (ImportError, ValueError):
        return False


def probe_capture_dependencies() -> CaptureDeps:
    """只做导入探测，**不打开输入流**（健康检查会被反复调用）。"""
    has_sd = _module_available("sounddevice")
    has_np = _module_available("numpy")
    if has_sd and has_np:
        detail = "采集依赖就绪（sounddevice + numpy）"
    elif not has_sd and not has_np:
        detail = "缺少 sounddevice 与 numpy（麦克风采集依赖未打包）"
    elif not has_sd:
        detail = "缺少 sounddevice（麦克风采集依赖未打包）"
    else:
        detail = "缺少 numpy（sounddevice 回调与重采样依赖，麦克风无法采集）"
    return CaptureDeps(sounddevice=has_sd, numpy=has_np, detail=detail)


def probe_input_devices() -> tuple[bool, str]:
    """系统是否有可用输入设备。只枚举，不打开流，不产生任何录音。

    枚举失败（没有 PortAudio、音频子系统被禁用）与「没有任何输入设备」
    给不同文案：前者是依赖问题，后者是硬件/禁用问题。
    """
    try:
        import sounddevice as sd  # noqa: PLC0415
    except ImportError:
        return False, "未安装 sounddevice（麦克风采集依赖缺失）"
    try:
        devices = sd.query_devices()
    except Exception as exc:  # noqa: BLE001 - PortAudio 缺失/无音频子系统
        return False, f"查询音频设备失败：{exc}"
    inputs = [item for item in devices if item.get("max_input_channels", 0) > 0]
    if not inputs:
        return False, "系统没有可用的输入设备"
    return True, f"可用输入设备 {len(inputs)} 个"


@dataclass
class AudioChunk:
    """一段已采集的 16 kHz 单声道浮点采样。"""

    samples: list[float]
    sample_rate: int = SAMPLE_RATE


class CaptureSource(Protocol):
    """采集源抽象：生产实现是 sounddevice 的 InputStream，测试用 FakeCapture。

    关键约束：`start()` 之后采集在**后台**发生，`stop()` 必须能从另一线程调用
    并返回已采到的音频；`cancel()` 立即丢弃。不能要求调用方在采集期间阻塞。
    """

    def start(self) -> None:
        ...

    def stop(self) -> AudioChunk:
        """结束采集，返回已采到的音频。幂等。"""
        ...

    def cancel(self) -> None:
        """立即丢弃，不返回音频。幂等。"""
        ...


class SessionState(Enum):
    LISTENING = "listening"
    STOPPING = "stopping"
    DONE = "done"
    CANCELLED = "cancelled"
    ERROR = "error"


@dataclass
class CaptureSession:
    session_id: str
    source: CaptureSource
    started_at: float = field(default_factory=time.monotonic)
    max_seconds: float = MAX_CAPTURE_SECONDS
    state: SessionState = SessionState.LISTENING
    _samples: list[float] = field(default_factory=list)
    error: str | None = None
    #: 结果只能写一次；旧会话结果不得覆盖新会话（由 SessionManager 保证可见性）
    _finalized: bool = False

    def mark_final(self, state: SessionState, samples: list[float] | None = None, error: str | None = None) -> None:
        """会话终态只允许写一次，防止 stop/cancel 竞态互相覆盖。"""
        if self._finalized:
            return
        self._finalized = True
        self.state = state
        if samples is not None:
            self._samples = samples
        if error is not None:
            self.error = error

    @property
    def duration_seconds(self) -> float:
        return len(self._samples) / SAMPLE_RATE if self._samples else 0.0

    def to_event(self) -> dict[str, Any]:
        return {
            "sessionId": self.session_id,
            "state": self.state.value,
            "durationMs": round(self.duration_seconds * 1000),
            "error": self.error,
        }


class SessionManager:
    """采集会话的唯一所有者：一把锁内决定 accept / 幂等 / reject。"""

    def __init__(self, source_factory: Callable[[], CaptureSource]) -> None:
        self._source_factory = source_factory
        self._lock = threading.Lock()
        self._current: CaptureSession | None = None
        self._thread: threading.Thread | None = None
        #: 最近一次结束的会话（供 health / 状态回读），带 sessionId 以便宿主判旧
        self._last: CaptureSession | None = None
        self._on_event: Callable[[dict[str, Any]], None] | None = None

    def set_event_callback(self, callback: Callable[[dict[str, Any]], None]) -> None:
        """采集过程中的事件（开始/结束/超时）通过它推给宿主。"""
        self._on_event = callback

    def current(self) -> CaptureSession | None:
        with self._lock:
            return self._current

    def last(self) -> CaptureSession | None:
        with self._lock:
            return self._last

    def is_capturing(self) -> bool:
        session = self.current()
        return session is not None and session.state == SessionState.LISTENING

    def listen(self, session_id: str, max_seconds: float | None = None) -> dict[str, Any]:
        """开始采集。返回立即返回的确认；真正的采集在后台线程。

        幂等语义：同 sessionId 且仍在 LISTENING，返回「已在进行」；
        不同 sessionId 且已有活跃会话，返回 busy。
        """
        max_seconds = max_seconds or MAX_CAPTURE_SECONDS
        max_seconds = min(max_seconds, MAX_CAPTURE_SECONDS)
        if max_seconds <= 0:
            raise CaptureError("采集时长必须大于 0")

        with self._lock:
            if self._current is not None:
                if self._current.session_id == session_id and self._current.state == SessionState.LISTENING:
                    # 重复 pointerdown 幂等：返回同一会话
                    return {"sessionId": session_id, "started": False, "reason": "已在采集"}
                return {"sessionId": session_id, "started": False, "reason": "busy", "activeSessionId": self._current.session_id}

            source = self._source_factory()
            session = CaptureSession(session_id=session_id, source=source, max_seconds=max_seconds)
            self._current = session
            self._thread = threading.Thread(
                target=self._run, args=(session,), name=f"capture-{session_id[:8]}", daemon=True
            )
            self._thread.start()
            return {"sessionId": session_id, "started": True, "maxSeconds": max_seconds}

    def stop(self, session_id: str) -> dict[str, Any]:
        """正常结束（松开）。等待采集线程收尾并转写，返回文本。

        会话已经不在时返回 `stale`，但会带上 `lastState`/`lastError`：
        例如设备打不开导致会话在后台线程里失败，宿主需要看到「无法打开麦克风」，
        而不是一句笼统的「没有活动会话」。
        """
        session = self.current()
        if session is None or session.session_id != session_id:
            payload: dict[str, Any] = {
                "sessionId": session_id,
                "state": "stale",
                "reason": "没有匹配的活动会话",
            }
            last = self.last()
            if last is not None and last.session_id == session_id:
                payload["lastState"] = last.state.value
                if last.error:
                    payload["lastError"] = last.error
            return payload
        # 通知采集线程收尾；转写由调用方（handler）在 stop 返回后同步做，
        # 避免在采集线程里加载模型造成二次并发。
        session.state = SessionState.STOPPING
        self._thread and self._thread.join(timeout=5.0)  # noqa: BTR001 - 语义需要等待收尾
        self._finish(session, SessionState.DONE)
        return session.to_event()

    def cancel(self, session_id: str) -> dict[str, Any]:
        """取消（失焦/拔麦/权限拒绝）。立即丢弃，不转写。"""
        session = self.current()
        if session is None or session.session_id != session_id:
            return {"sessionId": session_id, "state": "stale", "reason": "没有匹配的活动会话"}
        session.state = SessionState.CANCELLED
        self._thread and self._thread.join(timeout=3.0)  # noqa: BTR001
        self._finish(session, SessionState.CANCELLED)
        return session.to_event()

    def status(self) -> dict[str, Any]:
        session = self.current()
        return {
            "capturing": self.is_capturing(),
            "session": session.to_event() if session else None,
        }

    # ---- 内部 ----

    def _run(self, session: CaptureSession) -> None:
        try:
            session.source.start()
            # 采集在后台线程循环：每 50ms 检查一次是否要停（stop/cancel/超时）
            deadline = session.started_at + session.max_seconds
            while session.state == SessionState.LISTENING:
                if time.monotonic() >= deadline:
                    # 15s 上限：自动按正常结束处理（等价于松开），不是取消
                    self._finish_from_source(session, SessionState.DONE, cancelled=False)
                    self._emit({"type": "capture.timeout", **session.to_event()})
                    return
                time.sleep(0.05)
            # stop/cancel 触发：收尾
            if session.state == SessionState.STOPPING:
                self._finish_from_source(session, SessionState.DONE, cancelled=False)
            else:  # CANCELLED
                try:
                    session.source.cancel()
                except Exception:  # noqa: BLE001
                    pass
                session.mark_final(SessionState.CANCELLED, [])
                self._clear_current(session)
                self._emit({"type": "capture.cancelled", **session.to_event()})
        except CaptureError as exc:
            session.mark_final(SessionState.ERROR, [], str(exc))
            self._clear_current(session)
            self._emit({"type": "capture.error", **session.to_event()})
        except Exception as exc:  # noqa: BLE001 - 采集线程不能因异常退出
            session.mark_final(SessionState.ERROR, [], f"采集失败：{exc}")
            self._clear_current(session)
            self._emit({"type": "capture.error", **session.to_event()})

    def _finish_from_source(self, session: CaptureSession, state: SessionState, *, cancelled: bool) -> None:
        """从采集源取音频并收尾，同时清空 current、写入 last。"""
        try:
            samples = list(self._drain(session.source)) if not cancelled else []
        except CaptureError as exc:
            session.mark_final(SessionState.ERROR, [], str(exc))
            self._clear_current(session)
            self._emit({"type": "capture.error", **session.to_event()})
            return
        session.mark_final(state, samples)
        self._clear_current(session)

    def _drain(self, source: CaptureSource) -> list[float]:
        try:
            chunk = source.stop()
            return list(chunk.samples)
        except ResampleError as exc:
            # 采到了音但送不进识别器：保留原话（缺依赖/采样率），不要包成"停止失败"
            raise CaptureError(str(exc)) from exc
        except Exception as exc:  # noqa: BLE001
            raise CaptureError(f"停止采集失败：{exc}") from exc

    def _clear_current(self, session: CaptureSession) -> None:
        with self._lock:
            if self._current is session:
                self._current = None
                self._last = session

    def _finish(self, session: CaptureSession, state: SessionState) -> None:
        """stop()/cancel() 走这里：等采集线程收尾后，确保 current 被清、last 已写。"""
        # 采集线程可能已经（因超时/错误）清过 current 并写了 last；
        # 这里兜底：若仍是当前会话，补齐 last。
        session.mark_final(state, session._samples, session.error)
        with self._lock:
            if self._current is session:
                self._current = None
                self._last = session
            elif self._last is not session:
                # 线程还没收尾完？把 last 设为本次会话，保证 stop 后能取到结果
                self._last = session
        self._emit({"type": "capture.stopped", **session.to_event()})

    def _emit(self, payload: dict[str, Any]) -> None:
        if self._on_event is not None:
            try:
                self._on_event(payload)
            except Exception:  # noqa: BLE001 - 事件回调不应拖垮采集
                pass


class FakeCapture:
    """测试用采集源：不碰真实麦克风，`start` 后持续往内存 buffer 写固定数据。

    数据在 `start` 后由一个内部定时循环追加，模拟「采集期间持续产生采样」；
    `stop` 返回已采到的数据，`cancel` 丢弃。
    """

    def __init__(self, chunk_size: int = 800) -> None:
        self._samples: list[float] = []
        self._chunk_size = chunk_size
        self._i = 0
        self._stop_flag = threading.Event()
        self._feeder: threading.Thread | None = None

    def start(self) -> None:
        self._samples = []
        self._i = 0
        self._stop_flag.clear()
        self._feeder = threading.Thread(target=self._feed, daemon=True)
        self._feeder.start()

    def _feed(self) -> None:
        while not self._stop_flag.is_set():
            for _ in range(self._chunk_size):
                self._samples.append((self._i % 100) / 100.0)
                self._i += 1
            self._stop_flag.wait(0.01)

    def stop(self) -> AudioChunk:
        self._stop_flag.set()
        if self._feeder is not None:
            self._feeder.join(timeout=1.0)
        return AudioChunk(samples=list(self._samples))

    def cancel(self) -> None:
        self._stop_flag.set()
        if self._feeder is not None:
            self._feeder.join(timeout=1.0)
        self._samples = []


def resample_to_16k(samples: list[float], source_rate: int) -> list[float]:
    """把任意采样率线性重采样到 16 kHz。

    为什么需要它：很多 Windows 采集设备（WASAPI 共享模式）只接受自己的默认采样率
    （本机默认输入报的是 44.1 kHz）。直接按 16 kHz 打开会得到
    "Invalid sample rate"，而这与"麦克风坏了"是两件完全不同的事。
    线性插值对 16 kHz 语音识别足够，不需要引入 scipy/librosa。

    失败时**必须抛错，不能原样返回**：把 44.1 kHz 的采样当成 16 kHz 交给模型，
    会得到一段"识别成功但内容错乱"的文本——这种假成功比明确失败更难查。
    """
    if source_rate <= 0 or not samples:
        return []
    if source_rate == SAMPLE_RATE:
        return list(samples)
    try:
        import numpy as np  # noqa: PLC0415 - 只在真的需要时导入
    except ImportError as exc:  # pragma: no cover - 正常环境 numpy 是硬依赖
        raise ResampleError(
            f"缺少 NumPy：无法把 {source_rate} Hz 重采样到 {SAMPLE_RATE} Hz，本次转写已结束"
        ) from exc

    source = np.asarray(samples, dtype=np.float32)
    target_len = int(round(len(source) * SAMPLE_RATE / source_rate))
    if target_len <= 0:
        raise ResampleError(f"重采样失败：{source_rate} Hz / {len(source)} 个采样点无法映射到 16 kHz")
    positions = np.linspace(0, len(source) - 1, target_len, dtype=np.float32)
    return np.interp(positions, np.arange(len(source), dtype=np.float32), source).tolist()


class RealCapture:
    """生产采集源：sounddevice 的 InputStream，单声道 float32。

    采样率策略：优先 16 kHz（识别器的原生输入）；设备不接受时退回设备默认采样率，
    停止时用 `resample_to_16k` 线性重采样。两条路都不需要用户在设置里选采样率。

    在 sounddevice / numpy 未安装或设备缺失时抛 CaptureError，
    宿主据此给「缺依赖 / 无设备 / 权限拒绝」的区分提示——不要把三种情况都说成"麦克风坏了"。
    """

    def __init__(self, target_rate: int = SAMPLE_RATE) -> None:
        deps = probe_capture_dependencies()
        if not deps.ready:
            # 提前拦：缺 numpy 时 sounddevice 要到「用默认采样率打开」才失败，
            # 而那句 "No module named 'numpy'" 长得像采样率问题，极易误诊。
            raise CaptureError(deps.detail)
        try:
            import sounddevice as sd  # noqa: PLC0415 - 采集时才导入，避免健康检查依赖
        except ImportError as exc:
            raise CaptureError("未安装 sounddevice（麦克风采集依赖缺失）") from exc
        self._sd = sd
        self._stream = None
        self._samples: list[float] = []
        self._target_rate = target_rate
        #: 实际打开的设备采样率（可能不是 16k）
        self.device_rate = target_rate
        self.fallback_reason = ""

    def start(self) -> None:
        attempts: list[str] = []
        for rate in (self._target_rate, None):
            try:
                kwargs: dict[str, Any] = {"channels": 1, "dtype": "float32", "callback": self._callback}
                if rate is not None:
                    kwargs["samplerate"] = rate
                self._stream = self._sd.InputStream(**kwargs)
                self._stream.start()
                self.device_rate = int(getattr(self._stream, "samplerate", rate or self._target_rate))
                if rate is None:
                    self.fallback_reason = f"设备不接受 {self._target_rate} Hz，改用 {self.device_rate} Hz 并重采样"
                return
            except Exception as exc:  # noqa: BLE001 - 无设备/权限/占用/采样率统一转成可读错误
                attempts.append(f"{rate or '默认'} Hz：{exc}")
                self._stream = None
        raise CaptureError("无法打开麦克风：" + "；".join(attempts))

    def _callback(self, indata, frames, time_info, status):  # noqa: ARG002 - sounddevice 回调签名
        self._samples.extend(float(s) for s in indata[:, 0])

    def stop(self) -> AudioChunk:
        if self._stream is not None:
            self._stream.stop()
            self._stream.close()
            self._stream = None
        samples = resample_to_16k(self._samples, self.device_rate)
        return AudioChunk(samples=samples)

    def cancel(self) -> None:
        self.stop()
        self._samples = []
