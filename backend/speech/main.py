"""speech-sidecar：麦克风/文件 → 16 kHz 单声道 → Paraformer → 文本。

当前实现范围（2026-11-04，N4.1/N4.2/N4.3）：
- `health`：真实回答协议版本、引擎版本、模型是否就绪（不加载模型，避免健康轮询读盘）；
- `asr.transcribe`：本地 WAV → 文本，16 kHz 单声道 16-bit，超过 30 s 直接拒绝；
- `asr.listen` / `asr.stop` / `asr.cancel`：可取消采集会话（N4.3），
  采集在后台线程，控制消息不被采集阻塞；转写复用同一 Recognizer；
- `asr.status`：当前会话状态；
- `tts.speak`：**未实现**（N4.4）。

进程模型：宿主（Rust supervisor）独占启动权，通过 stdin/stdout NDJSON 通信，
stdout 只允许协议 JSON，日志全部走 stderr。
"""
from __future__ import annotations

import argparse
import json
import os
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

# 生产形态是「python backend/speech/main.py」（无包上下文），单测形态是
# `import backend.speech.main`。两种形态必须拿到**同一个** AsrError 类，
# 否则 except 抓不到，测试会看到「明明抛了却漏出去」的怪现象。
if __package__:
    from ..common.protocol import PROTOCOL_VERSION, serve  # noqa: F401
    from .asr import AsrError, Recognizer, resolve_model_files
    from .capture import (  # noqa: F401
        CaptureError,
        RealCapture,
        SessionManager,
        probe_capture_dependencies,
        probe_input_devices,
    )
else:  # pragma: no cover - 由 E2E 脚本覆盖
    from common.protocol import PROTOCOL_VERSION, serve  # noqa: F401
    from speech.asr import AsrError, Recognizer, resolve_model_files
    from speech.capture import (  # noqa: F401
        CaptureError,
        RealCapture,
        SessionManager,
        probe_capture_dependencies,
        probe_input_devices,
    )

RECOGNIZER: Recognizer | None = None
SESSIONS: SessionManager | None = None


def configure(model_dir: str | None, threads: int, *, capture_factory=None) -> None:
    global RECOGNIZER, SESSIONS
    RECOGNIZER = Recognizer(model_dir, threads)
    factory = capture_factory or (lambda: RealCapture())
    SESSIONS = SessionManager(source_factory=factory)


def _require_session_id(params: dict) -> str:
    session_id = params.get("sessionId")
    if not isinstance(session_id, str) or not session_id.strip():
        raise ValueError("缺少 sessionId（非空字符串）")
    return session_id.strip()


def handler(method: str, params: dict) -> dict:
    if method == "health":
        assert RECOGNIZER is not None
        ready, reason = RECOGNIZER.availability()
        files = RECOGNIZER.files
        result = {
            "protocolVersion": PROTOCOL_VERSION,
            "engine": "sherpa-onnx",
            "engineVersion": RECOGNIZER.engine_version,
            "modelLoaded": RECOGNIZER.loaded,
            "modelReady": ready,
            "model": files.model.name,
            "modelDir": str(files.model.parent),
            "loadMs": RECOGNIZER.load_ms,
            "reason": reason,
        }
        # 采集能力分四件事报，不要合并成一个"语音可用"：
        #   1) 引擎就绪（上面 modelReady）；2) 采集依赖就绪；3) 有输入设备；4) 正在采集。
        # 「装了 sounddevice 但没装 numpy」曾经被报成麦克风可用，实际按住说话必然失败。
        deps = probe_capture_dependencies()
        result["captureDepsAvailable"] = deps.ready
        result["captureDepsReason"] = deps.detail
        if deps.ready:
            device_ok, device_reason = probe_input_devices()
        else:
            device_ok, device_reason = False, "采集依赖未就绪，未探测输入设备"
        result["inputDeviceAvailable"] = device_ok
        result["inputDeviceReason"] = device_reason
        result["microphoneAvailable"] = deps.ready and device_ok
        result["microphoneReason"] = (
            "" if (deps.ready and device_ok) else (device_reason if deps.ready else deps.detail)
        )
        # 正在采集：健康检查顺带回读会话状态，避免宿主为了一个布尔值再发一次 asr.status。
        # 注意这只是「此刻是否在采集」，不代表采集到的音频可用。
        result["capturing"] = bool(SESSIONS is not None and SESSIONS.is_capturing())
        return result

    if method == "asr.transcribe":
        assert RECOGNIZER is not None
        wav = params.get("wav")
        if not isinstance(wav, str) or not wav.strip():
            raise ValueError("缺少 wav（音频文件绝对路径）")
        return RECOGNIZER.transcribe(wav)

    if method == "asr.listen":
        assert SESSIONS is not None
        session_id = _require_session_id(params)
        max_seconds = params.get("maxSeconds")
        if max_seconds is not None and (not isinstance(max_seconds, (int, float)) or max_seconds <= 0):
            raise ValueError("maxSeconds 必须是正数")
        return SESSIONS.listen(session_id, max_seconds)

    if method == "asr.stop":
        assert SESSIONS is not None and RECOGNIZER is not None
        session_id = _require_session_id(params)
        result = SESSIONS.stop(session_id)
        # 正常结束才转写；取消/过期/错误不转写、不返回文本
        if result.get("state") == "done":
            session = SESSIONS.last()
            if session is not None and session._samples:
                try:
                    transcript = RECOGNIZER.transcribe_samples(session._samples)
                    result["text"] = transcript["text"]
                    result["empty"] = transcript["empty"]
                    result["elapsedMs"] = transcript["elapsedMs"]
                except AsrError as exc:
                    # 采集成功了，转写失败（例如缺模型）——会话仍是 done，
                    # 但单独标记转写失败，不把"采集成功"抹成"采集错误"。
                    result["transcribeError"] = str(exc)
        return result

    if method == "asr.cancel":
        assert SESSIONS is not None
        session_id = _require_session_id(params)
        return SESSIONS.cancel(session_id)

    if method == "asr.status":
        assert SESSIONS is not None
        return SESSIONS.status()

    if method == "tts.speak":
        raise NotImplementedError("TTS 未实现（N4.4）")

    raise ValueError(f"未知方法: {method}")


def main(argv: list[str] | None = None) -> int:
    # 协议是 UTF-8 NDJSON：Windows 下接管道时默认用 locale(cp936)。
    # 只改 stdout 不够——**stdin 也要改**，否则请求里的中文路径（例如「D://测试 音频.wav」）
    # 会被按 cp936 解码成乱码，表现为「音频文件不存在」，而这个 bug 在纯 ASCII 路径下测不出来。
    for stream in (sys.stdin, sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="replace")
        except Exception:  # noqa: BLE001 - 旧解释器/被重定向时不阻断
            pass

    parser = argparse.ArgumentParser(description="Qwen 桌面伙伴语音 sidecar")
    parser.add_argument("--model-dir", default=None, help="Paraformer 模型目录")
    parser.add_argument("--threads", type=int, default=2)
    parser.add_argument("--health", action="store_true", help="打印一次健康检查后退出")
    parser.add_argument(
        "--transcribe",
        default=None,
        metavar="WAV",
        help="直接转写一个文件并退出（排障用，不经过协议）",
    )
    parser.add_argument(
        "--devices",
        action="store_true",
        help="只列音频设备后退出：验证采集依赖是否打包正确，**不打开麦克风**",
    )
    parser.add_argument(
        "--selftest-capture",
        nargs="?",
        const=0.6,
        type=float,
        default=None,
        metavar="SECONDS",
        help="打开输入流 0.6 秒后丢弃音频，只回报采样数与电平（验证采集链路，不落盘、不转写）",
    )
    parser.add_argument(
        "--tts",
        default=None,
        metavar="MODEL_DIR",
        help="播报一句（文本取自 QDC_TTS_TEXT，base64）后退出；不加载识别模型",
    )
    args = parser.parse_args(argv)

    if args.tts:
        if __package__:
            from .tts import speak_main  # noqa: PLC0415
        else:  # pragma: no cover
            from speech.tts import speak_main  # noqa: PLC0415
        return speak_main(args.tts)

    # 采集源注入：QDC_CAPTURE_FAKE=1 用 FakeCapture（测试/CI，不碰真实麦克风）；
    # 否则用 RealCapture（sounddevice）。真实录音是验收项，测试不自动启动。
    capture_factory = None
    if os.environ.get("QDC_CAPTURE_FAKE") == "1":
        from speech.capture import FakeCapture  # noqa: PLC0415

        capture_factory = lambda: FakeCapture()  # noqa: E731

    configure(args.model_dir, args.threads, capture_factory=capture_factory)

    if args.health:
        files = resolve_model_files(args.model_dir)
        ready, reason = RECOGNIZER.availability()
        print(
            json.dumps(
                {
                    "protocolVersion": PROTOCOL_VERSION,
                    "modelReady": ready,
                    "reason": reason,
                    "model": str(files.model),
                },
                ensure_ascii=False,
            )
        )
        return 0 if ready else 1

    if args.transcribe:
        try:
            print(json.dumps(RECOGNIZER.transcribe(args.transcribe), ensure_ascii=False))
        except AsrError as exc:
            print(json.dumps({"error": str(exc)}, ensure_ascii=False))
            return 1
        return 0

    if args.devices:
        # 只枚举设备，不打开输入流：既证明打包带上了 PortAudio，
        # 又不产生任何录音（真实采集验收必须由人在场操作）。
        # 同时打印依赖版本——打包脚本据此断言 numpy 真的进了产物，
        # 而不是"构建机器上有、包里没有"。
        deps = probe_capture_dependencies()
        versions: dict[str, str] = {}
        for name in ("sounddevice", "numpy"):
            try:
                module = __import__(name)
                versions[name] = str(getattr(module, "__version__", "unknown"))
            except Exception as exc:  # noqa: BLE001 - 缺失就是缺失，别把 import 错误当版本
                versions[name] = f"missing: {exc}"
        if not deps.ready:
            print(
                json.dumps(
                    {"error": deps.detail, "deps": versions, "inputCount": 0},
                    ensure_ascii=False,
                )
            )
            return 1
        try:
            import sounddevice as sd  # noqa: PLC0415
        except ImportError as exc:
            print(json.dumps({"error": f"未安装 sounddevice：{exc}"}, ensure_ascii=False))
            return 1
        try:
            devices = sd.query_devices()
            default_in = sd.default.device[0]
        except Exception as exc:  # noqa: BLE001 - PortAudio 缺失/无音频子系统
            print(json.dumps({"error": f"查询音频设备失败：{exc}"}, ensure_ascii=False))
            return 1
        inputs = [
            {
                "index": index,
                "name": device["name"],
                "channels": device["max_input_channels"],
                "defaultSampleRate": device["default_samplerate"],
            }
            for index, device in enumerate(devices)
            if device.get("max_input_channels", 0) > 0
        ]
        print(
            json.dumps(
                {
                    "inputCount": len(inputs),
                    "defaultInput": default_in,
                    "inputs": inputs[:10],
                    "deps": versions,
                },
                ensure_ascii=False,
            )
        )
        return 0 if inputs else 2

    if args.selftest_capture is not None:
        # 真实打开输入流，只回报「采到多少、电平多大」，**不落盘、不转写、不进日志**。
        # 存在的理由：`--devices` 只证明 PortAudio 能枚举，证明不了回调真的在跑；
        # 「枚举成功但采集永远拿不到采样」正是漏 numpy 时的表现。
        seconds = min(max(float(args.selftest_capture), 0.2), 5.0)
        try:
            source = RealCapture()
            source.start()
            time.sleep(seconds)
            chunk = source.stop()
        except CaptureError as exc:
            print(json.dumps({"ok": False, "error": str(exc)}, ensure_ascii=False))
            return 1
        except Exception as exc:  # noqa: BLE001 - 设备异常一律转成可读结果
            print(json.dumps({"ok": False, "error": f"采集自检失败：{exc}"}, ensure_ascii=False))
            return 1
        count = len(chunk.samples)
        peak = max((abs(value) for value in chunk.samples), default=0.0)
        rms = (sum(v * v for v in chunk.samples) / count) ** 0.5 if count else 0.0
        print(
            json.dumps(
                {
                    "ok": count > 0,
                    "deviceRate": source.device_rate,
                    "fallback": source.fallback_reason,
                    "samples": count,
                    "durationMs": round(count / 16.0, 1),
                    "rms": round(rms, 5),
                    "peak": round(peak, 5),
                },
                ensure_ascii=False,
            )
        )
        return 0 if count else 2

    # 采集事件（开始/超时/停止/错误）通过协议事件推给宿主
    def on_capture_event(payload: dict) -> None:
        from common.protocol import emit_event

        emit_event("asr.capture", payload)

    SESSIONS.set_event_callback(on_capture_event)

    serve(handler)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
