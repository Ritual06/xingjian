import { invoke } from "@tauri-apps/api/core";
import type {
  CaptureAck,
  CommandOutcome,
  ServiceStatus,
  SpeechCapture,
  SpeechStatus,
  ToolResult,
  VramBudget,
  WindowKind,
} from "@/types/assistant";
import type { FileHit, SearchSnapshot } from "@/types/files";
import type { MusicConnection, NowPlaying } from "@/types/music";
import type { AppSettings, HitShape, SettingsSave, SettingsStatus, StageInfo } from "@/types/windows";
import { DEFAULT_SETTINGS } from "@/types/windows";
import { isTauri } from "./platform";
import { mockCommand, mockSearch } from "./mock/mock-command";
import { DEMO_FILES, DEMO_TRACK } from "./mock/demo-data";

/**
 * 前端唯一的后端入口。
 *
 * 两条铁律：
 * 1. 浏览器预览才允许 mock；进入 Tauri 后任何命令失败都必须把错误抛出去，
 *    绝不能降级成「演示成功」。
 * 2. 页面组件不允许直接 invoke，也不允许直接访问系统能力。
 */

const SETTINGS_KEY = "qdc:settings:v1";

export class BridgeError extends Error {
  constructor(
    public readonly command: string,
    message: string,
  ) {
    super(message);
    this.name = "BridgeError";
  }
}

function describe(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  try {
    return JSON.stringify(e);
  } catch {
    return String(e);
  }
}

/** 设置页「资源包」：找得到的模型与语音包 */
export interface PackInfo {
  models: string[];
  has4b: boolean;
  has2b: boolean;
  voiceReady: boolean;
  /** 已导入语音包，但要重启才用得上 */
  voicePendingRestart: boolean;
}

/**
 * 旧版本设置（Ollama 字段、keepAliveMinutes）可能残留，逐层合并默认值，
 * 避免升级后出现 undefined 导致的界面崩溃。
 */
export function normalizeSettings(input: Partial<AppSettings> | null): AppSettings {
  const src = input ?? {};
  return {
    ...DEFAULT_SETTINGS,
    ...src,
    pet: { ...DEFAULT_SETTINGS.pet, ...(src.pet ?? {}) },
    music: { ...DEFAULT_SETTINGS.music, ...(src.music ?? {}) },
    mainPanel: { ...DEFAULT_SETTINGS.mainPanel, ...(src.mainPanel ?? {}) },
    gameMode: { ...DEFAULT_SETTINGS.gameMode, ...(src.gameMode ?? {}) },
    lmStudio: { ...DEFAULT_SETTINGS.lmStudio, ...(src.lmStudio ?? {}) },
    localLlm: { ...DEFAULT_SETTINGS.localLlm, ...(src.localLlm ?? {}) },
    everything: { ...DEFAULT_SETTINGS.everything, ...(src.everything ?? {}) },
  };
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (!isTauri()) throw new BridgeError(cmd, "NOT_TAURI");
  try {
    return await invoke<T>(cmd, args);
  } catch (e) {
    throw new BridgeError(cmd, describe(e) || "IPC 调用失败");
  }
}

const previewServices: ServiceStatus[] = [
  { id: "lmstudio", name: "Qwen3 4B（内置模型）", detail: "未检测（预览模式）", health: "offline" },
  { id: "everything", name: "Everything 索引", detail: "未检测（预览模式）", health: "offline" },
  { id: "qqmusic", name: "QQ 音乐客户端", detail: "未连接", health: "offline" },
  { id: "asr", name: "离线语音识别", detail: "sidecar 未接入", health: "offline" },
  { id: "live2d", name: "Live2D 角色", detail: "静态立绘占位", health: "unverified" },
];

export const bridge = {
  lmModelIds(): Promise<string[]> {
    return call<string[]>("lm_model_ids");
  },

  /**
   * `commandId` 由前端先生成：这样在 `await` 返回**之前**就能过滤本回合的事件。
   * 后端会校验格式，不合法时自生成一个并在 outcome 里回传。
   */
  async sendCommand(text: string, commandId?: string): Promise<CommandOutcome> {
    if (!isTauri()) return mockCommand(text);
    return call<CommandOutcome>("send_command", { text, commandId });
  },

  /**
   * 搜索文件：返回整个快照（含 revision 与 error），而不是裸数组。
   * 前端据此判断新旧、区分「没有匹配」与「搜索失败」。
   */
  async searchFiles(query: string, limit = 20): Promise<SearchSnapshot> {
    if (!isTauri()) {
      const hits = await mockSearch(query);
      return {
        requestId: `mock-${Date.now()}`,
        revision: 0,
        query,
        hits,
        at: Date.now(),
        demo: true,
      };
    }
    return call<SearchSnapshot>("search_files", { query, limit });
  },

  /** 当前搜索快照：独立结果窗口靠它拿到发起窗口的结果 */
  async filesSnapshot(): Promise<SearchSnapshot | null> {
    if (!isTauri()) return null;
    try {
      return await call<SearchSnapshot | null>("files_snapshot");
    } catch {
      return null;
    }
  },

  async revealFile(id: string): Promise<ToolResult> {
    if (!isTauri()) {
      return {
        tool: "file.reveal",
        status: "unverified",
        message: "预览模式：未连接 Everything / Explorer，无法真正定位文件",
        evidence: [`id=${id}`],
      };
    }
    try {
      return await call<ToolResult>("reveal_file", { id });
    } catch (e) {
      return { tool: "file.reveal", status: "failed", message: `定位失败：${describe(e)}` };
    }
  },

  async openFile(id: string): Promise<ToolResult> {
    if (!isTauri()) {
      return {
        tool: "file.reveal",
        status: "unverified",
        message: "预览模式：未连接系统打开方式",
        evidence: [`id=${id}`],
      };
    }
    try {
      return await call<ToolResult>("open_file", { id });
    } catch (e) {
      return { tool: "file.reveal", status: "failed", message: `打开失败：${describe(e)}` };
    }
  },

  /** 音乐控制：sidecar 未实现前一律未连接，禁止伪造播放成功 */
  async musicNowPlaying(): Promise<NowPlaying> {
    if (!isTauri()) return { state: "unknown", positionMs: 0, source: "none" };
    try {
      return await call<NowPlaying>("music_now_playing");
    } catch {
      return { state: "unknown", positionMs: 0, source: "none" };
    }
  },

  async musicConnection(): Promise<MusicConnection> {
    if (!isTauri()) {
      return { connected: false, orderVerified: false, message: "浏览器预览：未连接 QQ 音乐" };
    }
    try {
      return await call<MusicConnection>("music_connection");
    } catch (e) {
      return {
        connected: false,
        orderVerified: false,
        message: `IPC 调用失败：${describe(e)}`,
      };
    }
  },

  async musicControl(
    action: "pause" | "resume" | "next" | "previous" | "play_liked" | "play_track",
    payload?: Record<string, unknown>,
  ): Promise<ToolResult> {
    const tool = (action === "play_liked" ? "music.play_liked" : `music.${action}`) as ToolResult["tool"];
    if (!isTauri()) {
      return { tool, status: "unverified", message: "预览模式：没有真实客户端回读，操作结果无法确认" };
    }
    try {
      return await call<ToolResult>("music_control", { action, payload });
    } catch (e) {
      return { tool, status: "failed", message: `音乐控制失败：${describe(e)}` };
    }
  },

  /** force=true 跳过后端 4 秒缓存（界面上的「重新检测」） */
  async services(force = false): Promise<ServiceStatus[]> {
    if (!isTauri()) return previewServices;
    try {
      return await call<ServiceStatus[]>("service_status", { force });
    } catch (e) {
      const reason = `探测失败：${describe(e)}`;
      return previewServices.map((s) => ({ ...s, detail: reason, health: "offline" as const }));
    }
  },

  /**
   * 语音状态：引擎 / 麦克风 / 是否正在采集分开返回。
   * `force=true` 对应设置页「重新检测」：后端会清重启预算并重新拉起 sidecar。
   * 失败时抛错，由 store 显示真实原因——不伪造"就绪"。
   */
  async speechStatus(force = false): Promise<SpeechStatus> {
    if (!isTauri()) {
      return {
        engine: {
          ready: false,
          loaded: false,
          code: "not_configured",
          engine: "sherpa-onnx",
          detail: "浏览器预览：没有本地 sidecar",
        },
        microphone: {
          available: false,
          code: "not_configured",
          detail: "浏览器预览：没有本地麦克风采集",
        },
        capturing: false,
        checkedAt: Date.now(),
      };
    }
    return call<SpeechStatus>("speech_status", { force });
  },

  /**
   * 开始采集（按住说话）。后端立即返回，录音在 sidecar 里跑。
   * 浏览器预览没有麦克风，直接报错——不伪造一个"已开始"。
   */
  async speechListen(sessionId: string, maxSeconds?: number): Promise<CaptureAck> {
    if (!isTauri()) throw new BridgeError("speech_listen", "浏览器预览：没有本地麦克风采集");
    return call<CaptureAck>("speech_listen", { sessionId, maxSeconds });
  },

  /** 结束采集：后端等 sidecar 收尾并转写，返回文本（音频不经过前端） */
  async speechStop(sessionId: string): Promise<SpeechCapture> {
    if (!isTauri()) throw new BridgeError("speech_stop", "浏览器预览：没有本地麦克风采集");
    return call<SpeechCapture>("speech_stop", { sessionId });
  },

  /** 取消采集：丢弃音频，不转写 */
  async speechCancel(sessionId: string): Promise<SpeechCapture> {
    if (!isTauri()) throw new BridgeError("speech_cancel", "浏览器预览：没有本地麦克风采集");
    return call<SpeechCapture>("speech_cancel", { sessionId });
  },

  /**
   * 播报一段文本。是否真的开口由后端按设置判断：
   * `started=false` 表示「关闭/空文本」，不是错误。
   */
  async ttsSpeak(text: string): Promise<{ started: boolean; reason: string; truncated: boolean }> {
    if (!isTauri()) return { started: false, reason: "浏览器预览没有本地播报", truncated: false };
    return call("tts_speak", { text });
  },

  /** 打断播报：返回是否真的停掉了正在说的那句 */
  async ttsStop(): Promise<boolean> {
    if (!isTauri()) return false;
    return call<boolean>("tts_stop");
  },

  /** 真实播报状态（以播报子进程存活为准） */
  async ttsStatus(): Promise<boolean> {
    if (!isTauri()) return false;
    try {
      return await call<boolean>("tts_status");
    } catch {
      return false;
    }
  },

  async vram(): Promise<VramBudget> {
    if (!isTauri()) return { usedMiB: 0, limitMiB: 3815, measured: false };
    try {
      return await call<VramBudget>("vram_budget");
    } catch {
      return { usedMiB: 0, limitMiB: 3815, measured: false };
    }
  },

  async loadSettings(): Promise<AppSettings> {
    if (!isTauri()) {
      try {
        const raw = localStorage.getItem(SETTINGS_KEY);
        if (raw) return normalizeSettings(JSON.parse(raw) as Partial<AppSettings>);
      } catch {
        /* 预览下存储损坏就回退默认值 */
      }
      return normalizeSettings(null);
    }
    return normalizeSettings(await call<AppSettings>("load_settings"));
  },

  /**
   * 保存整份设置。返回值带 revision 与 persisted：
   * 写盘失败时内存已生效，调用方必须显示「未保存」而不是当成成功。
   */
  async saveSettings(s: AppSettings): Promise<SettingsSave> {
    if (!isTauri()) {
      try {
        localStorage.setItem(SETTINGS_KEY, JSON.stringify(s));
      } catch {
        /* 忽略预览模式的配额错误 */
      }
      return { revision: 0, settings: s, persisted: true };
    }
    const save = await call<SettingsSave>("save_settings", { settings: s });
    return { ...save, settings: normalizeSettings(save.settings) };
  },

  /** 设置单写者状态：revision、是否有未落盘改动、启动告警 */
  async settingsStatus(): Promise<SettingsStatus | null> {
    if (!isTauri()) return null;
    try {
      return await call<SettingsStatus>("settings_status");
    } catch {
      return null;
    }
  },

  /** 写盘失败后的重试 */
  async retrySettingsWrite(): Promise<SettingsSave | null> {
    if (!isTauri()) return null;
    try {
      const save = await call<SettingsSave>("retry_settings_write");
      return { ...save, settings: normalizeSettings(save.settings) };
    } catch {
      return null;
    }
  },

  // ---------- 窗口 ----------
  async showWindow(kind: WindowKind): Promise<void> {
    if (!isTauri()) return;
    await call("show_window", { kind });
  },

  async hideWindow(kind: WindowKind): Promise<void> {
    if (!isTauri()) return;
    await call("hide_window", { kind });
  },

  async toggleWindow(kind: WindowKind): Promise<void> {
    if (!isTauri()) return;
    await call("toggle_window", { kind });
  },

  /** 桌宠人物画不画的偏好：走 Rust 单写者，不要在设置里整份覆盖 */
  async setWindowVisible(kind: "pet", visible: boolean): Promise<void> {
    if (!isTauri()) return;
    await call("set_window_visible", { kind, visible });
  },

  /** 退出应用（桌宠菜单「退出」必须真的退出，不能只隐藏窗口） */
  async quitApp(): Promise<void> {
    if (!isTauri()) return;
    await call("quit_app");
  },

  async setAlwaysOnTop(kind: WindowKind, value: boolean): Promise<void> {
    if (!isTauri()) return;
    await call("set_always_on_top", { kind, value });
  },

  async closeWindow(kind: WindowKind): Promise<void> {
    if (!isTauri()) return;
    await call("close_window", { kind });
  },

  async startWindowDrag(kind: WindowKind): Promise<void> {
    if (!isTauri()) return;
    await call("start_window_drag", { kind });
  },

  // ---------- 舞台窗口 ----------

  /** 舞台的逻辑尺寸与所在显示器；浏览器预览直接用页面尺寸 */
  async stageInfo(): Promise<StageInfo> {
    if (!isTauri()) return { width: window.innerWidth, height: window.innerHeight, monitorCount: 1 };
    return call<StageInfo>("stage_info");
  },

  /** 把舞台挪到下一块显示器，返回新的舞台信息 */
  async stageNextMonitor(): Promise<StageInfo> {
    return call<StageInfo>("stage_next_monitor");
  },

  async stageDropPet(grabX: number, grabY: number, width: number, height: number): Promise<[number, number] | null> {
    if (!isTauri()) return null;
    return call("stage_drop_pet", { grabX, grabY, width, height });
  },

  /** 上报此刻可点的形状；其余区域点击穿透。失败只记日志：下一次上报会补上 */
  async setStageHit(shapes: HitShape[]): Promise<void> {
    if (!isTauri()) return;
    try {
      await call("set_stage_hit", { shapes });
    } catch (e) {
      console.warn("上报命中形状失败", e);
    }
  },

  /** 拖动 / 调整大小 / 按住说话期间整窗保持可交互 */
  async setStageCapture(on: boolean): Promise<void> {
    if (!isTauri()) return;
    try {
      await call("set_stage_capture", { on });
    } catch (e) {
      console.warn("切换舞台捕获失败", e);
    }
  },

  /** 让舞台窗口拿到键盘焦点（对话框要打字） */
  async stageFocus(): Promise<void> {
    if (!isTauri()) return;
    try {
      await call("stage_focus");
    } catch (e) {
      console.warn("舞台取焦点失败", e);
    }
  },

  // ---------- 星盘抽屉直接办的事 ----------

  /** 开始菜单里登记过的软件名；预览模式给几个演示名字 */
  /** 默认人设（设置页「她的性格」留空时用这段） */
  async defaultPersona(): Promise<string> {
    if (!isTauri()) return "你是「星笺」，住在用户电脑桌面上的女孩子，喜欢星星和写信，安静里带一点俏皮。（预览模式示意）";
    return call<string>("default_persona");
  },
  /** 装了哪些模型与语音包 */
  async packsInfo(): Promise<PackInfo> {
    if (!isTauri()) return { models: ["Qwen_Qwen3.5-2B-Q4_K_M.gguf"], has4b: false, has2b: true, voiceReady: false, voicePendingRestart: false };
    return call<PackInfo>("packs_info");
  },
  /** 弹出系统文件框选模型包导入；取消返回 null */
  async importModelPack(): Promise<string | null> {
    if (!isTauri()) return "预览模式不能导入";
    return call<string | null>("import_model_pack");
  },
  /** 弹出系统文件框选语音包导入；取消返回 null */
  async importVoicePack(): Promise<string | null> {
    if (!isTauri()) return "预览模式不能导入";
    return call<string | null>("import_voice_pack");
  },
  /** 软件图标（名字 → PNG data URL）；取不到的名字不在结果里。预览模式给几枚画出来的示意图标 */
  async appsIcons(names: string[]): Promise<Record<string, string>> {
    if (!isTauri()) {
      const demo = (fill: string) =>
        `data:image/svg+xml,${encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><rect x="3" y="3" width="26" height="26" rx="6" fill="${fill}"/><path d="M10 16h12M16 10v12" stroke="#fff" stroke-width="3"/></svg>`)}`;
      const colors = ["#3b82f6", "#10b981", "#f59e0b", "#ef4444", "#8b5cf6", "#0ea5e9"];
      return Object.fromEntries(names.slice(0, 6).map((n, i) => [n, demo(colors[i % colors.length])]));
    }
    return call<Record<string, string>>("apps_icons", { names });
  },
  async appsList(): Promise<string[]> {
    if (!isTauri()) return ["记事本", "计算器", "画图", "Microsoft Edge", "资源管理器", "终端", "QQ音乐", "设置", "微信", "Visual Studio Code"];
    return call<string[]>("apps_list");
  },

  async appLaunch(name: string): Promise<ToolResult> {
    if (!isTauri()) {
      return { tool: "app.launch", status: "unverified", message: `预览模式：没有真的打开「${name}」` };
    }
    try {
      return await call<ToolResult>("app_launch", { name });
    } catch (e) {
      return { tool: "app.launch", status: "failed", message: `打开失败：${describe(e)}` };
    }
  },

  /** 当前系统音量（0–100）；读不到返回 null，界面不显示假数 */
  async volumeGet(): Promise<number | null> {
    if (!isTauri()) return 60;
    try {
      return await call<number>("system_volume_get");
    } catch {
      return null;
    }
  },

  async volumeSet(value: number): Promise<ToolResult> {
    if (!isTauri()) {
      return { tool: "system.volume", status: "unverified", message: "预览模式：没有真的调音量" };
    }
    try {
      return await call<ToolResult>("system_volume_set", { value: Math.round(value) });
    } catch (e) {
      return { tool: "system.volume", status: "failed", message: `调音量失败：${describe(e)}` };
    }
  },

  async setPetLive2d(active: boolean): Promise<void> {
    if (!isTauri()) return;
    await call("set_pet_live2d", { active });
  },

  async setGameMode(on: boolean): Promise<void> {
    if (!isTauri()) return;
    await call("set_game_mode", { on });
  },

  /**
   * 主动回写位置。`main` 是窗口坐标（Rust 另有移动事件的防抖兜底）；
   * `pet` 是**桌宠人物在舞台里的位置**（逻辑像素），只有这一条路会写它。
   */
  async saveLayout(kind: "main" | "pet", x: number, y: number, width: number, height: number): Promise<void> {
    if (!isTauri()) return;
    await call("save_layout", { kind, x, y, width, height });
  },

  /** 演示数据：仅浏览器预览使用，Tauri 下由 Rust 提供真实结果 */
  demoFiles(): FileHit[] {
    return DEMO_FILES;
  },

  demoTrack() {
    return DEMO_TRACK;
  },
};
