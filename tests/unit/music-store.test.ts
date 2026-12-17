import { beforeEach, describe, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import type { MusicConnection, NowPlaying } from "@/types/music";

/**
 * 音乐失联降级（Q07）：
 * 原生环境断开后必须清掉过期曲目、禁用操作，且**绝不**用本地模拟冒充控制成功。
 */

const musicConnection = vi.fn();
const musicNowPlaying = vi.fn();
const musicControl = vi.fn();

vi.mock("@/services/platform", () => ({ isTauri: () => true }));
vi.mock("@/services/tauri-bridge", () => ({
  bridge: { musicConnection, musicNowPlaying, musicControl },
}));

const { useMusicStore } = await import("@/stores/music");

const connected: MusicConnection = { connected: true, orderVerified: false, message: "已连接" };
const disconnected: MusicConnection = { connected: false, orderVerified: false, message: "会话消失" };
const now: NowPlaying = {
  state: "playing",
  positionMs: 42_000,
  source: "winrt",
  observedAt: 1_700_000_000_000,
  title: "月亮之下",
  artist: "黄龄 / 邓典",
  album: "测试",
  durationMs: 200_000,
};

describe("music store 失联降级", () => {
  beforeEach(() => {
    setActivePinia(createPinia());
    musicConnection.mockReset();
    musicNowPlaying.mockReset();
    musicControl.mockReset();
  });

  it("连接正常时使用真实回读", async () => {
    musicConnection.mockResolvedValue(connected);
    musicNowPlaying.mockResolvedValue(now);
    const store = useMusicStore();

    await store.refresh();
    expect(store.demo).toBe(false);
    expect(store.stale).toBe(false);
    expect(store.track.title).toBe("月亮之下");
    expect(store.controllable).toBe(true);
    expect(store.lastObservedAt).toBe(1_700_000_000_000);
  });

  it("客户端失联后清空曲目并记住最后观测时间", async () => {
    musicConnection.mockResolvedValue(connected);
    musicNowPlaying.mockResolvedValue(now);
    const store = useMusicStore();
    await store.refresh();

    musicConnection.mockResolvedValue(disconnected);
    musicNowPlaying.mockResolvedValue({ state: "unknown", positionMs: 0, source: "none" });
    await store.refresh();

    expect(store.stale).toBe(true);
    expect(store.demo).toBe(false);
    // 不能还显示上一次的真实歌名
    expect(store.track.title).toBe("未连接");
    expect(store.now.positionMs).toBe(0);
    expect(store.controllable).toBe(false);
    expect(store.lastObservedAt).toBe(1_700_000_000_000);
    expect(store.playlistLabel).toBe("客户端失联");
  });

  it("反射调用失败也按失联处理，不保留旧进度", async () => {
    musicConnection.mockResolvedValue(connected);
    musicNowPlaying.mockResolvedValue(now);
    const store = useMusicStore();
    await store.refresh();

    musicConnection.mockRejectedValue(new Error("IPC 断开"));
    musicNowPlaying.mockRejectedValue(new Error("IPC 断开"));
    await store.refresh();

    expect(store.stale).toBe(true);
    expect(store.lastError).toContain("IPC 断开");
  });

  it("失联时不执行控制，也不本地模拟成功", async () => {
    musicConnection.mockResolvedValue(disconnected);
    musicNowPlaying.mockResolvedValue({ state: "unknown", positionMs: 0, source: "none" });
    const store = useMusicStore();
    await store.refresh();

    await store.control("pause");
    expect(musicControl).not.toHaveBeenCalled();
    expect(store.now.state).toBe("unknown");
    expect(store.lastError).toContain("未连接");
  });

  it("失联后 tick 不再推进进度", async () => {
    musicConnection.mockResolvedValue(disconnected);
    musicNowPlaying.mockResolvedValue({ state: "unknown", positionMs: 0, source: "none" });
    const store = useMusicStore();
    await store.refresh();

    store.now.state = "playing";
    store.tick();
    expect(store.now.positionMs).toBe(0);
  });
});
