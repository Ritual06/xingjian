<script setup lang="ts">
import { onMounted, watchEffect } from "vue";
import MainPanel from "@/pages/MainPanel.vue";
import StageWindow from "@/pages/StageWindow.vue";
import { isTauri, resolveWindowKind } from "@/services/platform";
import { bridgeTauriEvents } from "@/services/events";
import { useWindowsStore } from "@/stores/windows";

/** 两个窗口：信笺本（main）与舞台（pet：桌宠、对话框、星盘、唱片挂件都在里面） */
const kind = resolveWindowKind();
const preview = !isTauri() && kind === "main";
const windows = useWindowsStore();
const view = kind === "main" ? MainPanel : StageWindow;

// 「减少动态效果」对所有窗口生效：挂在 <html> 上，由 theme.css 统一收敛动画
watchEffect(() => {
  document.documentElement.classList.toggle("calm", windows.settings.reduceMotion);
});

onMounted(() => {
  void bridgeTauriEvents();
  void windows.init();
});
</script>

<template>
  <div class="root" :class="[`win-${kind}`, { preview }]">
    <component :is="view" />
  </div>
</template>

<style>
.root {
  width: 100%;
  height: 100%;
  overflow: hidden;
}

.win-pet {
  background: transparent;
}

/* 浏览器单独预览信笺本时铺一层夜色，方便检查透明窗口的观感 */
.root.preview {
  padding: 18px;
  background: radial-gradient(120% 110% at 50% 12%, #1a2150 0%, #0a0d24 52%, #04050f 100%);
}
</style>
