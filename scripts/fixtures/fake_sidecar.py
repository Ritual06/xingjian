"""故障注入用的假 sidecar（N4.1b 边界测试专用，纯标准库）。

只做一件事：按 `--mode` 产生宿主必须能扛住的坏行为。它**不是**产品代码，
不会被打包，也不进 A00 基线；由 `scripts/verify_sidecar_limits.py` 通过
`QDC_SPEECH_SIDECAR` 指向 Rust supervisor 使用。

模式：
    normal            正常应答（health + 任意方法）
    flood            先灌 N 条错误 id 的响应，再给真响应
    giant_stdout     输出一行 32 MiB 且不含换行的 stdout，再补换行与响应
    giant_stderr     同上，但写 stderr
    wrong_id         只回错误 id（触发宿主超时）
    stall_twice      前 2 个非 health 请求不回，第 3 个正常
    slow             非 health 请求延迟 400ms 再回
    crash            应答 health 后立刻退出（测试崩溃检测与重启预算）
"""
from __future__ import annotations

import argparse
import json
import os
import sys
import time

HEALTH_OK = {
    "protocolVersion": 1,
    "engine": "fake",
    "engineVersion": "0.0.0-fake",
    "modelReady": True,
    "modelLoaded": False,
    "model": "fake.onnx",
    "reason": "",
}


def emit(payload: dict) -> None:
    sys.stdout.write(json.dumps(payload, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def reply(request_id: str, result: dict) -> None:
    emit({"id": request_id, "ok": True, "result": result})


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--mode", default="normal")
    parser.add_argument("--count", type=int, default=5000)
    parser.add_argument("--size", type=int, default=32 << 20)
    args = parser.parse_args()

    seen_requests = 0
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        try:
            message = json.loads(raw)
        except json.JSONDecodeError:
            continue
        if not isinstance(message, dict):
            continue

        request_id = message.get("id") or ""
        method = message.get("method") or ""

        if method == "health":
            reply(request_id, dict(HEALTH_OK))
            if args.mode == "crash":
                os._exit(3)
            continue

        seen_requests += 1

        if args.mode == "stall_twice" and seen_requests <= 2:
            continue
        if args.mode == "slow":
            time.sleep(0.4)
        if args.mode == "flood":
            for index in range(args.count):
                emit({"id": f"stray-{index}", "ok": True, "result": {"noise": index}})
            # 给宿主把队列排空的时间：否则真响应可能刚好撞上满队列被丢弃，
            # 测试就变成在验证抖动而不是验证上界。
            time.sleep(0.2)
        if args.mode == "giant_stdout":
            sys.stdout.buffer.write(b"x" * args.size)
            sys.stdout.buffer.write(b"\n")
            sys.stdout.buffer.flush()
        if args.mode == "giant_stderr":
            sys.stderr.buffer.write(b"E" * args.size)
            sys.stderr.buffer.write(b"\n")
            sys.stderr.buffer.flush()
        if args.mode == "wrong_id":
            emit({"id": "not-the-request", "ok": True, "result": {"text": "wrong"}})
            continue

        reply(request_id, {"text": "ok", "mode": args.mode})

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
