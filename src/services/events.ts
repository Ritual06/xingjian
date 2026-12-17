import { emit as tauriEmit, listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { AssistantState, ChatMessage, CommandEvent, ToolResult } from "@/types/assistant";
import type { SearchSnapshot } from "@/types/files";
import { isTauri } from "./platform";

/**
 * 事件契约 — 方案 7.5：桌宠动画与 AI 状态解耦，只用明确事件驱动。
 * 事件名保持稳定，Rust / sidecar / 前端都通过这些名字通信。
 */
export const EVENTS = {
  listening: "assistant/listening",
  thinking: "assistant/thinking",
  stateChanged: "assistant/state",
  command: "assistant/command",
  toolSucceeded: "tool/succeeded",
  toolFailed: "tool/failed",
  ttsSpeaking: "tts/speaking",
  musicChanged: "music/changed",
  filesFound: "files/found",
  gameModeChanged: "game-mode/changed",
  settingsChanged: "settings/changed",
  /** 采集会话的异步事件（超时 / 设备错误），由 sidecar 的 `asr.capture` 转发 */
  speechCapture: "speech/capture",
  /** 全局快捷键 / 托盘「跟她说话」：舞台页面展开对话框 */
  stageSummon: "stage/summon",
  /** 「按住说话」全局快捷键：true = 按下（开始听），false = 松开（结束） */
  stagePtt: "stage/ptt",
  /** 舞台换到了另一块显示器，负载是新的舞台信息 */
  stageMoved: "stage/moved",
  /** 星盘「设置」：信笺本打开后直接翻到设置页 */
  openSettings: "main/open-settings",
  /** 一个窗口里聊完的一轮（提问 + 回信），其它窗口据此补进自己的历史 */
  turn: "assistant/turn",
} as const;

type Handler = (payload: unknown) => void;

const handlers = new Map<string, Set<Handler>>();

/** 本地事件总线：浏览器预览下模拟 Tauri 事件广播 */
export function emit(event: string, payload?: unknown): void {
  handlers.get(event)?.forEach((h) => h(payload));
}

export function on(event: string, handler: Handler): () => void {
  let set = handlers.get(event);
  if (!set) {
    set = new Set();
    handlers.set(event, set);
  }
  set.add(handler);
  return () => set!.delete(handler);
}

/** 转发 Rust 侧事件到本地总线；同一事件只订阅一次 */
const bridged = new Set<string>();
const unlisteners: UnlistenFn[] = [];

export async function bridgeTauriEvents(): Promise<void> {
  if (!isTauri()) return;
  for (const name of Object.values(EVENTS)) {
    if (bridged.has(name)) continue;
    bridged.add(name);
    try {
      const un = await listen(name, (e) => emit(name, e.payload));
      unlisteners.push(un);
    } catch {
      bridged.delete(name);
    }
  }
}

/**
 * 本地广播 + Tauri 全局广播。
 * 多个 WebView 各有独立 Pinia，必须靠这条通道同步状态与结果。
 */
function broadcast(name: string, payload?: unknown): void {
  emit(name, payload);
  if (isTauri()) {
    void tauriEmit(name, payload).catch(() => {
      /* 事件通道不可用时仍有本地状态，不让 UI 崩 */
    });
  }
}

/**
 * 状态事件负载。
 * 带 commandId 是为了让被动窗口能分辨「这是哪一条命令的状态」：
 * 没有它时，上一轮命令的迟到事件会把新一轮的状态改回去。
 */
export interface StatePayload {
  state: AssistantState;
  commandId?: string;
}

/** 容错读取：旧版本广播的是裸字符串，不能因为升级后字段变化就崩 */
export function readState(payload: unknown): AssistantState | null {
  if (typeof payload === "string") return payload as AssistantState;
  if (payload && typeof payload === "object" && "state" in payload) {
    const value = (payload as { state?: unknown }).state;
    if (typeof value === "string") return value as AssistantState;
  }
  return null;
}

/** 解析回合事件；字段不全时返回 null，绝不猜 */
export function readCommandEvent(payload: unknown): CommandEvent | null {
  if (!payload || typeof payload !== "object") return null;
  const e = payload as Partial<CommandEvent>;
  if (typeof e.commandId !== "string" || !e.commandId) return null;
  if (typeof e.sequence !== "number" || !Number.isFinite(e.sequence)) return null;
  if (typeof e.phase !== "string") return null;
  return {
    commandId: e.commandId,
    sequence: e.sequence,
    phase: e.phase,
    occurredAt: typeof e.occurredAt === "number" ? e.occurredAt : Date.now(),
    tool: typeof e.tool === "string" ? e.tool : undefined,
    message: typeof e.message === "string" ? e.message : undefined,
  };
}

/**
 * 采集会话事件（由 Rust 从 sidecar 的 `asr.capture` 转出）。
 *
 * 只用来提前告知「会话怎么结束的」：超时（15 s 上限）、设备错误、取消。
 * 正常结束的文本仍走 `speech_stop` 的返回值，不从事件里取。
 */
export interface CaptureEvent {
  kind: "capture.timeout" | "capture.error" | "capture.cancelled" | "capture.stopped" | string;
  sessionId: string;
  state?: string;
  error?: string;
  durationMs?: number;
}

export function readCaptureEvent(payload: unknown): CaptureEvent | null {
  if (!payload || typeof payload !== "object") return null;
  const e = payload as Partial<CaptureEvent>;
  if (typeof e.kind !== "string" || !e.kind) return null;
  if (typeof e.sessionId !== "string" || !e.sessionId) return null;
  return {
    kind: e.kind,
    sessionId: e.sessionId,
    state: typeof e.state === "string" ? e.state : undefined,
    error: typeof e.error === "string" && e.error ? e.error : undefined,
    durationMs: typeof e.durationMs === "number" ? e.durationMs : undefined,
  };
}

export function setAssistantState(state: AssistantState, commandId?: string): void {  broadcast(EVENTS.stateChanged, { state, commandId } satisfies StatePayload);
  if (state === "listening") broadcast(EVENTS.listening, { commandId });
  if (state === "thinking") broadcast(EVENTS.thinking, { commandId });
}

/**
 * 播报开始/结束广播。桌宠用它显示「在说话」，其他窗口据此不再重复播报。
 * **状态以真实播报进程为准**（见 `tts_status`），这里只负责广播。
 */
export function announceSpeaking(on: boolean): void {
  broadcast(EVENTS.ttsSpeaking, on);
}

export function reportToolResult(result: ToolResult): void {
  broadcast(result.status === "success" ? EVENTS.toolSucceeded : EVENTS.toolFailed, result);
}

/** 一轮对话的广播负载：origin 是发起窗口，接收方跳过自己发的 */
export interface TurnPayload {
  origin: string;
  messages: ChatMessage[];
}

export function announceTurn(payload: TurnPayload): void {
  broadcast(EVENTS.turn, payload);
}

export function readTurn(payload: unknown): TurnPayload | null {
  if (!payload || typeof payload !== "object") return null;
  const p = payload as Partial<TurnPayload>;
  if (typeof p.origin !== "string" || !Array.isArray(p.messages)) return null;
  return {
    origin: p.origin,
    messages: p.messages.filter((m) => m && typeof m.id === "string" && typeof m.text === "string"),
  };
}

/** 请信笺本翻到设置页 */
export function requestOpenSettings(): void {
  broadcast(EVENTS.openSettings, null);
}

/** 搜索完成后广播快照 */
export function announceFiles(snapshot: SearchSnapshot): void {
  broadcast(EVENTS.filesFound, snapshot);
}

export function disposeEvents(): void {
  unlisteners.splice(0).forEach((un) => un());
  handlers.clear();
}
