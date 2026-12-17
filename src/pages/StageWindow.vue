<script setup lang="ts">
/**
 * 舞台窗口（改版 R2，工作计划第 15 节）：一个铺满桌宠所在显示器工作区的透明窗口，
 * 桌宠、对话框、结果卡、星盘、唱片挂件都画在里面。原来的指令浮窗、搜索窗、音乐窗已下线。
 *
 * 两条铁律：
 * 1. 这里显示的都是后端的真实回读：回合状态来自 `assistant/command` 事件，结果卡来自工具结果，
 *    播放信息来自播放器。连不上就写连不上，不摆演示数据（浏览器预览除外，那里走 bridge 的 mock）。
 * 2. 窗口绝大部分是透明的，哪里能点由本页面报给 Rust（`data-hit` → `set_stage_hit`），
 *    其余区域鼠标直接点到后面的桌面。新增可点的浮层必须带 `data-hit`，否则点不到。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import FrameDial from "@/components/stage/FrameDial.vue";
import Ticket from "@/components/stage/Ticket.vue";
import PanelCrest from "@/components/stage/PanelCrest.vue";
import { bandMid } from "@/components/stage/frame";
import RingDrawer, { type DrawerApp, type DrawerFile, type DrawerMode, type DrawerNow, type MoreAction } from "@/components/stage/RingDrawer.vue";
import { PLATE_CHOICES, plateShape } from "@/components/stage/constellations";
import { prefs } from "@/services/prefs";
import { useAssistantStore, VOICE_MAX_SECONDS } from "@/stores/assistant";
import { useFilesStore } from "@/stores/files";
import { useMusicStore } from "@/stores/music";
import { useWindowsStore } from "@/stores/windows";
import { bridge } from "@/services/tauri-bridge";
import { sfx } from "@/services/sfx";
import { EVENTS, on, requestOpenSettings } from "@/services/events";
import { isTauri } from "@/services/platform";
import { greeting } from "@/services/labels";
import { dialogAnchor, defaultPetPosition, clampPetPosition, fileMeta, parentDir, sideOf, PET_H, PET_W } from "@/components/stage/layout";
import type { AssistantState, ToolResult } from "@/types/assistant";
import type { HitShape } from "@/types/windows";

type Card =
  | { kind: "file"; id: string; name: string; path: string; meta: string }
  | { kind: "music" }
  | { kind: "app"; name: string; detail: string };

const assistant = useAssistantStore();
const windows = useWindowsStore();
const files = useFilesStore();
const music = useMusicStore();
const preview = !isTauri();

const LABEL: Record<AssistantState, { zh: string; en: string; roman: string }> = {
  idle: { zh: "静候", en: "STANDBY", roman: "I" },
  listening: { zh: "在听", en: "LISTENING", roman: "II" },
  thinking: { zh: "在想", en: "PONDERING", roman: "III" },
  executing: { zh: "在做", en: "IN PROGRESS", roman: "IV" },
  success: { zh: "已办妥", en: "DONE", roman: "V" },
  error: { zh: "未办成", en: "FAILED", roman: "VI" },
};

/* ---------- 舞台尺寸：就是窗口的逻辑尺寸（Rust 把窗口铺满工作区） ---------- */
const W = ref(window.innerWidth);
const H = ref(window.innerHeight);
const monitorCount = ref(1);
function measure() {
  W.value = window.innerWidth;
  H.value = window.innerHeight;
}

/* ---------- 状态 ---------- */
const state = computed(() => assistant.state);
const label = computed(() => LABEL[state.value]);
const busy = computed(() => assistant.busy || state.value === "thinking" || state.value === "executing");
const dialogOpen = ref(false);
const ringOpen = ref(false);
const petHidden = computed(() => !windows.settings.pet.visible);
const muted = computed(() => !windows.settings.micEnabled);
const speaking = ref(false);
const input = ref("");
const userLine = ref("");
const reply = ref("");
const cards = ref<Card[]>([]);
const toast = ref("");
const poked = ref(false);
const pageHidden = ref(document.hidden);
const inputEl = ref<HTMLInputElement | null>(null);
const deskEl = ref<HTMLElement | null>(null);

let typeTimer = 0;
let toastTimer = 0;
let hoverTimer = 0;
let leaveTimer = 0;
let offs: Array<() => void> = [];

/* ---------- 回信：逐字写出来 ---------- */
let fullReply = "";
function say(text: string) {
  window.clearInterval(typeTimer);
  fullReply = text;
  reply.value = "";
  if (windows.settings.reduceMotion) {
    reply.value = text;
    return;
  }
  let i = 0;
  typeTimer = window.setInterval(() => {
    i += 1;
    reply.value = text.slice(0, i);
    if (i >= text.length) window.clearInterval(typeTimer);
  }, 26);
}

/** 点一下正文：不等逐字写完，直接看全句 */
function skipTyping() {
  window.clearInterval(typeTimer);
  if (fullReply) reply.value = fullReply;
}

function flash(text: string) {
  if (!text) return;
  toast.value = text;
  window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => (toast.value = ""), 3200);
}

/** 工具结果的一句话：成功照说，失败和待确认也照说，不替它改口 */
function report(result: ToolResult) {
  flash(result.message);
}

/* ---------- 一轮对话：寄出 → 后端事件驱动状态 → 回信与结果卡 ---------- */
async function submit() {
  const text = input.value.trim();
  if (!text || busy.value) return;
  input.value = "";
  userLine.value = text;
  reply.value = "";
  fullReply = "";
  cards.value = [];
  seal.value = null;
  await assistant.send(text);
}

/** 火漆：跟着「这一轮的结果」走，回到静候后也留着，直到下一次寄出 */
const seal = ref<"success" | "error" | null>(null);
function sealOf(result: ToolResult | undefined): "success" | "error" | null {
  if (!result) return null;
  if (result.status === "success") return "success";
  if (result.status === "failed" || result.status === "denied") return "error";
  return null;
}

/** 结果卡：只从**这一轮的工具结果**里取，卡上的按钮直接对真实对象办事 */
function cardsOf(result: ToolResult | undefined): Card[] {
  if (!result) return [];
  if (result.tool === "file.search") {
    return files.results.slice(0, 5).map((hit) => ({
      kind: "file",
      id: hit.id,
      name: hit.name,
      path: parentDir(hit.path, hit.name),
      meta: fileMeta(hit),
    }));
  }
  if (result.status !== "success") return [];
  if (result.tool.startsWith("music.")) return [{ kind: "music" }];
  if (result.tool === "app.launch") {
    const name = result.message.match(/打开了?「([^」]+)」/)?.[1];
    return name ? [{ kind: "app", name, detail: "开始菜单 · 已安装" }] : [];
  }
  return [];
}

// 新的回信（本窗口发的，或信笺本那边聊完广播过来的）：写进对话框
watch(
  () => assistant.messages.length,
  (n, old) => {
    if (!old || n <= old) return; // 开场白不算
    const last = assistant.messages[n - 1];
    if (last.role !== "assistant") return;
    const asked = [...assistant.messages].reverse().find((m) => m.role === "user");
    if (asked) userLine.value = asked.text;
    cards.value = cardsOf(last.result);
    seal.value = sealOf(last.result) ?? (last.state === "error" ? "error" : null);
    if (last.result?.tool.startsWith("music.")) void music.refresh();
    if (last.text !== fullReply) say(last.text);
  },
);

// 后端中途说的话（没办成的原因、要你补充的问题）：也写进对话框
watch(
  () => assistant.bubble,
  (text) => {
    if (text && text !== fullReply) say(text);
  },
);

// 语音会话的异步失败（超时、拔麦）：提示出来
watch(
  () => assistant.voice.error,
  (error) => {
    if (error) flash(error);
  },
);

/* ---------- 在做：后端不报进度，连星成座循环走；超过 1.5 秒写出已经等了多久 ---------- */
const progress = ref(0);
const waited = ref(0);
let progressRaf = 0;
watch(
  state,
  (s) => {
    cancelAnimationFrame(progressRaf);
    progress.value = 0;
    waited.value = 0;
    if (s === "success") leoRun.value++;
    if (s !== "executing" && s !== "thinking") return;
    const t0 = performance.now();
    const step = (now: number) => {
      const elapsed = now - t0;
      waited.value = elapsed / 1000;
      progress.value = (elapsed % 2600) / 2600;
      progressRaf = requestAnimationFrame(step);
    };
    progressRaf = requestAnimationFrame(step);
  },
);
const waitedText = computed(() => (waited.value >= 1.5 ? `（${Math.floor(waited.value)} 秒）` : ""));
const statusText = computed(() => {
  if (speaking.value && state.value === "idle") return "正在说给你听 · 点她一下就停";
  if (state.value === "executing") return `正在办……${waitedText.value}`;
  if (state.value === "thinking") return `${label.value.zh}${waitedText.value}`;
  return label.value.zh;
});

/* ---------- 按住说话 ----------
 * 规则与 N4.3 一致：最长 15 秒、松开结束、Esc 丢弃；识别文本只回填输入框，回车才寄出。
 * 按钮抓住指针，并让整窗在按住期间保持可交互：手滑出按钮不算松手。
 */
const micElapsed = ref(0);
let micTimer = 0;

function micStopTimer() {
  window.clearInterval(micTimer);
  micTimer = 0;
}

async function micDown(e: PointerEvent) {
  if (e.button !== 0) return;
  (e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId);
  await startMic();
}

/** 开始听：铜钮按下与「按住说话」快捷键按下共用 */
async function startMic() {
  if (busy.value || micTimer) return;
  if (muted.value) {
    flash("麦克风已静音——从星盘里重新开启");
    return;
  }
  hold(true);
  micElapsed.value = 0;
  const t0 = performance.now();
  micTimer = window.setInterval(() => (micElapsed.value = (performance.now() - t0) / 1000), 100);
  const started = await assistant.startVoice();
  if (!started) {
    micStopTimer();
    hold(false);
  }
}

async function micUp() {
  if (!micTimer) return;
  const held = micElapsed.value;
  micStopTimer();
  try {
    if (assistant.voice.phase !== "listening") return;
    if (held < 0.3) {
      await assistant.cancelVoice();
      flash("按得太短了——按住铜钮，说完再松开");
      return;
    }
    const text = await assistant.stopVoice();
    if (text) {
      input.value = text;
      flash("听到了，确认无误再按回车寄出");
    }
  } finally {
    hold(false);
    void nextTick(() => inputEl.value?.focus());
  }
}

async function micCancel() {
  if (!micTimer && assistant.voice.phase !== "listening") return;
  micStopTimer();
  hold(false);
  await assistant.cancelVoice();
  flash("这段不算，已丢掉");
}

/* ---------- 打开对话框 ---------- */
function openDialog(prefill = "") {
  ringOpen.value = false;
  dialogOpen.value = true;
  if (prefill) input.value = prefill;
  if (!reply.value && !fullReply && !busy.value) {
    say(`${greeting()}。想做什么，写给我，或者按住铜钮说给我听。`);
  }
  void nextTick(() => {
    const field = inputEl.value;
    field?.focus();
    // WebView2 can deliver native activation after the dialogue has rendered.
    requestAnimationFrame(() => {
      if (field && inputEl.value === field && dialogOpen.value && !field.disabled
          && (document.activeElement === document.body || document.activeElement === null)) {
        field.focus();
      }
    });
  });
}

/** 快捷键 / 托盘唤起：窗口要先拿到键盘焦点，输入框才收得到字 */
async function summon() {
  await bridge.stageFocus();
  openDialog();
}

/* ---------- 桌宠的位置 ----------
 * 位置 = 人物外框左上角在舞台里的坐标（逻辑像素）；null 表示默认位置（右下角）。
 * 过了舞台中线就算在另一侧：对话框、星盘、挂件跟着翻面。拖完写进设置（`pet.x/y`）。
 */
const petScale = computed(() => Math.max(0.7, Math.min(1.4, windows.settings.pet.scale || 1)));
const petSize = computed(() => ({ w: PET_W * petScale.value, h: PET_H * petScale.value }));
const petSaved = ref<{ x: number; y: number } | null>(null);
const stage = computed(() => ({ w: W.value, h: H.value }));
const pet = computed(() =>
  clampPetPosition(petSaved.value ?? defaultPetPosition(stage.value, petSize.value), stage.value, petSize.value),
);
const petSide = computed(() => sideOf(pet.value.x, petSize.value.w, W.value));
const dragging = ref(false);
let justDragged = false;

/** 三层共用的锚点：人物外框左上角，按桌宠缩放 */
const anchorStyle = computed(() => ({
  left: pet.value.x + "px",
  top: pet.value.y + "px",
  transform: `scale(${petScale.value})`,
}));
/** 盘心：立绘中线往屏幕内侧 90 px、上缘往下 40%（锚点内的未缩放坐标） */
const ringStyle = computed(() => ({
  left: PET_W / 2 + (petSide.value === "right" ? -90 : 90) + "px",
  top: PET_H * 0.4 + "px",
}));

function petPointerDown(e: PointerEvent) {
  if (e.button !== 0) return;
  const start = { cx: e.clientX, cy: e.clientY, x: pet.value.x, y: pet.value.y };
  const target = e.currentTarget as HTMLElement;
  target.setPointerCapture(e.pointerId);
  let moved = false;
  const move = (ev: PointerEvent) => {
    if (ev.pointerId !== e.pointerId) return;
    const mx = ev.clientX - start.cx;
    const my = ev.clientY - start.cy;
    if (!moved && Math.hypot(mx, my) < 5) return;
    if (!moved) {
      moved = true;
      dragging.value = true;
      hold(true);
      window.clearTimeout(hoverTimer);
      ringOpen.value = false;
    }
    petSaved.value = clampPetPosition({ x: start.x + mx, y: start.y + my }, stage.value, petSize.value);
  };
  const up = (ev: PointerEvent) => {
    if (ev.pointerId !== e.pointerId) return;
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", up);
    window.removeEventListener("pointercancel", up);
    target.removeEventListener("lostpointercapture", up);
    if (!moved) return;
    dragging.value = false;
    if (ev.type !== "pointerup") {
      petSaved.value = { x: start.x, y: start.y };
      void nextTick(() => {
        reportHit();
        hold(false);
      });
      return;
    }
    justDragged = true; // 松手后紧跟的那次 click 不算点桌宠
    window.setTimeout(() => (justDragged = false), 0);
    const { x, y } = pet.value;
    const { w, h } = petSize.value;
    void (async () => {
      const drop = await bridge.stageDropPet(start.cx - start.x, start.cy - start.y, w, h);
      if (drop) {
        petSaved.value = { x: drop[0], y: drop[1] };
        measure();
      } else {
        await bridge.saveLayout("pet", x, y, w, h);
      }
    })()
      .catch((error) => flash(`位置没存上：${error instanceof Error ? error.message : String(error)}`))
      .finally(async () => {
        await nextTick();
        reportHit();
        hold(false);
      });
  };
  window.addEventListener("pointermove", move);
  window.addEventListener("pointerup", up);
  window.addEventListener("pointercancel", up);
  target.addEventListener("lostpointercapture", up);
}

/* ---------- 对话框：位置、拖动、调整大小 ----------
 * 默认贴在桌宠内侧、靠下对齐（内容变多时往上长）。按住名牌可以拖走，拖出来的偏移叠加在默认位置上，
 * 之后再挪桌宠，对话框保持相对位置一起走；桌宠换侧或隐藏/显示时回默认位置。
 */
const DLG_MIN = { w: 420, h: 280 };
const DLG_MAX_W = 900;
const DLG_SIZE_KEY = "yj.dialog.size";
function loadDialogSize(): { w: number; h: number | null } {
  try {
    const raw = JSON.parse(localStorage.getItem(DLG_SIZE_KEY) ?? "null") as { w?: unknown; h?: unknown } | null;
    const w = typeof raw?.w === "number" ? Math.max(DLG_MIN.w, Math.min(DLG_MAX_W, raw.w)) : 440;
    const h = typeof raw?.h === "number" ? Math.max(DLG_MIN.h, raw.h) : null;
    return { w, h };
  } catch {
    return { w: 440, h: null };
  }
}
const dlgSize = ref(loadDialogSize());
const dlgOffset = ref({ x: 0, y: 0 });
const dlgDragging = ref(false);
const dialogEl = ref<HTMLElement | null>(null);
watch([petSide, petHidden], () => (dlgOffset.value = { x: 0, y: 0 }));

const dialogStyle = computed(() => {
  const size = {
    width: Math.min(dlgSize.value.w, W.value - 16) + "px",
    height: dlgSize.value.h === null ? undefined : Math.min(dlgSize.value.h, H.value - 16) + "px",
    "--dlg-x": dlgOffset.value.x + "px",
    "--dlg-y": dlgOffset.value.y + "px",
  };
  if (petHidden.value) return size;
  const a = dialogAnchor(pet.value, petSize.value, stage.value, petSide.value, dlgSize.value.w);
  return { ...size, bottom: a.bottom + "px", [a.edge]: a.inset + "px" };
});

const discPosition = ref<{ x: number; y: number; w: number; h: number } | null>(null);
const discStyle = computed(() => {
  const saved = discPosition.value;
  if (saved) return {
    left: Math.max(0, Math.min(saved.x, W.value - saved.w)) + "px",
    top: Math.max(0, Math.min(saved.y, H.value - saved.h)) + "px",
  };
  const a = dialogAnchor(pet.value, petSize.value, stage.value, petSide.value, 270);
  return { bottom: Math.max(8, H.value - (pet.value.y + petSize.value.h) + 10) + "px", [a.edge]: a.inset + "px" };
});

function discPointerDown(e: PointerEvent) {
  if (e.button !== 0 || (e.target as HTMLElement).closest("button")) return;
  const target = e.currentTarget as HTMLElement;
  const rect = target.getBoundingClientRect();
  const stageRect = target.offsetParent?.getBoundingClientRect();
  if (!stageRect) return;
  target.setPointerCapture(e.pointerId);
  hold(true);
  const move = (ev: PointerEvent) => {
    if (ev.pointerId !== e.pointerId) return;
    discPosition.value = {
      x: Math.max(0, Math.min(rect.left - stageRect.left + ev.clientX - e.clientX, W.value - rect.width)),
      y: Math.max(0, Math.min(rect.top - stageRect.top + ev.clientY - e.clientY, H.value - rect.height)),
      w: rect.width,
      h: rect.height,
    };
  };
  const finish = (ev: PointerEvent) => {
    if (ev.pointerId !== e.pointerId) return;
    target.removeEventListener("pointermove", move);
    target.removeEventListener("lostpointercapture", finish);
    hold(false);
    void reportHit();
  };
  target.addEventListener("pointermove", move);
  target.addEventListener("lostpointercapture", finish);
}

/** 提示条：桌宠头顶；桌宠隐藏时在屏幕下方中央 */
const toastStyle = computed(() =>
  petHidden.value
    ? { left: "50%", bottom: "28px" }
    : {
        left: Math.max(170, Math.min(W.value - 170, pet.value.x + petSize.value.w / 2)) + "px",
        top: Math.max(12, pet.value.y - 48) + "px",
      },
);

function dialogBox() {
  const el = dialogEl.value!;
  const k = (el.offsetParent as HTMLElement).getBoundingClientRect();
  const d = el.getBoundingClientRect();
  return { k, left: d.left - k.left, top: d.top - k.top, w: d.width, h: d.height };
}

function dialogPointerDown(e: PointerEvent) {
  if (e.button !== 0 || (e.target as HTMLElement).closest("button") || !dialogEl.value) return;
  e.preventDefault();
  const box = dialogBox();
  const start = { cx: e.clientX, cy: e.clientY, x0: dlgOffset.value.x, y0: dlgOffset.value.y };
  dlgDragging.value = true;
  hold(true);
  const move = (ev: PointerEvent) => {
    // 不出舞台
    const mx = Math.min(Math.max(ev.clientX - start.cx, -box.left), W.value - box.left - box.w);
    const my = Math.min(Math.max(ev.clientY - start.cy, -box.top), H.value - box.top - box.h);
    dlgOffset.value = { x: start.x0 + mx, y: start.y0 + my };
  };
  const up = () => {
    dlgDragging.value = false;
    hold(false);
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", up);
  };
  window.addEventListener("pointermove", move);
  window.addEventListener("pointerup", up);
}

/** 八个方向：四条边 + 四个角；方向名里带 n/s/e/w 就拉对应那条边，对边钉住不动 */
const RESIZE_DIRS = ["n", "s", "e", "w", "ne", "nw", "se", "sw"] as const;
type ResizeDir = (typeof RESIZE_DIRS)[number];

function resizePointerDown(dir: ResizeDir, e: PointerEvent) {
  if (e.button !== 0 || !dialogEl.value) return;
  e.preventDefault();
  e.stopPropagation();
  const el = dialogEl.value;
  const s0 = dialogBox();
  const right0 = s0.left + s0.w;
  const bottom0 = s0.top + s0.h;
  const clamp = (v: number, lo: number, hi: number) => Math.min(Math.max(v, lo), Math.max(lo, hi));
  const start = { cx: e.clientX, cy: e.clientY };
  dlgDragging.value = true;
  hold(true);
  const move = async (ev: PointerEvent) => {
    const mx = ev.clientX - start.cx;
    const my = ev.clientY - start.cy;
    let { left, top, w, h } = s0;
    if (dir.includes("e")) w = clamp(s0.w + mx, DLG_MIN.w, Math.min(DLG_MAX_W, W.value - s0.left));
    if (dir.includes("w")) {
      w = clamp(s0.w - mx, DLG_MIN.w, Math.min(DLG_MAX_W, right0));
      left = right0 - w;
    }
    if (dir.includes("s")) h = clamp(s0.h + my, DLG_MIN.h, H.value - s0.top);
    if (dir.includes("n")) {
      h = clamp(s0.h - my, DLG_MIN.h, bottom0);
      top = bottom0 - h;
    }
    dlgSize.value = { w, h };
    await nextTick();
    // 对话框靠下/靠侧边定位：量出改尺寸后的实际左上角，用拖动偏移挪到目标位置
    const r = el.getBoundingClientRect();
    dlgOffset.value = {
      x: dlgOffset.value.x + left - (r.left - s0.k.left),
      y: dlgOffset.value.y + top - (r.top - s0.k.top),
    };
  };
  const up = () => {
    dlgDragging.value = false;
    hold(false);
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", up);
    try {
      localStorage.setItem(DLG_SIZE_KEY, JSON.stringify(dlgSize.value));
    } catch {
      /* 存不上只是下次回默认大小 */
    }
  };
  window.addEventListener("pointermove", move);
  window.addEventListener("pointerup", up);
}

/* ---------- 点桌宠、悬停、右键 ---------- */
const POKES = ["嗯？我在呢。", "别戳啦，星星都被你晃下来了。", "想说什么，写给我就好。", "今天也辛苦了。"];
function clickPet() {
  if (justDragged) return;
  // 正在播报时，点一下就是「别说了」
  if (speaking.value) {
    void assistant.stopSpeaking();
    return;
  }
  if (!dialogOpen.value) {
    void summon();
    return;
  }
  if (busy.value) return;
  poked.value = true;
  window.setTimeout(() => (poked.value = false), 600);
  say(POKES[Math.floor(Math.random() * POKES.length)]);
}

function petEnter() {
  wake();
  window.clearTimeout(leaveTimer);
  if (dialogOpen.value || ringOpen.value || dragging.value) return;
  // 计时期间可能已经单击开了对话框或开始拖动，到点时再判一次
  hoverTimer = window.setTimeout(() => {
    if (!dialogOpen.value && !dragging.value) ringOpen.value = true;
  }, 750);
}
function petLeave() {
  window.clearTimeout(hoverTimer);
  // 抽屉开着说明正在用它：鼠标移开不收，等 Esc、× 或点别处
  leaveTimer = window.setTimeout(() => {
    if (!ringMode.value) ringOpen.value = false;
  }, 500);
}
function ringEnter() {
  window.clearTimeout(leaveTimer);
}
function toggleRing(e: MouseEvent) {
  e.preventDefault();
  window.clearTimeout(hoverTimer);
  ringOpen.value = !ringOpen.value;
}

/* ---------- 星盘 ----------
 * 画框式：大圆框衬在她身后像一幅画框，六颗钮嵌在露出一侧的宽框带上。
 * 钮心排在框带中线上（frame.ts 的 bandMid），从上 232° 到下 128° 均分六颗。
 * 音乐和查找打开工具抽屉，聊天打开对话框，语音切换麦克风。
 */
const RING = [
  { key: "music", zh: "音乐" },
  { key: "find", zh: "查找" },
  { key: "chat", zh: "聊天" },
  { key: "mute", zh: "语音" },
  { key: "game", zh: "游戏" },
  { key: "more", zh: "更多" },
] as const;
type RingKey = (typeof RING)[number]["key"];
const ringButtons = computed(() =>
  RING.map((item, i) => {
    const screen = 232 - i * 20.8; // 屏幕角度，y 向下
    const deg = petSide.value === "right" ? screen : 180 - screen;
    const a = (deg * Math.PI) / 180;
    const r = bandMid(deg, petSide.value);
    return { ...item, deg, x: Math.cos(a) * r, y: Math.sin(a) * r };
  }),
);
const RING_TITLE: Record<RingKey, string> = {
  music: "点歌",
  find: "查找文件或打开软件",
  chat: "跟星笺聊天",
  mute: "麦克风开关",
  game: "游戏模式：她先躲起来，把显存让给游戏（从托盘恢复）",
  more: "更多",
};

const ringMode = ref<DrawerMode | null>(null);
/** 指针指向：鼠标停着的钮优先，其次是抽屉开着的那颗；都没有就缓慢自转（null） */
const hoverKey = ref<RingKey | null>(null);
watch(ringOpen, (open) => {
  if (!open) {
    hoverKey.value = null;
    ringMode.value = null;
    return;
  }
  // 星盘与对话框在桌宠同一侧，同时开会叠在一起（右键、快捷键都可能在对话框开着时打开星盘）
  dialogOpen.value = false;
});
watch(dialogOpen, (open) => {
  if (open) ringOpen.value = false;
});
const activeRingKey = computed(() => {
  if (ringMode.value === "quit") return "more";
  if (ringMode.value === "files" || ringMode.value === "apps") return "find";
  return ringMode.value;
});
const pointerAim = computed(() => {
  const key = hoverKey.value ?? activeRingKey.value;
  return ringButtons.value.find((b) => b.key === key)?.deg ?? null;
});
/* 音效：星盘展开/收起、指针转到新钮、对话框开合、办妥/未办成（只在舞台对话框开着时响，信笺本自己会响） */
watch(ringOpen, (open) => (open ? sfx.dial() : sfx.dialClose()));
watch(pointerAim, (aim, prev) => {
  if (ringOpen.value && aim !== null && aim !== prev) sfx.tick();
});
watch(dialogOpen, (open) => (open ? sfx.open() : sfx.close()));
watch(state, (s) => {
  if (!dialogOpen.value) return;
  if (s === "success") sfx.success();
  else if (s === "error") sfx.error();
});

/** 办妥时重放一次名牌上星座的点亮动画 */
const leoRun = ref(0);
/** 名牌上的星座：设置里选；「随机」时每次打开对话框换一个 */
function pickPlate() {
  const want = prefs.plateConstellation;
  const name = want === "RANDOM" ? PLATE_CHOICES[Math.floor(Math.random() * PLATE_CHOICES.length)].name : want;
  return plateShape(name);
}
const plate = ref(pickPlate());
watch(() => prefs.plateConstellation, () => (plate.value = pickPlate()));
watch(dialogOpen, (open) => {
  if (open && prefs.plateConstellation === "RANDOM") plate.value = pickPlate();
});

function openFind(mode: "files" | "apps") {
  if (ringMode.value === mode) return;
  ringMode.value = mode;
  dialogOpen.value = false;
  if (mode === "apps") void loadApps();
  else files.clear();
}

async function runRing(key: RingKey) {
  switch (key) {
    case "music":
    case "more":
      // 再按一次同一颗钮：收起抽屉，星盘还在
      ringMode.value = ringMode.value === key ? null : key;
      if (!ringMode.value) return;
      // 抽屉和对话框在桌宠同一侧，同时开会叠在一起
      dialogOpen.value = false;
      if (key === "music") void openMusicDrawer();
      return;
    case "find":
      if (activeRingKey.value === "find") ringMode.value = null;
      else openFind("files");
      return;
    case "chat":
      return summon();
    case "mute":
      await windows.patch({ micEnabled: muted.value });
      return flash(windows.lastError || (muted.value ? "麦克风已静音" : "麦克风已开启"));
    case "game":
      // 整个舞台会立刻隐藏，提示来不及看：恢复入口在托盘菜单与信笺本设置里
      ringOpen.value = false;
      dialogOpen.value = false;
      return windows.setGameMode(true);
  }
}

/* ---------- 抽屉：点歌 ---------- */
const musicBusy = ref(false);
const volume = ref<number | null>(null);
const SONGS_KEY = "yj.songs.recent";
const recentSongs = ref<string[]>(readList(SONGS_KEY));

function readList(key: string): string[] {
  try {
    const raw = JSON.parse(localStorage.getItem(key) ?? "[]") as unknown;
    return Array.isArray(raw) ? raw.filter((v): v is string => typeof v === "string").slice(0, 6) : [];
  } catch {
    return [];
  }
}

const musicReady = computed(() => music.controllable);
const nowPlaying = computed<DrawerNow | null>(() => {
  if (music.stale || (isTauri() && !music.connection.connected)) return null;
  const title = music.track.title;
  if (!title || title === "未在播放" || music.now.state === "stopped" || music.now.state === "unknown") return null;
  return {
    title,
    artist: music.track.artists.join(" / "),
    playing: music.now.state === "playing",
    pos: music.now.positionMs / 1000,
    dur: (music.track.durationMs ?? 0) / 1000,
  };
});
/** 播放器窗口（唱片挂件）开关：记在设置里，挂件上的 × 关、星盘「音乐」里的开关开 */
const playerShown = computed(() => windows.settings.music.visible);
function setPlayerShown(v: boolean) {
  void windows.patch({ music: { ...windows.settings.music, visible: v } });
}
const musicNote = computed(() => music.lastError || (musicReady.value ? "" : music.connection.message));

async function openMusicDrawer() {
  void music.refresh();
  volume.value = await bridge.volumeGet();
}

async function playSong(title: string) {
  if (musicBusy.value) return;
  musicBusy.value = true;
  try {
    const result = await bridge.musicControl("play_track", { title });
    report(result);
    if (result.status === "success" || result.status === "unverified") {
      recentSongs.value = [title, ...recentSongs.value.filter((s) => s !== title)].slice(0, 6);
      try {
        localStorage.setItem(SONGS_KEY, JSON.stringify(recentSongs.value));
      } catch {
        /* 存不上只是不记这一首 */
      }
    }
    await music.refresh();
  } finally {
    musicBusy.value = false;
  }
}

async function setVolume(value: number) {
  const result = await bridge.volumeSet(value);
  if (result.status !== "success") report(result);
  volume.value = (await bridge.volumeGet()) ?? volume.value;
}

/* ---------- 抽屉：找文件 ---------- */
const fileHits = computed<DrawerFile[]>(() =>
  files.results.slice(0, 6).map((hit) => ({ id: hit.id, name: hit.name, path: parentDir(hit.path, hit.name), meta: fileMeta(hit) })),
);

function searchFiles(query: string) {
  if (query) void files.search(query);
  else files.clear();
}

async function openFile(id: string) {
  report(await files.open(id));
}

async function locateFile(id: string) {
  report(await files.reveal(id));
}

/* ---------- 抽屉：开软件（名单来自开始菜单；用过几次只记在本机，用来把常用的排前面） ---------- */
const APP_USES_KEY = "yj.apps.uses";
const apps = ref<DrawerApp[]>([]);
const appsLoading = ref(false);

function readUses(): Record<string, number> {
  try {
    const raw = JSON.parse(localStorage.getItem(APP_USES_KEY) ?? "{}") as unknown;
    return raw && typeof raw === "object" ? (raw as Record<string, number>) : {};
  } catch {
    return {};
  }
}

/** 已经要过图标的名字：取不到的也记着，免得每次翻页重复解码 */
const iconAsked = new Set<string>();
async function loadIcons(names: string[]) {
  const want = names.filter((n) => !iconAsked.has(n));
  if (!want.length) return;
  want.forEach((n) => iconAsked.add(n));
  try {
    const got = await bridge.appsIcons(want);
    for (const a of apps.value) if (got[a.name]) a.icon = got[a.name];
  } catch {
    /* 取不到图标就显示首字，不打扰用户 */
  }
}

async function loadApps() {
  if (apps.value.length || appsLoading.value) return;
  appsLoading.value = true;
  try {
    const uses = readUses();
    apps.value = (await bridge.appsList()).map((name) => ({ name, uses: Number(uses[name]) || 0 }));
  } catch (error) {
    flash(`读不到开始菜单：${error instanceof Error ? error.message : String(error)}`);
  } finally {
    appsLoading.value = false;
  }
}

async function launchApp(name: string) {
  const result = await bridge.appLaunch(name);
  report(result);
  if (result.status !== "success") return;
  const entry = apps.value.find((a) => a.name === name);
  if (entry) entry.uses += 1;
  try {
    localStorage.setItem(APP_USES_KEY, JSON.stringify(Object.fromEntries(apps.value.filter((a) => a.uses).map((a) => [a.name, a.uses]))));
  } catch {
    /* 存不上只是排序不变 */
  }
}

/** 抽屉里说不清的事：转进对话框，交给模型 */
function askXingjian(text: string) {
  ringOpen.value = false;
  openDialog(text);
}

async function drawerAction(key: MoreAction) {
  switch (key) {
    case "pin":
      await windows.setPetAlwaysOnTop(!windows.settings.pet.alwaysOnTop);
      return flash(windows.lastError || (windows.settings.pet.alwaysOnTop ? "已置顶" : "已取消置顶"));
    case "letters":
      ringOpen.value = false;
      return bridge.showWindow("main");
    case "settings":
      ringOpen.value = false;
      await bridge.showWindow("main");
      return requestOpenSettings();
    case "monitor":
      ringOpen.value = false;
      try {
        await bridge.stageNextMonitor();
      } catch (error) {
        flash(`没换成：${error instanceof Error ? error.message : String(error)}`);
      }
      return;
    case "hide":
      ringOpen.value = false;
      dialogOpen.value = false;
      await windows.setPetVisible(false);
      return flash(`她先躲起来了——按 ${windows.settings.shortcut || "托盘里的「跟她说话」"} 唤她`);
    case "quit":
      // 退出先确认：抽屉换成确认面板
      ringMode.value = "quit";
      return;
  }
}

/** 点到星盘、抽屉、桌宠以外的地方：收起星盘 */
function deskPointerDown(e: PointerEvent) {
  if (!ringOpen.value) return;
  const t = e.target as HTMLElement;
  if (t.closest(".ring, .pet, .drawer")) return;
  ringOpen.value = false;
}

/* ---------- 键盘 ----------
 * Esc 一次只退一层：在听 → 丢弃这段录音；抽屉 → 收抽屉；星盘 → 收星盘；否则收起对话框。
 * 星盘开着时按 1–6 直接按对应的钮（从上往下数）；输入框有焦点时数字是在打字，不当快捷键。
 */
function onKey(e: KeyboardEvent) {
  if (e.key === "Escape") {
    if (state.value === "listening") void micCancel();
    else if (ringMode.value) {
      ringMode.value = null;
      // 抽屉退场动画那一小会儿里输入框还在、还握着焦点：先放掉，紧接着按的数字键才是快捷键
      (document.activeElement as HTMLElement | null)?.blur?.();
    } else if (ringOpen.value) ringOpen.value = false;
    else dialogOpen.value = false;
    return;
  }
  if (!ringOpen.value || e.ctrlKey || e.altKey || e.metaKey) return;
  // 抽屉收起时它的输入框被移除，事件目标可能还是那个已不在页面里的输入框：只认还连着的
  const target = e.target as HTMLElement;
  if (target.isConnected && target.closest?.("input, textarea")) return;
  if (/^[1-6]$/.test(e.key)) {
    e.preventDefault();
    void runRing(RING[Number(e.key) - 1].key);
  }
}

/* ---------- 命中上报 ----------
 * 把所有带 `data-hit` 的元素量成形状报给 Rust。每 200 ms 量一次（十几个元素，开销可以忽略），
 * 形状没变就不发；拖动、调整大小、按住说话期间另外让整窗保持可交互（hold）。
 */
let hitTimer = 0;
let lastHit = "";
let holds = 0;

function hold(on: boolean) {
  holds = Math.max(0, holds + (on ? 1 : -1));
  void bridge.setStageCapture(holds > 0);
}

/* ---------- 静置 ----------
 * 舞台是铺满整屏的透明窗口：只要有一个无限循环的动画在跑，系统就得每帧重合成整块屏幕，
 * 常驻 CPU 实测约 12%（WebView2 合计）。15 秒没有任何交互就「静置」：停漂浮、停唱片转、
 * 命中形状改为 1 秒量一次。鼠标移到她身上、点她、开对话框或星盘立刻醒来。目标：常驻 ≤ 3%。
 */
const REST_AFTER_MS = 15_000;
const resting = ref(false);
let restTimer = 0;
function wake() {
  resting.value = false;
  window.clearTimeout(restTimer);
  // 「互动后漂浮」按设置的秒数静置；其余情况 15 秒
  const after = prefs.petFloat === "after" ? prefs.floatSeconds * 1000 : REST_AFTER_MS;
  restTimer = window.setTimeout(() => {
    if (dialogOpen.value || ringOpen.value || dragging.value || speaking.value || busy.value) wake();
    else resting.value = true;
  }, after);
}
watch([dialogOpen, ringOpen, dragging, speaking, busy], wake);
watch(() => [prefs.petFloat, prefs.floatSeconds], wake);

/** 漂浮动画：默认关闭；「互动后」只在醒着时漂；「一直」常驻也漂（最费 CPU）。减少动态效果优先 */
const floating = computed(() => {
  if (windows.settings.reduceMotion || dragging.value) return false;
  if (prefs.petFloat === "always") return true;
  return prefs.petFloat === "after" && !resting.value;
});

let hitTicks = 0;
function reportHit() {
  const desk = deskEl.value;
  if (!desk || !isTauri()) return;
  // 静置时形状只会因换屏、改缩放变化：1 秒量一次就够
  hitTicks += 1;
  if (resting.value && hitTicks % 5 !== 0) return;
  const round = (v: number) => Math.round(v * 10) / 10;
  const shapes: HitShape[] = [];
  desk.querySelectorAll<HTMLElement>("[data-hit]").forEach((el) => {
    const r = el.getBoundingClientRect();
    if (r.width <= 0 || r.height <= 0) return;
    const kind = el.dataset.hit;
    if (kind === "circle") shapes.push({ kind, cx: round(r.left + r.width / 2), cy: round(r.top + r.height / 2), r: round(r.width / 2) });
    else if (kind === "pet") shapes.push({ kind, x: round(r.left), y: round(r.top), w: round(r.width), h: round(r.height) });
    else shapes.push({ kind: "rect", x: round(r.left), y: round(r.top), w: round(r.width), h: round(r.height) });
  });
  const key = JSON.stringify(shapes);
  if (key === lastHit) return;
  lastHit = key;
  void bridge.setStageHit(shapes);
}

/* ---------- 唱片挂件与播放进度 ---------- */
let musicTimer = 0;
let musicTicks = 0;
function musicLoop() {
  if (pageHidden.value) return;
  music.tick();
  musicTicks += 1;
  // 抽屉开着 3 秒读一次，平时 6 秒一次：只为知道「现在有没有在放歌」
  if (musicTicks % (ringMode.value === "music" ? 3 : 6) === 0) void music.refresh();
}

function onVisibility() {
  pageHidden.value = document.hidden;
}

/** 设置里记着的位置；(-1,-1) 或没记过就是默认位置 */
function restorePet() {
  const { x, y } = windows.settings.pet;
  petSaved.value = Number.isFinite(x) && Number.isFinite(y) && x >= 0 && y >= 0 ? { x, y } : null;
}

onMounted(async () => {
  measure();
  window.addEventListener("resize", measure);
  window.addEventListener("keydown", onKey);
  document.addEventListener("visibilitychange", onVisibility);
  hitTimer = window.setInterval(reportHit, 200);
  musicTimer = window.setInterval(musicLoop, 1000);
  wake();

  await windows.init();
  restorePet();
  await assistant.init();
  void music.refresh();
  try {
    monitorCount.value = (await bridge.stageInfo()).monitorCount;
  } catch {
    /* 读不到就当一块屏：只是不显示「换一块屏幕」 */
  }

  offs = [
    windows.initGameModeSync(),
    on(EVENTS.ttsSpeaking, (v) => (speaking.value = Boolean(v))),
    on(EVENTS.stageSummon, () => void summon()),
    // 按住说话：快捷键按下时后端已唤起对话框，这里等它出来再开始听；松开就结束并回填
    on(EVENTS.stagePtt, (down) => {
      if (down) void nextTick(() => startMic());
      else void micUp();
    }),
    // 换了显示器：尺寸变了，旧位置在新屏上没有意义，回默认
    on(EVENTS.stageMoved, () => {
      petSaved.value = null;
      measure();
    }),
  ];
});

onBeforeUnmount(() => {
  cancelAnimationFrame(progressRaf);
  [typeTimer, micTimer, hitTimer, musicTimer].forEach((t) => window.clearInterval(t));
  window.clearTimeout(restTimer);
  [toastTimer, hoverTimer, leaveTimer].forEach((t) => window.clearTimeout(t));
  window.removeEventListener("resize", measure);
  window.removeEventListener("keydown", onKey);
  document.removeEventListener("visibilitychange", onVisibility);
  offs.forEach((off) => off());
  offs = [];
});

/* ---------- 在做：连星成座 ---------- */
const CONST_POINTS = [
  [34, 92], [62, 50], [104, 30], [150, 26], [194, 44], [222, 82], [238, 128],
];
const constPath = "M" + CONST_POINTS.map((p) => p.join(",")).join(" L");
const litStars = computed(() => Math.round(progress.value * (CONST_POINTS.length - 1)));
const WAVE = Array.from({ length: 28 }, (_, i) => i);
const serial = `No.${String(new Date().getMonth() + 1).padStart(2, "0")}${String(new Date().getDate()).padStart(2, "0")}`;
</script>

<template>
  <div class="viewport" :class="{ preview, suspended: pageHidden }">
    <div ref="deskEl" class="desk" :class="['side-' + petSide, { hidden: petHidden }]" @pointerdown="deskPointerDown">
      <!-- 浏览器预览：铺一张壁纸当桌面（真机上这里是透明的） -->
      <div v-if="preview" class="wallpaper" />

      <transition name="fade">
        <div v-if="toast" class="toast" :style="toastStyle">{{ toast }}</div>
      </transition>

      <!-- ===== 星盘（画框式）底层：圆框、盘面、银河，衬在桌宠身后 ===== -->
      <div v-if="!petHidden" class="anchor a-back" :style="anchorStyle">
        <transition name="ring">
          <div v-if="ringOpen" class="ring" :style="ringStyle" @mouseenter="ringEnter" @mouseleave="petLeave">
            <FrameDial :side="petSide" :aim="pointerAim" :plain="ringMode !== null" />
          </div>
        </transition>
      </div>

      <!-- ===== 桌宠 ===== -->
      <div v-if="!petHidden" class="anchor a-pet" :style="anchorStyle">
        <div class="pet" data-hit="pet" :class="['st-' + state, { poked, dragging, speaking, resting, floating }]"
          @pointerdown="petPointerDown" @click="clickPet" @contextmenu="toggleRing" @mouseenter="petEnter" @mouseleave="petLeave">
          <div class="pet-float">
            <img src="/assets/character.png" alt="星笺" draggable="false" />
            <svg class="fx" viewBox="0 0 263 500" aria-hidden="true">
              <!-- 在听：声环 -->
              <g v-if="state === 'listening'" class="fx-listen">
                <circle v-for="n in 3" :key="n" cx="150" cy="70" r="30" :style="{ animationDelay: n * 0.45 + 's' }" />
              </g>
              <!-- 在想：绕头星点 -->
              <g v-if="state === 'thinking'" class="fx-think">
                <g class="orbit">
                  <path v-for="n in 3" :key="n" class="star" d="M0-6L1.6-1.6 6 0 1.6 1.6 0 6-1.6 1.6-6 0-1.6-1.6z"
                    :transform="`rotate(${n * 120}) translate(64 0) rotate(${-n * 120})`" />
                </g>
              </g>
              <!-- 在做：连星成座 -->
              <g v-if="state === 'executing'" class="fx-const" transform="translate(0 -20)">
                <path :d="constPath" pathLength="1" class="line" :style="{ strokeDashoffset: 1 - progress }" />
                <circle v-for="(p, i) in CONST_POINTS" :key="i" :cx="p[0]" :cy="p[1]" :r="i <= litStars ? 3.4 : 2"
                  :class="{ lit: i <= litStars }" />
              </g>
              <!-- 成功：星芒 -->
              <g v-if="state === 'success'" class="fx-burst" transform="translate(150 60)">
                <line v-for="n in 8" :key="n" x1="0" y1="-22" x2="0" y2="-40" :transform="`rotate(${n * 45})`" />
                <path class="star" d="M0-14L3.5-3.5 14 0 3.5 3.5 0 14-3.5 3.5-14 0-3.5-3.5z" />
              </g>
            </svg>
          </div>
          <div class="pet-plate">
            <span class="dia" :class="'d-' + state" />{{ speaking && state === "idle" ? "正在说话 · 点她停下" : `${label.roman} · ${label.zh}` }}
          </div>
        </div>
      </div>

      <!-- ===== 星盘前层：六颗钮与抽屉，在立绘前面 ===== -->
      <div v-if="!petHidden" class="anchor a-front" :style="anchorStyle">
        <transition name="ring">
          <div v-if="ringOpen" class="ring" :style="ringStyle" @mouseenter="ringEnter" @mouseleave="petLeave">
            <transition name="drawer">
              <RingDrawer v-if="ringMode" :mode="ringMode" :side="petSide" :scale="petScale" :now="nowPlaying"
                :music-ready="musicReady" :music-note="musicNote" :music-busy="musicBusy || music.busy" :volume="volume"
                :recent-songs="recentSongs" :hits="fileHits" :searching="files.searching" :file-note="files.lastMessage"
                :apps="apps" :apps-loading="appsLoading" :pinned="windows.settings.pet.alwaysOnTop" :multi-monitor="monitorCount > 1" :player-shown="playerShown"
                @play="playSong" @toggle="music.toggle()" @skip="(dir) => music.control(dir === 1 ? 'next' : 'previous')"
                @volume="setVolume" @search="searchFiles" @icons="loadIcons" @player-shown="setPlayerShown" @open="(f) => openFile(f.id)" @locate="(f) => locateFile(f.id)"
                @find-mode="openFind" @launch="launchApp" @ask="askXingjian" @action="drawerAction" @quit="bridge.quitApp()" @close="ringMode = null" />
            </transition>
            <button v-for="(b, i) in ringButtons" :key="b.key" class="ring-btn" data-hit="circle"
              :class="{ on: b.key === 'mute' && muted, active: activeRingKey === b.key }"
              :style="{ transform: `translate(${b.x}px, ${b.y}px)` }" :title="`${RING_TITLE[b.key]}（按 ${i + 1}）`" @click.stop="runRing(b.key)"
              @mouseenter="hoverKey = b.key" @mouseleave="hoverKey = null">
              <svg viewBox="0 0 24 24" class="ico">
                <template v-if="b.key === 'music'"><path d="M9 18V6l10-2v12" /><circle cx="6.5" cy="18" r="2.5" /><circle cx="16.5" cy="16" r="2.5" /></template>
                <template v-else-if="b.key === 'find'"><circle cx="10.5" cy="10.5" r="6" /><path d="M15 15l5 5" /></template>
                <template v-else-if="b.key === 'chat'"><path d="M4 5h16v11H9l-5 4zM8 9h8M8 12h6" /></template>
                <template v-else-if="b.key === 'mute'"><path d="M12 4a3 3 0 0 1 3 3v5a3 3 0 0 1-6 0V7a3 3 0 0 1 3-3zM6 11a6 6 0 0 0 12 0M12 17v3" /><path v-if="muted" d="M4 4l16 16" /></template>
                <template v-else-if="b.key === 'game'"><path d="M6 9h12a3 3 0 0 1 3 3v3a2 2 0 0 1-3.4 1.4L15 14H9l-2.6 2.4A2 2 0 0 1 3 15v-3a3 3 0 0 1 3-3zM8 11v3M6.5 12.5h3M15.5 12h.01M17.5 13.5h.01" /></template>
                <template v-else><circle cx="5.5" cy="12" r="1.3" /><circle cx="12" cy="12" r="1.3" /><circle cx="18.5" cy="12" r="1.3" /></template>
              </svg>
              <span class="zh">{{ b.zh }}</span>
            </button>
          </div>
        </transition>
      </div>

      <!-- ===== 对话框 ===== -->
      <transition name="sheet">
        <section v-if="dialogOpen" ref="dialogEl" class="dialog" data-hit="rect"
          :class="{ centered: petHidden, dragging: dlgDragging, sized: dlgSize.h !== null }" :style="dialogStyle">
          <PanelCrest class="crown" />

          <header class="plate" title="按住拖动" @pointerdown="dialogPointerDown">
            <img v-if="petHidden" class="avatar" src="/assets/character.png" alt="" />
            <div class="name">
              <b>星笺</b><i>Xingjian</i>
            </div>
            <svg :key="plate.name + leoRun" class="mini-const" viewBox="0 0 106 34" aria-hidden="true">
              <line v-for="(e, i) in plate.edges" :key="'e' + i" :x1="e.a.x" :y1="e.a.y" :x2="e.b.x" :y2="e.b.y"
                pathLength="1" :style="{ animationDelay: e.delay + 's' }" />
              <g v-for="(s, i) in plate.stars" :key="'s' + i" class="leo-star" :style="{ '--d': s.delay + 's' }">
                <circle class="halo" :cx="s.x" :cy="s.y" :r="s.r * 2.6" />
                <circle class="core" :cx="s.x" :cy="s.y" :r="s.r" />
              </g>
            </svg>
            <span class="const-name">{{ plate.name }}</span>
            <span class="no">{{ serial }}</span>
            <button class="close" title="收起（Esc）" @click="dialogOpen = false">×</button>
          </header>

          <div class="status" :class="'s-' + state">
            <span class="dia" :class="'d-' + state" />
            <span class="mono">{{ label.roman }} · {{ label.en }}</span>
            <span class="zh">— {{ statusText }}</span>
            <!-- 办妥盖墨绿火漆、没办成盖朱红火漆，压在状态行右端 -->
            <transition name="stamp">
              <img v-if="seal" :key="seal" class="seal"
                :src="seal === 'success' ? '/assets/stage/seal-green.webp' : '/assets/stage/seal-red.webp'"
                :alt="seal === 'success' ? '已办妥' : '未办成'" draggable="false" />
            </transition>
          </div>
          <div v-if="state === 'executing'" class="bar"><i :style="{ width: progress * 100 + '%' }" /></div>

          <div class="body">
            <p v-if="userLine" class="you"><span class="mono">YOU ›</span>{{ userLine }}</p>
            <p v-if="state === 'thinking' && !reply" class="reply pondering">
              <span class="dots"><i /><i /><i /></span>
            </p>
            <p v-else-if="reply" class="reply" @click="skipTyping">{{ reply }}</p>

            <!-- 结果卡是一叠票据，左上角用黄铜长尾夹夹着；票根的铜版画按类别区分（浑天仪=文件、月相=音乐、云与星=软件） -->
            <div v-if="cards.length" class="cards-wrap">
              <img class="clip" src="/assets/stage/clip.webp" alt="" draggable="false" />
              <transition-group name="card" tag="div" class="cards" appear>
                <Ticket v-for="(c, i) in cards" :key="c.kind + i" class="card" :kind="c.kind" :style="{ transitionDelay: i * 70 + 'ms' }"
                  :title="c.kind === 'file' ? c.name : c.kind === 'music' ? (nowPlaying ? `《${nowPlaying.title}》` : '播放器没有回报曲目') : c.name"
                  :sub="c.kind === 'file' ? c.path : c.kind === 'music' ? `${nowPlaying?.artist || '未知歌手'} · QQ 音乐` : c.detail"
                  :meta="c.kind === 'file' ? c.meta : undefined">
                  <template v-if="c.kind === 'file'"><button @click="openFile(c.id)">打开</button><button @click="locateFile(c.id)">定位</button></template>
                  <template v-else-if="c.kind === 'music'">
                    <button :disabled="!musicReady" @click="music.toggle()">{{ nowPlaying?.playing ? "暂停" : "继续" }}</button>
                    <button :disabled="!musicReady" @click="music.control('next')">下一首</button>
                  </template>
                  <template v-else><button @click="launchApp(c.name)">再打开</button></template>
                </Ticket>
              </transition-group>
              <p v-if="files.count > cards.length && cards[0]?.kind === 'file'" class="more-hits mono">
                共 {{ files.count }} 条，这里列了前 {{ cards.length }} 条
              </p>
            </div>
          </div>

          <footer class="composer">
            <div v-if="state === 'listening'" class="wave">
              <i v-for="n in WAVE" :key="n" :style="{ animationDelay: (n % 7) * 0.09 + 's' }" />
              <span class="mono">{{ micElapsed.toFixed(1) }}s / {{ VOICE_MAX_SECONDS }}s · 松开结束 · Esc 不要了</span>
            </div>
            <input v-else ref="inputEl" v-model="input" :disabled="busy" placeholder="写给星笺……（回车寄出）"
              @keydown.enter="!$event.isComposing && submit()" />
            <button class="mic" :class="{ live: state === 'listening', muted }" :title="`按住说话，松开结束（最长 ${VOICE_MAX_SECONDS} 秒，Esc 取消）`"
              @pointerdown="micDown" @pointerup="micUp" @pointercancel="micCancel" @contextmenu.prevent>
              <svg viewBox="0 0 24 24"><path d="M12 4a3 3 0 0 1 3 3v5a3 3 0 0 1-6 0V7a3 3 0 0 1 3-3zM6 11a6 6 0 0 0 12 0M12 17v3" /></svg>
            </button>
            <button class="send" :disabled="!input.trim() || busy" title="寄出" @click="submit">
              <svg viewBox="0 0 24 24"><path d="M4 12h14M13 6l6 6-6 6" /></svg>
            </button>
          </footer>

          <!-- 四边四角都能拖动调整大小；右下角另画一个可见的握把作提示 -->
          <div v-for="dir in RESIZE_DIRS" :key="dir" class="rz" :class="'rz-' + dir"
            @pointerdown="resizePointerDown(dir, $event)" />
          <div class="resize-grip" title="拖动调整大小" @pointerdown="resizePointerDown('se', $event)">
            <svg viewBox="0 0 14 14" aria-hidden="true"><path d="M13 3L3 13M13 7.5L7.5 13M13 12l-1 1" /></svg>
          </div>
        </section>
      </transition>

      <!-- ===== 唱片挂件：有歌在放（或暂停着）才出现 ===== -->
      <transition name="sheet">
        <div v-if="nowPlaying && !petHidden && !dialogOpen && !ringOpen && playerShown"
          class="disc-tag" data-hit="rect" :style="discStyle" @pointerdown="discPointerDown">
          <div class="disc" :class="{ spin: nowPlaying.playing && !resting }"><i /></div>
          <div class="meta">
            <small class="mono">{{ nowPlaying.playing ? "NOW PLAYING" : "PAUSED" }}</small>
            <b :title="nowPlaying.title">《{{ nowPlaying.title }}》</b>
            <small>{{ nowPlaying.artist || "未知歌手" }}</small>
          </div>
          <button :disabled="!musicReady" :title="nowPlaying.playing ? '暂停' : '继续'" @click="music.toggle()">{{ nowPlaying.playing ? "❚❚" : "▶" }}</button>
          <button :disabled="!musicReady" title="下一首" @click="music.control('next')">⏭</button>
          <button class="disc-close" title="关掉播放器窗口（歌照常放；星盘「音乐」里可再打开）" @click="setPlayerShown(false)">×</button>
        </div>
      </transition>
    </div>
  </div>
</template>

<style scoped>
.viewport {
  /* 色、字体与旧纸底纹令牌（--night / --gold / --f-serif / --paper 等）统一在 styles/theme.css 的 :root */
  position: fixed;
  inset: 0;
  overflow: hidden;
  /* 真机上整窗透明：没画东西的地方就是用户的桌面 */
  background: transparent;
  font-family: var(--f-serif);
}

.viewport.preview {
  background: #05060c;
}

/* 窗口被藏起来（游戏模式）时停掉所有持续动画 */
.viewport.suspended * {
  animation-play-state: paused !important;
}

.mono {
  font-family: var(--f-mono);
  letter-spacing: 0.06em;
}

.desk {
  position: absolute;
  inset: 0;
  overflow: hidden;
}

/* 桌宠、星盘底层、星盘前层共用的锚点：人物外框左上角，按桌宠缩放。
   三层各自有 z-index，所以对话框（z 20）能插在桌宠（10）与星盘钮（30）之间。 */
.anchor {
  position: absolute;
  width: 0;
  height: 0;
  transform-origin: 0 0;
}

.a-back { z-index: 5; }
.a-pet { z-index: 10; }
.a-front { z-index: 30; }

.wallpaper {
  position: absolute;
  inset: 0;
  background: url("/assets/deep-sea.jpg") center / cover;
  filter: saturate(0.7) brightness(0.55);
}

.toast {
  position: absolute;
  transform: translateX(-50%);
  max-width: 340px;
  pointer-events: none;
  padding: 9px 22px;
  background: var(--ivory) var(--paper) center / 320px;
  color: var(--ink);
  font-size: var(--fs-2);
  box-shadow: 0 10px 26px rgba(0, 0, 0, 0.5), inset 0 0 0 1px rgba(138, 106, 47, 0.7), inset 0 0 0 4px rgba(241, 232, 212, 0.2), inset 0 0 0 5px rgba(138, 106, 47, 0.45);
  z-index: 60;
}

/* ---------- 桌宠 ---------- */
.pet {
  position: absolute;
  left: 0;
  top: 0;
  width: 263px;
  height: 500px;
  cursor: pointer;
}

/* 对话框的默认位置由页面按桌宠位置算（left/right/bottom），这里只叠加被拖出来的偏移 */
.dialog {
  translate: var(--dlg-x, 0px) var(--dlg-y, 0px);
}

.dialog .plate {
  cursor: grab;
  touch-action: none;
  user-select: none;
}

.dialog.dragging .plate {
  cursor: grabbing;
}

/* 竖向弹性布局：名牌、状态、输入栏固定，正文区占剩下的高度，放不下就滚动 */
.dialog {
  display: flex;
  flex-direction: column;
}

.dialog > .plate,
.dialog > .status,
.dialog > .bar,
.dialog > .composer {
  flex: none;
}

.dialog .body {
  flex: 1 1 auto;
  overflow-y: auto;
  /* 票据故意左右错开几像素叠放，不能因此冒出横向滚动条 */
  overflow-x: hidden;
  scrollbar-width: thin;
  scrollbar-color: rgba(201, 164, 99, 0.6) transparent;
}

/* 拖小以后正文底部淡出，不硬切 */
.dialog.sized .body {
  mask-image: linear-gradient(180deg, #000 calc(100% - 18px), transparent);
}

.dialog .plate,
.dialog .plate .name {
  white-space: nowrap;
}

.dialog .plate > * {
  flex-shrink: 0;
}

.dialog.dragging {
  user-select: none;
}

/* 透明的拖拽热区：边 6px 宽，角 16px 见方，压在内容上面 */
.rz {
  position: absolute;
  z-index: 3;
  touch-action: none;
}

.rz-n, .rz-s { left: 16px; right: 16px; height: 6px; cursor: ns-resize; }
.rz-e, .rz-w { top: 16px; bottom: 16px; width: 6px; cursor: ew-resize; }
.rz-n { top: 0; }
.rz-s { bottom: 0; }
.rz-e { right: 0; }
.rz-w { left: 0; }
.rz-ne, .rz-nw, .rz-se, .rz-sw { width: 16px; height: 16px; }
.rz-ne { top: 0; right: 0; cursor: nesw-resize; }
.rz-sw { bottom: 0; left: 0; cursor: nesw-resize; }
.rz-nw { top: 0; left: 0; cursor: nwse-resize; }
.rz-se { bottom: 0; right: 0; cursor: nwse-resize; }

.resize-grip {
  position: absolute;
  right: 3px;
  bottom: 3px;
  width: 22px;
  height: 22px;
  display: grid;
  place-items: center;
  cursor: nwse-resize;
  touch-action: none;
  z-index: 2;
}

.resize-grip svg {
  width: 13px;
  height: 13px;
  fill: none;
  stroke: var(--gold);
  stroke-width: 1.4;
  stroke-linecap: round;
}

.resize-grip:hover svg {
  stroke: #9a7a3f;
}

.pet {
  touch-action: none;
}

.pet.dragging {
  cursor: grabbing;
}

/* 漂浮默认停着（暂停在原位，不占 CPU）；.floating 时才播放。停下时留在当前高度，不会突然跳回 */
.pet-float {
  position: relative;
  width: 100%;
  height: 100%;
  animation: float 6.5s ease-in-out infinite;
  animation-play-state: paused;
}

.pet.floating .pet-float {
  animation-play-state: running;
}

.pet img {
  width: 100%;
  height: 100%;
  display: block;
  clip-path: inset(0 0.7% 0 0);
  pointer-events: none;
  transition: filter 0.4s;
}

.pet.st-listening .pet-float {
  transform: rotate(-2deg);
  animation: none;
}

.pet.st-thinking img {
  filter: brightness(1.04) saturate(1.05);
}

.pet.st-error .pet-float,
.pet.poked .pet-float {
  animation: shake 0.45s ease;
}

.pet.st-success .pet-float {
  animation: nod 0.8s ease;
}

.fx {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  overflow: visible;
  pointer-events: none;
}

.fx-listen circle {
  fill: none;
  stroke: var(--lav);
  stroke-width: 1.5;
  transform-origin: 150px 70px;
  animation: ripple 1.35s ease-out infinite;
  opacity: 0;
}

.fx-think {
  transform: translate(124px, 78px);
}

.fx-think .orbit {
  animation: spin 3.2s linear infinite;
}

.star {
  fill: var(--gold-hi);
  filter: drop-shadow(0 0 4px rgba(234, 211, 155, 0.9));
}

.fx-const .line {
  fill: none;
  stroke: var(--gold-hi);
  stroke-width: 1.2;
  stroke-dasharray: 1;
  filter: drop-shadow(0 0 3px rgba(234, 211, 155, 0.8));
}

.fx-const circle {
  fill: rgba(234, 211, 155, 0.35);
  transition: r 0.2s;
}

.fx-const circle.lit {
  fill: var(--gold-hi);
  filter: drop-shadow(0 0 5px var(--gold-hi));
}

.fx-burst line {
  stroke: var(--gold-hi);
  stroke-width: 1.6;
  stroke-linecap: round;
  animation: burst 0.9s ease-out both;
}

.fx-burst .star {
  animation: pop 0.9s ease-out both;
}

.pet-plate {
  position: absolute;
  left: 50%;
  bottom: -2px;
  transform: translateX(-50%);
  padding: 2px 12px;
  white-space: nowrap;
  font: var(--fs-1) var(--f-mono);
  letter-spacing: 0.1em;
  color: var(--ivory);
  background: rgba(13, 15, 31, 0.86);
  box-shadow: inset 0 0 0 1px rgba(201, 164, 99, 0.7);
  opacity: 0;
  transition: opacity 0.3s;
}

.pet:hover .pet-plate,
.pet.speaking .pet-plate,
.pet:not(.st-idle) .pet-plate {
  opacity: 1;
}

.dia {
  display: inline-block;
  width: 7px;
  height: 7px;
  margin-right: 7px;
  transform: rotate(45deg) translateY(-1px);
  background: var(--gold);
}

.d-listening { background: var(--lav); }
.d-thinking { background: var(--gold-hi); }
.d-executing { background: #7fa7d9; }
.d-success { background: var(--sage); }
.d-error { background: var(--rust); }

/* ---------- 星盘 ----------
 * 画框式：盘心在立绘中线往屏幕内侧 90 px、胸口高度（效果图里人物约占框高的 1.1 倍，盘心在人物上缘往下 40%）。
 * 底层（圆框、盘面）在桌宠后面的锚点里，前层（钮与抽屉）在桌宠前面的锚点里，两层共用同一个盘心。
 */
.ring {
  position: absolute;
  width: 0;
  height: 0;
}

/* 星盘钮：GPT 出的空圆钮（frame2-button），图标与字由代码画；
   悬停时只转金边这一层，钮不放大、不位移 */
.ring-btn {
  position: absolute;
  left: -33px;
  top: -33px;
  width: 66px;
  height: 66px;
  border-radius: 50%;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 1px;
  isolation: isolate;
  filter: drop-shadow(0 5px 9px rgba(0, 0, 0, 0.55));
  color: var(--gold-hi);
  cursor: pointer;
  transition: filter 0.2s, color 0.2s;
}

.ring-btn::before {
  content: "";
  position: absolute;
  inset: 0;
  z-index: -1;
  background: url("/assets/stage/frame2-button.webp") center / contain no-repeat;
}

.ring-btn:hover::before,
.ring-btn.active::before {
  animation: spin 7s linear infinite;
}

.ring-btn:hover,
.ring-btn.active {
  color: #fff4d6;
  filter: drop-shadow(0 0 10px rgba(234, 211, 155, 0.5));
}

.ring-btn.on {
  color: #f0a197;
}

.ring-btn .ico {
  width: 19px;
  height: 19px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.6;
  stroke-linecap: round;
  stroke-linejoin: round;
}

.ring-btn .zh {
  font-size: var(--fs-1);
  letter-spacing: 0.06em;
  color: var(--ivory);
}

/* ---------- 对话框：深靛珐琅 + 黄铜阶梯角框（border-image 可任意拉伸），顶上一枚扇形冠饰 ---------- */
.dialog {
  position: absolute;
  width: 440px;
  padding: 6px 26px 18px;
  color: var(--ivory);
  z-index: 20;
  isolation: isolate;
  filter: drop-shadow(0 22px 40px rgba(0, 0, 0, 0.6));
}

.dialog::before {
  content: "";
  position: absolute;
  inset: 0;
  z-index: -1;
  border-style: solid;
  border-width: 32px 46px 30px;
  border-image: url("/assets/stage/panel-frame.webp") 63 92 60 fill / 32px 46px 30px stretch;
  pointer-events: none;
}

/* 顶饰的竖直中线（蓝宝石）压在面板金色上沿上：宽 230 → 高约 35 */
.dialog > .crown {
  position: absolute;
  left: 50%;
  top: -14px;
  width: 230px;
  translate: -50% 0;
  pointer-events: none;
}

.dialog.centered {
  right: auto;
  left: 50%;
  bottom: 80px;
  transform: translateX(-50%);
}

/* 名牌：不再是一条色块，只是压在珐琅上的一行字 + 一道金线 */
.plate {
  position: relative;
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 14px 0 9px;
  color: var(--ivory);
  border-bottom: 1px solid rgba(201, 164, 99, 0.55);
}

.plate .avatar {
  width: 30px;
  height: 30px;
  border-radius: 50%;
  object-fit: cover;
  object-position: 50% 4%;
  box-shadow: 0 0 0 1px var(--gold);
  background: var(--indigo);
}

.plate .name b {
  font-size: var(--fs-4);
  font-weight: 600;
  letter-spacing: 0.2em;
}

.plate .name i {
  margin-left: 6px;
  font: italic var(--fs-2) var(--f-display);
  color: var(--gold-hi);
}

.mini-const {
  width: 106px;
  height: 34px;
  margin-left: auto;
  overflow: visible;
}

/* 狮子座：线按顺序「画」出来，星先暗后亮，点满后各自轻轻闪 */
.mini-const line {
  stroke: rgba(234, 211, 155, 0.6);
  stroke-width: 0.8;
  stroke-dasharray: 1;
  stroke-dashoffset: 1;
  animation: draw-line 0.3s ease-out forwards;
}

.leo-star .core {
  fill: var(--gold-hi);
  opacity: 0.18;
  animation: ignite 0.55s ease-out var(--d) forwards, twinkle 3.6s ease-in-out calc(var(--d) + 4s) infinite;
}

.leo-star .halo {
  fill: rgba(234, 211, 155, 0.5);
  opacity: 0;
  filter: blur(1.5px);
  animation: halo 1.1s ease-out var(--d) forwards;
}

.const-name {
  font: var(--fs-deco) var(--f-mono);
  letter-spacing: 0.2em;
  color: rgba(234, 211, 155, 0.6);
  align-self: flex-end;
  margin: 0 4px 6px -2px;
}

@keyframes draw-line { to { stroke-dashoffset: 0; } }
@keyframes twinkle {
  0%, 100% { opacity: 1; }
  50% { opacity: 0.45; }
}
@keyframes ignite {
  0% { opacity: 0.18; }
  45% { opacity: 1; filter: drop-shadow(0 0 4px #fff4d6); }
  100% { opacity: 1; }
}
@keyframes halo {
  0% { opacity: 0; }
  35% { opacity: 1; }
  100% { opacity: 0.25; }
}

.plate .no {
  font: var(--fs-0) var(--f-mono);
  letter-spacing: 0.12em;
  color: rgba(241, 232, 212, 0.6);
}

.plate .close {
  width: 22px;
  height: 22px;
  color: rgba(241, 232, 212, 0.7);
  font-size: var(--fs-4);
  line-height: 1;
  background: none;
  border: none;
  cursor: pointer;
}

.plate .close:hover {
  color: var(--gold-hi);
}

.status {
  position: relative;
  display: flex;
  align-items: center;
  gap: 2px;
  min-height: 34px;
  margin-top: 8px;
  padding-bottom: 8px;
  font-size: var(--fs-2);
  color: var(--ivory-dim);
  border-bottom: 1px dashed rgba(201, 164, 99, 0.3);
}

.status .mono {
  font-size: var(--fs-1);
  color: var(--gold-hi);
  font-weight: 700;
}

.status .zh {
  margin-left: 6px;
}

.status .cancel {
  margin-left: auto;
  padding: 1px 10px;
  font: var(--fs-1) var(--f-serif);
  color: #e58a7a;
  background: none;
  border: 1px solid currentColor;
  cursor: pointer;
}

/* 火漆：压在状态行右端，稍微歪一点，盖下去时有回弹 */
.seal {
  position: absolute;
  right: -6px;
  top: -14px;
  width: 58px;
  rotate: -12deg;
  filter: drop-shadow(0 4px 6px rgba(0, 0, 0, 0.55));
  pointer-events: none;
}

.bar {
  height: 2px;
  margin-top: -1px;
  background: rgba(241, 232, 212, 0.12);
}

.bar i {
  display: block;
  height: 100%;
  background: linear-gradient(90deg, var(--gold), var(--gold-hi));
  box-shadow: 0 0 6px rgba(234, 211, 155, 0.7);
}

.body {
  position: relative;
  min-height: 74px;
  padding: 12px 0 4px;
}

.you {
  margin: 0 0 8px;
  font-size: var(--fs-2);
  color: var(--ivory-dim);
}

.you .mono {
  margin-right: 8px;
  font-size: var(--fs-0);
  color: var(--gold);
  font-weight: 700;
}

.reply {
  margin: 0;
  font-size: var(--fs-3);
  line-height: 1.75;
  letter-spacing: 0.02em;
  color: var(--ivory);
  cursor: default;
}

.reply.pondering {
  height: 28px;
}

.dots i {
  display: inline-block;
  width: 6px;
  height: 6px;
  margin-right: 6px;
  transform: rotate(45deg);
  background: var(--gold-hi);
  animation: blink 1.1s ease-in-out infinite;
}

.dots i:nth-child(2) { animation-delay: 0.18s; }
.dots i:nth-child(3) { animation-delay: 0.36s; }

/* ---------- 结果卡：旧纸票据。票根（左）与右端网点不拉伸，中段横向拉开放文字 ---------- */
.cards-wrap {
  position: relative;
  margin-top: 14px;
}

.clip {
  position: absolute;
  left: 18px;
  top: -20px;
  width: 44px;
  z-index: 2;
  rotate: -4deg;
  filter: drop-shadow(0 3px 4px rgba(0, 0, 0, 0.5));
  pointer-events: none;
}

.cards {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

/* 叠放感：第二、三张往右错开一点（票据本身的样式在 Ticket.vue） */
.card:nth-child(2) { translate: 4px 0; }
.card:nth-child(3) { translate: -2px 0; }

/* 票据下面一行小字：一共找到多少条 */
.more-hits {
  margin: 8px 2px 0;
  font-size: var(--fs-0);
  text-align: right;
  color: var(--ivory-dim);
}

.composer {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-top: 14px;
  padding-top: 10px;
  border-top: 1px solid rgba(201, 164, 99, 0.55);
}

.composer input {
  flex: 1;
  height: 36px;
  padding: 0 4px;
  font: var(--fs-3) var(--f-serif);
  color: var(--ivory);
  background: transparent;
  border: none;
  border-bottom: 1px solid rgba(241, 232, 212, 0.3);
  outline: none;
}

.composer input:focus {
  border-bottom-color: var(--gold);
}

.composer input::placeholder {
  color: rgba(241, 232, 212, 0.42);
}

.wave {
  flex: 1;
  height: 36px;
  display: flex;
  align-items: center;
  gap: 3px;
}

.wave i {
  width: 3px;
  height: 20px;
  background: var(--lav);
  animation: wave 0.7s ease-in-out infinite alternate;
}

.wave .mono {
  margin-left: auto;
  font-size: var(--fs-0);
  color: var(--ivory-dim);
}

.mic,
.send {
  width: 40px;
  height: 40px;
  display: grid;
  place-items: center;
  border: none;
  cursor: pointer;
}

.mic svg,
.send svg {
  width: 19px;
  height: 19px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.7;
  stroke-linecap: round;
  stroke-linejoin: round;
}

/* 话筒与寄出都用同一枚黄铜圆钮 */
.mic {
  position: relative;
  isolation: isolate;
  border-radius: 50%;
  color: var(--gold-hi);
  filter: drop-shadow(0 3px 5px rgba(0, 0, 0, 0.5));
  transition: filter 0.2s;
}

.mic::before {
  content: "";
  position: absolute;
  inset: 0;
  z-index: -1;
  background: url("/assets/stage/medallion.webp") center / contain no-repeat;
}

/* 同星盘钮：悬停或在听时边框转，钮本身不动 */
.mic:hover::before,
.mic.live::before {
  animation: spin 7s linear infinite;
}

.mic.live {
  color: #fff;
  filter: drop-shadow(0 0 12px rgba(167, 154, 224, 0.9));
}

.mic.live::before {
  animation-duration: 2.4s;
}

.mic.muted {
  filter: grayscale(1) opacity(0.6);
}

.send {
  width: 48px;
  color: var(--night);
  background: linear-gradient(180deg, var(--gold-hi), var(--gold) 60%, #8a6a2f);
  clip-path: polygon(8px 0, 100% 0, calc(100% - 8px) 100%, 0 100%);
}

.send:disabled {
  opacity: 0.35;
  cursor: default;
}
/* ---------- 唱片挂件 ---------- */
.disc-tag {
  cursor: grab;
  touch-action: none;
  position: absolute;
  width: 270px;
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 12px 18px 12px 16px;
  color: var(--ivory);
  z-index: 15;
  isolation: isolate;
  filter: drop-shadow(0 10px 20px rgba(0, 0, 0, 0.55));
}

/* 与对话框同一块珐琅面板，缩小比例 */
.disc-tag::before {
  content: "";
  position: absolute;
  inset: 0;
  z-index: -1;
  border-style: solid;
  border-width: 18px 26px 17px;
  border-image: url("/assets/stage/panel-frame.webp") 63 92 60 fill / 18px 26px 17px stretch;
}

.disc {
  width: 46px;
  height: 46px;
  flex: none;
  border-radius: 50%;
  display: grid;
  place-items: center;
  background: repeating-radial-gradient(circle, #111 0 2px, #222 2px 3px), #111;
  box-shadow: 0 0 0 1px rgba(201, 164, 99, 0.6);
}

.disc i {
  width: 16px;
  height: 16px;
  border-radius: 50%;
  background: radial-gradient(circle, var(--night) 0 2px, var(--gold) 2px);
}

.disc.spin {
  animation: spin 3.6s linear infinite;
}

.disc-tag .meta {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  line-height: 1.35;
}

.disc-tag .meta small {
  font-size: var(--fs-0);
  color: rgba(241, 232, 212, 0.6);
}

.disc-tag .meta .mono {
  color: var(--gold-hi);
  letter-spacing: 0.18em;
}

.disc-tag .meta b {
  font-size: var(--fs-2);
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.disc-tag button {
  width: 28px;
  height: 28px;
  font-size: var(--fs-1);
  color: var(--ivory);
  background: none;
  border: 1px solid rgba(201, 164, 99, 0.55);
  border-radius: 50%;
  cursor: pointer;
}

.disc-tag button:hover:not(:disabled) {
  color: var(--gold-hi);
  border-color: var(--gold-hi);
}

.disc-tag button:disabled {
  opacity: 0.45;
  cursor: default;
}

/* 收起钮：右上角小叉，不抢两颗播放钮的位置 */
.disc-tag .disc-close {
  position: absolute;
  top: 2px;
  right: 4px;
  width: 18px;
  height: 18px;
  line-height: 1;
  font-size: var(--fs-1);
  color: var(--ivory-dim);
  border: none;
}

/* ---------- 动效 ---------- */
@keyframes float { 50% { transform: translateY(-6px); } }
@keyframes shake { 25% { transform: translateX(-4px) rotate(-1deg); } 75% { transform: translateX(4px) rotate(1deg); } }
@keyframes nod { 40% { transform: translateY(5px); } }
@keyframes spin { to { transform: rotate(360deg); } }
@keyframes ripple { 0% { transform: scale(0.6); opacity: 0.9; } 100% { transform: scale(2.4); opacity: 0; } }
@keyframes burst { 0% { opacity: 0; stroke-dasharray: 0 30; } 40% { opacity: 1; } 100% { opacity: 0; stroke-dasharray: 18 30; } }
@keyframes pop { 0% { transform: scale(0); } 50% { transform: scale(1.3); } 100% { transform: scale(1); } }
@keyframes blink { 50% { opacity: 0.25; } }
@keyframes wave { from { transform: scaleY(0.2); } to { transform: scaleY(1); } }

.fade-enter-active, .fade-leave-active { transition: opacity 0.25s; }
.fade-enter-from, .fade-leave-to { opacity: 0; }

.ring-enter-active { transition: opacity 0.3s, transform 0.45s cubic-bezier(0.2, 1.4, 0.4, 1); }
.ring-leave-active { transition: opacity 0.2s, transform 0.2s; }
.ring-enter-from, .ring-leave-to { opacity: 0; transform: scale(0.7) rotate(-20deg); }

.sheet-enter-active { transition: opacity 0.3s, translate 0.4s cubic-bezier(0.2, 1.2, 0.4, 1); }
.sheet-leave-active { transition: opacity 0.18s, translate 0.18s; }
.sheet-enter-from, .sheet-leave-to { opacity: 0; translate: 0 14px; }

.stamp-enter-active { transition: opacity 0.15s, scale 0.38s cubic-bezier(0.3, 1.6, 0.5, 1); }
.stamp-enter-from { opacity: 0; scale: 2.2; }

/* 抽屉从盘边滑出：只动透明度和缩放（位置由 translate 占着） */
.drawer-enter-active { transition: opacity 0.25s, scale 0.35s cubic-bezier(0.2, 1.3, 0.4, 1); }
.drawer-leave-active { transition: opacity 0.15s, scale 0.15s; }
.drawer-enter-from, .drawer-leave-to { opacity: 0; scale: 0.92; }

.card-enter-active { transition: opacity 0.3s, translate 0.35s; }
.card-enter-from { opacity: 0; translate: -10px 0; }

@media (prefers-reduced-motion: reduce) {
  .pet-float, .disc.spin, .fx-think .orbit { animation: none; }
}
</style>
