import { beforeEach, describe, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import type { FileHit, SearchSnapshot } from "@/types/files";

/**
 * 跨窗口搜索竞态的回归测试。
 *
 * 三条底线：
 * 1. 慢返回的旧搜索不能覆盖新搜索（revision 单调）；
 * 2. revision 缺失时退回 requestId 去重，不能重复刷同一份数据；
 * 3. 搜索失败必须显示失败原因，不能显示成「没有找到」。
 */

const searchFiles = vi.fn();
vi.mock("@/services/tauri-bridge", () => ({
  bridge: {
    searchFiles: (q: string) => searchFiles(q),
    filesSnapshot: async () => null,
    revealFile: async () => ({ tool: "file.reveal", status: "success", message: "ok" }),
    openFile: async () => ({ tool: "file.reveal", status: "success", message: "ok" }),
  },
}));

const { useFilesStore } = await import("@/stores/files");

const hit = (id: string, name: string): FileHit => ({
  id,
  name,
  path: `D:\\测试\\${name}`,
  extension: "txt",
  modifiedAt: 0,
  kind: "file",
  demo: false,
});

const snap = (revision: number, hits: FileHit[], extra: Partial<SearchSnapshot> = {}): SearchSnapshot => ({
  requestId: `req-${revision}`,
  revision,
  query: "会议",
  hits,
  at: 0,
  demo: false,
  ...extra,
});

describe("files store 快照版本控制", () => {
  beforeEach(() => {
    setActivePinia(createPinia());
    searchFiles.mockReset();
  });

  it("丢弃 revision 更小的迟到快照", () => {
    const store = useFilesStore();
    store.applySnapshot(snap(2, [hit("b", "新结果.txt")]));
    // 慢搜索（rev 1）后返回，不能把界面改回旧结果
    store.applySnapshot(snap(1, [hit("a", "旧结果.txt")]));
    expect(store.count).toBe(1);
    expect(store.results[0].name).toBe("新结果.txt");
    expect(store.revision).toBe(2);
  });

  it("相同 revision 只应用一次，不重复刷新", () => {
    const store = useFilesStore();
    store.applySnapshot(snap(3, [hit("a", "结果.txt")]));
    store.select("a");
    store.applySnapshot(snap(3, []));
    expect(store.count).toBe(1);
    expect(store.selectedId).toBe("a");
  });

  it("revision 缺失时用 requestId 去重", () => {
    const store = useFilesStore();
    store.applySnapshot(snap(0, [hit("a", "结果.txt")]));
    store.applySnapshot(snap(0, [hit("a", "结果.txt")]));
    expect(store.revision).toBe(0);
    expect(store.count).toBe(1);

    store.applySnapshot({ ...snap(0, [hit("b", "另一个.txt")]), requestId: "req-other" });
    expect(store.results[0].name).toBe("另一个.txt");
  });

  it("搜索失败显示错误原文，而不是当成没有匹配", () => {
    const store = useFilesStore();
    store.applySnapshot(snap(4, [], { error: "未找到 es.exe" }));
    expect(store.count).toBe(0);
    expect(store.lastMessage).toContain("未找到 es.exe");
    expect(store.lastMessage).not.toContain("没有找到匹配");
  });

  it("候选级元数据失败显示部分成功摘要和可展开 issue 数据", () => {
    const store = useFilesStore();
    const issue = {
      path: "\\\\offline\\share\\stale.txt",
      code: "metadata_unavailable",
      reason: "网络路径不可用",
    };
    store.applySnapshot(snap(5, [hit("ok", "已验证.txt")], { partial: true, issues: [issue] }));
    expect(store.count).toBe(1);
    expect(store.partial).toBe(true);
    expect(store.lastMessage).toContain("1 个路径未验证");
    expect(store.issues).toEqual([issue]);
  });

  it("后端标记 stale 的命令直返不会覆盖当前结果", () => {
    const store = useFilesStore();
    store.applySnapshot(snap(2, [hit("b", "新结果.txt")]));
    store.applySnapshot(snap(1, [hit("a", "旧结果.txt")], { stale: true }));
    expect(store.results[0].name).toBe("新结果.txt");
    expect(store.revision).toBe(2);
  });

  it("真零命中与失败可区分", () => {
    const store = useFilesStore();
    store.applySnapshot(snap(5, []));
    expect(store.lastMessage).toContain("没有找到匹配");
  });
});

describe("files store 请求乱序", () => {
  beforeEach(() => {
    setActivePinia(createPinia());
    searchFiles.mockReset();
  });

  it("先发起但后返回的搜索不会覆盖最新一次", async () => {
    const store = useFilesStore();

    let releaseSlow: (s: SearchSnapshot) => void = () => {};
    searchFiles.mockImplementationOnce(
      () => new Promise<SearchSnapshot>((resolve) => (releaseSlow = resolve)),
    );
    const slow = store.search("慢查询");

    searchFiles.mockResolvedValueOnce(snap(2, [hit("b", "最新结果.txt")]));
    await store.search("快查询");

    // 慢查询此刻才返回，必须被丢弃
    releaseSlow(snap(1, [hit("a", "慢结果.txt")]));
    await slow;

    expect(store.results[0].name).toBe("最新结果.txt");
    expect(store.searching).toBe(false);
  });
});

describe("assistant 工具结果与界面快照同源", () => {
  beforeEach(() => {
    setActivePinia(createPinia());
    searchFiles.mockReset();
  });

  it("带 kind 的负载仍受 revision 保护", () => {
    const store = useFilesStore();
    store.applySnapshot(snap(7, [hit("new", "新结果.txt")]));

    // 慢搜索带着自己那份快照回来：不能把界面退回旧结果
    const applied = store.applyToolData({ kind: "file_search", snapshot: snap(6, [hit("old", "旧结果.txt")]) });
    expect(applied).toBe(true);
    expect(store.results[0].name).toBe("新结果.txt");
    expect(store.revision).toBe(7);
  });

  it("预览模式的裸数组被包成快照，而不是绕过版本判定", () => {
    const store = useFilesStore();
    const applied = store.applyToolData([{ ...hit("demo", "演示文件.txt"), demo: true }], "演示查询");

    expect(applied).toBe(true);
    expect(store.count).toBe(1);
    expect(store.hasDemo).toBe(true);
    expect(store.query).toBe("演示查询");
    // revision=0 的本地快照不会抬高 revision，后续真实搜索仍能接管
    expect(store.revision).toBe(0);
    store.applySnapshot(snap(1, [hit("real", "真实结果.txt")]));
    expect(store.results[0].name).toBe("真实结果.txt");
  });

  it("非文件负载不影响结果列表", () => {
    const store = useFilesStore();
    store.applySnapshot(snap(2, [hit("a", "结果.txt")]));
    expect(store.applyToolData({ tool: "music.pause" }, "暂停")).toBe(false);
    expect(store.applyToolData(undefined)).toBe(false);
    expect(store.count).toBe(1);
  });
});
