import { beforeEach, describe, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import type { CommandEvent } from "@/types/assistant";

/**
 * 回合事件的过滤规则（Q05）：
 * 状态必须由后端在真实时点驱动；旧回合与乱序事件都不能改界面。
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

const { useAssistantStore, phaseToState } = await import("@/stores/assistant");

const event = (patch: Partial<CommandEvent> & { phase: CommandEvent["phase"]; sequence: number }) => ({
  commandId: "cmd-1",
  occurredAt: 0,
  ...patch,
});

describe("回合事件驱动状态", () => {
  beforeEach(() => {
    setActivePinia(createPinia());
  });

  it("phase 映射：unverified 不能显示成成功", () => {
    expect(phaseToState("accepted")).toBe("thinking");
    expect(phaseToState("thinking")).toBe("thinking");
    expect(phaseToState("executing")).toBe("executing");
    expect(phaseToState("completed")).toBe("success");
    expect(phaseToState("failed")).toBe("error");
    expect(phaseToState("denied")).toBe("error");
    expect(phaseToState("unverified")).toBe("error");
    expect(phaseToState("clarify")).toBe("idle");
  });

  it("按后端时点推进 accepted → executing → completed", () => {
    const store = useAssistantStore();
    store.applyCommandEvent(event({ phase: "accepted", sequence: 1 }));
    expect(store.state).toBe("thinking");
    expect(store.commandId).toBe("cmd-1");

    store.applyCommandEvent(event({ phase: "executing", sequence: 2, tool: "file.search" }));
    expect(store.state).toBe("executing");

    store.applyCommandEvent(event({ phase: "completed", sequence: 3, message: "返回 3 个候选" }));
    expect(store.state).toBe("success");
  });

  it("丢弃上一个回合的迟到事件", () => {
    const store = useAssistantStore();
    store.applyCommandEvent(event({ commandId: "cmd-1", phase: "accepted", sequence: 1 }));
    store.applyCommandEvent(event({ commandId: "cmd-2", phase: "accepted", sequence: 2 }));
    expect(store.commandId).toBe("cmd-2");

    // cmd-1 的完成事件现在才到：不能把 cmd-2 的界面改掉
    store.applyCommandEvent(event({ commandId: "cmd-1", phase: "completed", sequence: 3 }));
    expect(store.state).toBe("thinking");
  });

  it("丢弃乱序到达的旧序号", () => {
    const store = useAssistantStore();
    store.applyCommandEvent(event({ phase: "accepted", sequence: 1 }));
    store.applyCommandEvent(event({ phase: "executing", sequence: 5 }));
    expect(store.state).toBe("executing");

    // sequence=3 在 5 之后到达，必须忽略
    store.applyCommandEvent(event({ phase: "thinking", sequence: 3 }));
    expect(store.state).toBe("executing");
    expect(store.lastSequence).toBe(5);
  });

  it("unverified 终态显示为 error 并给出原因", () => {
    const store = useAssistantStore();
    store.applyCommandEvent(event({ phase: "accepted", sequence: 1 }));
    store.applyCommandEvent(
      event({ phase: "unverified", sequence: 2, message: "未连接 QQ 音乐客户端" }),
    );
    expect(store.state).toBe("error");
    expect(store.bubble).toContain("未连接");
  });

  it("字段不全的负载被忽略，不猜状态", () => {
    const store = useAssistantStore();
    const before = store.state;
    store.applyCommandEvent({ phase: "completed", sequence: 1 }); // 缺 commandId
    store.applyCommandEvent({ commandId: "x", phase: "completed" }); // 缺 sequence
    expect(store.state).toBe(before);
  });
});
