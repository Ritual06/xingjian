<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from "vue";
import { useAssistantStore, VOICE_MAX_SECONDS } from "@/stores/assistant";
import { useWindowsStore } from "@/stores/windows";
import { microphoneLine } from "@/services/speech-text";
import { setSfxMuted, sfx } from "@/services/sfx";
import AppIcon from "./AppIcon.vue";

/**
 * 落笔处：文字 + 按住说话。
 *
 * 语音规则沿用原有约束：识别文本只回填输入框，用户确认后按 Enter 才发送；
 * 麦克风不可用时不进入录音视觉，只说明原因。
 */
withDefaults(defineProps<{ placeholder?: string; autofocus?: boolean; size?: "md" | "lg" }>(), {
  // 与舞台对话框同一句；窄窗口（440）下也排得进一行
  placeholder: "写给星笺……（回车寄出）",
  autofocus: false,
  size: "md",
});
const emit = defineEmits<{ (e: "sent", text: string): void }>();

const assistant = useAssistantStore();
const windows = useWindowsStore();

const text = ref("");
const area = ref<HTMLTextAreaElement | null>(null);
const holding = ref(false);
const notice = ref("");
const elapsed = ref(0);
let tick = 0;
let noticeTimer = 0;

const micEnabled = computed(() => (windows.loaded ? windows.settings.micEnabled : null));
const canRecord = computed(() => micEnabled.value === true && assistant.micMode !== "unavailable");
const capturing = computed(() => assistant.micMode === "capturing" || holding.value);
const transcribing = computed(() => assistant.voice.phase === "transcribing");
const blockedReason = computed(() => microphoneLine(assistant.speech, micEnabled.value).detail);
const progress = computed(() => Math.min(1, elapsed.value / VOICE_MAX_SECONDS));

function say(message: string) {
  notice.value = message;
  window.clearTimeout(noticeTimer);
  noticeTimer = window.setTimeout(() => (notice.value = ""), 4600);
}

function autosize() {
  const el = area.value;
  if (!el) return;
  el.style.height = "auto";
  el.style.height = Math.min(el.scrollHeight, 112) + "px";
}

watch(text, () => nextTick(autosize));

async function send() {
  const v = text.value.trim();
  if (!v || assistant.busy) return;
  text.value = "";
  sfx.send();
  emit("sent", v);
  await assistant.send(v);
}

function onKey(e: KeyboardEvent) {
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
    e.preventDefault();
    void send();
  }
}

async function press(e: PointerEvent) {
  if (e.button !== 0) return;
  if (!canRecord.value) {
    sfx.error();
    say(blockedReason.value || "麦克风现在用不了，可以先打字告诉我");
    return;
  }
  (e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId);
  holding.value = true;
  notice.value = "";
  sfx.listenOn();
  // 让提示音先播完再开麦，免得录进去
  await new Promise((r) => setTimeout(r, 140));
  setSfxMuted(true);
  elapsed.value = 0;
  const t0 = performance.now();
  window.clearInterval(tick);
  tick = window.setInterval(() => (elapsed.value = (performance.now() - t0) / 1000), 100);
  if (!holding.value) {
    // 按得太短：开麦前就松手了，什么都不录
    stopTicker();
    return;
  }
  const started = await assistant.startVoice();
  if (!started) {
    stopTicker();
    holding.value = false;
    if (assistant.voice.error) say(assistant.voice.error);
  }
}

function stopTicker() {
  window.clearInterval(tick);
  tick = 0;
  setSfxMuted(false);
}

async function release() {
  if (!holding.value) return;
  holding.value = false;
  stopTicker();
  sfx.listenOff();
  const heard = await assistant.stopVoice();
  if (assistant.voice.error) say(assistant.voice.error);
  if (heard) {
    text.value = heard;
    await nextTick();
    area.value?.focus();
    say("听到了，看看对不对，回车发给我");
  }
}

async function cancel() {
  if (!capturing.value) return false;
  holding.value = false;
  stopTicker();
  await assistant.cancelVoice();
  say("这段不算，已丢掉");
  return true;
}

function focus() {
  area.value?.focus();
}

function fill(value: string) {
  text.value = value;
  void nextTick(focus);
}

defineExpose({ focus, fill, cancel });

onBeforeUnmount(() => {
  stopTicker();
  window.clearTimeout(noticeTimer);
});
</script>

<template>
  <div class="composer" :class="[size, { capturing, transcribing, busy: assistant.busy }]">
    <transition name="rise">
      <p v-if="notice" class="notice">{{ notice }}</p>
    </transition>

    <div class="bar">
      <button
        class="orb no-drag"
        :class="{ off: !canRecord }"
        :title="canRecord ? `按住说话，松开结束（最长 ${VOICE_MAX_SECONDS} 秒，Esc 取消）` : blockedReason"
        @pointerdown="press"
        @pointerup="release"
        @pointercancel="release"
        @contextmenu.prevent
      >
        <svg class="timer" viewBox="0 0 44 44" aria-hidden="true">
          <circle cx="22" cy="22" r="20" pathLength="1" :style="{ strokeDashoffset: 1 - progress }" />
        </svg>
        <span class="halo" />
        <AppIcon name="mic" :size="17" :stroke="1.7" />
      </button>

      <div class="input-wrap">
        <textarea
          ref="area"
          v-model="text"
          rows="1"
          class="input no-drag"
          :placeholder="placeholder"
          :autofocus="autofocus"
          @keydown="onKey"
        />
        <div class="listening" aria-live="polite">
          <span class="bars"><i v-for="n in 5" :key="n" :style="{ '--n': n }" /></span>
          <span class="mono">在听… {{ elapsed.toFixed(1) }}s</span>
          <span class="hint mono">松开结束 · Esc 不要了</span>
        </div>
        <div class="decoding">正在辨认你说的话…</div>
      </div>

      <button class="send no-drag" :disabled="!text.trim() || assistant.busy" title="寄出（Enter）" @click="send">
        <svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M4 12h14M13 6l6 6-6 6" /></svg>
      </button>
    </div>
  </div>
</template>

<style scoped>
/* 金色细线分隔，其余都压在珐琅上 */
.composer {
  position: relative;
  padding-top: 10px;
  border-top: 1px solid rgba(201, 164, 99, 0.55);
  font-family: var(--f-serif);
}

/* 提示：一张小纸签，浮在输入栏上方 */
.notice {
  position: absolute;
  left: 0;
  right: 0;
  bottom: calc(100% + 8px);
  margin: 0;
  padding: 7px 14px;
  font-size: var(--fs-2);
  color: var(--ink);
  background: var(--ivory) var(--paper) 0 0 / 256px;
  box-shadow: 0 3px 8px rgba(0, 0, 0, 0.5), inset 0 0 0 1px rgba(138, 106, 47, 0.7);
  z-index: 5;
}

.bar {
  display: flex;
  align-items: center;
  gap: 8px;
}

/* 话筒：黄铜圆钮。悬停只转边框那一层，钮本身不动 */
.orb {
  position: relative;
  isolation: isolate;
  display: grid;
  place-items: center;
  width: 40px;
  height: 40px;
  flex: none;
  border-radius: 50%;
  color: var(--gold-hi);
  filter: drop-shadow(0 3px 5px rgba(0, 0, 0, 0.5));
  transition: filter 0.2s;
  touch-action: none;
}

.orb::before {
  content: "";
  position: absolute;
  inset: 0;
  z-index: -1;
  background: url("/assets/stage/medallion.webp") center / contain no-repeat;
}

.lg .orb {
  width: 44px;
  height: 44px;
}

.orb:hover::before {
  animation: spin 7s linear infinite;
}

.capturing .orb {
  color: #fff;
  filter: drop-shadow(0 0 12px rgba(167, 154, 224, 0.9));
}

.capturing .orb::before {
  animation: spin 2.4s linear infinite;
}

.orb.off {
  filter: grayscale(1) opacity(0.6);
}

/* 录音时一圈薰衣草光晕外扩 */
.halo {
  position: absolute;
  inset: -4px;
  border-radius: 50%;
  border: 1px solid var(--lav);
  opacity: 0;
  pointer-events: none;
}

.capturing .halo {
  animation: halo 1.4s var(--ease) infinite;
}

.timer {
  position: absolute;
  inset: -4px;
  width: calc(100% + 8px);
  height: calc(100% + 8px);
  transform: rotate(-90deg);
  pointer-events: none;
}

.timer circle {
  fill: none;
  stroke: var(--gold-hi);
  stroke-width: 2;
  stroke-linecap: round;
  stroke-dasharray: 1;
  stroke-dashoffset: 1;
  opacity: 0;
  transition: stroke-dashoffset 120ms linear, opacity var(--t-fast);
}

.capturing .timer circle {
  opacity: 1;
}

/* 底线式输入框；聆听 / 辨认时盖一层说明 */
.input-wrap {
  position: relative;
  flex: 1;
  min-width: 0;
  border-bottom: 1px solid rgba(241, 232, 212, 0.3);
  transition: border-color var(--t-fast) var(--ease);
}

.input-wrap:focus-within {
  border-bottom-color: var(--gold);
}

.input {
  display: block;
  width: 100%;
  resize: none;
  max-height: 112px;
  padding: 8px 4px;
  line-height: 1.5;
  font-family: var(--f-serif);
  font-size: var(--fs-3);
  color: var(--ivory);
  transition: opacity var(--t-fast);
  /* 高度随内容长（最多 112px），超出后能滚但不画滚动条：系统滚动条带箭头，和底线式输入框不搭 */
  scrollbar-width: none;
}

.lg .input {
  font-size: var(--fs-3);
}

/* 聚焦由底线变金表达，文本框自身不再画框 */
.input:focus-visible {
  outline: none;
}

.input::placeholder {
  color: var(--ivory-dim);
}

.listening,
.decoding {
  position: absolute;
  inset: 0;
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 0 4px;
  font-size: var(--fs-1);
  color: var(--lav);
  opacity: 0;
  pointer-events: none;
  transition: opacity var(--t) var(--ease);
}

.listening .mono {
  font-family: var(--f-mono);
  font-size: var(--fs-0);
  letter-spacing: 0.06em;
}

.listening .hint {
  margin-left: auto;
  color: var(--ivory-dim);
  white-space: nowrap;
}

.capturing .input,
.transcribing .input {
  opacity: 0;
}

.capturing .listening,
.transcribing:not(.capturing) .decoding {
  opacity: 1;
}

.decoding {
  background: linear-gradient(90deg, var(--ivory-dim), var(--ivory), var(--ivory-dim));
  background-size: 200% 100%;
  -webkit-background-clip: text;
  background-clip: text;
  color: transparent;
  animation: shimmer 1.6s linear infinite;
}

/* 装饰性声纹：表示「正在采集」，不代表实时音量（音频不经过前端） */
.bars {
  display: inline-flex;
  align-items: center;
  gap: 3px;
  height: 18px;
}

.bars i {
  width: 3px;
  height: 100%;
  background: var(--lav);
  animation: eq 0.9s ease-in-out infinite;
  animation-delay: calc(var(--n) * -0.17s);
  transform-origin: center;
}

/* 寄出：斜切的金色渐变 */
.send {
  display: grid;
  place-items: center;
  width: 48px;
  height: 40px;
  flex: none;
  color: var(--night);
  background: linear-gradient(180deg, var(--gold-hi), var(--gold) 60%, #8a6a2f);
  clip-path: polygon(8px 0, 100% 0, calc(100% - 8px) 100%, 0 100%);
  transition: filter var(--t-fast), opacity var(--t);
}

.send:hover:not(:disabled) {
  filter: brightness(1.08);
}

.send:disabled {
  opacity: 0.35;
}

.busy .send:disabled {
  opacity: 0.6;
  animation: pulse 1.2s ease-in-out infinite;
}

@keyframes spin {
  to {
    transform: rotate(360deg);
  }
}

@keyframes halo {
  from {
    transform: scale(0.9);
    opacity: 0.9;
  }
  to {
    transform: scale(1.6);
    opacity: 0;
  }
}

@keyframes eq {
  0%,
  100% {
    transform: scaleY(0.25);
  }
  50% {
    transform: scaleY(1);
  }
}

@keyframes shimmer {
  to {
    background-position: -200% 0;
  }
}

@keyframes pulse {
  50% {
    filter: brightness(1.25);
  }
}
</style>
