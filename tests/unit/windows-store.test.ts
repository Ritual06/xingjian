import { beforeEach, describe, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { DEFAULT_SETTINGS, type AppSettings, type SettingsSave } from "@/types/windows";

/**
 * 设置单写者的前端契约（Q03）：
 * 1. 广播带 revision，迟到的旧广播不能回滚界面；
 * 2. 落盘失败时必须显示「未写入磁盘」，不能当成保存成功；
 * 3. 显隐走 set_window_visible 命令，而不是整份设置覆盖。
 */

const loadSettings = vi.fn();
const saveSettings = vi.fn();
const settingsStatus = vi.fn();
const retrySettingsWrite = vi.fn();
const setWindowVisible = vi.fn();
const setGameMode = vi.fn();

vi.mock("@/services/platform", () => ({ isTauri: () => true }));

vi.mock("@/services/tauri-bridge", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/services/tauri-bridge")>();
  return {
    ...actual,
    bridge: {
      ...actual.bridge,
      loadSettings,
      saveSettings,
      settingsStatus,
      retrySettingsWrite,
      setWindowVisible,
      setGameMode,
      setPetScale: vi.fn(),
    },
  };
});

const { useWindowsStore } = await import("@/stores/windows");
const { normalizeSettings } = await import("@/services/tauri-bridge");

const settings = (patch: Partial<AppSettings> = {}): AppSettings => normalizeSettings(patch);

const save = (patch: Partial<SettingsSave> = {}): SettingsSave => ({
  revision: 1,
  settings: settings(),
  persisted: true,
  ...patch,
});

describe("windows store 设置单写者", () => {
  beforeEach(() => {
    setActivePinia(createPinia());
    loadSettings.mockReset().mockResolvedValue(settings());
    saveSettings.mockReset().mockResolvedValue(save());
    settingsStatus.mockReset().mockResolvedValue(null);
    retrySettingsWrite.mockReset();
    setWindowVisible.mockReset().mockResolvedValue(undefined);
    setGameMode.mockReset();
  });

  it("广播带 revision 时，迟到的旧广播被丢弃", () => {
    const store = useWindowsStore();
    store.revision = 5;
    store.applyBroadcast({ revision: 5, settings: settings({ nickname: "新的" }) });
    expect(store.settings.nickname).toBe("新的");

    // 慢一步到达的旧广播：不能把界面改回去
    store.applyBroadcast({ revision: 4, settings: settings({ nickname: "旧的" }) });
    expect(store.settings.nickname).toBe("新的");
    expect(store.revision).toBe(5);
  });

  it("兼容旧格式的裸设置对象", () => {
    const store = useWindowsStore();
    store.applyBroadcast(settings({ nickname: "旧格式" }));
    expect(store.settings.nickname).toBe("旧格式");
    expect(store.revision).toBe(0);
  });

  it("落盘失败显示未保存并可重试", async () => {
    const store = useWindowsStore();
    saveSettings.mockResolvedValueOnce(
      save({ revision: 3, persisted: false, error: "磁盘已满" }),
    );

    await store.patch({ nickname: "改个名" });

    expect(store.revision).toBe(3);
    expect(store.dirty).toBe(true);
    expect(store.lastError).toContain("未写入磁盘");
    expect(store.lastError).toContain("磁盘已满");

    retrySettingsWrite.mockResolvedValueOnce(save({ revision: 3, persisted: true }));
    await store.retrySave();
    expect(store.dirty).toBe(false);
    expect(store.lastError).toBe("");
  });

  it("启动时把损坏设置的告警显示出来", async () => {
    settingsStatus.mockResolvedValueOnce({
      revision: 7,
      diskRevision: 6,
      dirty: true,
      lastError: "替换设置文件失败",
      loadWarning: "设置文件无法解析，已备份为 settings.corrupt-1.json",
    });
    const store = useWindowsStore();
    await store.init();
    expect(store.revision).toBe(7);
    expect(store.lastError).toContain("设置文件无法解析");
  });

  it("显隐走命令而不是整份保存", async () => {
    const store = useWindowsStore();
    await store.init();

    await store.setPetVisible(false);
    expect(setWindowVisible).toHaveBeenCalledWith("pet", false);
    expect(saveSettings).not.toHaveBeenCalled();
  });

  it("面板保存后用后端快照覆盖本地（坐标不被面板决定）", async () => {
    const store = useWindowsStore();
    store.settings = settings({ nickname: "面板里改的" });
    // 后端返回的是它合并后的权威值：坐标仍是拖动后的 1200
    saveSettings.mockResolvedValueOnce({
      revision: 9,
      persisted: true,
      settings: settings({ nickname: "面板里改的", pet: { ...DEFAULT_SETTINGS.pet, x: 1200 } }),
    });

    await store.persist();
    expect(store.revision).toBe(9);
    expect(store.settings.pet.x).toBe(1200);
    expect(store.settings.nickname).toBe("面板里改的");
  });
});
