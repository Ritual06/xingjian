import { beforeEach, describe, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import type { SpeechStatus } from "@/types/assistant";

/**
 * 按住说话的会话状态机（N4.3）。
 *
 * 要守住的三条：
 * 1. **没有麦克风就不开会话**——不能只因为用户按住按钮就显示"正在录音"；
 * 2. **识别文本只回填输入框**，不自动发送，语音不得绕过 policy；
 * 3. **stale / 转写失败要分开说**，不能统一显示成"没听清"。
 */

const speechListen = vi.fn();
const speechStop = vi.fn();
const speechCancel = vi.fn();
const sendCommand = vi.fn();

vi.mock("@/services/platform", () => ({ isTauri: () => true }));
vi.mock("@/services/tauri-bridge", () => ({
  bridge: {
    speechListen: (...args: unknown[]) => speechListen(...args),
    speechStop: (...args: unknown[]) => speechStop(...args),
    speechCancel: (...args: unknown[]) => speechCancel(...args),
    ttsSpeak: async () => ({ started: false, reason: "", truncated: false }),
    ttsStop: async () => false,
    ttsStatus: async () => false,
    speechStatus: vi.fn(),
    services: vi.fn().mockResolvedValue([]),
    vram: vi.fn().mockResolvedValue({ usedMiB: 0, limitMiB: 3815, measured: false }),
    showWindow: vi.fn(),
    hideWindow: vi.fn(),
    sendCommand: (...args: unknown[]) => sendCommand(...args),
  },
}));

const { useAssistantStore } = await import("@/stores/assistant");

const micReady = (): SpeechStatus => ({
  engine: { ready: true, loaded: true, code: "ok", engine: "sherpa-onnx 2.0.1", detail: "模型已加载" },
  microphone: { available: true, code: "ok", detail: "麦克风可采集" },
  capturing: false,
  checkedAt: 0,
});

describe("按住说话会话", () => {
  beforeEach(() => {
    setActivePinia(createPinia());
    speechListen.mockReset();
    speechStop.mockReset();
    speechCancel.mockReset();
    sendCommand.mockReset();
    vi.useRealTimers();
  });

  it("麦克风不可用时不发起采集，并说明原因", async () => {
    const store = useAssistantStore();
    store.speech = {
      ...micReady(),
      microphone: { available: false, code: "missing_dependency", detail: "未安装 sounddevice" },
    };

    const started = await store.startVoice();
    expect(started).toBe(false);
    expect(speechListen).not.toHaveBeenCalled();
    expect(store.voice.phase).toBe("error");
    expect(store.voice.error).toContain("sounddevice");
    expect(store.micMode).toBe("unavailable");
  });

  it("开始 → 松手：只回填文本，不自动发送指令", async () => {
    speechListen.mockResolvedValue({ sessionId: "s1", started: true, maxSeconds: 15 });
    speechStop.mockResolvedValue({ sessionId: "s1", state: "done", durationMs: 900, text: "  打开音乐  ", empty: false });

    const store = useAssistantStore();
    store.speech = micReady();

    expect(await store.startVoice()).toBe(true);
    expect(store.micMode).toBe("capturing");

    const text = await store.stopVoice();
    expect(text).toBe("打开音乐");
    expect(store.voice.transcript).toBe("打开音乐");
    expect(store.voice.phase).toBe("idle");
    expect(store.micMode).toBe("ready");
    // 关键：语音不得自行提交，必须由用户确认
    expect(sendCommand).not.toHaveBeenCalled();
    expect(store.messages.filter((m) => m.role === "user")).toHaveLength(0);
  });

  it("会话已经结束（stale）不能说成没听清", async () => {
    speechListen.mockResolvedValue({ sessionId: "s2", started: true });
    speechStop.mockResolvedValue({ sessionId: "s2", state: "stale", reason: "没有匹配的活动会话" });

    const store = useAssistantStore();
    store.speech = micReady();
    await store.startVoice();
    const text = await store.stopVoice();

    expect(text).toBe("");
    expect(store.voice.phase).toBe("error");
    expect(store.voice.error).toContain("已经结束");
  });

  it("采集线程里失败（例如设备打不开）时，stale 要带出真实原因", async () => {
    speechListen.mockResolvedValue({ sessionId: "s9", started: true });
    speechStop.mockResolvedValue({
      sessionId: "s9",
      state: "stale",
      reason: "没有匹配的活动会话",
      lastState: "error",
      lastError: "无法打开麦克风：设备被占用",
    });

    const store = useAssistantStore();
    store.speech = micReady();
    await store.startVoice();
    await store.stopVoice();

    expect(store.voice.error).toContain("设备被占用");
  });

  it("采到音但转写失败要单独说明", async () => {
    speechListen.mockResolvedValue({ sessionId: "s3", started: true });
    speechStop.mockResolvedValue({ sessionId: "s3", state: "done", transcribeError: "缺少模型文件" });

    const store = useAssistantStore();
    store.speech = micReady();
    await store.startVoice();
    await store.stopVoice();

    expect(store.voice.error).toContain("识别失败");
    expect(store.voice.error).toContain("缺少模型文件");
  });

  it("识别为空时提示没听清，而不是报错成系统故障", async () => {
    speechListen.mockResolvedValue({ sessionId: "s4", started: true });
    speechStop.mockResolvedValue({ sessionId: "s4", state: "done", text: "  ", empty: true });

    const store = useAssistantStore();
    store.speech = micReady();
    await store.startVoice();
    expect(await store.stopVoice()).toBe("");
    expect(store.voice.error).toContain("没有听清");
    expect(store.voice.phase).toBe("idle");
  });

  it("listen 还没返回就松手，stop 必须等会话真的建立", async () => {
    let release: (value: unknown) => void = () => {};
    speechListen.mockImplementation(
      () =>
        new Promise((resolve) => {
          release = resolve;
        }),
    );
    speechStop.mockResolvedValue({ sessionId: "s5", state: "done", text: "下一首", empty: false });

    const store = useAssistantStore();
    store.speech = micReady();

    const starting = store.startVoice();
    const stopping = store.stopVoice(); // 用户松开得比握手还快
    release({ sessionId: "s5", started: true });

    expect(await starting).toBe(true);
    expect(await stopping).toBe("下一首");
    expect(speechStop).toHaveBeenCalledTimes(1);
  });

  it("15 秒硬上限前自动收尾，避免拿到 stale", async () => {
    vi.useFakeTimers();
    speechListen.mockResolvedValue({ sessionId: "s6", started: true });
    speechStop.mockResolvedValue({ sessionId: "s6", state: "done", text: "暂停", empty: false });

    const store = useAssistantStore();
    store.speech = micReady();
    await store.startVoice();
    expect(speechStop).not.toHaveBeenCalled();

    await vi.advanceTimersByTimeAsync(13_500);
    expect(speechStop).toHaveBeenCalledTimes(1);
    expect(store.voice.transcript).toBe("暂停");
    vi.useRealTimers();
  });

  it("取消会真的通知后端，并把界面收回待机", async () => {
    speechListen.mockResolvedValue({ sessionId: "s7", started: true });
    speechCancel.mockResolvedValue({ sessionId: "s7", state: "cancelled" });

    const store = useAssistantStore();
    store.speech = micReady();
    await store.startVoice();
    // 会话 id 由前端生成（后端的 ack 只是确认），取消必须带同一个 id
    const sessionId = store.voice.sessionId;
    expect(sessionId).not.toBe("");
    await store.cancelVoice();

    expect(speechCancel).toHaveBeenCalledWith(sessionId);
    expect(store.voice.phase).toBe("idle");
    expect(store.voice.transcript).toBe("");
    expect(store.state).toBe("idle");
  });

  it("backend 事件只作用于本窗口正在进行的会话", () => {
    const store = useAssistantStore();
    store.voice = { sessionId: "mine", phase: "listening", transcript: "", error: "" };

    // 别的窗口在录音：不能因为广播打断我
    store.applyCaptureEvent({ kind: "capture.timeout", sessionId: "other" });
    expect(store.voice.phase).toBe("listening");

    store.applyCaptureEvent({ kind: "capture.timeout", sessionId: "mine" });
    expect(store.voice.phase).toBe("error");
    expect(store.voice.error).toContain("15 秒");
  });

  it("设备错误立刻说明原因；转写中不再被事件改写", () => {
    const store = useAssistantStore();
    store.voice = { sessionId: "mine", phase: "listening", transcript: "", error: "" };
    store.applyCaptureEvent({
      kind: "capture.error",
      sessionId: "mine",
      error: "无法打开麦克风：设备被占用",
    });
    expect(store.voice.error).toContain("设备被占用");

    // 已经进入转写：此时到达的 timeout 不该把结果清掉
    store.voice = { sessionId: "mine", phase: "transcribing", transcript: "", error: "" };
    store.applyCaptureEvent({ kind: "capture.timeout", sessionId: "mine" });
    expect(store.voice.phase).toBe("transcribing");
  });

  it("begin 失败（busy）不留下正在录音的假象", async () => {
    speechListen.mockResolvedValue({ sessionId: "s8", started: false, reason: "busy", activeSessionId: "other" });

    const store = useAssistantStore();
    store.speech = micReady();
    const started = await store.startVoice();

    expect(started).toBe(false);
    expect(store.voice.phase).toBe("error");
    expect(store.voice.error).toContain("还没结束");
    expect(store.micMode).toBe("ready");
  });
});
