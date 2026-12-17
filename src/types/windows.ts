/** 窗口布局与设置持久化结构 — 方案 2.3 / 8.1 / 8.4 */

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** 舞台窗口信息：尺寸是逻辑像素（= 页面 CSS px） */
export interface StageInfo {
  width: number;
  height: number;
  monitorId?: string | null;
  monitorCount: number;
}

/** 上报给 Rust 的可点形状（窗口内逻辑像素）；`pet` 框内再按立绘 alpha 判断 */
export type HitShape =
  | { kind: "rect"; x: number; y: number; w: number; h: number }
  | { kind: "circle"; cx: number; cy: number; r: number }
  | { kind: "pet"; x: number; y: number; w: number; h: number };

export interface PetLayout {
  /** 桌宠人物在舞台里的位置（逻辑像素，相对舞台左上角）；(-1,-1) 表示默认位置 */
  x: number;
  y: number;
  /** 1.0 = 人物高 500px */
  scale: number;
  mode: "full" | "half";
  alwaysOnTop: boolean;
  monitorId?: string;
  visible: boolean;
}

/**
 * 本地推理配置 — 只允许 LM Studio（OpenAI 兼容 API）。
 * 本项目不引入其他推理引擎，字段也不使用 keep_alive / num_ctx 之类的概念：
 * 上下文与 GPU 卸载在 LM Studio 加载模型时由 `--context-length` / `--gpu` 决定，
 * 闲置卸载由 `--ttl` 决定。
 */
export interface LmStudioSettings {
  /** 只监听本机回环，例如 http://127.0.0.1:1234/v1 */
  endpoint: string;
  /** `lms ls` / `lms load --identifier` 得到的模型标识 */
  modelId: string;
  contextLength: number;
  /** 0–1，对应 lms load 的 --gpu；不是显存的线性比例 */
  gpuOffload: number;
  /** 秒；0 表示不自动卸载（不建议） */
  ttlSeconds: number;
  timeoutMs: number;
  maxTokens: number;
}

/** 内置本地模型（星笺自带 llama.cpp）；builtin=false 时用外部 LM Studio */
export interface LocalLlmSettings {
  builtin: boolean;
  /** 自选 GGUF 模型路径（modelChoice=custom 时用） */
  modelPath: string;
  /** auto：有 4B 用 4B 否则 2B；4b / 2b：指定；custom：用 modelPath */
  modelChoice: "auto" | "4b" | "2b" | "custom";
  /** KV 缓存精度 */
  kvCache: "f16" | "q8_0" | "q4_0";
  /** 常驻显存；关掉则闲置 5 分钟退出 */
  resident: boolean;
}

export interface AppSettings {
  schemaVersion: 1;
  pet: PetLayout;
  music: Rect & { visible: boolean };
  mainPanel: Rect;
  /** 允许为空：快捷键被占用时用户可改 */
  shortcut: string;
  gameMode: { auto: boolean; manual: boolean };
  /** 浏览器预览 / 未连接真实服务时的演示数据开关 */
  demoMode: boolean;
  lmStudio: LmStudioSettings;
  localLlm: LocalLlmSettings;
  tts: "off" | "low" | "normal";
  micEnabled: boolean;
  /** 关闭桌宠持续动画（漂浮/抖动/点头）；系统 prefers-reduced-motion 也会启用 */
  reduceMotion: boolean;
  everything: { esPath: string; defaultLimit: number };
  nickname: string;
  /** 语音服务常驻；关掉则闲置 5 分钟释放 */
  voiceResident: boolean;
  /** 按住说话的全局快捷键；空串表示不用 */
  voiceShortcut: string;
  /** 她的性格（人设）；空串用内置默认 */
  persona: string;
  /** 联网查天气（Open-Meteo，直连）与城市 */
  weatherEnabled: boolean;
  city: string;
}

export const DEFAULT_SETTINGS: AppSettings = {
  schemaVersion: 1,
  pet: { x: -1, y: -1, scale: 1, mode: "full", alwaysOnTop: true, visible: true },
  music: { x: -1, y: -1, width: 360, height: 130, visible: true },
  mainPanel: { x: -1, y: -1, width: 480, height: 640 },
  shortcut: "Ctrl+Alt+Space",
  gameMode: { auto: true, manual: false },
  demoMode: true,
  lmStudio: {
    endpoint: "http://127.0.0.1:1234/v1",
    modelId: "qwen-companion",
    contextLength: 2048,
    gpuOffload: 0.6,
    ttlSeconds: 300,
    timeoutMs: 60_000,
    maxTokens: 512,
  },
  localLlm: { builtin: true, modelPath: "", modelChoice: "auto", kvCache: "f16", resident: true },
  tts: "low",
  micEnabled: true,
  reduceMotion: false,
  everything: { esPath: "", defaultLimit: 20 },
  nickname: "朋友",
  voiceResident: true,
  voiceShortcut: "Ctrl+Alt+V",
  persona: "",
  weatherEnabled: true,
  city: "",
};

/**
 * 设置保存结果：`persisted=false` 表示内存已生效但磁盘写入失败，
 * UI 必须显示「未保存」并提供重试，不能当成成功。
 */
export interface SettingsSave {
  revision: number;
  settings: AppSettings;
  persisted: boolean;
  error?: string;
}

/** 设置单写者的状态：revision 与落盘 revision 不一致即存在未保存改动 */
export interface SettingsStatus {
  revision: number;
  diskRevision: number;
  dirty: boolean;
  lastError?: string;
  /** 启动时读取失败/文件损坏的告警，必须提示用户 */
  loadWarning?: string;
}
