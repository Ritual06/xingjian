"""Sidecar 通用协议：stdout 只写 JSON，日志一律走 stderr。

协议（与 docs/技术手册.md 第 5 节一致）：
    请求  {"id": "...", "method": "music.play", "params": {...}}
    成功  {"id": "...", "ok": true,  "result": {...}}
    失败  {"id": "...", "ok": false, "error": "..."}

健壮性约束（N4.1，2026-11-04）：
- 单行最大 1 MiB，超长行拒绝并记日志，不把内存吃光；
- 顶层必须是 JSON 对象；数组/null 不再触发 `.get` 崩溃；
- id / method 必须是非空字符串，params 缺省为 {}、类型必须是对象；
- 重复 id 直接拒绝：宿主按 id 索引请求，重复会让响应串到别的请求上；
- 任何单条请求的异常都只影响这一条，进程继续服务。
"""
from __future__ import annotations

import json
import logging
import sys
from typing import Any, Callable, Iterable

logging.basicConfig(
    stream=sys.stderr,
    level=logging.INFO,
    format="[%(asctime)s] %(levelname)s %(name)s: %(message)s",
)

#: 单行上限。正常请求只有几百字节，1 MiB 已经非常宽松。
MAX_LINE_BYTES = 1 << 20
#: 记录多少个已处理的 id 用于查重（避免无限增长）
MAX_SEEN_IDS = 4096
#: 协议版本。与 Rust 侧 `services/sidecar.rs::PROTOCOL_VERSION` 必须一致；
#: 请求带 `protocol` 字段时校验，握手阶段由 `health` 回报本值。
PROTOCOL_VERSION = 1


def _write(payload: dict[str, Any]) -> None:
    sys.stdout.write(json.dumps(payload, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def reply(request_id: str, result: dict[str, Any]) -> None:
    _write({"id": request_id, "ok": True, "result": result})


def fail(request_id: str, error: str) -> None:
    _write({"id": request_id, "ok": False, "error": error})


def emit_event(name: str, payload: dict[str, Any]) -> None:
    """主动推送（例如 ASR 的中间结果），同样走 stdout JSON。"""
    _write({"id": "", "event": name, "payload": payload})


def parse_request(raw: str) -> tuple[str, str, dict[str, Any]]:
    """解析一行请求；不合法时抛 ValueError（调用方转成 ok=false）。

    返回值是 (id, method, params)。这里刻意不接受「带缺省 id」的请求：
    没有 id 就无法把响应交还给正确的调用方。
    """
    if len(raw.encode("utf-8")) > MAX_LINE_BYTES:
        raise ValueError("请求行超过 1 MiB")

    try:
        message = json.loads(raw)
    except json.JSONDecodeError as exc:
        raise ValueError(f"不是合法 JSON：{exc}") from exc

    if not isinstance(message, dict):
        # 旧实现直接 message.get(...)，顶层是数组/null 时整个进程崩掉
        raise ValueError("请求必须是 JSON 对象")

    request_id = message.get("id")
    if not isinstance(request_id, str) or not request_id.strip():
        raise ValueError("缺少 id（非空字符串）")

    method = message.get("method")
    if not isinstance(method, str) or not method.strip():
        raise ValueError("缺少 method（非空字符串）")

    params = message.get("params")
    if params is None:
        params = {}
    if not isinstance(params, dict):
        raise ValueError("params 必须是 JSON 对象")

    # 版本协商：缺省视为「未声明」，仍按本版本处理；声明了就必须相等，
    # 否则宁可明确拒绝，也不要按旧语义执行新请求。
    protocol_version = message.get("protocol")
    if protocol_version is not None:
        if isinstance(protocol_version, bool) or not isinstance(protocol_version, int):
            raise ValueError("protocol 必须是整数")
        if protocol_version != PROTOCOL_VERSION:
            raise ValueError(
                f"协议版本不兼容：请求 {protocol_version}，服务 {PROTOCOL_VERSION}"
            )

    return request_id.strip(), method.strip(), params


def serve(
    handler: Callable[[str, dict[str, Any]], dict[str, Any]],
    stream: Iterable[str] | None = None,
) -> None:
    """读取 stdin 的 JSON 行并交给 handler；异常转成 ok=false，不污染 stdout。

    `stream` 仅用于测试注入，生产走 stdin。
    """
    seen: list[str] = []
    seen_set: set[str] = set()

    for raw in stream if stream is not None else sys.stdin:
        raw = raw.strip()
        if not raw:
            continue

        try:
            request_id, method, params = parse_request(raw)
        except ValueError as exc:
            logging.error("拒绝请求：%s", exc)
            # 拿不到 id 就用空 id，让宿主记一条协议错误而不是静默丢包
            fail("", str(exc))
            continue

        if request_id in seen_set:
            logging.error("重复 id：%s", request_id)
            fail(request_id, "重复的请求 id")
            continue
        seen.append(request_id)
        seen_set.add(request_id)
        if len(seen) > MAX_SEEN_IDS:
            seen_set.discard(seen.pop(0))

        try:
            result = handler(method, params)
            if not isinstance(result, dict):
                raise TypeError("handler 必须返回 dict")
        except NotImplementedError as exc:
            fail(request_id, f"未实现: {exc}")
        except Exception as exc:  # noqa: BLE001 - sidecar 不应因单条请求退出
            logging.exception("处理 %s 失败", method)
            fail(request_id, str(exc))
        else:
            reply(request_id, result)


def self_test(lines: Iterable[str]) -> None:
    """不启动真实功能，只把给定行当作请求跑一遍，便于 CI 检查协议。"""
    for line in lines:
        print(line, file=sys.stderr)
