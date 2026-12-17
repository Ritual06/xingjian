<script setup lang="ts">
/**
 * 线性图标集：统一 24×24、1.6 描边、圆头圆角。
 * 不引入图标库，避免额外体积与风格不一致。
 */
withDefaults(
  defineProps<{
    name: keyof typeof ICONS;
    size?: number;
    stroke?: number;
    filled?: boolean;
  }>(),
  { size: 18, stroke: 1.6, filled: false },
);

const ICONS = {
  chat: ["M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"],
  command: ["M9 6a3 3 0 1 0-3 3h12a3 3 0 1 0-3-3v12a3 3 0 1 0 3-3H6a3 3 0 1 0 3 3z"],
  tool: [
    "M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.7-3.7a6 6 0 0 1-7.9 7.9l-6.9 6.9a2.1 2.1 0 0 1-3-3l6.9-6.9a6 6 0 0 1 7.9-7.9z",
  ],
  music: ["M9 18V5l12-2v13", "M6 21a3 3 0 1 0 0-6 3 3 0 0 0 0 6z", "M18 19a3 3 0 1 0 0-6 3 3 0 0 0 0 6z"],
  file: ["M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z", "M14 3v5h5"],
  settings: ["M4 6h10", "M18 6h2", "M4 12h4", "M12 12h8", "M4 18h10", "M18 18h2", "M16 4v4", "M8 10v4", "M16 16v4"],
  play: ["M8 5.4v13.2L19 12z"],
  pause: ["M8.2 5h3v14h-3z", "M12.8 5h3v14h-3z"],
  next: ["M6 5.2 15.2 12 6 18.8z", "M16.8 5H19v14h-2.2z"],
  prev: ["M18 5.2 8.8 12 18 18.8z", "M5 5h2.2v14H5z"],
  search: ["M11 18a7 7 0 1 0 0-14 7 7 0 0 0 0 14z", "M16.2 16.2L21 21"],
  folder: ["M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"],
  apps: ["M4 4h6v6H4z", "M14 4h6v6h-6z", "M4 14h6v6H4z", "M14 14h6v6h-6z"],
  monitor: ["M3 5h18v11H3z", "M8 20h8", "M12 16v4"],
  mic: ["M12 3a3 3 0 0 0-3 3v6a3 3 0 0 0 6 0V6a3 3 0 0 0-3-3z", "M19 11a7 7 0 0 1-14 0", "M12 18v3"],
  send: ["M21 3L10 14", "M21 3l-7 18-4-7-7-4z"],
  close: ["M6 6l12 12", "M18 6L6 18"],
  minimize: ["M5 12h14"],
  pin: ["M9 4h6l-1 5 3.5 3H6.5L10 9z", "M12 15v5"],
  check: ["M20 6L9 17l-5-5"],
  alert: ["M12 4l9 16H3z", "M12 10v4", "M12 17.2v.1"],
  volume: ["M4 10v4h3l4 3V7L7 10z", "M15 9a4 4 0 0 1 0 6", "M17.5 6.5a7.5 7.5 0 0 1 0 11"],
  copy: ["M9 9h9a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1H9a1 1 0 0 1-1-1v-9a1 1 0 0 1 1-1z", "M6 15H5a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1h9a1 1 0 0 1 1 1v1"],
  external: ["M14 4h6v6", "M20 4l-8 8", "M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5"],
  clock: ["M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18z", "M12 7v5l3 2"],
  sparkle: ["M12 3l2 6 6 2-6 2-2 6-2-6-6-2 6-2z"],
  chevron: ["M6 9l6 6 6-6"],
  arrowUp: ["M12 20V5", "M6 11l6-6 6 6"],
  plus: ["M12 5v14", "M5 12h14"],
  heart: ["M12 20s-7-4.5-7-9.5A3.5 3.5 0 0 1 12 7a3.5 3.5 0 0 1 7 3.5C19 15.5 12 20 12 20z"],
  list: ["M8 6h12", "M8 12h12", "M8 18h12", "M4 6v.1", "M4 12v.1", "M4 18v.1"],
  wave: ["M4 11v2", "M8 8v8", "M12 5v14", "M16 9v6", "M20 11v2"],
  collapse: ["M15 6l-6 6 6 6"],
  expand: ["M9 6l6 6-6 6"],
  refresh: ["M20 11a8 8 0 1 0-2.5 6.5", "M20 5v6h-6"],
  game: ["M7 8h10a4 4 0 0 1 4 4v1a3 3 0 0 1-5.5 1.7L14 13h-4l-1.5 1.7A3 3 0 0 1 3 13v-1a4 4 0 0 1 4-4z", "M8 10v2", "M7 11h2", "M16.5 10.5v.1", "M18 12v.1"],
  power: ["M12 4v8", "M7.5 7a7 7 0 1 0 9 0"],
  shield: ["M12 3l8 3v6c0 4.5-3.4 7.7-8 9-4.6-1.3-8-4.5-8-9V6z"],
  info: ["M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18z", "M12 11v5", "M12 8v.1"],
  grid: ["M4 6h16", "M4 12h16", "M4 18h16"],
  ear: ["M8 9a4 4 0 0 1 8 0c0 2-2 2.5-2 4.5", "M10 20a4 4 0 0 1-2-3.5", "M14 14.5a4 4 0 0 1-4 4"],
} as const;

const FILLED = new Set(["play", "prev", "next", "pause"]);
</script>

<template>
  <svg
    :width="size"
    :height="size"
    viewBox="0 0 24 24"
    :fill="filled || FILLED.has(name) ? 'currentColor' : 'none'"
    :stroke="filled || FILLED.has(name) ? 'none' : 'currentColor'"
    :stroke-width="stroke"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
    class="icon"
  >
    <path v-for="(d, i) in ICONS[name]" :key="i" :d="d" />
  </svg>
</template>

<style scoped>
.icon {
  display: block;
  flex: none;
}
</style>
