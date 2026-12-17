<script setup lang="ts">
/**
 * 星盘里的旋涡星系（开发版原型）：粒子沿各自的椭圆轨道差速运行，旋臂是密度波图样，
 * 不是一张图在转圈。模型见 galaxy.ts。
 *
 * - 30 fps 节流；页面不可见时停表；减少动态效果时只画一帧静态星系。
 * - 斜着看（压扁 + 倾转），像星盘上一枚嵌着的星云。
 */
import { onBeforeUnmount, onMounted, ref } from "vue";
import { makeGalaxy, starAt, type GalaxyStar } from "./galaxy";

const props = withDefaults(defineProps<{ size?: number; incline?: number; roll?: number }>(), {
  size: 150,
  incline: 0.55,
  roll: -22,
});

const canvas = ref<HTMLCanvasElement | null>(null);
let ctx: CanvasRenderingContext2D | null = null;
let stars: GalaxyStar[] = [];
let raf = 0;
let last = 0;
let t0 = 0;
let elapsed = 0;
let dpr = 1;
let still = false;
let motion: MediaQueryList | null = null;
let glow: HTMLCanvasElement | null = null;

const FRAME_MS = 1000 / 30;
/** 旋臂图样本身也极慢地转（远慢于星的轨道运动） */
const PATTERN_SPEED = 0.012;
/** 颜色桶：核心暖金、薰衣草、蓝白、粉色电离区、尘埃（偏紫的淡雾） */
const COLORS = ["255,232,184", "200,186,255", "222,232,255", "255,176,206", "120,104,230"];
/** 每种颜色一张预渲染的圆形光点（尘埃那张边缘更软），每帧只 drawImage，不逐颗建渐变 */
let sprites: HTMLCanvasElement[] = [];

function bakeSprites() {
  sprites = COLORS.map((rgb, i) => {
    const px = 32;
    const s = document.createElement("canvas");
    s.width = s.height = px;
    const c = s.getContext("2d")!;
    const g = c.createRadialGradient(px / 2, px / 2, 0, px / 2, px / 2, px / 2);
    if (i === 4) {
      g.addColorStop(0, `rgba(${rgb},1)`);
      g.addColorStop(1, `rgba(${rgb},0)`);
    } else {
      g.addColorStop(0, `rgba(${rgb},1)`);
      g.addColorStop(0.35, `rgba(${rgb},0.85)`);
      g.addColorStop(1, `rgba(${rgb},0)`);
    }
    c.fillStyle = g;
    c.fillRect(0, 0, px, px);
    return s;
  });
}

/** 核心光晕预先画好，每帧贴一次 */
function bakeGlow(px: number) {
  const g = document.createElement("canvas");
  g.width = g.height = Math.round(px * dpr);
  const c = g.getContext("2d");
  if (!c) return null;
  const m = g.width / 2;
  const grad = c.createRadialGradient(m, m, 0, m, m, m);
  grad.addColorStop(0, "rgba(255,240,205,0.95)");
  grad.addColorStop(0.18, "rgba(255,214,160,0.45)");
  grad.addColorStop(0.5, "rgba(170,150,240,0.12)");
  grad.addColorStop(1, "rgba(120,110,220,0)");
  c.fillStyle = grad;
  c.fillRect(0, 0, g.width, g.height);
  return g;
}

function draw(t: number) {
  const c = ctx;
  const el = canvas.value;
  if (!c || !el) return;
  const W = el.width;
  const half = W / 2;
  const R = half * 0.94;
  const cos = Math.cos((props.roll * Math.PI) / 180);
  const sin = Math.sin((props.roll * Math.PI) / 180);
  const pattern = t * PATTERN_SPEED;

  c.setTransform(1, 0, 0, 1, 0, 0);
  c.globalCompositeOperation = "source-over";
  c.clearRect(0, 0, W, W);
  c.globalCompositeOperation = "lighter";

  // 盘面的雾：先贴一层大而淡的光晕，再贴核心
  if (glow) {
    c.globalAlpha = 0.35;
    c.save();
    c.translate(half, half);
    c.rotate((props.roll * Math.PI) / 180);
    c.scale(1, props.incline);
    c.drawImage(glow, -R, -R, R * 2, R * 2);
    c.restore();
    // 核心光晕只给一半强度：核球星本身用「叠加」混合已经很亮，再满强度会亮成一团白
    c.globalAlpha = 0.5;
    const core = R * 0.42;
    c.drawImage(glow, half - core, half - core * 0.8, core * 2, core * 1.6);
  }

  // 先画尘埃（垫在下面），再画星；同色一批画，少切换状态
  for (const hue of [4, 1, 2, 3, 0]) {
    const sprite = sprites[hue];
    for (const s of stars) {
      if (s.hue !== hue) continue;
      const p = starAt(s, t, pattern);
      // 斜视：先压扁 y，再整体倾转
      const x = p.x * R;
      const y = p.y * R * props.incline;
      const sx = half + x * cos - y * sin;
      const sy = half + x * sin + y * cos;
      // 远离中心的星稍暗，边缘自然淡出；核球星挤在一处叠加，单颗压到 45%，免得核心过曝
      c.globalAlpha = s.alpha * (1 - Math.max(0, s.a - 0.75) * 2.2) * (hue === 0 ? 0.45 : 1);
      // 光点贴图的实心部分约占三分之一，星画成 size 的 3 倍大小才像 size 粗
      const d = (hue === 4 ? s.size : s.size * 3) * dpr;
      c.drawImage(sprite, sx - d / 2, sy - d / 2, d, d);
    }
  }
  c.globalAlpha = 1;
}

function loop(now: number) {
  raf = requestAnimationFrame(loop);
  if (now - last < FRAME_MS) return;
  last = now;
  elapsed = (now - t0) / 1000;
  draw(elapsed);
}

function start() {
  if (raf || still || document.hidden) return;
  // 接着上次的时间走，回到页面时星系不会跳
  t0 = performance.now() - elapsed * 1000;
  raf = requestAnimationFrame(loop);
}

function stop() {
  cancelAnimationFrame(raf);
  raf = 0;
}

function onVisibility() {
  if (document.hidden) stop();
  else start();
}

function readMotion() {
  still = Boolean(motion?.matches) || document.documentElement.classList.contains("calm");
  if (still) {
    stop();
    draw(elapsed);
  } else start();
}

onMounted(() => {
  const el = canvas.value;
  ctx = el?.getContext("2d") ?? null;
  if (!el || !ctx) return;
  dpr = Math.min(window.devicePixelRatio || 1, 2);
  el.width = el.height = Math.round(props.size * dpr);
  glow = bakeGlow(props.size);
  bakeSprites();
  stars = makeGalaxy();
  // 预先走一段时间，打开时就是成形的旋臂而不是刚撒下的点
  elapsed = 40;
  motion = window.matchMedia?.("(prefers-reduced-motion: reduce)") ?? null;
  motion?.addEventListener("change", readMotion);
  document.addEventListener("visibilitychange", onVisibility);
  draw(elapsed);
  readMotion();
});

onBeforeUnmount(() => {
  stop();
  motion?.removeEventListener("change", readMotion);
  document.removeEventListener("visibilitychange", onVisibility);
  ctx = null;
});
</script>

<template>
  <canvas ref="canvas" class="galaxy" :style="{ width: size + 'px', height: size + 'px' }" aria-hidden="true" />
</template>

<style scoped>
.galaxy {
  display: block;
  pointer-events: none;
}
</style>
