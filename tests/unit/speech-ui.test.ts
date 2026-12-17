import { beforeEach, describe, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import type { SpeechStatus } from "@/types/assistant";
import { captureLine, engineLine, inputHint, inputHintFull, microphoneLine, reasonText } from "@/services/speech-text";

/**
 * 语音状态 UI 的底线：
 * 1. 引擎就绪不能推导出「麦克风可用」或「正在采集」；
 * 2. 每种失败原因都要有可理解的说明，不能统一成"不可用"；
 * 3. 提示文案必须带真实快捷键。
 */

const status = (patch: Partial<SpeechStatus> = {}): SpeechStatus => ({
  engine: {
    ready: false,
    loaded: false,
    code: "not_configured",
    engine: "sherpa-onnx",
    detail: "未找到语音组件",
  },
  microphone: {
    available: false,
    code: "missing_dependency",
    detail: "未安装 sounddevice（麦克风采集依赖缺失）",
  },
  capturing: false,
  checkedAt: 1_700_000_000_000,
  ...patch,
});

describe("语音状态文案", () => {
  it("未探测时不能显示成不可用", () => {
    expect(engineLine(null).label).toBe("未检测");
    expect(engineLine(null).tone).toBe("off");
    expect(microphoneLine(null).label).toBe("未检测");
  });

  it("引擎就绪只代表文件转写，麦克风仍要看自己的状态", () => {
    const s = status({
      engine: {
        ready: true,
        loaded: false,
        code: "ok",
        engine: "sherpa-onnx 2.0.1",
        detail: "模型就绪",
      },
    });
    expect(engineLine(s).label).toContain("就绪");
    expect(engineLine(s).tone).toBe("ok");
    // 依赖缺失时给出原因，而不是笼统的"未接入"
    expect(microphoneLine(s).label).toContain("sounddevice");
    expect(microphoneLine(s).tone).toBe("off");
    expect(captureLine(s).label).toBe("未在采集");
  });

  it("麦克风可用与引擎不可用可以同时成立", () => {
    const s = status({
      engine: {
        ready: false,
        loaded: false,
        code: "missing_model",
        engine: "sherpa-onnx",
        detail: "缺少模型文件",
      },
      microphone: { available: true, code: "ok", detail: "麦克风可采集" },
    });
    expect(engineLine(s).tone).toBe("off");
    expect(microphoneLine(s).tone).toBe("ok");
    expect(microphoneLine(s).label).toContain("按住说话");
  });

  it("麦克风开关关闭时保留后端设备状态并禁用按住说话提示", () => {
    const ready = status({ microphone: { available: true, code: "ok", detail: "麦克风可采集" } });
    const disabled = microphoneLine(ready, false);
    expect(disabled.label).toContain("已关闭");
    expect(disabled.label).toContain("设备可用");
    expect(disabled.detail).toContain("麦克风可采集");
    expect(disabled.tone).toBe("off");

    const unavailable = microphoneLine(status(), false);
    expect(unavailable.label).toContain("已关闭");
    expect(unavailable.label).toContain("sounddevice");
    expect(unavailable.detail).toContain("sounddevice");
  });

  it("设置尚未读取时明确提示并保留设备探测结果", () => {
    const pending = microphoneLine(
      status({ microphone: { available: true, code: "ok", detail: "麦克风可采集" } }),
      null,
    );
    expect(pending.label).toContain("设置未读取");
    expect(pending.detail).toContain("麦克风可采集");
    expect(pending.detail).toContain("暂不能开始采集");
  });

  it("capturing=true 才显示正在采集", () => {
    const s = status({ capturing: true });
    expect(captureLine(s).label).toBe("正在采集");
    expect(captureLine(s).tone).toBe("warn");
  });

  it("不同失败原因给出不同解释", () => {
    expect(reasonText("not_configured")).toContain("speech-sidecar.exe");
    expect(reasonText("missing_model")).toContain("模型");
    expect(reasonText("spawn_failed")).toContain("启动失败");
    expect(reasonText("busy")).toContain("正忙");
    expect(reasonText("blocked")).toContain("重新检测");

    const busy = status({
      engine: {
        ready: false,
        loaded: false,
        code: "busy",
        engine: "sherpa-onnx",
        detail: "上一个请求还没结束",
      },
    });
    expect(engineLine(busy).tone).toBe("warn");
  });

  it("输入提示使用真实快捷键", () => {
    expect(inputHint("Ctrl+Alt+Space", "open")).toContain("Ctrl+Alt+Space");
    expect(inputHint("Ctrl+Alt+Q", "open")).toContain("Ctrl+Alt+Q");
    expect(inputHint("", "open")).not.toContain("·");
  });

  it("输入提示在主面板宽度内放得下，完整说明留给悬停（Q16-F7）", () => {
    // 真机上被截断的是这一条（回退后的实际快捷键）
    const hint = inputHint("Ctrl+Shift+Space", "open");
    expect(hint).toBe("Enter 发送 · Ctrl+Shift+Space 呼出浮窗");
    expect(hint.length).toBeLessThan("输入指令，Enter 发送 · Ctrl+Shift+Space 打开指令浮窗".length - 6);
    expect(inputHint("Ctrl+Shift+Space", "hide")).toContain("隐藏浮窗");
    expect(inputHintFull("Ctrl+Shift+Space", "open")).toBe("输入指令，Enter 发送；Ctrl+Shift+Space 打开指令浮窗");
    expect(inputHintFull("", "open")).toBe("输入指令，Enter 发送");
  });
});

describe("语音状态探测", () => {
  const speechStatus = vi.fn();

  beforeEach(() => {
    vi.resetModules();
    speechStatus.mockReset();
    setActivePinia(createPinia());
  });

  it("进行中再次点击不会叠加请求", async () => {
    let release: (value: SpeechStatus) => void = () => {};
    speechStatus.mockImplementation(
      () =>
        new Promise<SpeechStatus>((resolve) => {
          release = resolve;
        }),
    );
    vi.doMock("@/services/platform", () => ({ isTauri: () => true }));
    vi.doMock("@/services/tauri-bridge", () => ({
      bridge: { speechStatus, services: vi.fn(), vram: vi.fn(), showWindow: vi.fn() },
    }));

    const { useAssistantStore } = await import("@/stores/assistant");
    const store = useAssistantStore();

    const first = store.refreshSpeech(true);
    expect(store.speechChecking).toBe(true);
    await store.refreshSpeech(true); // 第二次应直接返回
    expect(speechStatus).toHaveBeenCalledTimes(1);

    release(status({ capturing: false }));
    await first;
    expect(store.speechChecking).toBe(false);
    expect(store.speech).not.toBeNull();
  });

  it("探测失败保留原因，不伪造就绪", async () => {
    speechStatus.mockRejectedValue(new Error("IPC 挂了"));
    vi.doMock("@/services/platform", () => ({ isTauri: () => true }));
    vi.doMock("@/services/tauri-bridge", () => ({
      bridge: { speechStatus, services: vi.fn(), vram: vi.fn(), showWindow: vi.fn() },
    }));

    const { useAssistantStore } = await import("@/stores/assistant");
    const store = useAssistantStore();
    await store.refreshSpeech();
    expect(store.speech).toBeNull();
    expect(store.speechError).toContain("IPC 挂了");
    expect(store.micMode).toBe("unavailable");
  });
});
