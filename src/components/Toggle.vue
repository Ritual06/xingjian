<script setup lang="ts">
import { sfx } from "@/services/sfx";

const props = defineProps<{ modelValue: boolean; label: string; disabled?: boolean }>();
const emit = defineEmits<{ (e: "update:modelValue", v: boolean): void }>();

function flip() {
  if (props.disabled) return;
  sfx.tap();
  emit("update:modelValue", !props.modelValue);
}
</script>

<template>
  <button class="tg" :class="{ on: modelValue }" role="switch" :aria-checked="modelValue" :aria-label="label" :disabled="disabled" @click="flip">
    <i />
  </button>
</template>

<style scoped>
/* 一道细轨，上面一枚菱形拨片：开为金，关为象牙淡 */
.tg {
  position: relative;
  width: 40px;
  height: 22px;
  flex: none;
}

.tg::before {
  content: "";
  position: absolute;
  left: 0;
  right: 0;
  top: 50%;
  height: 1px;
  background: var(--ivory-dim);
  transition: background var(--t) var(--ease);
}

.tg i {
  position: absolute;
  top: 5px;
  left: 0;
  width: 12px;
  height: 12px;
  transform: rotate(45deg);
  background: var(--ivory-dim);
  box-shadow: 0 0 0 3px #191a30;
  transition: left var(--t) var(--spring), background var(--t);
}

.tg.on::before {
  background: var(--gold);
}

.tg.on i {
  left: 28px;
  background: var(--gold);
}

.tg:disabled {
  opacity: 0.4;
}
</style>
