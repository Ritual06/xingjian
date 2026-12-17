"""music-sidecar 骨架（阶段 4 实装）。

职责：
  1. 读取 QQ 音乐「我喜欢」歌单的真实顺序（需要用户登录态，凭据走 DPAPI）；
  2. 把歌名/歌手/版本映射到 songmid 与 songid；
  3. 调用客户端定点播放；
  4. 通过 Windows 媒体会话回读标题、歌手、播放状态。

当前返回固定的「未连接」结果，绝不返回成功，保证 UI 不会误报。
"""
from __future__ import annotations

import argparse
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from common.protocol import serve  # noqa: E402


def handler(method: str, params: dict) -> dict:
    if method == "music.connection":
        return {
            "connected": False,
            "orderVerified": False,
            "message": "music-sidecar 骨架：未读取登录态与歌单",
        }
    if method == "music.now_playing":
        return {"state": "unknown", "positionMs": 0, "source": "none"}
    if method in {"music.play_liked", "music.play_track", "music.pause", "music.resume", "music.next"}:
        raise NotImplementedError("QQ 音乐适配器未接入，计划在阶段 4 完成并附回读证据")
    raise ValueError(f"未知方法: {method}")


def main() -> int:
    parser = argparse.ArgumentParser(description="QQ 音乐 sidecar（骨架）")
    parser.add_argument("--health", action="store_true")
    args = parser.parse_args()

    if args.health:
        print('{"connected": false}')
        return 0

    serve(handler)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
