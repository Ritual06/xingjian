import { defineStore } from "pinia";
import type { FileHit, FileSearchData, SearchIssue, SearchSnapshot } from "@/types/files";
import type { ToolResult } from "@/types/assistant";
import { bridge } from "@/services/tauri-bridge";

const describe = (e: unknown): string => (e instanceof Error ? e.message : String(e));

const isFileSearchData = (value: unknown): value is FileSearchData => {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const payload = value as Partial<FileSearchData>;
  return payload.kind === "file_search" && Boolean(payload.snapshot);
};

/** 本地合成快照（预览/mock）的去重序号，独立于面板搜索的 searchSeq */
let localSeq = 0;

export const useFilesStore = defineStore("files", {
  state: () => ({
    query: "",
    results: [] as FileHit[],
    issues: [] as SearchIssue[],
    partial: false,
    searching: false,
    selectedId: "" as string,
    lastMessage: "" as string,
    requestId: "" as string,
    /** 已应用快照的后端序号；只接受更大的序号 */
    revision: 0,
    /** 本窗口发起的搜索批次号，用于丢弃乱序返回的响应 */
    searchSeq: 0,
  }),

  getters: {
    count(state): number {
      return state.results.length;
    },
    selected(state): FileHit | undefined {
      return state.results.find((f) => f.id === state.selectedId);
    },
    hasDemo(state): boolean {
      return state.results.some((f) => f.demo);
    },
    hasError(state): boolean {
      return Boolean(state.lastMessage) && state.results.length === 0;
    },
  },

  actions: {
    setResults(hits: FileHit[], query = "") {
      this.results = hits;
      this.issues = [];
      this.partial = false;
      this.query = query;
      this.selectedId = hits[0]?.id ?? "";
      this.lastMessage = hits.length ? "" : "没有找到匹配的文件，可以换个关键词或放宽条件。";
    },

    /**
     * 接收其他窗口/Rust 广播的搜索快照。
     *
     * 两个判据各管一件事：
     * - revision 更大才应用 → 慢搜索 A 后返回，不会覆盖后发起的 B；
     * - requestId 只用于 revision 缺失（旧版本 / 预览 mock）时的去重。
     */
    applySnapshot(snap: SearchSnapshot) {
      if (snap.stale) return;
      const rev = Number.isFinite(snap.revision) ? Number(snap.revision) : 0;

      if (rev > 0) {
        if (rev <= this.revision) return;
        this.revision = rev;
      } else if (snap.requestId && snap.requestId === this.requestId) {
        return;
      }

      this.requestId = snap.requestId || this.requestId;

      const hits = snap.hits ?? [];
      const error = (snap.error ?? "").trim();
      this.results = hits;
      this.issues = snap.issues ?? [];
      this.partial = Boolean(snap.partial || this.issues.length);
      this.query = snap.query ?? "";
      this.selectedId = hits[0]?.id ?? "";

      if (error) this.lastMessage = `搜索失败：${error}`;
      else if (this.partial) {
        this.lastMessage = `部分结果：${hits.length} 个候选已验证，${this.issues.length} 个路径未验证。`;
      }
      else if (hits.length) this.lastMessage = "";
      else this.lastMessage = "没有找到匹配的文件，可以换个关键词或放宽条件。";
    },

    select(id: string) {
      this.selectedId = id;
    },

    /**
     * 应用一次工具结果里的文件搜索数据，返回是否有可展示的结果集。
     *
     * 新后端返回 `{ kind: "file_search", snapshot }`；预览/mock 仍可能返回裸数组。
     * 两种情况都转成快照后再进 `applySnapshot`，所以 assistant 面板的结果
     * 也受 revision 保护，不会把旧请求的 ID 塞进界面（旧实现直接 setResults）。
     */
    applyToolData(data: unknown, fallbackQuery = ""): boolean {
      if (isFileSearchData(data)) {
        this.applySnapshot(data.snapshot);
        return true;
      }
      if (Array.isArray(data)) {
        const hits = data as FileHit[];
        this.applySnapshot({
          requestId: `local-${Date.now()}-${++localSeq}`,
          revision: 0,
          query: fallbackQuery,
          hits,
          at: Date.now(),
          demo: hits.some((h) => h.demo),
        });
        return true;
      }
      return false;
    },

    /** 文件面板手动搜索：只有最后一次发起的那次可以成为当前结果 */    async search(query: string) {
      const mySeq = ++this.searchSeq;
      this.searching = true;
      this.query = query;
      this.lastMessage = "";
      this.issues = [];
      this.partial = false;
      try {
        const snap = await bridge.searchFiles(query);
        if (mySeq !== this.searchSeq) return; // 已有更新的搜索，丢弃本次响应
        this.applySnapshot(snap);
      } catch (e) {
        if (mySeq !== this.searchSeq) return;
        // 真实环境下失败必须显示失败，不能退回演示结果
        this.results = [];
        this.selectedId = "";
        this.lastMessage = `搜索失败：${describe(e)}`;
      } finally {
        if (mySeq === this.searchSeq) this.searching = false;
      }
    },

    async reveal(id: string): Promise<ToolResult> {
      this.selectedId = id;
      const r = await bridge.revealFile(id);
      this.lastMessage = r.message;
      return r;
    },

    async open(id: string): Promise<ToolResult> {
      this.selectedId = id;
      const r = await bridge.openFile(id);
      this.lastMessage = r.message;
      return r;
    },

    clear() {
      this.results = [];
      this.query = "";
      this.selectedId = "";
      this.lastMessage = "";
      this.issues = [];
      this.partial = false;
    },
  },
});
