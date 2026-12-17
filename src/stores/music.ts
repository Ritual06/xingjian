import { defineStore } from "pinia";
import type { MusicConnection, NowPlaying, TrackCandidate } from "@/types/music";
import { bridge } from "@/services/tauri-bridge";
import { DEMO_TRACK } from "@/services/mock/demo-data";
import { isTauri } from "@/services/platform";
import { emit, EVENTS } from "@/services/events";

const demoConnection: MusicConnection = {
  connected: false,
  orderVerified: false,
  message: "未连接 QQ 音乐客户端，以下为演示数据",
};

/** 失联后的占位：不保留上一次的真实歌名，只保留可辨认的「未连接」 */
const UNKNOWN_NOW: NowPlaying = {
  state: "unknown",
  positionMs: 0,
  source: "none",
  observedAt: 0,
};

const UNKNOWN_TRACK: TrackCandidate = {
  sourcePlaylistId: "unavailable",
  displayedIndex: 0,
  title: "未连接",
  artists: [],
};

const describe = (e: unknown): string => (e instanceof Error ? e.message : String(e));

export const useMusicStore = defineStore("music", {
  state: () => ({
    connection: demoConnection as MusicConnection,
    now: { state: "playing", positionMs: 74_000, source: "none" } as NowPlaying,
    track: DEMO_TRACK as TrackCandidate,
    collapsed: false,
    /** 演示模式：仅浏览器预览为 true；Tauri 下不再用演示数据冒充真实曲目 */
    demo: !isTauri(),
    busy: false,
    /** 客户端失联：曲目已清空，按钮不可用 */
    stale: false,
    /** 最后一次真实观测到的回读时间（Unix 毫秒），失联后仍展示，便于判断多久以前 */
    lastObservedAt: 0,
    /** 最近一次操作/刷新的失败原因，UI 必须显示 */
    lastError: "",
  }),

  getters: {
    progress(state): number {
      const total = state.track.durationMs ?? 0;
      return total ? Math.min(100, (state.now.positionMs / total) * 100) : 0;
    },
    positionText(state): string {
      return fmt(state.now.positionMs);
    },
    durationText(state): string {
      return fmt(state.track.durationMs ?? 0);
    },
    playing(state): boolean {
      return state.now.state === "playing";
    },
    /** 失联或未连接时禁止操作：不能让按钮看起来还能控制真实播放器 */
    controllable(state): boolean {
      if (!isTauri()) return true;
      return state.connection.connected && !state.stale;
    },
    playlistLabel(state): string {
      if (state.demo) return `演示歌单 · 第 ${state.track.displayedIndex} 首`;
      if (state.stale) return "客户端失联";
      if (!state.track.displayedIndex) return "QQ 音乐媒体会话";
      return `我喜欢 · 第 ${state.track.displayedIndex} 首`;
    },
    lastObservedText(state): string {
      if (!state.lastObservedAt) return "从未观测";
      return new Date(state.lastObservedAt).toLocaleTimeString("zh-CN", {
        hour: "2-digit",
        minute: "2-digit",
        second: "2-digit",
      });
    },
  },

  actions: {
    async refresh() {
      if (!isTauri()) {
        // 预览模式：保留演示曲目，不冒充真实回读
        return;
      }
      try {
        const [connection, now] = await Promise.all([
          bridge.musicConnection(),
          bridge.musicNowPlaying(),
        ]);
        this.connection = connection;

        if (!connection.connected) {
          this.markLost(connection.message || "客户端已断开");
          return;
        }

        // 连接正常：用真实回读覆盖占位
        this.demo = false;
        this.stale = false;
        this.lastError = "";
        this.now = now;
        this.lastObservedAt = now.observedAt ?? Date.now();
        // WinRT 只给曲目元数据，没有歌单序号；用 displayedIndex=0 标明来源
        this.track = now.track ?? {
          sourcePlaylistId: "winrt-session",
          displayedIndex: 0,
          title: now.title || "未在播放",
          artists: now.artist
            ? now.artist
                .split(/[\/、&]/)
                .map((s) => s.trim())
                .filter(Boolean)
            : [],
          album: now.album || undefined,
          durationMs: now.durationMs || undefined,
        };
      } catch (e) {
        this.markLost(describe(e));
      }
    },

    /**
     * 失联处理（Q07）：清掉过期的曲目与进度，保留最后一次观测时间，
     * 禁用操作。旧实现只设 demo=true 并保留旧歌名，用户会以为还在放那首歌。
     */
    markLost(reason: string) {
      this.demo = false;
      this.stale = true;
      this.lastError = reason;
      this.now = { ...UNKNOWN_NOW };
      this.track = { ...UNKNOWN_TRACK };
      this.connection = {
        ...this.connection,
        connected: false,
        message: reason,
      };
    },

    tick() {
      if (this.now.state !== "playing" || this.stale) return;
      const total = this.track.durationMs ?? 0;
      this.now.positionMs = total ? (this.now.positionMs + 1000) % total : this.now.positionMs + 1000;
    },

    async control(action: "pause" | "resume" | "next" | "previous") {
      if (this.busy) return;
      this.busy = true;
      try {
        if (!isTauri()) {
          // 浏览器预览：只切换本地 UI，不声称操作了真实客户端
          if (action === "pause") this.now.state = "paused";
          if (action === "resume") this.now.state = "playing";
          if (action === "next" || action === "previous") {
            this.track = { ...this.track, displayedIndex: (this.track.displayedIndex % 10) + 1 };
            this.now.positionMs = 0;
            this.now.state = "playing";
          }
          emit(EVENTS.musicChanged, { demo: true, action });
          return;
        }

        if (!this.controllable) {
          // 原生环境失联时绝不本地模拟：直接说明没有执行
          this.lastError = "QQ 音乐客户端未连接，本次操作没有执行";
          emit(EVENTS.musicChanged, { demo: false, action, executed: false });
          return;
        }

        const r = await bridge.musicControl(action);
        emit(EVENTS.musicChanged, r);
        await this.refresh();
      } catch (e) {
        this.lastError = `音乐控制失败：${describe(e)}`;
      } finally {
        this.busy = false;
      }
    },

    toggle() {
      void this.control(this.now.state === "playing" ? "pause" : "resume");
    },
  },
});

function fmt(ms: number): string {
  const total = Math.max(0, Math.round(ms / 1000));
  const m = Math.floor(total / 60);
  const s = total % 60;
  return `${m}:${String(s).padStart(2, "0")}`;
}
