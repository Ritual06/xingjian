<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref, watch } from "vue";
import type { Application } from "pixi.js";
import type { Cubism4InternalModel, Live2DModel } from "pixi-live2d-display/cubism4";
import type { AssistantState } from "@/types/assistant";

const props = defineProps<{
  state: AssistantState;
  speaking: boolean;
  suspended: boolean;
  calm: boolean;
}>();
const emit = defineEmits<{ ready: []; failed: [reason: string] }>();
const canvas = ref<HTMLCanvasElement>();
const assets = "/assets/live2d/local";
const frameInterval = 1000 / 30;

let app: Application | undefined;
let model: Live2DModel | undefined;
let loaded = false;
let disposed = false;
let frame = 0;
let lastFrame = 0;
let speakingTime = 0;
let mouthWasOpen = false;
let playedState: AssistantState | undefined;
let resize: ResizeObserver | undefined;
let coreScript: HTMLScriptElement | undefined;
let cancelLoad: (() => void) | undefined;

function loadCore() {
  if ("Live2DCubismCore" in window) return Promise.resolve();
  return new Promise<void>((resolve, reject) => {
    cancelLoad = () => reject(new Error("Live2D 加载已取消"));
    const script = document.createElement("script");
    coreScript = script;
    script.src = assets + "/live2dcubismcore.min.js";
    script.onload = () => {
      if ("Live2DCubismCore" in window) resolve();
      else reject(new Error("Cubism Core 未初始化"));
    };
    script.onerror = () => reject(new Error("未能加载本地 Cubism Core"));
    document.head.append(script);
  });
}

function draw() {
  if (!app || !model || !canvas.value || !loaded) return;
  const width = canvas.value.clientWidth;
  const height = canvas.value.clientHeight;
  if (width < 1 || height < 1) return;
  if (app.screen.width !== width || app.screen.height !== height) {
    app.renderer.resize(width, height);
  }
  model.scale.set(Math.min(width / model.internalModel.width, height / model.internalModel.height));
  model.position.set(width / 2, 0);
  app.render();
}

function fail(error: unknown) {
  if (disposed) return;
  dispose();
  emit("failed", error instanceof Error ? error.message : String(error));
}

function renderFrame(now: number) {
  if (disposed || props.suspended || props.calm || !loaded || !model) return;
  try {
    const elapsed = now - lastFrame;
    if (elapsed >= frameInterval - 0.5) {
      const step = Math.min(elapsed, 100);
      lastFrame = now;
      speakingTime = props.speaking ? speakingTime + step : 0;
      model.update(step);
      draw();
    }
    frame = requestAnimationFrame(renderFrame);
  } catch (error) {
    fail(error);
  }
}

function syncState() {
  if (!loaded || !model || props.suspended || props.calm || playedState === props.state) return;
  playedState = props.state;
  const internal = model.internalModel as Cubism4InternalModel;
  const manager = internal.motionManager;
  manager.stopAllMotions();
  if (props.state !== "idle" && manager.definitions[props.state]?.length) {
    void model.motion(props.state, 0).catch(fail);
  }
  const expressions = manager.expressionManager;
  if (expressions) {
    const index = expressions.getExpressionIndex(props.state);
    if (index >= 0) void model.expression(index).catch(fail);
    else {
      expressions.reserveExpressionIndex = -1;
      expressions.resetExpression();
    }
  }
}

function syncPlayback() {
  cancelAnimationFrame(frame);
  if (!loaded || !model || props.suspended) return;
  lastFrame = performance.now();
  if (props.calm) {
    speakingTime = 0;
    if (mouthWasOpen) model.update(1);
    draw();
    return;
  }
  syncState();
  frame = requestAnimationFrame(renderFrame);
}

function dispose() {
  disposed = true;
  cancelLoad?.();
  cancelAnimationFrame(frame);
  resize?.disconnect();
  if (coreScript) {
    coreScript.onload = null;
    coreScript.onerror = null;
  }
  coreScript?.remove();
  try {
    try {
      model?.destroy({ children: true, texture: true, baseTexture: true });
    } finally {
      app?.destroy(false, { children: true });
    }
  } catch (error) {
    console.warn("Live2D 资源释放失败", error);
  }
}

onMounted(async () => {
  const view = canvas.value;
  if (!view) return;
  const timeout = window.setTimeout(() => fail(new Error("Live2D 初始化超时")), 12000);
  try {
    await loadCore();
    if (disposed) return;
    const [pixi, csp, cubism] = await Promise.all([
      import("pixi.js"),
      import("@pixi/unsafe-eval"),
      import("pixi-live2d-display/cubism4"),
    ]);
    if (disposed) return;
    csp.install(pixi);
    cubism.config.sound = false;
    if (!pixi.utils.isWebGLSupported()) throw new Error("当前窗口不支持 WebGL");
    app = new pixi.Application({
      view, autoStart: false, sharedTicker: false, backgroundAlpha: 0,
      resolution: Math.min(window.devicePixelRatio || 1, 2),
    });
    await new Promise<void>((resolve, reject) => {
      cancelLoad = () => reject(new Error("Live2D 加载已取消"));
      model = cubism.Live2DModel.fromSync(assets + "/model/model.model3.json", {
        autoInteract: false, autoUpdate: false, onLoad: resolve, onError: reject,
      });
    });
    if (disposed || !model) return;
    const internal = model.internalModel as Cubism4InternalModel;
    internal.on("beforeModelUpdate", () => {
      const talking = props.speaking && !props.calm && !props.suspended;
      if (talking || mouthWasOpen) {
        const value = talking ? 0.18 + 0.52 * Math.abs(Math.sin(speakingTime / 95)) : 0;
        internal.coreModel.setParameterValueById("ParamMouthOpenY", value);
      }
      mouthWasOpen = talking;
    });
    model.anchor.set(0.5, 0);
    app.stage.addChild(model);
    loaded = true;
    draw();
    resize = new ResizeObserver(() => {
      if (!disposed && !props.suspended) {
        try { draw(); } catch (error) { fail(error); }
      }
    });
    resize.observe(view);
    syncPlayback();
    emit("ready");
  } catch (error) {
    fail(error);
  } finally {
    cancelLoad = undefined;
    window.clearTimeout(timeout);
  }
});

watch(() => props.state, syncState);
watch(() => [props.suspended, props.calm], () => {
  try { syncPlayback(); } catch (error) { fail(error); }
});
onBeforeUnmount(() => {
  if (!disposed) dispose();
});
</script>

<template>
  <canvas ref="canvas" role="img" aria-label="Live2D 角色预览"
    @webglcontextlost="fail(new Error('Live2D WebGL 上下文丢失'))" />
</template>

<style scoped>
canvas {
  display: block;
  height: 100%;
  width: 100%;
  pointer-events: none;
}
</style>
