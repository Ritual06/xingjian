import type { SpeechReasonCode, SpeechStatus } from "@/types/assistant";

/**
 * 语音状态的文案映射。
 *
 * 三条规则（与后端 `SpeechStatus` 对齐）：
 * 1. **引擎就绪 ≠ 语音可用**：`engine.ready` 只说明"能把已有音频文件转成文字"；
 * 2. **麦克风未接入就永远显示未接入**，不因为模型就绪而变绿；
 * 3. **原因要可执行**：区分"没装组件 / 缺模型 / 启动失败 / 服务忙"，
 *    不能统一显示"语音不可用"。
 */

export type SpeechTone = "ok" | "warn" | "off";

export interface SpeechLine {
  label: string;
  tone: SpeechTone;
  /** 悬停/展开时显示的细节 */
  detail: string;
}

/** 原因码 → 用户能看懂的一句话 */
export function reasonText(code: SpeechReasonCode | string, fallback = ""): string {
  switch (code) {
    case "ok":
      return "就绪（仅文件转写）";
    case "not_configured":
      return "未找到语音组件：安装包缺少 speech-sidecar.exe，开发环境缺少 .venv-speech";
    case "missing_model":
      return "语音组件已连通，但缺少识别模型文件";
    case "missing_dependency":
      return "语音组件已连通，但缺少麦克风采集依赖（sounddevice / numpy）";
    case "no_input_device":
      return "采集依赖已就绪，但没有可用的输入设备（插麦克风或在系统里启用）";
    case "spawn_failed":
      return "语音组件启动失败（详见下方系统信息）";
    case "busy":
      return "语音服务正忙：上一个请求还没结束，稍后再试";
    case "timeout":
      return "语音组件在预算内没有响应";
    case "protocol":
      return "语音组件协议版本不匹配，需要重新安装配套版本";
    case "crashed":
      return "语音组件已退出";
    case "blocked":
      return "语音组件连续失败，已停止自动重启；点「重新检测」可重置";
    case "not_implemented":
      return "功能尚未接入";
    default:
      return fallback || "状态未知";
  }
}

/** 转写引擎：只代表"文件 → 文本"的前置条件 */
export function engineLine(speech: SpeechStatus | null): SpeechLine {
  if (!speech) {
    return { label: "未检测", tone: "off", detail: "还没有探测过语音组件" };
  }
  const { engine } = speech;
  if (engine.ready) {
    return {
      label: engine.loaded ? "就绪 · 模型已加载" : "就绪 · 首次转写时加载模型",
      tone: "ok",
      detail: `${engine.engine}｜${engine.detail}`,
    };
  }
  return {
    label: reasonText(engine.code, "不可用"),
    tone: engine.code === "busy" || engine.code === "timeout" ? "warn" : "off",
    detail: engine.detail,
  };
}

/** 麦克风设备状态与用户开关分开呈现，设备探测结果不会被开关状态覆盖。 */
export function microphoneLine(speech: SpeechStatus | null, enabled: boolean | null = true): SpeechLine {
  const microphone = speech?.microphone;
  const deviceLabel = !microphone
    ? "设备未检测"
    : microphone.available
      ? "设备可用"
      : reasonText(microphone.code, "设备不可用");
  const deviceDetail = microphone?.detail ?? "还没有探测过语音组件";

  if (enabled === false) {
    return {
      label: `已关闭 · ${deviceLabel}`,
      tone: "off",
      detail: `麦克风开关已关闭；设备状态：${deviceDetail}`,
    };
  }
  if (enabled === null) {
    return {
      label: `设置未读取 · ${deviceLabel}`,
      tone: "warn",
      detail: `${deviceDetail}；麦克风开关设置尚未读取，暂不能开始采集`,
    };
  }
  if (!microphone) {
    return { label: "未检测", tone: "off", detail: deviceDetail };
  }
  if (microphone.available) {
    return { label: "可用 · 按住说话", tone: "ok", detail: microphone.detail };
  }
  return {
    label: reasonText(microphone.code, "未接入"),
    tone: microphone.code === "busy" || microphone.code === "timeout" ? "warn" : "off",
    detail: microphone.detail,
  };
}

/** 正在采集：没有真实会话就永远是"未在采集" */
export function captureLine(speech: SpeechStatus | null): SpeechLine {
  if (speech?.capturing) {
    return { label: "正在采集", tone: "warn", detail: "麦克风正在录音" };
  }
  return { label: "未在采集", tone: "off", detail: "没有正在进行的录音会话" };
}

/**
 * 输入区的一行提示：麦克风不可用时不要引导用户按住说话。
 * 主面板输入框约 290px，旧文案「输入指令，Enter 发送 · Ctrl+Shift+Space 打开指令浮窗」在真机上被截成
 * 「…打」（Q16-F7）。带快捷键时去掉「输入指令，」并缩短动作词；完整说明放在 `inputHintFull` 做悬停提示。
 */
export function inputHint(shortcut: string, action: "open" | "hide" = "open"): string {
  const key = shortcut ? `${shortcut} ${action === "open" ? "呼出浮窗" : "隐藏浮窗"}` : "";
  return key ? `Enter 发送 · ${key}` : "输入指令，Enter 发送";
}

/** 悬停提示用的完整说明（不受宽度限制） */
export function inputHintFull(shortcut: string, action: "open" | "hide" = "open"): string {
  const key = shortcut ? `${shortcut} ${action === "open" ? "打开指令浮窗" : "隐藏指令浮窗"}` : "";
  return key ? `输入指令，Enter 发送；${key}` : "输入指令，Enter 发送";
}
