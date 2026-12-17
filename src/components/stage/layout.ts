/**
 * 舞台里的摆放规则（纯函数，便于单测）。
 *
 * 坐标系：舞台窗口左上角为原点，单位逻辑像素（= 页面 CSS px）。
 * 桌宠的「位置」指人物外框的左上角；外框尺寸 = 立绘原始尺寸 × 桌宠缩放。
 */
import type { FileHit } from "@/types/files";

/** 立绘在缩放 1.0 时的显示尺寸 */
export const PET_W = 263;
export const PET_H = 500;

/** 默认位置离舞台右缘 / 下缘的距离 */
const DEFAULT_GAP_X = 70;
const DEFAULT_GAP_Y = 8;
/** 对话框底边比桌宠脚底高出多少 */
const DIALOG_LIFT = 116;
/** 对话框与桌宠之间的缝 */
const DIALOG_GAP = 3;
/** 浮层离舞台边缘至少留多少 */
const EDGE = 8;
/** 估计的对话框最小可用高度：底边再高就顶出舞台上缘了 */
const DIALOG_ROOM = 440;

export type Side = "right" | "left";
export interface Size {
  w: number;
  h: number;
}
export interface Point {
  x: number;
  y: number;
}

const clamp = (v: number, lo: number, hi: number) => Math.min(Math.max(v, lo), Math.max(lo, hi));

/** 默认位置：舞台右下角 */
export function defaultPetPosition(stage: Size, pet: Size): Point {
  return { x: stage.w - DEFAULT_GAP_X - pet.w, y: stage.h - DEFAULT_GAP_Y - pet.h };
}

/** 人物外框整个留在舞台里；舞台比人物还小时贴左上角 */
export function clampPetPosition(p: Point, stage: Size, pet: Size): Point {
  return { x: clamp(p.x, 0, stage.w - pet.w), y: clamp(p.y, 0, stage.h - pet.h) };
}

/** 桌宠中线过了舞台中线算在右侧（浮层朝左展开），否则在左侧 */
export function sideOf(petX: number, petW: number, stageW: number): Side {
  return petX + petW / 2 > stageW / 2 ? "right" : "left";
}

/**
 * 对话框（以及唱片挂件）贴在桌宠内侧的锚定：返回用哪条边定位、离那条边多远、底边离舞台下缘多远。
 * 桌宠在右侧时用 `right` 定位（对话框右缘贴着桌宠左缘），在左侧时用 `left`；
 * 两种情况都保证整个浮层留在舞台里。靠下对齐：内容变多时往上长。
 */
export function dialogAnchor(
  pet: Point,
  petSize: Size,
  stage: Size,
  side: Side,
  dialogW: number,
): { edge: "left" | "right"; inset: number; bottom: number } {
  const room = stage.w - dialogW - EDGE;
  const inset =
    side === "right"
      ? clamp(stage.w - pet.x + DIALOG_GAP, EDGE, room)
      : clamp(pet.x + petSize.w + DIALOG_GAP, EDGE, room);
  const bottom = clamp(stage.h - (pet.y + petSize.h) + DIALOG_LIFT, 12, stage.h - DIALOG_ROOM);
  return { edge: side, inset, bottom };
}

/** 完整路径里去掉文件名，只留所在文件夹 */
export function parentDir(path: string, name: string): string {
  if (name && path.endsWith(name)) {
    const dir = path.slice(0, path.length - name.length).replace(/[\\/]+$/, "");
    // 盘符根目录保留反斜杠：`C:` 单独写会被当成「C 盘当前目录」
    return /^[A-Za-z]:$/.test(dir) ? `${dir}\\` : dir;
  }
  return path;
}

export function fileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 ** 2) return `${Math.round(bytes / 1024)} KB`;
  if (bytes < 1024 ** 3) return `${(bytes / 1024 ** 2).toFixed(1)} MB`;
  return `${(bytes / 1024 ** 3).toFixed(1)} GB`;
}

/** 票据右端那一小行：修改日期 · 大小。读不到的就不写，不拿 1970 年充数 */
export function fileMeta(hit: Pick<FileHit, "modifiedAt" | "sizeBytes" | "kind">, now = new Date()): string {
  const parts: string[] = [];
  if (hit.modifiedAt != null && hit.modifiedAt > 0) {
    const d = new Date(hit.modifiedAt);
    const md = `${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
    parts.push(d.getFullYear() === now.getFullYear() ? md : `${d.getFullYear()}-${md}`);
  }
  if (hit.kind === "folder") parts.push("文件夹");
  else if (hit.sizeBytes != null) parts.push(fileSize(hit.sizeBytes));
  return parts.join(" · ");
}
