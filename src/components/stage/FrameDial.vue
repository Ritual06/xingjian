<script setup lang="ts">
/**
 * 画框式星盘，照用户选定的 GPT 效果图（assets/art-src/mock/frame-mockup.webp）搭：
 * 一圈蓝紫珐琅 + 金藤蔓的框带像画框一样衬在桌宠身后，六颗钮沿左侧弧排（按钮由页面画在前一层）。
 *
 * 圆框、上下饰件、空圆钮是 GPT 单独出的素材，由 scripts/build_frame2_art.py 实测几何后摆放（frame.ts）。
 *
 * 自下而上：夜空盘面 → 银河（粒子差速旋转，核心偏向露出的一侧）→ 闪星、流星、逐星点亮的星座
 *   → 指针（停在钮上就指向它，否则缓慢自转）→ 框带 → 上下冠饰。
 */
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import GalaxyCanvas from "./GalaxyCanvas.vue";
import { SHAPES } from "./constellations";
import { FRAME, ornamentBox, outerOffset, ringBox } from "./frame";

const props = defineProps<{
  side: "right" | "left";
  /** 鼠标停着的钮的方向（屏幕角度，y 向下顺时针为正）；null 时指针缓慢自转 */
  aim: number | null;
  /** 抽屉开着：银河淡一些 */
  plain?: boolean;
}>();

/**
 * 尺寸（px）：原点 = 圆框内孔圆心（盘面中心）。圆框是 GPT 第二批素材，左半圈宽、右半圈窄，
 * 外沿圆心与内孔圆心不同心，几何全部来自 frame.ts（脚本实测）。
 */
const FRAME_R = FRAME.R;
const FACE_R = FRAME.faceR;
const outer = computed(() => outerOffset(props.side));
const ring = computed(() => ringBox(props.side));
const topBox = computed(() => ornamentBox("top", props.side));
const bottomBox = computed(() => ornamentBox("bottom", props.side));

/** SVG 用 viewBox 单位（1 单位 = 1 px），范围覆盖整个盘面 */
const VB = 260;

const rand = (a: number, b: number) => a + Math.random() * (b - a);
/** 屏幕角度（y 向下）→ 坐标 */
const at = (deg: number, r: number) => ({ x: Math.cos((deg * Math.PI) / 180) * r, y: Math.sin((deg * Math.PI) / 180) * r });
/** 露出来的那一侧：桌宠靠右时盘的左半边 */
const exposed = (x: number) => (props.side === "right" ? x < -10 : x > 10);
/** 星座不能碰到圆框内缘（钮排在框带上，不伸进盘面） */
const BUTTON_INNER = FACE_R - 12;

/**
 * 立绘遮挡：按立绘 PNG 的真实轮廓判断某点会不会被她挡住，而不是一刀切「只许在她左边」——
 * 这样她头顶左上、发梢外侧这些空当也能出星座。
 * 立绘在页面上 263×500，中线在盘心外侧 90 px（靠右时在右、靠左时在左；立绘本身不镜像），
 * 上缘在盘心上方 200 px（桌宠底边离桌面 44、盘心在胸口：离底 44 + 500×0.6）。
 * 余量 7 px：盖住她 ±6 px 的上下漂浮，以及星点自身的光晕。
 */
const PET_W = 263;
const PET_H = 500;
const PET_TOP = -200;
const PET_MARGIN = 7;
let petAlpha: Uint8ClampedArray | null = null;

function loadPetMask() {
  const img = new Image();
  img.onload = () => {
    const c = document.createElement("canvas");
    c.width = PET_W;
    c.height = PET_H;
    const g = c.getContext("2d", { willReadFrequently: true });
    if (!g) return;
    g.drawImage(img, 0, 0, PET_W, PET_H);
    petAlpha = g.getImageData(0, 0, PET_W, PET_H).data;
  };
  img.src = "/assets/character.png";
}

function petAlphaAt(x: number, y: number): number {
  if (!petAlpha) return 0;
  const left = (props.side === "right" ? 90 : -90) - PET_W / 2;
  const u = Math.round(x - left);
  const v = Math.round(y - PET_TOP);
  if (u < 0 || v < 0 || u >= PET_W || v >= PET_H) return 0;
  return petAlpha[(v * PET_W + u) * 4 + 3];
}

/** 这一点（连同余量一圈）会不会被立绘挡住；立绘还没读进来时退回旧规则：只许在她外侧 30 px 以外 */
function hiddenByPet(x: number, y: number): boolean {
  if (!petAlpha) return props.side === "right" ? x > -30 : x < 30;
  const m = PET_MARGIN;
  for (const [dx, dy] of [[0, 0], [m, 0], [-m, 0], [0, m], [0, -m], [m, m], [m, -m], [-m, m], [-m, -m]]) {
    if (petAlphaAt(x + dx, y + dy) > 30) return true;
  }
  return false;
}

/** 银河：画布比盘面略大，核心往露出的一侧挪 45 px（效果图里银河核心在人物左边），按盘面裁圆 */
const GALAXY_PX = 330;
const galaxyShift = computed(() => (props.side === "right" ? -45 : 45));
const galaxyStyle = computed(() => ({
  left: galaxyShift.value - GALAXY_PX / 2 + "px",
  top: -GALAXY_PX / 2 + "px",
  clipPath: `circle(${FACE_R - 2}px at ${GALAXY_PX / 2 - galaxyShift.value}px 50%)`,
}));
const CORE_R = 46;

const still = ref(false);
let alive = false;
const oneShots = new Set<number>();
function later(ms: number, fn: () => void) {
  const id = window.setTimeout(() => {
    oneShots.delete(id);
    fn();
  }, ms);
  oneShots.add(id);
}

/* ---------- 星座：在露出的一侧随机出现，逐颗点亮、连线，停一会儿淡出 ---------- */
const SKY_LIFE = 6500;
const STAR_STEP = 0.28;
type SkyItem = {
  id: number;
  name: string;
  x: number;
  y: number;
  rad: number;
  labelX: number;
  labelY: number;
  stars: { x: number; y: number; r: number; delay: number }[];
  lines: { x1: number; y1: number; x2: number; y2: number; delay: number }[];
};
const sky = ref<SkyItem[]>([]);
let skySeq = 0;
let spawnCount = 0;
let skyTimer = 0;

function spawnConstellation() {
  const pool = SHAPES.filter((s) => !sky.value.some((c) => c.name === s.name));
  if (!pool.length) return;
  const shape = pool[Math.floor(Math.random() * pool.length)];
  const rot = (Math.random() - 0.5) * 50;
  const cos = Math.cos((rot * Math.PI) / 180);
  const sin = Math.sin((rot * Math.PI) / 180);
  const core = { x: galaxyShift.value, y: 0 };
  const halfLabel = shape.name.length * 3.4 + 4;
  const ok = (s: { x: number; y: number }) => !hiddenByPet(s.x, s.y) && Math.hypot(s.x, s.y) < BUTTON_INNER;
  /*
   * 由大到小试：正常 26–34 px 放不下，就缩到 22、18 px 再试——她头顶上方那条空当只有约 40 px 高，
   * 只有小一号的星座塞得进去。名字依次试放在星座下方、上方、旁边，哪儿放得下放哪儿。
   */
  // 每第三个星座专门往她头顶上方那条空当放（屏幕角 245°–300°、半径 125–158 px，用小号）：
  // 那块面积小，随机撒点几乎落不进去，不专门照顾就永远不会出现星座
  const aimTop = spawnCount++ % 3 === 2;
  const sizes = aimTop ? [22, 18] : [26 + Math.random() * 8, 22, 18];
  for (const size of sizes) {
    for (let tries = 0; tries < 50; tries++) {
      const p = aimTop ? at(rand(245, 300), rand(125, 158)) : at(rand(0, 360), rand(40, BUTTON_INNER - 12));
      if (hiddenByPet(p.x, p.y)) continue;
      if (Math.hypot(p.x - core.x, p.y - core.y) < CORE_R + size) continue;
      if (sky.value.some((c) => Math.hypot(c.x - p.x, c.y - p.y) < c.rad + size + 6)) continue;
      const stars = shape.stars.map(([u, v, r], i) => ({
        x: p.x + (u * cos - v * sin) * size,
        y: p.y + (u * sin + v * cos) * size,
        r: r * (size < 24 ? 0.95 : 1.1),
        delay: 0.15 + i * STAR_STEP,
      }));
      const lines = shape.edges.map(([a, b]) => ({
        x1: stars[a].x, y1: stars[a].y, x2: stars[b].x, y2: stars[b].y,
        delay: Math.max(stars[a].delay, stars[b].delay) - 0.22,
      }));
      // 整个星座都要完整露出来：每颗星、每条连线的中点都不能被立绘挡住，也不能碰到圆框
      if (!stars.every(ok) || !lines.every((l) => ok({ x: (l.x1 + l.x2) / 2, y: (l.y1 + l.y2) / 2 }))) continue;
      const xs = stars.map((s) => s.x);
      const ys = stars.map((s) => s.y);
      const label = [
        { x: p.x, y: Math.max(...ys) + 13 }, // 下方
        { x: p.x, y: Math.min(...ys) - 8 }, // 上方
        { x: Math.min(...xs) - halfLabel - 6, y: p.y + 3 }, // 左边
        { x: Math.max(...xs) + halfLabel + 6, y: p.y + 3 }, // 右边
      ].find((l) => [l.x - halfLabel, l.x, l.x + halfLabel].every((x) => ok({ x, y: l.y }) && ok({ x, y: l.y - 7 })));
      if (!label) continue;
      const rad =
        Math.max(...stars.map((s) => Math.hypot(s.x - p.x, s.y - p.y)), Math.hypot(label.x - p.x, label.y - p.y) + halfLabel * 0.5) + 6;
      const item = { id: ++skySeq, name: shape.name, x: p.x, y: p.y, rad, labelX: label.x, labelY: label.y, stars, lines };
      sky.value = [...sky.value, item];
      if (still.value) return;
      later(SKY_LIFE, () => (sky.value = sky.value.filter((c) => c.id !== item.id)));
      return;
    }
  }
}

/* ---------- 闪星 ---------- */
const TW_COUNT = 34;
type TwStar = { id: number; x: number; y: number; r: number; o: number; on: boolean; fade: number };
const twStars = ref<TwStar[]>([]);
const twTimers = new Map<number, number>();

function freeSpot(): { x: number; y: number } | null {
  for (let t = 0; t < 24; t++) {
    const p = at(rand(0, 360), Math.sqrt(Math.random()) * (FACE_R - 8));
    if (hiddenByPet(p.x, p.y)) continue;
    if (Math.hypot(p.x - galaxyShift.value, p.y) < CORE_R) continue;
    if (sky.value.some((c) => Math.hypot(c.x - p.x, c.y - p.y) < c.rad + 8)) continue;
    return p;
  }
  return null;
}

function twSchedule(i: number, ms: number, fn: () => void) {
  window.clearTimeout(twTimers.get(i));
  twTimers.set(i, window.setTimeout(fn, ms));
}

function twPlace(i: number): boolean {
  const spot = freeSpot();
  if (!spot) return false;
  Object.assign(twStars.value[i], { ...spot, r: rand(0.6, 1.4), o: rand(0.4, 0.85), on: false, fade: 0 });
  return true;
}

function twAppear(i: number) {
  if (!twPlace(i)) return twSchedule(i, 800, () => twAppear(i));
  const s = twStars.value[i];
  const fadeIn = rand(0.8, 3);
  requestAnimationFrame(() =>
    requestAnimationFrame(() => {
      if (!alive) return;
      s.fade = fadeIn;
      s.on = true;
    }),
  );
  twSchedule(i, (fadeIn + rand(2.5, 8)) * 1000, () => {
    s.fade = rand(0.8, 3);
    s.on = false;
    twSchedule(i, (s.fade + rand(1.5, 6)) * 1000, () => twAppear(i));
  });
}

/* ---------- 流星 ---------- */
type Meteor = { id: number; x: number; y: number; deg: number; dur: number; dist: number; tail: number; flare: boolean };
const meteors = ref<Meteor[]>([]);
let meteorSeq = 0;
let meteorTimer = 0;
function scheduleMeteor(first = false) {
  window.clearTimeout(meteorTimer);
  meteorTimer = window.setTimeout(() => {
    /*
     * 从框外进来、穿过盘面、从框外出去（用户要求，不在盘面里燃尽）：
     * - 先在露出的那一侧盘面里均匀随机取一个「必经点」P（按面积均匀，不往圆心扎堆）；
     * - 方向平缓斜落，与水平成 12°–35°，往左或往右随机；
     * - 沿方向往回推，把起点 S 放到盘面边缘以外 8 px（盘面按圆裁切，流星从边框底下滑进视野）；
     * - 往前一直飞到对侧边缘以外，再多飞一条尾巴的长度，整条尾巴都出框才结束。
     * 速度每颗在 55–110 px/s 之间随机、全程匀速；越快尾巴越长。约四成头上带一枚四角星芒。
     */
    let p = at(0, 0);
    for (let k = 0; k < 20; k++) {
      p = at(rand(0, 360), Math.sqrt(Math.random()) * (FACE_R - 30));
      if (exposed(p.x)) break;
    }
    const slope = rand(12, 35);
    const deg = Math.random() < 0.5 ? slope : 180 - slope;
    const ux = Math.cos((deg * Math.PI) / 180);
    const uy = Math.sin((deg * Math.PI) / 180);
    // 解 |P ± t·u| = 边缘半径：往回 back、往前 ahead，各取正根
    const edge = FACE_R + 8;
    const b = p.x * ux + p.y * uy;
    const disc = Math.sqrt(b * b - (p.x * p.x + p.y * p.y) + edge * edge);
    const back = b + disc;
    const ahead = -b + disc;
    const speed = rand(55, 110);
    const tail = 35 + (speed - 55) * 0.8;
    const dist = back + ahead + tail;
    const dur = dist / speed;
    const m = {
      id: ++meteorSeq,
      x: p.x - ux * back,
      y: p.y - uy * back,
      deg,
      dur,
      dist,
      tail,
      flare: Math.random() < 0.4,
    };
    meteors.value = [...meteors.value, m];
    later(dur * 1000 + 200, () => (meteors.value = meteors.value.filter((v) => v.id !== m.id)));
    scheduleMeteor();
  }, first ? 1300 : rand(4500, 9000));
}

/* ---------- 指针 ---------- */
const pointerDeg = ref(0);
const IDLE_DEG_PER_S = 6;
let pointerRaf = 0;
let pointerLast = 0;
const nearest = (deg: number, cur: number) => cur + ((((deg - cur) % 360) + 540) % 360) - 180;

function pointerStep(now: number) {
  pointerRaf = requestAnimationFrame(pointerStep);
  const dt = pointerLast ? Math.min(0.1, (now - pointerLast) / 1000) : 0;
  pointerLast = now;
  if (props.aim == null) {
    pointerDeg.value += IDLE_DEG_PER_S * dt;
    return;
  }
  const k = 1 - Math.pow(0.86, dt * 60);
  pointerDeg.value += (nearest(props.aim, pointerDeg.value) - pointerDeg.value) * k;
}

function pointerStart() {
  if (pointerRaf || still.value || document.hidden) return;
  pointerLast = 0;
  pointerRaf = requestAnimationFrame(pointerStep);
}

function pointerStop() {
  cancelAnimationFrame(pointerRaf);
  pointerRaf = 0;
}

watch(
  () => props.aim,
  (a) => {
    if (still.value && a != null) pointerDeg.value = nearest(a, pointerDeg.value);
  },
);

/* ---------- 生命周期 ---------- */
function start() {
  if (alive) return;
  alive = true;
  twStars.value = Array.from({ length: TW_COUNT }, (_, id) => ({ id, x: 0, y: 0, r: 1, o: 0, on: false, fade: 0 }));
  sky.value = [];
  meteors.value = [];
  if (still.value) {
    spawnConstellation();
    twStars.value.forEach((s, i) => {
      if (twPlace(i)) s.on = true;
    });
    return;
  }
  twStars.value.forEach((_, i) => twSchedule(i, i < TW_COUNT * 0.4 ? rand(0, 600) : rand(600, 6000), () => twAppear(i)));
  spawnConstellation();
  skyTimer = window.setInterval(() => sky.value.length < 2 && spawnConstellation(), 2400);
  scheduleMeteor(true);
}

function stop() {
  alive = false;
  twTimers.forEach((t) => window.clearTimeout(t));
  twTimers.clear();
  oneShots.forEach((t) => window.clearTimeout(t));
  oneShots.clear();
  window.clearInterval(skyTimer);
  window.clearTimeout(meteorTimer);
}

function onVisibility() {
  if (document.hidden) {
    stop();
    pointerStop();
  } else {
    start();
    pointerStart();
  }
}

let motion: MediaQueryList | null = null;
function readMotion() {
  still.value = Boolean(motion?.matches) || document.documentElement.classList.contains("calm");
}
function onMotionChange() {
  stop();
  pointerStop();
  readMotion();
  if (!document.hidden) {
    start();
    pointerStart();
  }
}

onMounted(() => {
  loadPetMask();
  pointerDeg.value = props.aim ?? (props.side === "right" ? 180 : 0);
  motion = window.matchMedia?.("(prefers-reduced-motion: reduce)") ?? null;
  motion?.addEventListener("change", onMotionChange);
  document.addEventListener("visibilitychange", onVisibility);
  readMotion();
  if (!document.hidden) {
    start();
    pointerStart();
  }
});

onBeforeUnmount(() => {
  stop();
  pointerStop();
  motion?.removeEventListener("change", onMotionChange);
  document.removeEventListener("visibilitychange", onVisibility);
});
</script>

<template>
  <div class="frame-dial" :class="{ still, plain }" aria-hidden="true"
    :style="{ '--R': FRAME_R + 'px', '--face': FACE_R + 'px' }">
    <i class="shadow" :style="{ translate: `${outer.x}px ${outer.y}px` }" />
    <img class="face" src="/assets/stage/dial-face-plain.webp" alt="" draggable="false" />
    <GalaxyCanvas class="galaxy" :size="GALAXY_PX" :incline="0.62" :style="galaxyStyle" />

    <svg class="sky" :viewBox="`${-VB} ${-VB} ${VB * 2} ${VB * 2}`">
      <defs>
        <linearGradient id="fd-meteor-tail" x1="0" y1="0" x2="1" y2="0">
          <stop offset="0" stop-color="#fff4d6" stop-opacity="0" />
          <stop offset="1" stop-color="#fff4d6" stop-opacity="0.9" />
        </linearGradient>
        <clipPath id="fd-face-clip"><circle :r="FACE_R - 2" /></clipPath>
      </defs>
      <g clip-path="url(#fd-face-clip)">
        <g v-for="s in twStars" :key="'tw' + s.id" class="bg-star" :transform="`translate(${s.x} ${s.y})`"
          :style="{ opacity: s.on ? s.o : 0, transitionDuration: s.fade + 's' }">
          <circle :r="s.r" />
        </g>
        <g v-for="m in meteors" :key="m.id" :transform="`translate(${m.x} ${m.y}) rotate(${m.deg})`">
          <g class="meteor" :style="{ '--dist': m.dist + 'px', animationDuration: m.dur + 's' }">
            <path :d="`M0 -1.1L${-m.tail} 0 0 1.1z`" fill="url(#fd-meteor-tail)" />
            <circle r="2.4" class="meteor-glow" />
            <circle r="1.6" />
            <!-- 星芒：反向转回去，让四角始终正对上下左右 -->
            <g v-if="m.flare" class="meteor-flare" :transform="`rotate(${-m.deg})`">
              <path d="M0 -8L1.1 -1.1 8 0 1.1 1.1 0 8 -1.1 1.1 -8 0 -1.1 -1.1z" />
            </g>
          </g>
        </g>
        <g v-for="c in sky" :key="c.id" class="sky-const">
          <line v-for="(l, i) in c.lines" :key="'l' + i" class="cline" :x1="l.x1" :y1="l.y1" :x2="l.x2" :y2="l.y2"
            pathLength="1" :style="{ animationDelay: l.delay + 's' }" />
          <g v-for="(s, i) in c.stars" :key="'s' + i" class="cstar" :style="{ '--d': s.delay + 's' }">
            <circle class="halo" :cx="s.x" :cy="s.y" :r="s.r * 2.6" />
            <circle class="core" :cx="s.x" :cy="s.y" :r="s.r" />
          </g>
          <text class="sky-name" :x="c.labelX" :y="c.labelY" :style="{ animationDelay: c.stars.length * STAR_STEP + 's' }">{{ c.name }}</text>
        </g>
      </g>
    </svg>

    <!-- 指针：本地生图的黄铜表针（八芒星轴帽嵌蓝宝石 + 镂空卷草 + 月环 + 鸢尾矛尖），
         scripts/cutout_ornament.py 抠底：784 画布、转轴在正中、针朝 +x、针尖在半径 168（显示坐标） -->
    <img class="pointer" src="/assets/stage/dial-hand.webp" alt="" draggable="false" :style="{ rotate: pointerDeg + 'deg' }" />
    <!-- 圆框：靠左时水平翻转，宽轨道始终朝露出的一侧 -->
    <img class="band" src="/assets/stage/frame2-ring.webp" alt="" draggable="false"
      :style="{ left: ring.left + 'px', top: ring.top + 'px', width: FRAME.size + 'px', height: FRAME.size + 'px', transform: ring.flip ? 'scaleX(-1)' : undefined }" />
    <!-- 上下饰件：蓝宝石锚点对准外沿圆心的竖直中轴（脚本实测），生成图本身摆歪了也对得齐 -->
    <img class="ornament" src="/assets/stage/frame2-top.webp" alt="" draggable="false"
      :style="{ left: topBox.left + 'px', top: topBox.top + 'px', width: topBox.w + 'px', height: topBox.h + 'px' }" />
    <img class="ornament" src="/assets/stage/frame2-bottom.webp" alt="" draggable="false"
      :style="{ left: bottomBox.left + 'px', top: bottomBox.top + 'px', width: bottomBox.w + 'px', height: bottomBox.h + 'px' }" />
    <!-- 感应区：整张星盘（外沿以内）接鼠标，鼠标停在星盘上时页面就不会把它收起；本身透明、不拦点击之外的事 -->
    <i class="hover-zone" data-hit="circle" :style="{ left: outer.x - FRAME_R + 'px', top: outer.y - FRAME_R + 'px', width: FRAME_R * 2 + 'px', height: FRAME_R * 2 + 'px' }" />
  </div>
</template>

<style scoped>
.frame-dial {
  position: absolute;
  left: 0;
  top: 0;
  pointer-events: none;
}

.frame-dial > * {
  position: absolute;
}

.shadow {
  left: calc(var(--R) * -1);
  top: calc(var(--R) * -1);
  width: calc(var(--R) * 2);
  height: calc(var(--R) * 2);
  border-radius: 50%;
  box-shadow: 0 18px 50px rgba(0, 0, 0, 0.6);
}

.face {
  left: calc(var(--face) * -1 - 4px);
  top: calc(var(--face) * -1 - 4px);
  width: calc(var(--face) * 2 + 8px);
  height: calc(var(--face) * 2 + 8px);
  border-radius: 50%;
}

.galaxy {
  transition: opacity 0.45s ease;
}

.plain .galaxy {
  opacity: 0.5;
}

.sky {
  left: -260px;
  top: -260px;
  width: 520px;
  height: 520px;
  overflow: visible;
}

/* 指针画布 392 px，针尖在半径约 168 px 处，落在盘面里 */
.pointer {
  left: -196px;
  top: -196px;
  width: 392px;
  height: 392px;
  overflow: visible;
  transform-origin: 50% 50%;
  filter: drop-shadow(0 2px 3px rgba(0, 0, 0, 0.6));
}

.band {
  filter: drop-shadow(0 4px 8px rgba(0, 0, 0, 0.45));
}

.ornament {
  filter: drop-shadow(0 3px 5px rgba(0, 0, 0, 0.5));
}

.hover-zone {
  border-radius: 50%;
  pointer-events: auto;
}

.bg-star {
  fill: #f1edff;
  transition-property: opacity;
  transition-timing-function: ease-in-out;
}

/* 匀速划过（时长按每颗的速度算，在行内样式里给）；只在头尾淡入淡出 */
.meteor {
  animation: meteor 3s linear forwards;
}

.meteor-flare path {
  fill: #fff8e4;
  filter: drop-shadow(0 0 3px rgba(255, 240, 200, 0.9));
  transform-origin: 0 0;
  animation: flare-pulse 0.9s ease-in-out infinite alternate;
}

@keyframes flare-pulse {
  from { opacity: 0.55; scale: 0.75; }
  to { opacity: 1; scale: 1.15; }
}

.meteor circle {
  fill: #fffaf0;
}

.meteor .meteor-glow {
  fill: rgba(255, 244, 214, 0.45);
  filter: blur(2px);
}

.sky-const {
  animation: sky-life 6.5s linear forwards;
}

.cline {
  stroke: rgba(234, 211, 155, 0.8);
  stroke-width: 1.1;
  stroke-dasharray: 1;
  stroke-dashoffset: 1;
  animation: draw-line 0.3s ease-out forwards;
}

.sky-name {
  font: var(--fs-deco) var(--f-mono);
  letter-spacing: 0.25em;
  fill: rgba(234, 211, 155, 0.7);
  text-anchor: middle;
  opacity: 0;
  animation: fade-in 0.6s ease-out forwards;
}

.cstar .core {
  fill: #ead39b;
  opacity: 0.18;
  animation: ignite 0.55s ease-out var(--d) forwards, twinkle 3.6s ease-in-out calc(var(--d) + 4s) infinite;
}

.cstar .halo {
  fill: rgba(234, 211, 155, 0.5);
  opacity: 0;
  filter: blur(1.5px);
  animation: halo 1.1s ease-out var(--d) forwards;
}

.still .sky-const,
.still .cline,
.still .sky-name,
.still .cstar .core,
.still .cstar .halo {
  animation: none;
}

.still .cline {
  stroke-dashoffset: 0;
}

.still .sky-name,
.still .cstar .core {
  opacity: 1;
}

.still .cstar .halo {
  opacity: 0.25;
}

/* 起点和终点都在盘面外（被圆形裁切挡住），所以全程不透明、不淡入淡出 */
@keyframes meteor {
  from { transform: translateX(0); }
  to { transform: translateX(var(--dist, 230px)); }
}
@keyframes sky-life {
  0%, 85% { opacity: 1; }
  100% { opacity: 0; }
}
@keyframes fade-in { to { opacity: 1; } }
@keyframes draw-line { to { stroke-dashoffset: 0; } }
@keyframes twinkle {
  0%, 100% { opacity: 1; }
  50% { opacity: 0.45; }
}
@keyframes ignite {
  0% { opacity: 0.18; }
  45% { opacity: 1; filter: drop-shadow(0 0 4px #fff4d6); }
  100% { opacity: 1; }
}
@keyframes halo {
  0% { opacity: 0; }
  35% { opacity: 1; }
  100% { opacity: 0.25; }
}
</style>
