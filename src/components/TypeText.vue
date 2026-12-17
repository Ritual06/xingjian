<script setup lang="ts">
import { onBeforeUnmount, ref, watch } from "vue";

/**
 * 逐字浮现：新回信一个字一个字落到纸上。
 * - `animate=false`（历史消息）直接整段显示；
 * - 点击跳过；减少动态效果时也直接显示；
 * - 每个字带一次淡入+轻微上浮，不是生硬的打字机光标。
 */
const props = withDefaults(defineProps<{ text: string; animate?: boolean; speed?: number }>(), {
  animate: true,
  speed: 26,
});
const emit = defineEmits<{ (e: "done"): void }>();

const shown = ref(0);
let timer = 0;

function calm() {
  return (
    document.documentElement.classList.contains("calm") ||
    window.matchMedia?.("(prefers-reduced-motion: reduce)").matches
  );
}

function finish() {
  window.clearInterval(timer);
  timer = 0;
  if (shown.value !== props.text.length) {
    shown.value = props.text.length;
  }
  emit("done");
}

function run() {
  window.clearInterval(timer);
  if (!props.animate || calm()) {
    shown.value = props.text.length;
    emit("done");
    return;
  }
  shown.value = 0;
  timer = window.setInterval(() => {
    // 标点后稍停，读起来有呼吸
    shown.value += 1;
    if (shown.value >= props.text.length) finish();
  }, props.speed);
}

watch(() => props.text, run, { immediate: true });
onBeforeUnmount(() => window.clearInterval(timer));
</script>

<template>
  <span class="type" @click="finish"
    ><span v-for="(ch, i) in text.slice(0, shown)" :key="i" class="ch">{{ ch }}</span
    ><span v-if="shown < text.length" class="ghost">{{ text.slice(shown) }}</span></span
  >
</template>

<style scoped>
.type {
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

.ch {
  animation: ink 420ms var(--ease) both;
}

/* 未写出的部分占位但不可见：段落高度一开始就定好，列表不会边写边跳 */
.ghost {
  visibility: hidden;
}

@keyframes ink {
  from {
    opacity: 0;
    filter: blur(3px);
  }
}
</style>
