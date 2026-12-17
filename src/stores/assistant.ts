import { defineStore } from "pinia";
import type {
  AssistantState,
  ChatMessage,
  CommandOutcome,
  CommandEvent,
  CommandPhase,
  RecentTask,
  ServiceStatus,
  SpeechCapture,
  SpeechStatus,
  ToolResult,
  VoicePhase,
  VramBudget,
} from "@/types/assistant";
import { bridge } from "@/services/tauri-bridge";
import {
  EVENTS,
  announceSpeaking,
  announceTurn,
  on,
  readCaptureEvent,
  readCommandEvent,
  readTurn,
  reportToolResult,
  setAssistantState,
} from "@/services/events";
import { isTauri, resolveWindowKind } from "@/services/platform";
import { useFilesStore } from "./files";
import { remember as rememberPhrase } from "@/services/phrases";

const uid = () => Math.random().toString(36).slice(2, 10);

/** 每个 WebView 只订阅一次回合事件，避免重复初始化叠加监听 */
let offCommand: (() => void) | null = null;
/** 采集事件订阅（超时/设备错误） */
let offCapture: (() => void) | null = null;
/** 其它窗口的对话广播 */
let offTurn: (() => void) | null = null;
/** 本窗口的身份：广播一轮对话时带上，收到自己发的就跳过 */
const ORIGIN = typeof window === "undefined" ? "test" : resolveWindowKind();

/**
 * 语音会话的模块级状态（不进 Pinia state）：
 * - `startInFlight`：`speech_listen` 还在路上时用户就松手的竞态兜底，
 *   stop 必须等这次 ensure 完成，否则会对着"还没有的会话"发 stop，得到 stale；
 * - `voiceTimer`：15 秒上限的自动收尾，必须在 stop/cancel 时清掉。
 */
let startInFlight: Promise<boolean> | null = null;
let voiceTimer: ReturnType<typeof setTimeout> | 0 = 0;
/** 播报状态轮询定时器（真实状态来自 tts_status，不靠界面记账） */
let speakPoll: ReturnType<typeof setTimeout> | 0 = 0;

/** 采集上限（秒）与前端自动收尾时刻：留 1.5 秒余量，避免与 sidecar 的硬上限抢跑 */
export const VOICE_MAX_SECONDS = 15;
const VOICE_AUTO_STOP_MS = (VOICE_MAX_SECONDS - 1.5) * 1000;

/** 后端 phase → 界面状态。unverified 归到 error：未验证不能显示成成功。 */
export function phaseToState(phase: CommandPhase): AssistantState | null {
  switch (phase) {
    case "accepted":
    case "thinking":
      return "thinking";
    case "executing":
      return "executing";
    case "completed":
      return "success";
    case "failed":
    case "denied":
    case "unverified":
      return "error";
    case "clarify":
      return "idle";
    default:
      return null;
  }
}

const GREETINGS = ["上午好", "中午好", "下午好", "晚上好"];

export const greetingOfNow = (): string => {
  const h = new Date().getHours();
  if (h < 11) return GREETINGS[0];
  if (h < 13) return GREETINGS[1];
  if (h < 18) return GREETINGS[2];
  return GREETINGS[3];
};

export const useAssistantStore = defineStore("assistant", {
  state: () => ({
    state: "idle" as AssistantState,
    messages: [] as ChatMessage[],
    recent: [] as RecentTask[],
    services: [] as ServiceStatus[],
    vram: { usedMiB: 0, limitMiB: 3815, measured: false } as VramBudget,
    /** 预览模式 / 演示数据开关，UI 必须据此显示「演示」标记 */
    demoMode: !isTauri(),
    /**
     * 语音三态：引擎 / 麦克风 / 是否在采集。
     * null 表示还没探测过（不要说成"不可用"）。
     */
    speech: null as SpeechStatus | null,
    /** 探测进行中：设置页的「重新检测」据此禁用，防重复点击 */
    speechChecking: false,
    /** 探测失败原因（例如整个 IPC 挂了），与 engine.detail 不同层次 */
    speechError: "" as string,
    /**
     * 语音会话（N4.3）：`phase` 只由真实的后端会话驱动。
     * `transcript` 是识别结果，**只回填输入框等用户确认**，不自动发送。
     */
    voice: {
      sessionId: "",
      phase: "idle" as VoicePhase,
      transcript: "",
      /** 面向用户的失败原因（stale/无设备/没识别到内容…） */
      error: "",
    },
    busy: false,
    /** 播报失败原因（播报是可选能力，失败不改变文本结果） */
    ttsError: "" as string,
    /** 当前回合标识：旧回合的定时器不得把新回合的状态改回 idle */
    commandId: "" as string,
    /** 已应用的最后一个事件序号：乱序到达的旧事件直接丢弃 */
    lastSequence: 0,
    lastOutcome: null as CommandOutcome | null,
    bubble: "" as string,
    bubbleUntil: 0,
  }),

  getters: {
    statusLabel(state): string {
      return (
        {
          idle: "待机",
          listening: "正在聆听",
          thinking: "正在理解",
          executing: "正在执行",
          success: "已完成",
          error: "出错",
        } as const
      )[state.state];
    },
    vramPercent(state): number {
      return Math.min(100, Math.round((state.vram.usedMiB / state.vram.limitMiB) * 100));
    },
    readyServices(state): ServiceStatus[] {
      return state.services.filter((s) => s.health === "ready");
    },
    /**
     * 输入区的麦克风模式。**没有采集能力就永远不会是 ready/capturing**，
     * 界面据此决定是否允许「按住说话」的录音视觉。
     *
     * 正在采集有两个来源：本次界面刚发起的会话（voice.phase），
     * 或后端回报的真实会话（speech.capturing，例如另一个窗口正在录）。
     */
    micMode(state): "unavailable" | "ready" | "capturing" {
      if (state.voice.phase === "listening" || state.speech?.capturing) return "capturing";
      return state.speech?.microphone.available ? "ready" : "unavailable";
    },
  },

  actions: {
    async init() {
      // 状态由后端在真实时点广播（Q05）；这里只订阅，不再靠 await 之后补发
      offCommand?.();
      offCommand = on(EVENTS.command, (payload) => this.applyCommandEvent(payload));
      // 采集会话的异步结局（超时/设备错误）：只有本窗口发起的会话才处理，
      // 否则另一个窗口正在录音时会被这边的提示打断。
      offCapture?.();
      offCapture = on(EVENTS.speechCapture, (payload) => this.applyCaptureEvent(payload));
      // 别的窗口聊完的一轮：补进本窗口的历史（每个 WebView 各有一份 Pinia）
      offTurn?.();
      offTurn = on(EVENTS.turn, (payload) => this.applyTurn(payload));

      this.services = await bridge.services();
      this.vram = await bridge.vram();
      // 语音状态单独探测：它可能触发 sidecar 冷启动，不能拖住主面板首屏
      void this.refreshSpeech();
      if (this.messages.length === 0) {
        this.messages.push({
          id: uid(),
          role: "assistant",
          text: isTauri()
            ? "想听歌、找文件、调音量，或者只是想说说话，都可以写给我。"
            : "这是浏览器预览：界面都在，但没有连上本机的音乐、文件和模型。",
          at: Date.now(),
          state: "idle",
        });
      }
    },

    /** 主动状态变更：广播时带上回合 id，被动窗口可据此分辨迟到的旧事件 */
    setState(next: AssistantState, commandId?: string) {
      const id = commandId ?? this.commandId;
      this.state = next;
      if (id) this.commandId = id;
      setAssistantState(next, id || undefined);
      if (next === "idle") this.bubble = "";
    },

    /** 桌宠等被动窗口：接收广播后更新自己，不再向外广播，避免回环 */
    applyState(next: AssistantState) {
      this.state = next;
      if (next === "idle") this.bubble = "";
    },

    /**
     * 应用一条后端回合事件。
     *
     * 过滤规则（Q05）：
     * - `accepted` 视为新一轮开始：切换 commandId 并把序号归零；
     * - 其它阶段必须属于当前回合，否则是上一个回合的迟到事件；
     * - sequence 不大于已应用值时丢弃（乱序到达）。
     * 被动窗口（桌宠/音乐组件）也走这里，因此不会串回合。
     */
    applyCommandEvent(payload: unknown) {
      const event: CommandEvent | null = readCommandEvent(payload);
      if (!event) return;

      if (event.phase === "accepted") {
        this.commandId = event.commandId;
        this.lastSequence = 0;
      } else if (this.commandId && event.commandId !== this.commandId) {
        return;
      }
      if (event.sequence <= this.lastSequence) return;
      this.lastSequence = event.sequence;
      if (!this.commandId) this.commandId = event.commandId;

      const next = phaseToState(event.phase);
      if (!next) return;
      // 本窗口正等着这一轮的回信：工具办完后后端还要让模型用她的口吻转述（D38），
      // 这时先报「办妥/未办成」，结果却要等回信一起到——看上去就是「说办成了，过一会儿才出结果」。
      // 所以终态先按「在做」显示，回信到了由 send() 一并落定。
      if (this.busy && (next === "success" || next === "error")) {
        this.state = "executing";
        return;
      }
      this.state = next;
      if (next === "idle") this.bubble = "";
      if (
        event.message &&
        (event.phase === "failed" ||
          event.phase === "denied" ||
          event.phase === "unverified" ||
          event.phase === "clarify")
      ) {
        this.say(event.message);
      }
    },

    /** 接收其它窗口广播的一轮对话；自己发的和已经有的都跳过 */
    applyTurn(payload: unknown) {
      const turn = readTurn(payload);
      if (!turn || turn.origin === ORIGIN) return;
      for (const message of turn.messages) {
        if (!this.messages.some((m) => m.id === message.id)) this.messages.push(message);
      }
      // 历史只留最近 200 条：信笺本不是存档，重启即清（D48）
      if (this.messages.length > 200) this.messages = this.messages.slice(-200);
    },

    applyToolResult(result: ToolResult) {
      this.applyState(result.status === "success" ? "success" : "error");
      this.say(result.message);
      window.setTimeout(() => {
        if (this.state === "success" || this.state === "error") this.applyState("idle");
      }, 2400);
    },

    say(text: string, ttl = 4200) {
      this.bubble = text;
      this.bubbleUntil = Date.now() + ttl;
    },

    pushTask(result: ToolResult, label: string) {
      this.recent.unshift({
        id: uid(),
        label,
        at: new Date().toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit" }),
        // 五种状态原样映射：failed 不能被折成 unverified（Q07）
        status:
          result.status === "success"
            ? "success"
            : result.status === "failed" || result.status === "denied"
              ? "failed"
              : "unverified",
        tool: result.tool,
        demo: this.demoMode,
      });
      this.recent = this.recent.slice(0, 12);
    },

    async send(text: string) {
      const input = text.trim();
      if (!input || this.busy) return;
      this.busy = true;

      // 每次发送都是一个独立回合：只有「当前回合」的回调可以改状态。
      // id 由前端先生成，后端校验后沿用，因此 accepted/executing 事件在 await 之前就能匹配。
      const commandId = `${uid()}${Date.now().toString(36)}`;
      this.commandId = commandId;
      this.lastSequence = 0;
      const isCurrent = () => this.commandId === commandId;

      rememberPhrase(input);
      const asked: ChatMessage = { id: uid(), role: "user", text: input, at: Date.now() };
      this.messages.push(asked);
      /** 回信落定后广播这一轮：信笺本（另一个 WebView）据此补进历史 */
      const record = (answer: ChatMessage) => {
        this.messages.push(answer);
        announceTurn({ origin: ORIGIN, messages: [asked, answer] });
      };
      this.setState("thinking", commandId);

      const t0 = performance.now();
      try {
        // 固定指令与模型指令的分流在 Rust / mock 内完成，前端不判断语义
        const outcome = await bridge.sendCommand(input, commandId);
        if (!isCurrent()) return;
        this.lastOutcome = outcome;

        if (outcome.result) {
          // 不再在这里补发「executing」：真实阶段已由 Rust 事件发过。
          // 这里只兜底终态（事件通道不可用时界面仍要收敛），并广播一次让被动窗口对齐。
          const result: ToolResult = {
            ...outcome.result,
            elapsedMs: outcome.result.elapsedMs ?? Math.round(performance.now() - t0),
          };
          reportToolResult(result);
          this.setState(result.status === "success" ? "success" : "error", commandId);

          // 搜索结果统一交给 files store 的 applySnapshot（带 revision 保护）。
          // 旧实现直接 setResults(result.data)，绕过了版本判定：
          // 慢搜索的旧 ID 会被塞回界面，而可信索引里已经没有它们。
          // 结果卡由舞台对话框就地显示（改版后没有独立的搜索窗）。
          useFilesStore().applyToolData(result.data, input);

          this.pushTask(result, outcome.reply);
          this.say(outcome.reply);
          void this.speak(outcome.reply);

          record({
            id: uid(),
            role: "assistant",
            text: outcome.reply,
            at: Date.now(),
            state: this.state,
            result,
            demo: this.demoMode,
          });
        } else {
          this.setState(outcome.route === "clarify" ? "idle" : "success");
          this.say(outcome.reply);
          void this.speak(outcome.reply);
          record({
            id: uid(),
            role: "assistant",
            text: outcome.reply,
            at: Date.now(),
            demo: this.demoMode,
          });
        }

        window.setTimeout(() => {
          if (!isCurrent()) return; // 已经有新命令，别把它的状态清掉
          if (this.state === "success" || this.state === "error") this.setState("idle", commandId);
        }, 1600);
      } catch (e) {
        if (isCurrent()) {
          this.setState("error");
          const text = `指令没有执行成功：${e instanceof Error ? e.message : String(e)}`;
          this.say(text);
          record({ id: uid(), role: "assistant", text, at: Date.now(), state: "error" });
        }
      } finally {
        this.busy = false;
      }
    },

    /** 手动重新检测：force 跳过缓存 */
    async refreshHealth() {
      this.services = await bridge.services(true);
      this.vram = await bridge.vram();
    },

    /**
     * 语音状态探测。`force=true` 对应设置页「重新检测」。
     *
     * 三道保护：
     * - 进行中直接返回：连点按钮不会叠加请求（后端也会 busy）；
     * - 失败保留原因，不把 speech 置成"就绪"；
     * - 结果带 checkedAt，界面可显示"多久以前"。
     */
    async refreshSpeech(force = false) {
      if (this.speechChecking) return;
      this.speechChecking = true;
      this.speechError = "";
      try {
        this.speech = await bridge.speechStatus(force);
      } catch (e) {
        this.speech = null;
        this.speechError = e instanceof Error ? e.message : String(e);
      } finally {
        this.speechChecking = false;
      }
    },

    // ---------- N4.3 按住说话 ----------
    //
    // 三条硬规则：
    // 1. **录音视觉只由真实会话驱动**：没有 `microphone.available` 就不进入 listening；
    // 2. **识别文本只回填输入框**，必须由用户确认后按 Enter 才走 `send`，
    //    语音不能另开一条绕过 policy 的执行路径；
    // 3. **stale 不等于空结果**：会话没了（超时/被取消/从未开始）要如实说明。

    /** 开始采集。返回是否真的建立会话。 */
    async startVoice(maxSeconds = VOICE_MAX_SECONDS): Promise<boolean> {
      if (this.voice.phase === "listening" || this.voice.phase === "transcribing") return false;
      if (!this.speech?.microphone.available) {
        this.failVoice(this.speech?.microphone.detail ?? "还没有探测到可用的麦克风");
        return false;
      }

      // 自己说的话不能录进去：先停播报，再开麦（后端同样会停一次）
      void this.stopSpeaking();
      const sessionId = `v${Date.now().toString(36)}${uid()}`;
      this.voice = { sessionId, phase: "listening", transcript: "", error: "" };
      this.setState("listening");

      const task = (async () => {
        try {
          const ack = await bridge.speechListen(sessionId, maxSeconds);
          if (!ack.started && ack.reason !== "已在采集") {
            this.failVoice(ack.reason === "busy" ? "上一个采集会话还没结束" : ack.reason ?? "无法开始采集");
            return false;
          }
          // 会话真的建立后才排自动收尾（15 秒硬上限之前主动 stop，才拿得到文本）
          clearTimeout(voiceTimer);
          voiceTimer = setTimeout(() => void this.stopVoice(), VOICE_AUTO_STOP_MS);
          return true;
        } catch (e) {
          this.failVoice(e instanceof Error ? e.message : String(e));
          return false;
        }
      })();
      startInFlight = task;
      const ok = await task;
      if (startInFlight === task) startInFlight = null;
      return ok;
    },

    /** 结束采集并返回识别文本（空串表示没有可用文本）。 */
    async stopVoice(): Promise<string> {
      if (this.voice.phase !== "listening") return "";
      clearTimeout(voiceTimer);
      voiceTimer = 0;

      // 竞态兜底：listen 还没返回就松手，必须先等它落地，否则会对着不存在的会话 stop
      const pending = startInFlight;
      if (pending) await pending.catch(() => false);
      if (this.voice.phase !== "listening") return "";

      const sessionId = this.voice.sessionId;
      this.voice.phase = "transcribing";
      this.setState("thinking");
      try {
        return this.applyCaptureResult(await bridge.speechStop(sessionId));
      } catch (e) {
        this.failVoice(e instanceof Error ? e.message : String(e));
        return "";
      }
    },

    /** 取消采集（Esc / 失焦 / 拔麦）：丢弃音频，不留文本。 */
    async cancelVoice(): Promise<void> {
      clearTimeout(voiceTimer);
      voiceTimer = 0;
      const pending = startInFlight;
      if (pending) await pending.catch(() => false);

      const sessionId = this.voice.sessionId;
      const wasActive = this.voice.phase === "listening";
      this.resetVoice();
      if (!wasActive || !sessionId) return;
      try {
        await bridge.speechCancel(sessionId);
      } catch {
        /* 取消失败不阻塞界面：本地已经丢弃，下一次 listen 会得到 busy 或正常开始 */
      }
    },

    /**
     * 采集会话事件：只处理**本窗口正在进行的那个会话**。
     *
     * 超时（15 s 上限）由 sidecar 自己结束，且不会转写，所以必须在这里就说清楚；
     * 设备错误（拔麦/被占用）同样在采集线程里发生，等 `speech_stop` 只能拿到 stale。
     */
    applyCaptureEvent(payload: unknown) {
      const event = readCaptureEvent(payload);
      if (!event) return;
      if (this.voice.phase !== "listening") return;
      if (!this.voice.sessionId || event.sessionId !== this.voice.sessionId) return;

      if (event.kind === "capture.timeout") {
        this.failVoice("录音已到 15 秒上限，已自动结束；请重新按住说话");
      } else if (event.kind === "capture.error") {
        this.failVoice(event.error ?? "采集中断：设备可能被占用或被拔出");
      }
      // capture.stopped / capture.cancelled 是 stop/cancel 的正常回声，不在这里改状态
    },

    /** 把 `speech_stop` 的结果翻译成界面状态；返回可回填输入框的文本。 */    applyCaptureResult(result: SpeechCapture): string {
      if (result.state === "stale") {
        // 会话已不在。若是采集线程里失败（例如设备打不开），把真实原因带出来，
        // 不要让用户以为是自己没说清楚。
        if (result.lastState === "error" && result.lastError) {
          this.failVoice(result.lastError);
        } else {
          this.failVoice("录音会话已经结束：可能超过 15 秒上限或已被取消");
        }
        return "";
      }
      if (result.state === "cancelled") {
        this.resetVoice();
        return "";
      }
      if (result.state === "error") {
        this.failVoice(result.error ?? "采集失败");
        return "";
      }
      if (result.transcribeError) {
        // 采到了音但没识别出字：这是转写问题，不是"没听到"
        this.failVoice(`录到了音频，但识别失败：${result.transcribeError}`);
        return "";
      }

      const text = (result.text ?? "").trim();
      this.voice.phase = "idle";
      this.voice.sessionId = "";
      this.setState("idle");
      if (result.empty || !text) {
        this.voice.error = "没有听清内容：靠近麦克风再说一次";
        return "";
      }
      this.voice.transcript = text;
      this.voice.error = "";
      return text;
    },

    // ---------- N4.4 语音播报 ----------
    //
    // 三条规则：
    // 1. 播报是**可选能力**：关闭/失败都退回纯文本，不影响指令结果；
    // 2. 「在说话」只由 `tts_status`（子进程存活）驱动，不用定时器猜；
    // 3. 新的一轮播报先打断旧的，避免两句话叠在一起。

    /** 播报一句回复；后端按设置里的 tts 决定是否真的开口 */
    async speak(text: string) {
      const content = text.trim();
      if (!content) return;
      try {
        const outcome = await bridge.ttsSpeak(content);
        this.ttsError = "";
        if (!outcome.started) return;
        announceSpeaking(true);
        this.watchSpeaking();
      } catch (e) {
        this.ttsError = e instanceof Error ? e.message : String(e);
      }
    },

    /** 轮询真实播报状态，结束后收起桌宠的「说话」状态 */
    watchSpeaking() {
      if (speakPoll) clearTimeout(speakPoll);
      const tick = async () => {
        let still = false;
        try {
          still = await bridge.ttsStatus();
        } catch {
          // 播报通道不可用（旧后端/预览）：直接收起状态，别让轮询卡死
          still = false;
        }
        if (!still) {
          speakPoll = 0;
          announceSpeaking(false);
          return;
        }
        speakPoll = setTimeout(() => void tick(), 350);
      };
      speakPoll = setTimeout(() => void tick(), 350);
    },

    /** 打断播报（按住说话、用户主动停止时调用） */
    async stopSpeaking() {
      if (speakPoll) clearTimeout(speakPoll);
      speakPoll = 0;
      try {
        const stopped = await bridge.ttsStop();
        if (stopped) announceSpeaking(false);
      } catch {
        // 播报通道不可用不能让「开始采集」失败
      }
    },

    resetVoice() {
      clearTimeout(voiceTimer);
      voiceTimer = 0;
      this.voice = { sessionId: "", phase: "idle", transcript: "", error: "" };
      if (this.state === "listening") this.setState("idle");
    },

    failVoice(message: string) {
      clearTimeout(voiceTimer);
      voiceTimer = 0;
      this.voice.phase = "error";
      this.voice.error = message;
      this.voice.sessionId = "";
      this.voice.transcript = "";
      if (this.state === "listening" || this.state === "thinking") this.setState("idle");
    },
  },
});
