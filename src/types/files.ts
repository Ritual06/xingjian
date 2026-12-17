/** 文件搜索结果 — 方案第 10 阶段 */

export interface FileHit {
  /** 内部临时结果 ID，file.reveal 只能引用它，模型不能凭想象输出路径 */
  id: string;
  name: string;
  /** 完整真实路径 */
  path: string;
  extension: string;
  /** 未能读取时为空；不以 Unix epoch 伪装成真实修改时间。 */
  modifiedAt?: number | null;
  sizeBytes?: number;
  kind: "file" | "folder";
  /** 演示数据标记 */
  demo?: boolean;
}

export interface SearchIssue {
  /** Everything 返回的候选路径；仅用于解释未验证原因，不是可执行的可信 ID。 */
  path: string;
  code: string;
  reason: string;
}

export interface FileQuery {
  query: string;
  extension?: string;
  modifiedAfter?: number;
  limit?: number;
}

/** 最近一次搜索的快照：独立结果窗口启动时用它补齐数据 */
export interface SearchSnapshot {
  /** 哪一次请求，仅用于日志与证据追溯 */
  requestId: string;
  /**
   * 后端单调递增序号，在搜索**开始**时分配。
   * UI 只接受 revision 更大的快照，因此慢返回的旧搜索不会覆盖新搜索。
   * 0 表示旧版本后端或预览 mock，此时退回 requestId 去重。
   */
  revision: number;
  query: string;
  hits: FileHit[];
  partial?: boolean;
  issues?: SearchIssue[];
  /** 旧请求已被更新搜索取代；所有窗口收到直返时都应忽略。 */
  stale?: boolean;
  /** Unix 毫秒 */
  at: number;
  demo: boolean;
  /** 搜索本身失败的原因；有值时 hits 必为空，UI 要显示错误而不是「没有找到」 */
  error?: string;
}

/**
 * `file.search` 工具结果里的 data 负载。
 *
 * 带类型标识，前端不再猜「data 是不是数组」：拿到就交给
 * `files.applyToolData`，统一走 applySnapshot，不会绕过 revision。
 */
export interface FileSearchData {
  kind: "file_search";
  snapshot: SearchSnapshot;
}
