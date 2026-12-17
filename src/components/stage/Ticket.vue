<script setup lang="ts">
/**
 * 一张票据：对话框里的结果卡与星盘「查找」抽屉共用，外观与按钮一致。
 *
 * 票据素材（public/assets/stage/ticket-*.webp，492 宽）左端是带铜版画的票根，
 * 票根与票面之间的齿孔线在 x≈158。九宫格左切片取到 172，齿孔整条留在票根里；
 * 文字从齿孔右边再空出一点开始，不会压在剪切线上。
 */
defineProps<{
  kind: "file" | "music" | "app";
  title: string;
  /** 第二行：路径或说明（宋体，长了省略） */
  sub?: string;
  /** 第二行右端：日期 · 大小（等宽，始终看得见） */
  meta?: string;
}>();
</script>

<template>
  <article class="ticket" :class="kind">
    <div class="info">
      <b :title="title">{{ title }}</b>
      <small v-if="sub || meta" class="line">
        <span v-if="sub" class="sub" :title="sub">{{ sub }}</span>
        <span v-if="meta" class="meta">{{ meta }}</span>
      </small>
    </div>
    <div class="acts"><slot /></div>
  </article>
</template>

<style scoped>
.ticket {
  position: relative;
  display: flex;
  align-items: center;
  gap: 8px;
  height: 66px;
  /* 82 = 票根（含齿孔），再空 16 才开始写字 */
  padding: 0 16px 0 98px;
  color: var(--ink);
  filter: drop-shadow(0 3px 5px rgba(0, 0, 0, 0.45));
}

.ticket::before {
  content: "";
  position: absolute;
  inset: 0;
  z-index: -1;
  border-style: solid;
  border-width: 0 44px 0 82px;
  border-image: url("/assets/stage/ticket-file.webp") 0 92 0 172 fill / 0 44px 0 82px stretch;
}

.ticket.music::before {
  border-image-source: url("/assets/stage/ticket-music.webp");
}

.ticket.app::before {
  border-image-source: url("/assets/stage/ticket-app.webp");
}

.info {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  justify-content: center;
  gap: 2px;
}

.info b {
  font: 600 var(--fs-2) / 1.3 var(--f-serif);
  letter-spacing: 0.02em;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.line {
  display: flex;
  align-items: baseline;
  gap: 10px;
  min-width: 0;
  font-size: var(--fs-0);
  color: var(--ink-2);
}

/* 路径里多是中文：用正文宋体，不用等宽（中文落到系统字体上会显得很「假」） */
.sub {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-family: var(--f-serif);
}

.meta {
  flex: none;
  font-family: var(--f-mono);
  letter-spacing: 0.02em;
}

.acts {
  display: flex;
  align-items: center;
  gap: 6px;
}

/* 票面按钮：像盖在票上的墨色小戳——双线框、无底色，悬停变成深靛实底 */
.acts :slotted(button) {
  min-height: 28px;
  padding: 2px 10px;
  font: 600 var(--fs-1) var(--f-serif);
  letter-spacing: 0.06em;
  color: #3a2f3f;
  background: transparent;
  border: 1px solid rgba(58, 47, 63, 0.6);
  border-radius: 2px;
  box-shadow: inset 0 0 0 2px rgba(234, 223, 198, 0.9), inset 0 0 0 3px rgba(58, 47, 63, 0.28);
  cursor: pointer;
  transition: background 0.15s, color 0.15s;
}

.acts :slotted(button:hover:not(:disabled)) {
  color: var(--ivory);
  background: var(--indigo);
  box-shadow: none;
}

.acts :slotted(button:disabled) {
  opacity: 0.45;
  cursor: default;
}
</style>
