<script setup lang="ts">
/**
 * 星盘抽屉：按星盘上的「点歌 / 找文件 / 开软件 / 更多」，从盘边滑出一块小面板，
 * 不经过模型、不打字就把事办完；「更多」里的退出先在这里确认。
 * 说不清是哪一类的事，抽屉底部有一条「交给星笺」把话转进对话框。
 *
 * 本组件不持有业务状态，也不直接碰后端：播放、搜索、打开、启动都通过事件交给舞台页面。
 * 显示的都是页面传进来的真实回读——没连上播放器就写没连上，不摆假歌单。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import Toggle from "@/components/Toggle.vue";
import Ticket from "@/components/stage/Ticket.vue";
import PanelCrest from "@/components/stage/PanelCrest.vue";

export type DrawerMode = "music" | "files" | "apps" | "more" | "quit";
export type MoreAction = "pin" | "letters" | "settings" | "monitor" | "hide" | "quit";
/** 此刻在放的歌（来自播放器回读）；pos/dur 单位秒，dur 为 0 表示播放器没给时长 */
export type DrawerNow = { title: string; artist: string; playing: boolean; pos: number; dur: number };
export type DrawerFile = { id: string; name: string; path: string; meta: string };
export type DrawerApp = { name: string; uses: number; /** 图标 data URL，后端取到才有 */ icon?: string };

const props = defineProps<{
  mode: DrawerMode;
  side: "right" | "left";
  /** 桌宠缩放：抽屉自己不跟着放大缩小，只跟着挪位置 */
  scale: number;
  now: DrawerNow | null;
  /** 播放器能不能控制（没连上时按钮禁用） */
  musicReady: boolean;
  /** 播放器那边的一句话：没连上的原因 / 上一次操作的结果 */
  musicNote: string;
  musicBusy: boolean;
  /** 系统音量 0–100；null 表示读不到，不显示滑杆 */
  volume: number | null;
  /** 本机点过的歌名（只存名字，点一下重新点播） */
  recentSongs: string[];
  hits: DrawerFile[];
  searching: boolean;
  /** 搜索那边的一句话：没找到 / 失败原因 / 部分结果 */
  fileNote: string;
  apps: DrawerApp[];
  appsLoading: boolean;
  pinned: boolean;
  /** 有不止一块显示器时才出现「换一块屏幕」 */
  multiMonitor: boolean;
  /** 唱片挂件（播放器窗口）开着没有 */
  playerShown: boolean;
}>();

const emit = defineEmits<{
  (e: "play", title: string): void;
  (e: "toggle"): void;
  (e: "skip", dir: 1 | -1): void;
  (e: "volume", v: number): void;
  (e: "search", query: string): void;
  (e: "find-mode", mode: "files" | "apps"): void;
  /** 这一页里还没图标的软件名 */
  (e: "icons", names: string[]): void;
  (e: "player-shown", v: boolean): void;
  (e: "open", f: DrawerFile): void;
  (e: "locate", f: DrawerFile): void;
  (e: "launch", name: string): void;
  (e: "ask", text: string): void;
  (e: "action", key: MoreAction): void;
  (e: "quit"): void;
  (e: "close"): void;
}>();

const TITLE: Record<DrawerMode, { zh: string; en: string }> = {
  music: { zh: "音乐", en: "MUSIC" },
  files: { zh: "查找", en: "FIND" },
  apps: { zh: "查找", en: "FIND" },
  more: { zh: "更多", en: "MORE" },
  quit: { zh: "退出", en: "FAREWELL" },
};
const title = computed(() => TITLE[props.mode]);

const mmss = (s: number) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;

/* ---------- 点歌：写歌名回车 ---------- */
const song = ref("");
const songEl = ref<HTMLInputElement | null>(null);
function playTyped() {
  const title = song.value.trim();
  if (!title || props.musicBusy) return;
  emit("play", title);
  song.value = "";
}

/* ---------- 音量：拖的时候只改显示，松手才真的去调（每次都要读回，不能一路狂发） ---------- */
const volumeDraft = ref<number | null>(null);
const volumeShown = computed(() => volumeDraft.value ?? props.volume ?? 0);
function volumeCommit() {
  if (volumeDraft.value === null) return;
  emit("volume", volumeDraft.value);
  volumeDraft.value = null;
}

/* ---------- 找文件：边打边搜（停手 280 ms 才发），回车打开第一条 ---------- */
const query = ref("");
const queryEl = ref<HTMLInputElement | null>(null);
let searchTimer = 0;
watch(query, (q) => {
  window.clearTimeout(searchTimer);
  searchTimer = window.setTimeout(() => emit("search", q.trim()), q.trim() ? 280 : 0);
});

function fileKey(e: KeyboardEvent) {
  if (e.key === "Enter" && !e.isComposing && props.hits[0]) emit("open", props.hits[0]);
}

/* ---------- 开软件：常用的排前面；排序在打开抽屉那一刻定下，点的时候不跳 ---------- */
const APP_SLOTS = 12;
const appFilter = ref("");
const appOrder = ref<DrawerApp[]>([]);
function sortApps() {
  appOrder.value = [...props.apps].sort((a, b) => b.uses - a.uses);
}
watch(() => props.apps.length, sortApps);
const appMatches = computed(() => {
  const q = appFilter.value.trim().toLowerCase();
  return q ? appOrder.value.filter((a) => a.name.toLowerCase().includes(q)) : appOrder.value;
});
const appShown = computed(() => appMatches.value.slice(0, APP_SLOTS));
// 只要屏幕上这一版邮票的图标：取图标要解码，开始菜单几百项一次全要会卡
watch(appShown, (list) => list.length && emit("icons", list.filter((a) => !a.icon).map((a) => a.name)), { immediate: true });
/** 取不到图标时票面上的字：名字的第一个字（英文取首字母大写） */
const glyph = (name: string) => (name.trim()[0] ?? "?").toUpperCase();

function appKey(e: KeyboardEvent) {
  if (e.key === "Enter" && !e.isComposing && appShown.value[0]) emit("launch", appShown.value[0].name);
}

const appFilterEl = ref<HTMLInputElement | null>(null);
function focusFirst() {
  void nextTick(() => {
    if (props.mode === "files") queryEl.value?.focus();
    else if (props.mode === "music") songEl.value?.focus();
    else if (props.mode === "apps") appFilterEl.value?.focus();
  });
}

watch(
  () => props.mode,
  () => {
    window.clearTimeout(searchTimer);
    query.value = "";
    appFilter.value = "";
    song.value = "";
    sortApps();
    focusFirst();
  },
);
onMounted(() => {
  sortApps();
  focusFirst();
});
onBeforeUnmount(() => window.clearTimeout(searchTimer));
</script>

<template>
  <section class="drawer" data-hit="rect" :class="['side-' + side, 'm-' + mode]" :style="{ '--s': scale }" @pointerdown.stop>
    <PanelCrest class="crown" />
    <header class="head">
      <b>{{ title.zh }}</b>
      <i class="en">{{ title.en }}</i>
      <button class="x" title="收起（Esc）" @click="emit('close')">×</button>
    </header>

    <div v-if="mode === 'files' || mode === 'apps'" class="find-modes" role="group" aria-label="查找类型">
      <button :aria-pressed="mode === 'files'" @click="emit('find-mode', 'files')">找文件</button>
      <button :aria-pressed="mode === 'apps'" @click="emit('find-mode', 'apps')">打开软件</button>
    </div>

    <!-- ===== 点歌 ===== -->
    <template v-if="mode === 'music'">
      <div class="now">
        <div class="disc" :class="{ spin: now?.playing }"><i /></div>
        <div class="meta">
          <small class="mono">{{ now ? (now.playing ? "NOW PLAYING" : "PAUSED") : "SILENT" }}</small>
          <b :title="now?.title">{{ now ? `《${now.title}》` : "没有在放的歌" }}</b>
          <small>{{ now ? now.artist || "未知歌手" : musicNote || "在下面写歌名，回车就放" }}</small>
        </div>
      </div>
      <div class="track" :class="{ off: !now || !now.dur }">
        <span class="mono">{{ now ? mmss(now.pos) : "0:00" }}</span>
        <div class="seek"><i :style="{ width: now && now.dur ? Math.min(100, (now.pos / now.dur) * 100) + '%' : '0' }" /></div>
        <span class="mono">{{ now && now.dur ? mmss(now.dur) : "--:--" }}</span>
      </div>
      <div class="transport">
        <button class="knob" title="上一首" :disabled="!musicReady || musicBusy" @click="emit('skip', -1)">
          <svg viewBox="0 0 24 24"><path d="M7 6v12M18 6l-8 6 8 6z" /></svg>
        </button>
        <button class="knob big" :title="now?.playing ? '暂停' : '继续'" :disabled="!musicReady || musicBusy" @click="emit('toggle')">
          <svg v-if="now?.playing" viewBox="0 0 24 24"><path d="M9 6v12M15 6v12" /></svg>
          <svg v-else viewBox="0 0 24 24"><path d="M8 5l11 7-11 7z" /></svg>
        </button>
        <button class="knob" title="下一首" :disabled="!musicReady || musicBusy" @click="emit('skip', 1)">
          <svg viewBox="0 0 24 24"><path d="M17 6v12M6 6l8 6-8 6z" /></svg>
        </button>
      </div>
      <label v-if="volume !== null" class="vol" title="系统音量">
        <svg viewBox="0 0 24 24"><path d="M4 10v4h4l5 4V6L8 10zM16 9a4 4 0 0 1 0 6" /></svg>
        <input type="range" min="0" max="100" :value="volumeShown"
          @input="volumeDraft = Number(($event.target as HTMLInputElement).value)" @change="volumeCommit" />
        <span class="mono">{{ volumeShown }}</span>
      </label>
      <div class="player-row">
        <span>播放器窗口<small>有歌在放时，在她身边显示唱片挂件</small></span>
        <Toggle :model-value="playerShown" label="播放器窗口" @update:model-value="(v) => emit('player-shown', v)" />
      </div>
      <label class="search song">
        <svg viewBox="0 0 24 24"><path d="M9 18V6l10-2v12" /><circle cx="6.5" cy="18" r="2.5" /><circle cx="16.5" cy="16" r="2.5" /></svg>
        <input ref="songEl" v-model="song" :disabled="musicBusy" placeholder="想听哪首？写歌名，回车就放"
          @keydown.enter="!$event.isComposing && playTyped()" />
      </label>
      <p v-if="now && musicNote" class="note">{{ musicNote }}</p>
      <template v-if="recentSongs.length">
        <p class="sub mono">RECENT ·· 最近点过</p>
        <ul class="list">
          <li v-for="s in recentSongs" :key="s" :class="{ on: now?.title === s }" @click="!musicBusy && emit('play', s)">
            <b>《{{ s }}》</b>
          </li>
        </ul>
      </template>
    </template>

    <!-- ===== 找文件 ===== -->
    <template v-else-if="mode === 'files'">
      <label class="search">
        <svg viewBox="0 0 24 24"><circle cx="10.5" cy="10.5" r="6" /><path d="M15 15l5 5" /></svg>
        <input ref="queryEl" v-model="query" placeholder="按文件名找……（回车打开第一条）" @keydown="fileKey" />
      </label>
      <p class="sub mono">
        {{ !query.trim() ? "ARCHIVE ·· 写几个字开始找" : searching ? "SEARCHING ·· 正在翻索引" : `MATCH ·· ${hits.length} 条` }}
      </p>
      <!-- 和对话框里的结果卡同一种票据：同样的版式、同样的「打开 / 定位」 -->
      <div class="tickets">
        <Ticket v-for="f in hits" :key="f.id" kind="file" :title="f.name" :sub="f.path" :meta="f.meta"
          @contextmenu.prevent="emit('locate', f)">
          <button @click="emit('open', f)">打开</button><button @click="emit('locate', f)">定位</button>
        </Ticket>
        <p v-if="query.trim() && !searching && fileNote" class="note">{{ fileNote }}</p>
      </div>
      <button class="ask" @click="emit('ask', query.trim() ? `找 ${query.trim()}` : '找 ')">
        记不清名字？交给星笺来找 ›
      </button>
    </template>

    <!-- ===== 开软件 ===== -->
    <template v-else-if="mode === 'apps'">
      <label class="search">
        <svg viewBox="0 0 24 24"><circle cx="10.5" cy="10.5" r="6" /><path d="M15 15l5 5" /></svg>
        <input ref="appFilterEl" v-model="appFilter" placeholder="筛一下名字……（回车打开第一个）" @keydown="appKey" />
      </label>
      <!-- 像开始菜单：软件本来的图标 + 名字，悬停整格微亮 -->
      <div class="apps">
        <button v-for="a in appShown" :key="a.name" class="app" :title="`打开 ${a.name}`" @click="emit('launch', a.name)">
          <img v-if="a.icon" :src="a.icon" alt="" draggable="false" />
          <span v-else class="glyph">{{ glyph(a.name) }}</span>
          <small>{{ a.name }}</small>
        </button>
      </div>
      <p v-if="appsLoading" class="note">正在看开始菜单里装了什么……</p>
      <p v-else-if="!appShown.length" class="note">
        {{ appFilter.trim() ? `开始菜单里没有名字带「${appFilter.trim()}」的软件。` : "开始菜单里没有读到软件。" }}
      </p>
      <p v-else-if="appMatches.length > appShown.length" class="note">还有 {{ appMatches.length - appShown.length }} 个，筛一下名字。</p>
      <button class="ask" @click="emit('ask', appFilter.trim() ? `打开 ${appFilter.trim()}` : '打开 ')">不在这里？交给星笺从开始菜单里找 ›</button>
    </template>

    <!-- ===== 更多 ===== -->
    <template v-else-if="mode === 'more'">
      <ul class="list more">
        <li @click="emit('action', 'letters')"><b>信笺本</b><small>今天聊过的话</small></li>
        <li @click="emit('action', 'settings')"><b>设置</b><small>模型 · 语音 · 快捷键</small></li>
        <li @click="emit('action', 'pin')"><b>{{ pinned ? "取消置顶" : "置顶" }}</b><small>压在其他窗口上面</small></li>
        <li v-if="multiMonitor" @click="emit('action', 'monitor')"><b>换一块屏幕</b><small>搬到下一块显示器</small></li>
        <li @click="emit('action', 'hide')"><b>隐藏桌宠</b><small>快捷键或托盘唤回</small></li>
        <li class="danger" @click="emit('action', 'quit')"><b>退出星笺</b><small>会先问你一句</small></li>
      </ul>
    </template>

    <!-- ===== 退出确认 ===== -->
    <template v-else>
      <p class="confirm">要让星笺先休息吗？<br /><small>会一并关掉本地模型与语音服务；想找她时从开始菜单再打开。</small></p>
      <div class="confirm-acts">
        <button class="cancel-btn" @click="emit('close')">再陪我一会儿</button>
        <button class="quit-btn" @click="emit('quit')">退出</button>
      </div>
    </template>
  </section>
</template>

<style scoped>
.drawer {
  /* 抽屉的「退出」红比全局朱（#a5392c）亮，深底上才读得清，所以只在这里覆盖；其余令牌用 theme.css 的 :root */
  --rust: #c8604f;
  position: absolute;
  top: 50%;
  width: 300px;
  padding: 18px 24px 18px;
  translate: 0 -50%;
  /* 桌宠放大缩小时，抽屉只跟着挪远近，自己的字号不变：zoom 抵消外层的缩放 */
  zoom: calc(1 / var(--s, 1));
  color: var(--ivory);
  font-family: var(--f-serif);
  isolation: isolate;
  filter: drop-shadow(0 16px 30px rgba(0, 0, 0, 0.6));
}

/* 找文件：结果是和对话框同款的票据，抽屉放宽到对话框的宽度 */
.drawer.m-files {
  width: 440px;
}

.tickets {
  display: flex;
  flex-direction: column;
  gap: 6px;
  max-height: 360px;
  margin: 4px -6px 0;
  padding: 2px 6px 6px;
  overflow-y: auto;
  scrollbar-width: thin;
}

/* 珐琅面板：四角阶梯、四边直线，可以任意拉伸 */
.drawer::before {
  content: "";
  position: absolute;
  inset: 0;
  z-index: -1;
  border-style: solid;
  border-width: 26px 36px 24px;
  border-image: url("/assets/stage/panel-frame.webp") 63 92 60 fill / 26px 36px 24px stretch;
}

/* 盘心在 (0,0)；抽屉贴在按钮弧的外侧（钮心半径约 188 px、钮半径 35 px） */
/* zoom 会把这里的长度一起缩小 1/s，而外层又放大 s：要在屏幕上离盘心 262×s，这里得写 262×s×s */
.side-right {
  right: calc(262px * var(--s, 1) * var(--s, 1));
}

.side-left {
  left: calc(262px * var(--s, 1) * var(--s, 1));
}

.crown {
  position: absolute;
  left: 50%;
  top: -11px;
  width: 180px;
  translate: -50% 0;
  pointer-events: none;
}

.mono {
  font-family: var(--f-mono);
  letter-spacing: 0.08em;
}

.head {
  display: flex;
  align-items: baseline;
  gap: 8px;
  padding-bottom: 8px;
  margin-bottom: 10px;
  border-bottom: 1px solid rgba(201, 164, 99, 0.45);
}

.head b {
  font-size: var(--fs-3);
  font-weight: 600;
  letter-spacing: 0.18em;
}

.head .en {
  font: italic var(--fs-1) var(--f-display);
  letter-spacing: 0.2em;
  color: var(--gold);
}

.x {
  margin-left: auto;
  font-size: var(--fs-4);
  line-height: 1;
  color: var(--ivory-dim);
}

.x:hover {
  color: var(--gold-hi);
}

.sub {
  margin: 12px 0 4px;
  font-size: var(--fs-0);
  color: var(--gold);
}

/* ---------- 点歌 ---------- */
.now {
  display: flex;
  align-items: center;
  gap: 12px;
}

.disc {
  width: 56px;
  height: 56px;
  flex: none;
  display: grid;
  place-items: center;
  border-radius: 50%;
  background: repeating-radial-gradient(circle, #111 0 2px, #1f1f24 2px 3px), #111;
  box-shadow: 0 0 0 1.5px rgba(201, 164, 99, 0.75), 0 4px 10px rgba(0, 0, 0, 0.5);
}

.disc i {
  width: 20px;
  height: 20px;
  border-radius: 50%;
  background: radial-gradient(circle, var(--night) 0 2px, var(--gold) 2px);
}

.disc.spin {
  animation: spin 3.6s linear infinite;
}

.meta {
  min-width: 0;
  display: flex;
  flex-direction: column;
  line-height: 1.4;
}

.meta small {
  font-size: var(--fs-0);
  color: var(--ivory-dim);
}

.meta .mono {
  color: var(--gold-hi);
}

.meta b {
  font-size: var(--fs-3);
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.track {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-top: 12px;
  font-size: var(--fs-0);
  color: var(--ivory-dim);
}

.track.off {
  opacity: 0.4;
}

/* 底轨用背景画，已播部分是里面的 i */
.seek {
  flex: 1;
  height: 12px;
  display: flex;
  align-items: center;
  background: linear-gradient(rgba(241, 232, 212, 0.18), rgba(241, 232, 212, 0.18)) center / 100% 3px no-repeat;
}

.seek i {
  display: block;
  height: 3px;
  background: linear-gradient(90deg, var(--gold), var(--gold-hi));
  box-shadow: 0 0 6px rgba(234, 211, 155, 0.6);
}

.transport {
  display: flex;
  justify-content: center;
  align-items: center;
  gap: 14px;
  margin-top: 10px;
}

/* 铜钮：用圆钮素材做底，图标由代码画 */
.knob {
  position: relative;
  isolation: isolate;
  width: 40px;
  height: 40px;
  display: grid;
  place-items: center;
  border-radius: 50%;
  color: var(--gold-hi);
  filter: drop-shadow(0 3px 6px rgba(0, 0, 0, 0.5));
  transition: filter 0.15s;
}

/* 圆钮素材单独一层：悬停时只转黄铜边框，钮不放大 */
.knob::before {
  content: "";
  position: absolute;
  inset: 0;
  z-index: -1;
  background: url("/assets/stage/medallion.webp") center / contain no-repeat;
}

.knob:hover:not(:disabled)::before {
  animation: spin 7s linear infinite;
}

.knob.big {
  width: 52px;
  height: 52px;
}

.knob:hover:not(:disabled) {
  filter: drop-shadow(0 0 10px rgba(234, 211, 155, 0.45));
}

.knob:disabled {
  opacity: 0.45;
  cursor: default;
}

.knob svg,
.vol svg,
.search svg {
  width: 18px;
  height: 18px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.7;
  stroke-linecap: round;
  stroke-linejoin: round;
}

.knob.big svg {
  width: 20px;
  height: 20px;
}

.vol {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-top: 10px;
  color: var(--gold);
  font-size: var(--fs-0);
}

.vol input {
  flex: 1;
  accent-color: var(--gold);
}

.vol .mono {
  width: 22px;
  text-align: right;
  color: var(--ivory-dim);
}

/* ---------- 列表（歌 / 文件 / 更多） ---------- */
.list {
  margin: 0;
  padding: 0;
  list-style: none;
}

.list li {
  position: relative;
  display: flex;
  align-items: baseline;
  gap: 8px;
  padding: 6px 8px;
  margin: 0 -8px;
  cursor: pointer;
  border-bottom: 1px dashed rgba(201, 164, 99, 0.2);
}

.list li:last-child {
  border-bottom: none;
}

.list li:hover {
  background: rgba(234, 211, 155, 0.09);
}

.list li.on b {
  color: var(--gold-hi);
}

.list b {
  font-size: var(--fs-2);
  font-weight: 500;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.list small {
  font-size: var(--fs-0);
  color: var(--ivory-dim);
}

.list li > .mono {
  margin-left: auto;
  font-size: var(--fs-0);
  color: var(--ivory-dim);
}

.list.files li {
  flex-direction: column;
  gap: 0;
}

.list.files b {
  max-width: 100%;
}

.split {
  display: flex;
  gap: 10px;
  max-width: 100%;
}

.split .path {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.split .when {
  flex: none;
}

.row-acts {
  position: absolute;
  right: 6px;
  top: 50%;
  translate: 0 -50%;
  display: none;
  gap: 4px;
}

.list.files li:hover .row-acts {
  display: flex;
}

.row-acts button {
  padding: 3px 10px;
  font: var(--fs-1) var(--f-serif);
  color: var(--night);
  background: linear-gradient(180deg, var(--gold-hi), var(--gold));
  clip-path: polygon(6px 0, 100% 0, calc(100% - 6px) 100%, 0 100%);
}

.empty {
  cursor: default !important;
  color: var(--ivory-dim);
  font-size: var(--fs-2);
}

.list.more li {
  justify-content: space-between;
  padding: 9px 8px;
}

.list.more li.danger b {
  color: var(--rust-soft);
}

/* ---------- 退出确认 ---------- */
.confirm {
  margin: 4px 0 14px;
  font-size: var(--fs-3);
  line-height: 1.7;
}

.confirm small {
  font-size: var(--fs-1);
  color: var(--ivory-dim);
}

.confirm-acts {
  display: flex;
  justify-content: flex-end;
  gap: 10px;
}

.confirm-acts button {
  min-height: 32px;
  padding: 4px 16px;
  font: var(--fs-2) var(--f-serif);
  clip-path: polygon(8px 0, 100% 0, calc(100% - 8px) 100%, 0 100%);
}

.cancel-btn {
  color: var(--night);
  background: linear-gradient(180deg, var(--gold-hi), var(--gold));
}

.quit-btn {
  color: var(--rust-soft);
  background: rgba(200, 96, 79, 0.12);
  box-shadow: inset 0 0 0 1px var(--rust);
}

.quit-btn:hover {
  color: #fff;
  background: var(--rust);
}

.find-modes {
  display: flex;
  gap: 8px;
  margin-bottom: 8px;
}

.find-modes button {
  padding: 4px 8px;
  border: 1px solid var(--gold);
  color: var(--ivory);
}

.find-modes button[aria-pressed="true"] {
  color: var(--night);
  background: var(--gold-hi);
}

/* ---------- 找文件 ---------- */
.search {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 0 4px 4px;
  color: var(--gold);
  border-bottom: 1px solid rgba(201, 164, 99, 0.6);
}

.search input {
  flex: 1;
  height: 32px;
  font: var(--fs-2) var(--f-serif);
  color: var(--ivory);
  background: transparent;
  border: none;
  outline: none;
}

.search input::placeholder {
  color: rgba(241, 232, 212, 0.4);
}

/* 一句话说明：没连上的原因、没找到、还有多少个 */
.note {
  margin: 8px 0 0;
  font-size: var(--fs-1);
  line-height: 1.6;
  color: var(--ivory-dim);
}

.search.song {
  margin-top: 12px;
}

.search input:disabled {
  opacity: 0.5;
}

.ask {
  display: block;
  width: 100%;
  margin-top: 10px;
  padding-top: 8px;
  font: var(--fs-1) var(--f-serif);
  text-align: right;
  color: var(--gold);
  border-top: 1px dashed rgba(201, 164, 99, 0.35);
}

.ask:hover {
  color: var(--gold-hi);
}

.player-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  margin-top: 10px;
  font-size: var(--fs-2);
  color: var(--ivory);
}

.player-row small {
  display: block;
  font-size: var(--fs-0);
  color: var(--ivory-dim);
}

/* ---------- 开软件 ---------- */
/* 像开始菜单：大图标 + 名字（最多两行），格子悬停微亮；不加任何装饰框，图标保持软件本来的样子 */
.apps {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 4px;
  padding: 12px 0 2px;
}

.app {
  min-width: 0;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 6px;
  padding: 10px 4px 8px;
  border-radius: 6px;
  outline: none;
  transition: background 0.15s;
}

.app:hover,
.app:focus-visible {
  background: rgba(241, 232, 212, 0.09);
}

.app:active {
  background: rgba(241, 232, 212, 0.05);
}

.app img {
  width: 40px;
  height: 40px;
  object-fit: contain;
}

/* 取不到图标：同尺寸的方块里写首字 */
.app .glyph {
  width: 40px;
  height: 40px;
  display: grid;
  place-items: center;
  font: 600 var(--fs-3) var(--f-serif);
  color: var(--gold-hi);
  background: rgba(241, 232, 212, 0.08);
  border-radius: 8px;
}

.app > small {
  max-width: 100%;
  font-size: var(--fs-0);
  line-height: 1.3;
  color: var(--ivory);
  text-align: center;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
  word-break: break-word;
}

button {
  font: inherit;
  color: inherit;
  background: none;
  border: none;
  padding: 0;
  cursor: pointer;
}

@keyframes spin { to { transform: rotate(360deg); } }

@media (prefers-reduced-motion: reduce) {
  .disc.spin { animation: none; }
}
</style>
