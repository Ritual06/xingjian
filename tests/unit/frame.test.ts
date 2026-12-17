import { describe, expect, it } from "vitest";
import { FRAME, bandMid, bandWidth, ornamentBox, outerDistance, outerOffset, ringBox } from "@/components/stage/frame";

describe("画框式星盘的几何", () => {
  it("实测数据合理：内孔小于外沿，内孔圆心偏向窄的一侧", () => {
    expect(FRAME.faceR).toBeLessThan(FRAME.R);
    expect(outerOffset("right").x).toBeLessThan(0); // 外沿圆心在内孔圆心左边 → 左半圈宽
    expect(outerOffset("left").x).toBeGreaterThan(0);
  });

  it("外沿距离：在任何方向上都确实落在外沿圆上", () => {
    for (const side of ["right", "left"] as const) {
      const o = outerOffset(side);
      for (let deg = 0; deg < 360; deg += 15) {
        const t = outerDistance(deg, side);
        const x = Math.cos((deg * Math.PI) / 180) * t;
        const y = Math.sin((deg * Math.PI) / 180) * t;
        expect(Math.hypot(x - o.x, y - o.y)).toBeCloseTo(FRAME.R, 6);
      }
    }
  });

  it("宽轨道朝露出的一侧，且宽到放得下 66 px 的钮", () => {
    expect(bandWidth(180, "right")).toBeGreaterThan(bandWidth(0, "right"));
    expect(bandWidth(0, "left")).toBeGreaterThan(bandWidth(180, "left"));
    expect(bandWidth(180, "right")).toBeGreaterThan(60);
    expect(bandMid(180, "right")).toBeGreaterThan(FRAME.faceR);
  });

  it("镜像：靠左时圆框图翻转，内孔仍在原点", () => {
    const r = ringBox("right");
    const l = ringBox("left");
    expect(r.flip).toBe(false);
    expect(l.flip).toBe(true);
    expect(-r.left + -l.left).toBeCloseTo(FRAME.size, 6);
  });

  it("上下饰件的宝石锚点都对准外沿圆心的竖直中轴", () => {
    for (const side of ["right", "left"] as const) {
      const o = outerOffset(side);
      for (const which of ["top", "bottom"] as const) {
        const b = ornamentBox(which, side);
        expect(b.left + FRAME[which].anchor[0]).toBeCloseTo(o.x, 6);
      }
    }
  });
});
