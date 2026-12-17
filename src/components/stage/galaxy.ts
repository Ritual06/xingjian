/**
 * 旋涡星系的粒子模型（开发版原型用，纯函数，便于单测）。
 *
 * 用的是「密度波」做法：每颗星沿一条椭圆轨道运行，椭圆的朝向随半径递增地扭转；
 * 星在远心点附近走得慢、停得久（相位按 φ = M − k/2·sin2M 修正，类似开普勒方程），
 * 于是各条椭圆的远心点连起来就挤出两条旋臂。关键在于：
 *   - 星自己在跑（内圈角速度大、外圈小，平坦转动曲线 ω ∝ 1/r），不是整张图转圈；
 *   - 旋臂是「图样」，只随很慢的图样速度转，星会穿过旋臂——这正是真实星系的样子。
 *
 * 参数是离线渲染几组对比后定的（开发日志 R1 第五轮）：扭转 4.4、减速 0.8、中段扁度 0.55。
 */

export type GalaxyStar = {
  /** 轨道半长轴（0..1，星系半径为 1） */
  a: number;
  /** 半短轴与半长轴之比 */
  e: number;
  /** 轨道朝向（随半径扭转） */
  tilt: number;
  /** 平近点角的初值 */
  phase: number;
  /** 角速度（弧度/秒） */
  omega: number;
  /** 画多大（像素，未乘 DPR）；尘埃是大而淡的光斑 */
  size: number;
  /** 不透明度 0..1 */
  alpha: number;
  /** 颜色桶：0 核心暖金、1 薰衣草、2 蓝白、3 粉色电离区、4 尘埃 */
  hue: 0 | 1 | 2 | 3 | 4;
};

export type GalaxyOptions = {
  stars: number;
  dust: number;
  /** 盘的指数标长 */
  scale: number;
  /** 核球星的比例 */
  bulge: number;
  /** 旋臂扭转量：半径从 0 到 1，椭圆朝向转过多少弧度 */
  twist: number;
  /** 远心点减速强度 0..1（越大旋臂越清楚） */
  crowd: number;
  /** 半径 0.5 处转一圈要多少秒 */
  periodAtHalf: number;
};

export const GALAXY_DEFAULTS: GalaxyOptions = {
  stars: 4000,
  dust: 500,
  scale: 0.32,
  bulge: 0.12,
  twist: 4.4,
  crowd: 0.8,
  periodAtHalf: 46,
};

/** 平坦转动曲线：线速度近似恒定，角速度 ∝ 1/(r+软化) */
export function angularSpeed(r: number, periodAtHalf: number): number {
  const soft = 0.06;
  const v0 = ((2 * Math.PI) / periodAtHalf) * (0.5 + soft);
  return v0 / (r + soft);
}

/** 椭圆扁度：核心近圆，中段最扁（旋臂最清楚），外缘略回圆 */
export function eccentricity(r: number): number {
  if (r < 0.12) return 0.88;
  if (r < 0.6) return 0.88 - (0.33 * (r - 0.12)) / 0.48;
  return 0.55 + (0.15 * (r - 0.6)) / 0.4;
}

export function makeGalaxy(rand: () => number = Math.random, o: GalaxyOptions = GALAXY_DEFAULTS): GalaxyStar[] {
  const out: GalaxyStar[] = [];
  const disk = () => {
    // 指数盘；超出半径就重抽，不截断（截断会在外缘堆出一圈假环）
    for (;;) {
      const r = 0.04 - Math.log(1 - rand() * 0.999) * o.scale;
      if (r <= 1) return r;
    }
  };
  const base = (r: number) => ({
    a: r,
    e: eccentricity(r),
    tilt: r * o.twist,
    phase: rand() * Math.PI * 2,
    omega: angularSpeed(r, o.periodAtHalf),
  });
  for (let i = 0; i < o.stars; i++) {
    const bulge = rand() < o.bulge;
    const r = bulge ? Math.min(0.2, Math.abs(gauss(rand)) * 0.07) : disk();
    const roll = rand();
    const hue: GalaxyStar["hue"] = bulge || r < 0.14 ? 0 : roll < 0.04 ? 3 : roll < 0.55 ? 1 : 2;
    const bright = rand() < 0.05;
    out.push({
      ...base(r),
      size: bright ? 1.6 + rand() * 0.8 : 0.7 + rand() * 0.7,
      alpha: bright ? 0.85 + rand() * 0.15 : (bulge ? 0.35 : 0.25) + rand() * 0.5,
      hue,
    });
  }
  for (let i = 0; i < o.dust; i++) {
    const r = 0.12 + rand() * 0.8;
    out.push({ ...base(r), size: 6 + rand() * 10, alpha: 0.05 + rand() * 0.06, hue: 4 });
  }
  return out;
}

/**
 * 某一时刻一颗星在星系平面上的位置（未投影，单位与半径相同）。
 * `pattern` 是旋臂图样的整体转角（随时间极慢地增长）；`crowd` 是远心点减速强度。
 */
export function starAt(s: GalaxyStar, t: number, pattern: number, crowd = GALAXY_DEFAULTS.crowd): { x: number; y: number } {
  const m = s.phase + s.omega * t;
  const phi = m - (crowd / 2) * Math.sin(2 * m);
  const ex = s.a * Math.cos(phi);
  const ey = s.a * s.e * Math.sin(phi);
  const rot = s.tilt + pattern;
  const c = Math.cos(rot);
  const sn = Math.sin(rot);
  return { x: ex * c - ey * sn, y: ex * sn + ey * c };
}

function gauss(rand: () => number): number {
  // Box–Muller，取一个
  const u = Math.max(1e-9, rand());
  return Math.sqrt(-2 * Math.log(u)) * Math.cos(2 * Math.PI * rand());
}
