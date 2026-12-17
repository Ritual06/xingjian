import { describe, expect, it } from "vitest";
import { angularSpeed, eccentricity, makeGalaxy, starAt } from "@/components/stage/galaxy";

/** 可复现的伪随机数（线性同余） */
function seeded(seed: number) {
  let s = seed >>> 0;
  return () => {
    s = (s * 1664525 + 1013904223) >>> 0;
    return s / 2 ** 32;
  };
}

describe("星盘星系的粒子模型", () => {
  it("差速旋转：内圈角速度大于外圈", () => {
    expect(angularSpeed(0.1, 46)).toBeGreaterThan(angularSpeed(0.5, 46));
    expect(angularSpeed(0.5, 46)).toBeGreaterThan(angularSpeed(1, 46));
    // 半径 0.5 处一圈正好是设定的周期
    expect((2 * Math.PI) / angularSpeed(0.5, 46)).toBeCloseTo(46, 6);
  });

  it("椭圆扁度在合理范围内，中段最扁", () => {
    for (let r = 0; r <= 1; r += 0.05) {
      const e = eccentricity(r);
      expect(e).toBeGreaterThanOrEqual(0.55);
      expect(e).toBeLessThanOrEqual(0.88);
    }
    expect(eccentricity(0.6)).toBeLessThan(eccentricity(0.1));
    expect(eccentricity(0.6)).toBeLessThan(eccentricity(1));
  });

  it("星都在星系半径以内，且随时间真的在动", () => {
    const stars = makeGalaxy(seeded(7));
    expect(stars).toHaveLength(4500);
    for (const s of stars) {
      expect(s.a).toBeGreaterThanOrEqual(0);
      expect(s.a).toBeLessThanOrEqual(1);
      const p = starAt(s, 12.5, 0.3);
      expect(Math.hypot(p.x, p.y)).toBeLessThanOrEqual(s.a + 1e-9);
    }
    const s = stars[0];
    const p0 = starAt(s, 0, 0);
    const p1 = starAt(s, 3, 0);
    expect(Math.hypot(p1.x - p0.x, p1.y - p0.y)).toBeGreaterThan(0);
  });

  it("远心点附近星更密（旋臂由此而来）", () => {
    // 同一条轨道上均匀取平近点角，落在远心点 ±30° 内的比例应高于均匀分布的 1/3
    const s = { a: 0.5, e: 0.6, tilt: 0, phase: 0, omega: 1, size: 1, alpha: 1, hue: 1 as const };
    let near = 0;
    const N = 3600;
    for (let i = 0; i < N; i++) {
      const p = starAt({ ...s, phase: (i / N) * 2 * Math.PI }, 0, 0);
      const ang = Math.abs(Math.atan2(p.y / s.e, p.x));
      if (ang < Math.PI / 6 || ang > (5 * Math.PI) / 6) near++;
    }
    expect(near / N).toBeGreaterThan(0.45);
  });

  it("同一个种子生成同一个星系", () => {
    expect(makeGalaxy(seeded(3))).toEqual(makeGalaxy(seeded(3)));
  });
});
