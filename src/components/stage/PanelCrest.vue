<script setup lang="ts">
/**
 * 面板顶饰：本地生图的装饰艺术风金饰条——中央八芒星嵌蓝宝石、两侧细金线与菱形小饰（用户嫌卷草版太繁琐，改简洁版）。
 * 素材 public/assets/stage/panel-crest.webp（400×61，scripts/cutout_ornament.py 抠底，蓝宝石在竖直正中）。
 * 竖直中线应压在面板金色上沿；宽度由使用处的 CSS 定，高度按比例自动。
 */
</script>

<template>
  <img class="panel-crest" src="/assets/stage/panel-crest.webp" alt="" draggable="false" />
</template>

<style scoped>
.panel-crest {
  display: block;
  height: auto;
  filter: drop-shadow(0 2px 3px rgba(0, 0, 0, 0.55));
}
</style>
