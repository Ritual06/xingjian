<script setup lang="ts">
import { computed, ref } from "vue";
import type { ToolResult } from "@/types/assistant";
import { STATUS_LABEL, toolLabel } from "@/services/labels";
import { sfx } from "@/services/sfx";

/**
 * 回信下方的「办事回执」：压在票据纸面上的一行等宽小签，说清楚做了什么、成没成。
 * 状态取自真实工具结果（不是模型说的话）；点开看原始详情与回读证据。
 */
const props = withDefaults(defineProps<{ result: ToolResult; open?: boolean }>(), { open: false });

const expanded = ref(props.open);
const status = computed(() => STATUS_LABEL[props.result.status]);

function toggle() {
  expanded.value = !expanded.value;
  sfx.tap();
}
</script>

<template>
  <div class="receipt" :class="[status.tone, { expanded }]">
    <button class="head" :title="expanded ? '收起详情' : '查看详情'" @click="toggle">
      <span class="dia" />
      <span class="what">{{ toolLabel(result.tool) }}</span>
      <span class="sep">·</span>
      <span class="state">{{ status.text }}</span>
      <span v-if="result.elapsedMs != null" class="ms">{{ result.elapsedMs }} ms</span>
      <svg class="chev" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M6 9l6 6 6-6" /></svg>
    </button>
    <div class="body-wrap">
      <div class="body">
        <p class="msg">{{ result.message }}</p>
        <ul v-if="result.evidence?.length" class="evidence">
          <li v-for="(e, i) in result.evidence" :key="i">{{ e }}</li>
        </ul>
      </div>
    </div>
  </div>
</template>

<style scoped>
/* 墨色细框的小签，菱形点按结果着色；字一律用墨色，保证纸面上的对比度 */
.receipt {
  display: flex;
  flex-direction: column;
  width: fit-content;
  max-width: 100%;
  color: var(--ink);
  font-family: var(--f-mono);
  background: rgba(255, 250, 238, 0.55);
  border: 1px solid rgba(34, 29, 43, 0.45);
}

.head {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 3px 9px;
  font-size: var(--fs-0);
  letter-spacing: 0.04em;
  color: inherit;
}

.head:hover .what {
  text-decoration: underline;
}

.dia {
  width: 6px;
  height: 6px;
  flex: none;
  transform: rotate(45deg);
  background: var(--ink-2);
}

.ok .dia {
  background: var(--sage);
}

.warn .dia {
  background: #8a6a2f;
}

.err .dia {
  background: var(--rust);
}

.what,
.state {
  font-weight: 700;
}

.sep {
  opacity: 0.5;
}

.ms {
  margin-left: 4px;
  font-size: var(--fs-0);
  color: var(--ink-2);
}

.chev {
  margin-left: auto;
  opacity: 0.6;
  transition: transform var(--t) var(--spring);
}

.expanded .chev {
  transform: rotate(180deg);
}

/* 高度动画：grid 0fr → 1fr，不用量高度 */
.body-wrap {
  display: grid;
  grid-template-rows: 0fr;
  transition: grid-template-rows var(--t) var(--ease);
}

.expanded .body-wrap {
  grid-template-rows: 1fr;
}

.body {
  min-height: 0;
  overflow: hidden;
  padding: 0 9px;
}

.expanded .body {
  padding: 2px 9px 8px;
}

.msg {
  margin: 0;
  font: var(--fs-1)/1.6 var(--f-serif);
  color: var(--ink-2);
  user-select: text;
  overflow-wrap: anywhere;
}

.evidence {
  margin: 6px 0 0;
  padding: 6px 0 0;
  list-style: none;
  border-top: 1px dashed rgba(34, 29, 43, 0.4);
  font-size: var(--fs-0);
  color: var(--ink-2);
  user-select: text;
  overflow-wrap: anywhere;
}
</style>
