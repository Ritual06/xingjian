/** 运行环境判断，集中一处，避免 bridge / events 互相依赖形成循环 */

export function isTauri(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export type RunMode = "tauri" | "preview";

export const runMode: RunMode = isTauri() ? "tauri" : "preview";

/** 读取窗口类型：?window=main|pet；浏览器预览默认看舞台（铺一张壁纸当桌面） */
export function resolveWindowKind(): "main" | "pet" {
  const q = new URLSearchParams(window.location.search).get("window");
  if (q === "main" || q === "pet") return q;
  return isTauri() ? "main" : "pet";
}
