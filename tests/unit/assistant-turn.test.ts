import { beforeEach, describe, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import type { ChatMessage } from "@/types/assistant";

/**
 * 跨窗口的一轮对话（D48）：舞台窗口发的话会广播给信笺本，信笺本据此补进历史。
 * 自己发的不能重复加；同一条消息重复到达不能重复加；历史只留最近 200 条。
 * 测试环境没有 window，store 里的 ORIGIN 固定为 "test"。
 */

vi.mock("@/services/platform", () => ({ isTauri: () => true }));
vi.mock("@/services/tauri-bridge", () => ({
  bridge: {
    sendCommand: vi.fn(),
    services: vi.fn().mockResolvedValue([]),
    vram: vi.fn().mockResolvedValue({ usedMiB: 0, limitMiB: 3815, measured: false }),
    showWindow: vi.fn(),
    ttsSpeak: vi.fn().mockResolvedValue({ started: false, reason: "", truncated: false }),
    ttsStop: vi.fn().mockResolvedValue(false),
    ttsStatus: vi.fn().mockResolvedValue(false),
  },
}));

const { useAssistantStore } = await import("@/stores/assistant");

const msg = (id: string, role: ChatMessage["role"] = "user", text = `内容 ${id}`): ChatMessage => ({
  id,
  role,
  text,
  at: 1_700_000_000_000,
});

describe("applyTurn：别的窗口的一轮对话", () => {
  beforeEach(() => {
    setActivePinia(createPinia());
  });

  it("别的窗口发的一轮会按顺序补进历史", () => {
    const store = useAssistantStore();
    store.applyTurn({ origin: "pet", messages: [msg("q1"), msg("a1", "assistant")] });
    expect(store.messages.map((m) => m.id)).toEqual(["q1", "a1"]);
    expect(store.messages[1].role).toBe("assistant");
  });

  it("自己发的一轮跳过（本窗口已经在发送时加过了）", () => {
    const store = useAssistantStore();
    store.applyTurn({ origin: "test", messages: [msg("q1"), msg("a1", "assistant")] });
    expect(store.messages).toHaveLength(0);
  });

  it("同一条消息重复到达不会重复加，新的照常追加", () => {
    const store = useAssistantStore();
    store.applyTurn({ origin: "pet", messages: [msg("q1"), msg("a1", "assistant")] });
    store.applyTurn({ origin: "pet", messages: [msg("q1"), msg("a1", "assistant"), msg("q2")] });
    expect(store.messages.map((m) => m.id)).toEqual(["q1", "a1", "q2"]);
  });

  it("超过 200 条只留最近 200 条", () => {
    const store = useAssistantStore();
    const first = Array.from({ length: 150 }, (_, i) => msg(`m${i}`));
    const second = Array.from({ length: 100 }, (_, i) => msg(`m${150 + i}`));
    store.applyTurn({ origin: "pet", messages: first });
    expect(store.messages).toHaveLength(150);
    store.applyTurn({ origin: "pet", messages: second });
    expect(store.messages).toHaveLength(200);
    expect(store.messages[0].id).toBe("m50");
    expect(store.messages[199].id).toBe("m249");
  });

  it("负载不合格（缺 origin、messages 不是数组）直接忽略", () => {
    const store = useAssistantStore();
    store.applyTurn(null);
    store.applyTurn({ messages: [msg("q1")] });
    store.applyTurn({ origin: "pet", messages: "x" });
    expect(store.messages).toHaveLength(0);
  });
});
