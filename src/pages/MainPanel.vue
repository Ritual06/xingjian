<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import TypeText from "@/components/TypeText.vue";
import PanelCrest from "@/components/stage/PanelCrest.vue";
import ResultChip from "@/components/ResultChip.vue";
import Composer from "@/components/Composer.vue";
import SettingsView from "@/components/SettingsView.vue";
import AppIcon from "@/components/AppIcon.vue";
import { useAssistantStore } from "@/stores/assistant";
import { useWindowsStore } from "@/stores/windows";
import { bridge } from "@/services/tauri-bridge";
import { EVENTS, on } from "@/services/events";
import { BRAND, STATE_LABEL, dayMark } from "@/services/labels";
import { sfx } from "@/services/sfx";
import { prefs } from "@/services/prefs";
import { PHRASES_KEY, load as loadPhrases, top as topPhrases } from "@/services/phrases";
import type { ChatMessage } from "@/types/assistant";

/**
 * 信笺本：改版后只放「今天聊过的话」和设置，从星盘的「更多」或托盘打开，平时不出现。
 * 点歌、找文件、开软件都搬到桌宠身边的星盘里了；这里仍可以写字给她（同一条后端通路）。
 * 外观与舞台对话框同一套：靛色珐琅边框、象牙旧纸票据、火漆。
 */
const assistant = useAssistantStore();
const windows = useWindowsStore();

const settingsOpen = ref(false);
const pinned = ref(false);
const speaking = ref(false);
const scroller = ref<HTMLElement | null>(null);
const composer = ref<InstanceType<typeof Composer> | null>(null);
/** 只有本次打开后新到的回信才逐字浮现，历史消息直接显示 */
const fresh = ref(new Set<string>());

const label = computed(() => STATE_LABEL[assistant.state]);
const statusZh = computed(() => (speaking.value && assistant.state === "idle" ? "正在说话" : label.value.zh));
/** 常用说法：按自己说过的话的频率与新近程度排，不够用示例补齐；设置里可关 */
const phraseList = ref<string[]>(topPhrases(loadPhrases()));
const refreshPhrases = () => (phraseList.value = topPhrases(loadPhrases()));
watch(() => assistant.messages.length, refreshPhrases);
const onPhraseStorage = (e: StorageEvent) => e.key === PHRASES_KEY && refreshPhrases();
window.addEventListener("storage", onPhraseStorage);
onBeforeUnmount(() => window.removeEventListener("storage", onPhraseStorage));
const showSuggestions = computed(() => prefs.showPhrases && !assistant.busy && phraseList.value.length > 0);

let offs: Array<() => void> = [];

onMounted(async () => {
  await windows.init();
  await assistant.init();
  offs = [
    windows.initGameModeSync(),
    on(EVENTS.ttsSpeaking, (v) => (speaking.value = Boolean(v))),
    // 星盘「设置」：打开信笺本后直接翻到设置页
    on(EVENTS.openSettings, () => {
      if (!settingsOpen.value) toggleSettings();
    }),
  ];
  window.addEventListener("keydown", onKey);
});

onBeforeUnmount(() => {
  offs.forEach((off) => off());
  window.removeEventListener("keydown", onKey);
});

// 新消息：滚到底，回信逐字浮现并配一声风铃
watch(
  () => assistant.messages.length,
  async (n, old) => {
    if (n <= (old ?? 0)) return;
    const last = assistant.messages[n - 1];
    if (last.role === "assistant" && old !== 0) {
      fresh.value.add(last.id);
      if (last.result?.status === "success") sfx.success();
      else if (last.result && last.result.status !== "pending") sfx.error();
      else sfx.receive();
    }
    await nextTick();
    toBottom();
  },
);

watch(
  () => assistant.busy,
  async () => {
    await nextTick();
    toBottom();
  },
);

function toBottom() {
  const el = scroller.value;
  if (el) el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
}

function toggleSettings() {
  settingsOpen.value = !settingsOpen.value;
  if (settingsOpen.value) sfx.open();
  else sfx.close();
}

async function togglePin() {
  pinned.value = !pinned.value;
  sfx.tap();
  await bridge.setAlwaysOnTop("main", pinned.value);
}

async function onKey(e: KeyboardEvent) {
  if (e.key !== "Escape") return;
  if (await composer.value?.cancel()) return;
  if (settingsOpen.value) toggleSettings();
  else void bridge.hideWindow("main");
}

function suggest(text: string) {
  sfx.tap();
  composer.value?.fill(text);
}

function time(m: ChatMessage) {
  return new Date(m.at).toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit" });
}

/** 每天第一条消息上方画一条日期分隔 */
function newDay(i: number) {
  const list = assistant.messages;
  return i === 0 || new Date(list[i - 1].at).toDateString() !== new Date(list[i].at).toDateString();
}

/** 同一方连续发言时只在第一条显示署名（跨天重新显示） */
function lead(i: number) {
  const list = assistant.messages;
  return newDay(i) || list[i - 1].role !== list[i].role;
}

/** 回信右上角的火漆：办妥墨绿，没办成 / 被拦下 / 待确认朱红，进行中不盖 */
function seal(m: ChatMessage): { src: string; alt: string } | null {
  const status = m.result?.status;
  if (!status || status === "pending") return null;
  return status === "success"
    ? { src: "/assets/stage/seal-green.webp", alt: "已办妥" }
    : { src: "/assets/stage/seal-red.webp", alt: status === "unverified" ? "待确认" : "未办成" };
}
</script>

<template>
  <div class="letters">
    <PanelCrest class="crown" />

    <div class="sheet">
      <!-- 标题栏：头像 + 品牌 + 一行状态；右侧三枚小钮 -->
      <header class="plate drag-region">
        <img class="avatar" src="/assets/character.png" alt="" draggable="false" />
        <div class="who">
          <p class="name">
            <b>{{ BRAND.name }}</b>
            <i>{{ BRAND.latin }}</i>
          </p>
          <p class="status">
            <span class="dia" :class="'d-' + assistant.state" />
            <span class="en">{{ label.roman }} · {{ label.en }}</span>
            <span class="zh">· {{ statusZh }}</span>
          </p>
        </div>
        <nav class="acts no-drag">
          <button class="icon-btn" :class="{ on: settingsOpen }" title="设置" @click="toggleSettings"><AppIcon name="settings" :size="16" /></button>
          <button class="icon-btn" :class="{ on: pinned }" :title="pinned ? '取消置顶' : '置顶'" @click="togglePin"><AppIcon name="pin" :size="15" /></button>
          <button class="icon-btn" title="合上信笺本（Esc）" @click="bridge.hideWindow('main')"><AppIcon name="close" :size="15" /></button>
        </nav>
      </header>

      <main class="stage">
        <div ref="scroller" class="chat scroll" :class="{ covered: settingsOpen }">
          <TransitionGroup tag="div" name="msg" class="thread">
            <article
              v-for="(m, i) in assistant.messages"
              :key="m.id"
              class="msg"
              :class="[m.role === 'user' ? 'user' : 'assistant', { lead: lead(i) }]"
            >
              <div v-if="newDay(i)" class="day"><span>{{ dayMark(m.at) }}</span></div>
              <template v-if="m.role === 'user'">
                <p class="you" :title="time(m)">
                  <span class="pre" :class="{ blank: !lead(i) }" :aria-hidden="!lead(i)">YOU ›</span>
                  <span class="said">{{ m.text }}</span>
                </p>
              </template>
              <template v-else>
                <!-- 署名行：左边名字，右端等宽小字时间（不再在票据下面单独占一行） -->
                <header v-if="lead(i)" class="sig">
                  <span class="sig-name">{{ BRAND.name }}</span>
                  <i>{{ BRAND.latin }}</i>
                  <time>{{ time(m) }}</time>
                </header>
                <div class="ticket" :class="{ sealed: seal(m) }" :title="lead(i) ? undefined : time(m)">
                  <p class="letter"><TypeText :text="m.text" :animate="fresh.has(m.id)" /></p>
                  <ResultChip v-if="m.result" :result="m.result" class="receipt" />
                  <img v-if="seal(m)" class="seal" :src="seal(m)!.src" :alt="seal(m)!.alt" draggable="false" />
                </div>
              </template>
            </article>

            <article v-if="assistant.busy" key="__typing" class="msg assistant typing">
              <p class="dots" aria-label="正在想"><i /><i /><i /></p>
            </article>
          </TransitionGroup>
        </div>

        <footer class="dock" :class="{ covered: settingsOpen }">
          <transition name="rise">
            <div v-if="showSuggestions" class="suggest">
              <button v-for="(s, i) in phraseList" :key="s" class="pill" :style="{ '--i': i }" @click="suggest(s)">{{ s }}</button>
            </div>
          </transition>
          <Composer ref="composer" />
        </footer>

        <!-- 设置：从右侧滑入的整页 -->
        <transition name="slide">
          <section v-if="settingsOpen" class="settings-layer">
            <header class="settings-head">
              <button class="icon-btn" title="返回（Esc）" @click="toggleSettings"><AppIcon name="collapse" :size="16" /></button>
              <h2>设置</h2>
              <i>Settings</i>
            </header>
            <SettingsView />
          </section>
        </transition>
      </main>
    </div>
  </div>
</template>

<style scoped>
/* ---------- 整窗：窗口本身透明、无圆角；靛色珐琅 + 黄铜九宫格边框，顶上一枚扇形冠饰 ---------- */
.letters {
  position: relative;
  isolation: isolate;
  display: flex;
  flex-direction: column;
  width: 100%;
  height: 100%;
  padding-top: 33px;
  font-family: var(--f-serif);
  color: var(--ivory);
}

.letters::before {
  content: "";
  position: absolute;
  inset: 33px 0 0;
  z-index: -1;
  border-style: solid;
  border-width: 32px 46px 30px;
  border-image: url("/assets/stage/panel-frame.webp") 63 92 60 fill / 32px 46px 30px stretch;
  pointer-events: none;
}

/* 顶饰中线压在面板金色上沿（面板从 33px 开始，金线约在 37px） */
.crown {
  position: absolute;
  left: 50%;
  top: 19px;
  width: 240px;
  translate: -50% 0;
  pointer-events: none;
}

.sheet {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  padding: 6px 26px 18px;
}

/* ---------- 标题栏：头像、名字、一行状态，下面一道金线 ---------- */
.plate {
  flex: none;
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 12px 0 9px;
  border-bottom: 1px solid rgba(201, 164, 99, 0.55);
}

.avatar {
  width: 30px;
  height: 30px;
  flex: none;
  border-radius: 50%;
  object-fit: cover;
  object-position: 50% 4%;
  box-shadow: 0 0 0 1px var(--gold);
  background: var(--indigo);
}

.who {
  min-width: 0;
}

.who p {
  margin: 0;
}

.name {
  line-height: 1.2;
  white-space: nowrap;
}

.name b {
  font-size: var(--fs-4);
  font-weight: 600;
  letter-spacing: 0.2em;
}

.name i {
  margin-left: 6px;
  font: italic var(--fs-2) var(--f-display);
  color: var(--gold-hi);
}

.status {
  display: flex;
  align-items: center;
  margin-top: 2px;
  font-family: var(--f-mono);
  font-size: var(--fs-0);
  letter-spacing: 0.08em;
  white-space: nowrap;
  color: var(--ivory-dim);
}

.status .en {
  color: var(--gold-hi);
  font-weight: 700;
}

.status .zh {
  margin-left: 5px;
}

.dia {
  width: 6px;
  height: 6px;
  margin-right: 7px;
  transform: rotate(45deg);
  background: var(--gold);
}

.d-listening { background: var(--lav); }
.d-thinking { background: var(--gold-hi); }
.d-executing { background: #7fa7d9; }
.d-success { background: var(--sage); }
.d-error { background: var(--rust); }

.acts {
  margin-left: auto;
  display: flex;
  align-items: center;
  gap: 2px;
}

/* ---------- 舞台区 ---------- */
.stage {
  position: relative;
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
}

.covered {
  visibility: hidden;
}

/* 滚动条：一道细金线，不占版面也不出箭头；上下两端内容淡出，不被标题栏和输入栏硬切 */
.chat {
  flex: 1;
  min-height: 0;
  overflow-x: hidden;
  overflow-y: auto;
  padding: 0 12px 10px 2px;
  scrollbar-width: thin;
  scrollbar-color: rgba(201, 164, 99, 0.55) transparent;
  mask-image: linear-gradient(180deg, transparent, #000 14px, #000 calc(100% - 12px), transparent);
}

.thread {
  position: relative;
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding-top: 16px;
}

.msg {
  display: flex;
  flex-direction: column;
}

.msg.lead {
  margin-top: 10px;
}

.msg.user.lead {
  margin-top: 14px;
}

/* 日期分隔：金色细线居中夹一行等宽字 */
.day {
  display: flex;
  align-items: center;
  gap: 12px;
  margin: 2px 0 12px;
  font-family: var(--f-mono);
  font-size: var(--fs-0);
  letter-spacing: 0.2em;
  color: var(--ivory-dim);
}

.day::before,
.day::after {
  content: "";
  flex: 1;
  height: 1px;
  background: rgba(201, 164, 99, 0.55);
}

/* 你的话：一行，等宽前缀 */
.you {
  display: flex;
  gap: 8px;
  margin: 0;
  font-size: var(--fs-2);
  color: var(--ivory-dim);
  user-select: text;
}

.you .pre {
  flex: none;
  font: 700 var(--fs-0)/1.9 var(--f-mono);
  letter-spacing: 0.06em;
  color: var(--gold);
}

.you .pre.blank {
  visibility: hidden;
}

.you .said {
  min-width: 0;
  overflow-wrap: anywhere;
  white-space: pre-wrap;
}

.sig {
  display: flex;
  align-items: baseline;
  gap: 6px;
  margin-bottom: 6px;
}

.sig-name {
  font-size: var(--fs-2);
  font-weight: 600;
  letter-spacing: 0.2em;
  color: var(--ivory);
}

.sig i {
  font: italic var(--fs-1) var(--f-display);
  letter-spacing: 0.08em;
  color: var(--gold-hi);
}

.sig time {
  margin-left: auto;
  font-family: var(--f-mono);
  font-size: var(--fs-0);
  letter-spacing: 0.06em;
  color: var(--ivory-dim);
  font-variant-numeric: tabular-nums;
}

/* 她的回信：象牙旧纸票据，左侧一道打孔虚线，一圈极细的旧金描边压住纸边，轻微投影，无圆角 */
.ticket {
  position: relative;
  align-self: stretch;
  padding: 10px 16px 11px 28px;
  color: var(--ink);
  background: var(--ivory) var(--paper) 0 0 / 256px;
  box-shadow: 0 3px 7px rgba(0, 0, 0, 0.45), inset 0 0 0 1px rgba(138, 106, 47, 0.35);
}

.ticket::before {
  content: "";
  position: absolute;
  left: 13px;
  top: 9px;
  bottom: 9px;
  border-left: 2px dotted rgba(34, 29, 43, 0.42);
}

/* 盖了火漆的票据右边让出位置，字不钻到火漆下面 */
.ticket.sealed {
  padding-right: 54px;
}

.letter {
  margin: 0;
  font-size: var(--fs-3);
  line-height: 1.75;
  letter-spacing: 0.02em;
  user-select: text;
}

.receipt {
  margin-top: 8px;
}

/* 火漆：压在票据右上角，略歪。整枚都在票据的横向范围内——滚动区横向是裁切的，探出去会被切掉半枚 */
.seal {
  position: absolute;
  right: 6px;
  top: -10px;
  width: 44px;
  rotate: -12deg;
  filter: drop-shadow(0 3px 4px rgba(0, 0, 0, 0.5));
  pointer-events: none;
}

/* 正在想：三枚金色菱形点闪烁 */
.dots {
  display: flex;
  gap: 8px;
  margin: 0;
  padding: 8px 2px;
}

.dots i {
  width: 6px;
  height: 6px;
  transform: rotate(45deg);
  background: var(--gold-hi);
  animation: blink 1.1s ease-in-out infinite;
}

.dots i:nth-child(2) {
  animation-delay: 0.18s;
}

.dots i:nth-child(3) {
  animation-delay: 0.36s;
}

/* 消息入场：淡入并轻轻上浮 */
.msg-enter-active {
  transition: opacity 320ms var(--ease), transform 420ms var(--spring);
}

.msg-leave-active {
  transition: opacity 160ms var(--ease);
  position: absolute;
}

.msg-enter-from {
  opacity: 0;
  transform: translateY(10px);
}

.msg-leave-to {
  opacity: 0;
}

/* ---------- 底部：建议小签 + 输入栏 ---------- */
.dock {
  flex: none;
  display: grid;
  gap: 12px;
}

.suggest {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}

.suggest .pill {
  animation: chip 420ms var(--ease) both;
  animation-delay: calc(var(--i) * 60ms + 200ms);
}

/* ---------- 设置层 ---------- */
.settings-layer {
  position: absolute;
  inset: 0;
  z-index: 9;
  display: flex;
  flex-direction: column;
}

.settings-head {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 0 8px;
  flex: none;
}

.settings-head h2 {
  margin: 0;
  font-size: var(--fs-4);
  font-weight: 600;
  letter-spacing: 0.3em;
}

.settings-head i {
  font: italic var(--fs-2) var(--f-display);
  color: var(--gold-hi);
}

.settings-layer :deep(.settings) {
  flex: 1;
  min-height: 0;
}

.slide-enter-active {
  transition: transform 420ms var(--spring), opacity 260ms var(--ease);
}

.slide-leave-active {
  transition: transform 220ms var(--ease), opacity 180ms var(--ease);
}

.slide-enter-from,
.slide-leave-to {
  transform: translateX(30px);
  opacity: 0;
}

@keyframes chip {
  from {
    opacity: 0;
    transform: translateY(6px);
  }
}

@keyframes blink {
  50% {
    opacity: 0.25;
  }
}
</style>
