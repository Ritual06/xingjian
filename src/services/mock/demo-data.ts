import type { FileHit } from "@/types/files";
import type { TrackCandidate } from "@/types/music";

/**
 * 演示数据 — 浏览器预览与 Tauri「演示模式」共用。
 * 方案 2.4 / 4.4：任何非真实数据都必须带 demo 标记，不能伪装成真实 QQ 音乐曲库或真实磁盘文件。
 */

export const DEMO_FILES: FileHit[] = [
  {
    id: "demo-file-1",
    name: "人工智能数学基础报告.docx",
    path: "D:\\课程\\人工智能数学基础\\人工智能数学基础报告.docx",
    extension: "docx",
    modifiedAt: new Date("2026-10-28T16:20:00").getTime(),
    sizeBytes: 482_133,
    kind: "file",
    demo: true,
  },
  {
    id: "demo-file-2",
    name: "实验报告（Lab2）.pdf",
    path: "D:\\课程\\人工智能数学基础\\实验\\实验报告（Lab2）.pdf",
    extension: "pdf",
    modifiedAt: new Date("2026-10-26T09:41:00").getTime(),
    sizeBytes: 1_206_884,
    kind: "file",
    demo: true,
  },
  {
    id: "demo-file-3",
    name: "Lab4 报告.docx",
    path: "D:\\课程\\人工智能数学基础\\Lab4\\Lab4 报告.docx",
    extension: "docx",
    modifiedAt: new Date("2026-10-21T19:05:00").getTime(),
    sizeBytes: 331_204,
    kind: "file",
    demo: true,
  },
];

export const DEMO_TRACK: TrackCandidate = {
  sourcePlaylistId: "demo-liked",
  displayedIndex: 1,
  songmid: "demo0001",
  songid: 900001,
  title: "星海回声",
  artists: ["演示音源"],
  album: "Framework Demo",
  durationMs: 256_000,
  versionLabel: "Studio",
  playable: true,
};

/** 演示模式下的固定指令示例，用于 CommandPopup 的提示词 */
export const DEMO_HINTS = [
  "播放我喜欢的第一首",
  "暂停音乐",
  "下一首",
  "找人工智能数学基础报告",
  "打开下载文件夹",
  "音量调到 30",
];
