import { defineStore } from "pinia";
import type { AppSettings, PetLayout } from "@/types/windows";
import { DEFAULT_SETTINGS } from "@/types/windows";
import { bridge, normalizeSettings } from "@/services/tauri-bridge";
import { EVENTS, on } from "@/services/events";
import { isTauri } from "@/services/platform";

const describe = (e: unknown): string => (e instanceof Error ? e.message : String(e));

/** 每个 WebView 只订阅一次设置广播，避免重复初始化时叠加监听 */
let offSettings: (() => void) | null = null;

/**
 * 设置与窗口布局：所有改动都持久化，重启后恢复（方案 2.3）。
 *
 * 后端是唯一写者（Q03）：本地只做乐观更新，落盘成功后以后端返回的快照为准。
 * 广播负载是 `{revision, settings}`，带 revision 才能识别迟到的旧广播。
 */
export const useWindowsStore = defineStore("windows", {
  state: () => ({
    settings: { ...DEFAULT_SETTINGS } as AppSettings,
    loaded: false,
    gameMode: false,
    saving: false,
    /** 最近一次设置读写失败的原因，UI 必须显示而不是静默 */
    lastError: "",
    /** 与后端一致的设置版本号；广播/保存都会推进它 */
    revision: 0,
    /** 有改动只存在内存、尚未写入磁盘 */
    dirty: false,
  }),

  getters: {
    petVisible(state): boolean {
      return state.settings.pet.visible && !state.gameMode;
    },
  },

  actions: {
    async init() {
      if (this.loaded) return;
      try {
        this.settings = await bridge.loadSettings();
        this.gameMode = this.settings.gameMode.manual;
      } catch (e) {
        this.lastError = `读取设置失败：${describe(e)}，已使用默认值`;
      }

      // 启动告警（设置文件损坏被备份）与未落盘改动必须让用户看到
      const status = await bridge.settingsStatus();
      if (status) {
        this.revision = status.revision;
        this.dirty = status.dirty;
        if (status.loadWarning) {
          this.lastError = `设置文件有问题：${status.loadWarning}`;
        } else if (status.dirty && status.lastError) {
          this.lastError = `上次的设置没有写入磁盘：${status.lastError}（可重试）`;
        }
      }

      this.loaded = true;

      // 其他窗口保存设置后同步一份，避免拿过期副本互相覆盖
      offSettings?.();
      offSettings = on(EVENTS.settingsChanged, (payload) => this.applyBroadcast(payload));
    },

    /** 广播负载兼容两种形状：新的 `{revision, settings}` 与旧的裸设置对象 */
    applyBroadcast(payload: unknown) {
      if (!payload || typeof payload !== "object") return;
      const envelope = payload as { revision?: unknown; settings?: unknown };
      const revision = typeof envelope.revision === "number" ? envelope.revision : 0;
      // 迟到的旧广播不能覆盖更新的本地状态
      if (revision > 0 && revision < this.revision) return;
      if (revision > 0) this.revision = revision;

      const raw = (envelope.settings ?? payload) as Partial<AppSettings>;
      this.settings = normalizeSettings(raw);
      this.gameMode = this.settings.gameMode.manual;
    },

    /** 监听托盘/其他窗口触发的游戏模式变化 */
    initGameModeSync(): () => void {
      return on(EVENTS.gameModeChanged, (payload) => {
        this.gameMode = Boolean(payload);
      });
    },

    async patch(partial: Partial<AppSettings>) {
      this.settings = { ...this.settings, ...partial };
      await this.persist();
    },

    async patchPet(partial: Partial<PetLayout>) {
      this.settings = { ...this.settings, pet: { ...this.settings.pet, ...partial } };
      await this.persist();
    },

    async persist() {
      this.saving = true;
      this.lastError = "";
      try {
        const save = await bridge.saveSettings(this.settings);
        // 后端不拥有布局坐标与游戏模式，回传的快照才是权威值
        this.settings = save.settings;
        this.revision = save.revision;
        this.dirty = !save.persisted;
        if (!save.persisted) {
          this.lastError = `设置已生效但未写入磁盘：${save.error ?? "未知原因"}（可重试）`;
        }
      } catch (e) {
        this.lastError = `保存设置失败：${describe(e)}`;
      } finally {
        this.saving = false;
      }
    },

    /** 写盘失败后的重试；成功后 lastError 清空 */
    async retrySave() {
      const save = await bridge.retrySettingsWrite();
      if (!save) {
        this.lastError = "重试保存只在桌面应用内可用";
        return;
      }
      this.settings = save.settings;
      this.revision = save.revision;
      this.dirty = !save.persisted;
      this.lastError = save.persisted ? "" : `仍未写入磁盘：${save.error ?? "未知原因"}`;
    },

    clearError() {
      this.lastError = "";
    },

    /** 游戏模式由 Rust 统一执行窗口显隐，这里只同步显示状态 */
    async setGameMode(on: boolean) {
      try {
        await bridge.setGameMode(on);
        if (!isTauri()) {
          this.settings.gameMode.manual = on;
          this.gameMode = on;
        }
      } catch (e) {
        this.lastError = `切换游戏模式失败：${describe(e)}`;
      }
    },

    async setPetAlwaysOnTop(value: boolean) {
      await this.patchPet({ alwaysOnTop: value });
    },

    /** 桌宠大小：舞台页面按设置里的 scale 自己缩放人物与星盘，不需要动窗口 */
    async setPetScale(scale: number) {
      const clamped = Math.max(0.7, Math.min(1.4, Number(scale.toFixed(2))));
      await this.patchPet({ scale: clamped });
    },

    /**
     * 幂等设置「人物画不画」：走 Rust 的单写者。
     * 不能靠整份设置覆盖——那会把坐标和游戏模式状态一起写回去。
     */
    async setPetVisible(visible: boolean) {
      this.settings = { ...this.settings, pet: { ...this.settings.pet, visible } };
      if (!isTauri()) {
        await this.persist();
        return;
      }
      try {
        await bridge.setWindowVisible("pet", visible);
      } catch (e) {
        this.lastError = `切换桌宠显隐失败：${describe(e)}`;
      }
    },

    async togglePetVisible() {
      await this.setPetVisible(!this.settings.pet.visible);
    },
  },
});
