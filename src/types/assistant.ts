/**
 * 全局类型定义 — 与 Rust 侧 orchestrator::result / tool_registry 保持一致。
 * 修改字段时请同步 docs/技术手册.md 与 Rust 结构体。
 */

/** 工具执行结果的三种真实状态，禁止用 success 掩盖未验证 */
export type ToolStatus = "success" | "failed" | "unverified" | "pending" | "denied";

export type AssistantState =
  | "idle"
  | "listening"
  | "thinking"
  | "executing"
  | "success"
  | "error";

/** 改版后只有两个窗口：信笺本（main）与舞台（pet，内含桌宠、对话框、星盘、唱片挂件） */
export type WindowKind = "main" | "pet";

export interface ToolCall {
  tool: ToolName;
  arguments: Record<string, unknown>;
}

export type ToolName =
  | "music.play_liked"
  | "music.play_track"
  | "music.pause"
  | "music.resume"
  | "music.next"
  | "music.previous"
  | "file.search"
  | "file.reveal"
  | "app.launch"
  | "system.volume"
  | "weather.get";

export interface ToolResult {
  status: ToolStatus;
  tool: ToolName;
  /** 面向用户的一句话结果，必须能说明失败原因 */
  message: string;
  /** 回读证据：来自客户端/文件系统/Everything 的真实观测值 */
  evidence?: string[];
  data?: unknown;
  elapsedMs?: number;
}

/** 后端在真实时点广播的回合阶段 */
export type CommandPhase =
  | "accepted"
  | "thinking"
  | "executing"
  | "completed"
  | "failed"
  | "unverified"
  | "denied"
  | "clarify";

/**
 * 回合生命周期事件（Q05）。带 commandId 与严格递增的 sequence：
 * 被动窗口只应用当前回合的事件，并丢弃乱序到达的旧事件。
 */
export interface CommandEvent {
  commandId: string;
  sequence: number;
  phase: CommandPhase;
  /** Unix 毫秒 */
  occurredAt: number;
  tool?: string;
  message?: string;
}

export interface CommandOutcome {
  /** 固定指令命中时不需要模型 */
  route: "fixed" | "model" | "clarify" | "rejected";
  input: string;
  reply: string;
  /** 后端确认的回合标识；与事件里的 commandId 一致 */
  commandId?: string;
  result?: ToolResult;
  /** 需要用户补充信息时的候选 */
  candidates?: string[];
}

export interface ChatMessage {
  id: string;
  role: "user" | "assistant" | "system";
  text: string;
  at: number;
  state?: AssistantState;
  result?: ToolResult;
  /** 演示数据标记，禁止在真实数据上出现 */
  demo?: boolean;
}

export interface RecentTask {
  id: string;
  label: string;
  at: string;
  status: "success" | "failed" | "unverified";
  tool: ToolName;
  demo?: boolean;
}

/** 服务可用性：框架阶段全部走真实探测 + 演示回退 */
export type ServiceHealth = "ready" | "offline" | "not-installed" | "unverified";

export interface ServiceStatus {
  id: "lmstudio" | "everything" | "qqmusic" | "asr" | "live2d";
  name: string;
  detail: string;
  /** 汇总结论；下面三个布尔是它的依据（Q06） */
  health: ServiceHealth;
  /** 是否找到/正在运行 */
  installed?: boolean;
  /** 连接是否成功 */
  reachable?: boolean;
  /** 是否真的可用（例如模型已加载、索引可查询） */
  capable?: boolean;
  /** 本次探测时刻（Unix 毫秒）；缓存命中时是旧时刻 */
  checkedAt?: number;
}

/**
 * 语音状态：**引擎 / 麦克风 / 正在采集是三件事**，不能合成一个"语音可用"。
 *
 * - `engine.ready`：能对已有音频文件转写（模型与 sherpa 就绪）；
 * - `microphone.available`：能采集麦克风（N4.3 前恒为 false）；
 * - `capturing`：此刻是否真的在采集。
 */
export type SpeechReasonCode =
  | "ok"
  | "not_configured"
  | "missing_model"
  | "missing_dependency"
  | "no_input_device"
  | "spawn_failed"
  | "busy"
  | "timeout"
  | "protocol"
  | "crashed"
  | "blocked"
  | "not_implemented";

export interface SpeechEngineStatus {
  ready: boolean;
  loaded: boolean;
  code: SpeechReasonCode;
  engine: string;
  detail: string;
  stderrTail?: string[];
}

export interface SpeechMicStatus {
  available: boolean;
  code: SpeechReasonCode;
  detail: string;
  /** 采集依赖（sounddevice + numpy）是否就绪：缺 numpy 时文件转写照常、麦克风必然失败 */
  dependencies?: boolean;
  /** 系统是否有可用输入设备（只枚举，不打开流） */
  device?: boolean;
}

export interface SpeechStatus {
  engine: SpeechEngineStatus;
  microphone: SpeechMicStatus;
  capturing: boolean;
  checkedAt: number;
}

/**
 * 采集会话状态（N4.3）。`stale` 表示会话已经不在（超时、被取消或从未开始），
 * 必须如实告知用户，不能当成「识别结果为空」。
 */
export type CaptureState = "listening" | "stopping" | "done" | "cancelled" | "error" | "stale";

/** `speech_listen` 的确认。`started=false` 时看 reason（已在采集 / busy）。 */
export interface CaptureAck {
  sessionId: string;
  started: boolean;
  reason?: string;
  activeSessionId?: string;
  maxSeconds?: number;
}

/** `speech_stop` / `speech_cancel` 的结果。音频不经过前端，只有文本与状态。 */
export interface SpeechCapture {
  sessionId: string;
  state: CaptureState;
  durationMs?: number;
  text?: string;
  /** 采集成功但没识别出内容（静音/噪声），不是错误 */
  empty?: boolean;
  /** 采集本身失败 */
  error?: string;
  /** 采集成功但转写失败（例如缺模型） */
  transcribeError?: string;
  reason?: string;
  /** state=stale 时：该会话真正结束在什么状态与原因 */
  lastState?: CaptureState;
  lastError?: string;
}

/** 输入区语音会话的界面状态 */
export type VoicePhase = "idle" | "listening" | "transcribing" | "error";

export interface VramBudget {
  /** 当前助手新增显存，单位 MiB；measured=false 时不得展示为真实值 */
  usedMiB: number;
  /** 方案 V2：4 GB（十进制）≈ 3.73 GiB = 3815 MiB */
  limitMiB: number;
  measured: boolean;
}
