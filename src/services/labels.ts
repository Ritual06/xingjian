import type { AssistantState, ToolName, ToolStatus } from "@/types/assistant";

/** 角色与产品名：界面上只出现这一处定义 */
export const BRAND = {
  name: "星笺",
  latin: "Xingjian",
  motto: "写给你的每一句，都有回音",
} as const;

export const TOOL_LABEL: Record<ToolName, string> = {
  "music.play_liked": "收藏点播",
  "music.play_track": "点歌",
  "music.pause": "暂停音乐",
  "music.resume": "继续播放",
  "music.next": "下一首",
  "music.previous": "上一首",
  "file.search": "寻文件",
  "file.reveal": "定位文件",
  "app.launch": "打开应用",
  "system.volume": "调音量",
  "weather.get": "查天气",
};

export const STATUS_LABEL: Record<ToolStatus, { text: string; tone: "ok" | "warn" | "err" | "" }> = {
  success: { text: "已办妥", tone: "ok" },
  failed: { text: "没办成", tone: "err" },
  unverified: { text: "待确认", tone: "warn" },
  denied: { text: "已拦下", tone: "err" },
  pending: { text: "进行中", tone: "" },
};

/** 角色此刻的状态：标题栏一行「罗马数字 · 英文 · 中文」，六态与舞台对话框一致 */
export const STATE_LABEL: Record<AssistantState, { roman: string; en: string; zh: string }> = {
  idle: { roman: "I", en: "STANDBY", zh: "静候" },
  listening: { roman: "II", en: "LISTENING", zh: "在听" },
  thinking: { roman: "III", en: "PONDERING", zh: "在想" },
  executing: { roman: "IV", en: "IN PROGRESS", zh: "在做" },
  success: { roman: "V", en: "DONE", zh: "已办妥" },
  error: { roman: "VI", en: "FAILED", zh: "未办成" },
};

export function toolLabel(tool: string): string {
  return (TOOL_LABEL as Record<string, string>)[tool] ?? tool;
}

export function greeting(now = new Date()): string {
  const h = now.getHours();
  if (h < 5) return "夜深了";
  if (h < 11) return "早上好";
  if (h < 13) return "中午好";
  if (h < 18) return "下午好";
  if (h < 22) return "晚上好";
  return "夜深了";
}

const ROMAN = ["I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X", "XI", "XII"];

/** 日期分隔用：月份罗马数字 · 日，如 `XI · 14` */
export function dayMark(ts: number | string | Date): string {
  const d = new Date(ts);
  return `${ROMAN[d.getMonth()]} · ${d.getDate()}`;
}

/** 输入框下方的示例：都是当前真实可用的说法 */
export const SUGGESTIONS = ["放一首晴天", "把声音调到三成", "找一下实验报告的 PDF", "今天有点累"];
