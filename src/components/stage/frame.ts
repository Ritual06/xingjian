/**
 * 画框式星盘的几何（纯函数，便于单测）。
 *
 * 数据来自 scripts/build_frame2_art.py 对 GPT 圆框素材的实测（frame-geometry.json，页面像素）：
 * 外沿圆与内孔圆不同心——左半圈框带宽（放钮的月牙形轨道）、右半圈窄，所以内孔圆心比外沿圆心偏右约 19 px。
 *
 * 坐标系：原点 = 内孔圆心（盘面、银河、指针、星座都以它为中心），屏幕方向（y 向下，角度顺时针为正）。
 * 桌宠靠右时宽轨道朝左（露出的一侧）；靠左时整框左右镜像，宽轨道朝右。
 */
import geo from "./frame-geometry.json";

export type Side = "right" | "left";

export const FRAME = {
  /** 外沿半径 */
  R: geo.ring.outer[2],
  /** 内孔半径（盘面半径） */
  faceR: geo.ring.inner[2],
  /** 圆框图在页面上的边长 */
  size: geo.ring.size,
  /** 内孔圆心在圆框图里的位置 */
  inner: { x: geo.ring.inner[0], y: geo.ring.inner[1] },
  top: geo.top,
  bottom: geo.bottom,
};

/** 外沿圆心相对原点（内孔圆心）的偏移；靠左时左右镜像 */
export function outerOffset(side: Side): { x: number; y: number } {
  const dx = geo.ring.outer[0] - geo.ring.inner[0];
  const dy = geo.ring.outer[1] - geo.ring.inner[1];
  return { x: side === "right" ? dx : -dx, y: dy };
}

/** 圆框图的摆放（left/top 相对原点）；靠左时图片要水平翻转，内孔在图里的 x 也随之镜像 */
export function ringBox(side: Side): { left: number; top: number; flip: boolean } {
  const ix = side === "right" ? FRAME.inner.x : FRAME.size - FRAME.inner.x;
  return { left: -ix, top: -FRAME.inner.y, flip: side === "left" };
}

/** 沿屏幕角度 deg 从原点出发，碰到外沿的距离 */
export function outerDistance(deg: number, side: Side): number {
  const o = outerOffset(side);
  const ux = Math.cos((deg * Math.PI) / 180);
  const uy = Math.sin((deg * Math.PI) / 180);
  // 解 |t·u − o| = R：t² − 2t(u·o) + |o|² − R² = 0，取正根
  const b = ux * o.x + uy * o.y;
  return b + Math.sqrt(b * b - (o.x * o.x + o.y * o.y) + FRAME.R * FRAME.R);
}

/** 框带在 deg 方向上的中线半径（内孔边与外沿的正中）——钮就排在这条线上 */
export function bandMid(deg: number, side: Side): number {
  return (FRAME.faceR + outerDistance(deg, side)) / 2;
}

/** 框带在 deg 方向上的宽度 */
export function bandWidth(deg: number, side: Side): number {
  return outerDistance(deg, side) - FRAME.faceR;
}

/**
 * 顶部 / 底部饰件的摆放：蓝宝石锚点对准外沿圆心的正上方 / 正下方。
 * 顶部宝石压在外沿上；底部宝石往里收 40 px，坠子从框外垂下（照效果图）。
 */
export function ornamentBox(which: "top" | "bottom", side: Side): { left: number; top: number; w: number; h: number } {
  const o = outerOffset(side);
  const m = FRAME[which];
  const gemY = which === "top" ? o.y - FRAME.R : o.y + FRAME.R - 40;
  return { left: o.x - m.anchor[0], top: gemY - m.anchor[1], w: m.w, h: m.h };
}
