<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { bridge, type PackInfo } from "@/services/tauri-bridge";
import { PLATE_CHOICES } from "@/components/stage/constellations";
import { useWindowsStore } from "@/stores/windows";
import { useAssistantStore } from "@/stores/assistant";
import { captureLine, engineLine, microphoneLine } from "@/services/speech-text";
import { prefs } from "@/services/prefs";
import { sfx } from "@/services/sfx";
import { BRAND } from "@/services/labels";
import AppIcon from "./AppIcon.vue";
import Toggle from "./Toggle.vue";

const windows = useWindowsStore();
const assistant = useAssistantStore();
const s = computed(() => windows.settings);

onMounted(() => {
  if (assistant.services.length === 0) void assistant.refreshHealth();
});

// ---- 称呼 ----
async function setNickname(e: Event) {
  const v = (e.target as HTMLInputElement).value.trim().slice(0, 12) || "朋友";
  await windows.patch({ nickname: v });
}

// ---- 声音 ----
function setTts(v: "off" | "low" | "normal") {
  sfx.tap();
  void windows.patch({ tts: v });
}

function setSfx(v: boolean) {
  prefs.sfx = v;
  if (v) window.setTimeout(() => sfx.receive(), 60);
}

function setSfxVolume(e: Event) {
  prefs.sfxVolume = Number((e.target as HTMLInputElement).value);
}

function previewSfx() {
  sfx.success();
}

// ---- 桌面伙伴 ----
function setScale(e: Event) {
  void windows.setPetScale(Number((e.target as HTMLInputElement).value));
}

// ---- 语音 ----
const engine = computed(() => engineLine(assistant.speech));
const mic = computed(() => microphoneLine(assistant.speech, windows.loaded ? windows.settings.micEnabled : null));
const capture = computed(() => captureLine(assistant.speech));
const tone = (t: string) => (t === "ok" ? "ok" : t === "warn" ? "warn" : "err");

// ---- 本地模型 ----
const modelIds = ref<string[]>([]);
const modelMsg = ref("");
const loadingModels = ref(false);

async function refreshModels() {
  loadingModels.value = true;
  modelMsg.value = "";
  try {
    modelIds.value = await bridge.lmModelIds();
    modelMsg.value = modelIds.value.length ? `找到 ${modelIds.value.length} 个模型，可在上面选择` : "服务在线，但还没有模型";
  } catch (e) {
    modelIds.value = [];
    modelMsg.value = String(e);
  } finally {
    loadingModels.value = false;
  }
}

async function setEndpoint(e: Event) {
  modelIds.value = [];
  await windows.patch({ lmStudio: { ...s.value.lmStudio, endpoint: (e.target as HTMLInputElement).value.trim() } });
}

async function setModelId(e: Event) {
  const value = (e.target as HTMLInputElement).value.trim() || "qwen-companion";
  await windows.patch({ lmStudio: { ...s.value.lmStudio, modelId: value } });
}

async function setTtl(e: Event) {
  await windows.patch({ lmStudio: { ...s.value.lmStudio, ttlSeconds: Number((e.target as HTMLSelectElement).value) } });
}

function setBuiltin(v: boolean) {
  sfx.tap();
  void windows.patch({ localLlm: { ...s.value.localLlm, builtin: v } });
}

async function setModelPath(e: Event) {
  const modelPath = (e.target as HTMLInputElement).value.trim().replace(/^"|"$/g, "");
  await windows.patch({ localLlm: { ...s.value.localLlm, modelPath } });
}

type LocalLlm = typeof s.value.localLlm;
function patchLlm(part: Partial<LocalLlm>) {
  sfx.tap();
  void windows.patch({ localLlm: { ...s.value.localLlm, ...part } });
}

const MODEL_CHOICES: { v: LocalLlm["modelChoice"]; label: string }[] = [
  { v: "auto", label: "自动" },
  { v: "4b", label: "4B" },
  { v: "2b", label: "2B" },
  { v: "custom", label: "自选" },
];
const KV_CHOICES: { v: LocalLlm["kvCache"]; label: string; tip: string }[] = [
  { v: "f16", label: "原样", tip: "不量化，质量最好，显存最多" },
  { v: "q8_0", label: "省一半", tip: "KV 缓存约省一半显存，几乎听不出差别" },
  { v: "q4_0", label: "最省", tip: "再省一半，长对话里偶尔记错前文" },
];
const kvTip = computed(() => KV_CHOICES.find((k) => k.v === s.value.localLlm.kvCache)?.tip ?? "");

// ---- 她的性格 / 天气 ----
const defaultPersona = ref("");
onMounted(async () => {
  try {
    defaultPersona.value = await bridge.defaultPersona();
  } catch {
    defaultPersona.value = "";
  }
});
async function setPersona(e: Event) {
  const v = (e.target as HTMLTextAreaElement).value.trim().slice(0, 600);
  // 和默认一字不差就存空：以后默认人设改进了，这里跟着更新
  await windows.patch({ persona: v === defaultPersona.value.trim() ? "" : v });
}
async function resetPersona() {
  sfx.tap();
  await windows.patch({ persona: "" });
}
async function setCity(e: Event) {
  await windows.patch({ city: (e.target as HTMLInputElement).value.trim().slice(0, 40) });
}

// ---- 漂浮 ----
const FLOAT_MODES: { v: "off" | "after" | "always"; label: string }[] = [
  { v: "off", label: "关闭" },
  { v: "after", label: "互动后" },
  { v: "always", label: "一直" },
];
const FLOAT_TIP: Record<string, string> = {
  off: "她静静站着，常驻不额外占 CPU",
  after: "鼠标移上、点她或开对话框后漂一阵，然后停下",
  always: "一直轻轻漂着；整屏透明窗口会持续占用 CPU",
};
function setFloat(v: "off" | "after" | "always") {
  sfx.tap();
  prefs.petFloat = v;
}

// ---- 资源包 ----
const packs = ref<PackInfo | null>(null);
const packMsg = ref("");
const importing = ref<"" | "model" | "voice">("");
async function loadPacks() {
  try {
    packs.value = await bridge.packsInfo();
  } catch {
    packs.value = null;
  }
}
onMounted(loadPacks);
async function importPack(kind: "model" | "voice") {
  if (importing.value) return;
  importing.value = kind;
  packMsg.value = kind === "model" ? "选好文件后复制模型，几 GB 要等一会儿……" : "选好文件后解压语音包，约 9 GB 要等几分钟……";
  try {
    const msg = kind === "model" ? await bridge.importModelPack() : await bridge.importVoicePack();
    packMsg.value = msg ?? "";
    if (msg) sfx.success();
    await loadPacks();
  } catch (e) {
    packMsg.value = String(e);
    sfx.error();
  } finally {
    importing.value = "";
  }
}

// ---- 按住说话快捷键：点一下输入框，再按组合键；退格清空，Esc 放弃 ----
const capturing = ref(false);
function keyName(e: KeyboardEvent): string | null {
  if (["Control", "Alt", "Shift", "Meta"].includes(e.key)) return null;
  if (e.code.startsWith("Key")) return e.code.slice(3);
  if (e.code.startsWith("Digit")) return e.code.slice(5);
  return e.code;
}
async function captureShortcut(e: KeyboardEvent) {
  e.preventDefault();
  if (e.key === "Escape") {
    capturing.value = false;
    (e.target as HTMLElement).blur();
    return;
  }
  if (e.key === "Backspace" || e.key === "Delete") {
    capturing.value = false;
    await windows.patch({ voiceShortcut: "" });
    return;
  }
  const key = keyName(e);
  if (!key) return;
  const mods = [e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift"].filter(Boolean) as string[];
  // 必须带 Ctrl 或 Alt：单键或只带 Shift 会吃掉平时打字
  if (!e.ctrlKey && !e.altKey) return;
  capturing.value = false;
  (e.target as HTMLElement).blur();
  await windows.patch({ voiceShortcut: [...mods, key].join("+") });
}

async function setEsPath(e: Event) {
  await windows.patch({ everything: { ...s.value.everything, esPath: (e.target as HTMLInputElement).value.trim() } });
}

const HEALTH: Record<string, { label: string; tone: string }> = {
  ready: { label: "可用", tone: "ok" },
  offline: { label: "未连接", tone: "" },
  "not-installed": { label: "未安装", tone: "err" },
  unverified: { label: "待确认", tone: "warn" },
};
</script>

<template>
  <div class="settings scroll">
    <p v-if="windows.lastError" class="banner">
      <span>{{ windows.lastError }}</span>
      <button v-if="windows.dirty" class="pill" @click="windows.retrySave()">重试保存</button>
    </p>

    <section style="--i: 0">
      <h3 class="eyebrow"><span class="no">I</span><b>称呼</b><i>Salutation</i></h3>
      <div class="row">
        <div class="lbl">她怎么称呼你</div>
        <input class="field short" :value="s.nickname" maxlength="12" @change="setNickname" />
      </div>
      <div class="row">
        <div class="lbl">唤她说话<small>在哪儿按下都行，对话框在她身边展开</small></div>
        <kbd>{{ s.shortcut || "Ctrl+Alt+Space" }}</kbd>
      </div>
      <div class="col">
        <div class="lbl">她的性格<small>写给她的人设：性格、说话方式、你们的关系。留空用默认；如实转述结果的规则会自动附上，改不掉</small></div>
        <textarea class="field persona" rows="4" maxlength="600" :value="s.persona" :placeholder="defaultPersona"
          @change="setPersona" />
        <div class="inline">
          <small class="tip">{{ s.persona ? `${s.persona.length} / 600 字` : "正在用默认性格" }}</small>
          <button v-if="s.persona" class="pill" @click="resetPersona">恢复默认</button>
        </div>
      </div>
      <div class="row">
        <div class="lbl">所在城市<small>问天气时用；只把城市名发给 Open-Meteo 天气服务</small></div>
        <input class="field short" :value="s.city" maxlength="40" placeholder="比如 北京" @change="setCity" />
      </div>
      <div class="row">
        <div class="lbl">联网查天气<small>关掉后问天气，她会说查不了</small></div>
        <Toggle :model-value="s.weatherEnabled" label="联网查天气" @update:model-value="(v) => windows.patch({ weatherEnabled: v })" />
      </div>
      <div class="row">
        <div class="lbl">常用说法<small>信笺本输入框上方的快捷说法，按你说过的话的次数与新近排序</small></div>
        <Toggle :model-value="prefs.showPhrases" label="常用说法" @update:model-value="(v) => (prefs.showPhrases = v)" />
      </div>
      <div class="row">
        <div class="lbl">按住说话<small>按住快捷键说，松开就把听到的写进对话框；点框后按组合键，退格清空</small></div>
        <input class="field short mono keycap" readonly :value="capturing ? '请按组合键…' : s.voiceShortcut || '未设置'"
          @focus="capturing = true" @blur="capturing = false" @keydown="captureShortcut" />
      </div>
    </section>

    <section style="--i: 1">
      <h3 class="eyebrow"><span class="no">II</span><b>声音</b><i>Voice</i></h3>
      <div class="row">
        <div class="lbl">她的声音<small>本地神经网络语音，不联网</small></div>
        <div class="seg">
          <button :class="{ on: s.tts === 'off' }" @click="setTts('off')">不出声</button>
          <button :class="{ on: s.tts === 'low' }" @click="setTts('low')">轻声</button>
          <button :class="{ on: s.tts === 'normal' }" @click="setTts('normal')">正常</button>
        </div>
      </div>
      <div class="row">
        <div class="lbl">界面音效<small>风铃式的轻提示，录音时自动静音</small></div>
        <Toggle :model-value="prefs.sfx" label="界面音效" @update:model-value="setSfx" />
      </div>
      <div class="row" :class="{ dim: !prefs.sfx }">
        <div class="lbl">音效音量</div>
        <input class="range" type="range" min="0" max="1" step="0.05" :value="prefs.sfxVolume" :disabled="!prefs.sfx" @input="setSfxVolume" @change="previewSfx" />
      </div>
      <div class="row">
        <div class="lbl">语音服务常驻<small>开着回话出声快；关掉则闲置 5 分钟释放显存，下次第一句慢几秒</small></div>
        <Toggle :model-value="s.voiceResident" label="语音服务常驻" @update:model-value="(v) => windows.patch({ voiceResident: v })" />
      </div>
      <div class="row">
        <div class="lbl">语音包
          <small v-if="packs?.voiceReady">已就位：用语音包里的声音播报</small>
          <small v-else-if="packs?.voicePendingRestart">已导入，重启星笺后生效</small>
          <small v-else>没有语音包时用系统自带的声音；有现成的 .zip 语音包可直接导入</small>
        </div>
        <button class="pill" :disabled="!!importing" @click="importPack('voice')">{{ importing === "voice" ? "导入中…" : "导入语音包" }}</button>
      </div>
      <div class="row">
        <div class="lbl">麦克风<small>关闭后不会采集任何声音</small></div>
        <Toggle :model-value="s.micEnabled" label="麦克风" @update:model-value="(v) => windows.patch({ micEnabled: v })" />
      </div>
      <div class="status">
        <div class="st"><span class="dot" :class="tone(engine.tone)" />识别引擎<em>{{ engine.label }}</em></div>
        <div class="st"><span class="dot" :class="tone(mic.tone)" />麦克风<em>{{ mic.label }}</em></div>
        <div class="st"><span class="dot" :class="tone(capture.tone)" />采集<em>{{ capture.label }}</em></div>
        <p v-if="engine.detail || mic.detail" class="tip">{{ engine.detail || mic.detail }}</p>
        <p v-if="assistant.speechError" class="tip err">{{ assistant.speechError }}</p>
        <button class="pill" :disabled="assistant.speechChecking" @click="assistant.refreshSpeech(true)">
          <AppIcon name="refresh" :size="12" />{{ assistant.speechChecking ? "检测中…" : "重新检测" }}
        </button>
      </div>
    </section>

    <section style="--i: 2">
      <h3 class="eyebrow"><span class="no">III</span><b>桌面上的她</b><i>Companion</i></h3>
      <div class="row">
        <div class="lbl">显示在桌面</div>
        <Toggle :model-value="s.pet.visible" label="显示桌宠" @update:model-value="windows.setPetVisible" />
      </div>
      <div class="row">
        <div class="lbl">大小 <b>{{ Math.round(s.pet.scale * 100) }}%</b><small>星盘跟着一起放大缩小</small></div>
        <input class="range" type="range" min="0.7" max="1.4" step="0.05" :value="s.pet.scale" @change="setScale" />
      </div>
      <div class="row">
        <div class="lbl">总在最前</div>
        <Toggle :model-value="s.pet.alwaysOnTop" label="置顶" @update:model-value="windows.setPetAlwaysOnTop" />
      </div>
      <div class="row">
        <div class="lbl">名牌上的星座<small>对话框名牌上点亮的那一座</small></div>
        <select class="field short" :value="prefs.plateConstellation" @change="(e) => (prefs.plateConstellation = (e.target as HTMLSelectElement).value)">
          <option v-for="c in PLATE_CHOICES" :key="c.name" :value="c.name">{{ c.zh }}</option>
          <option value="RANDOM">每次随机</option>
        </select>
      </div>
      <div class="row">
        <div class="lbl">漂浮<small>{{ FLOAT_TIP[prefs.petFloat] }}</small></div>
        <div class="seg">
          <button v-for="m in FLOAT_MODES" :key="m.v" :class="{ on: prefs.petFloat === m.v }" @click="setFloat(m.v)">{{ m.label }}</button>
        </div>
      </div>
      <div v-if="prefs.petFloat === 'after'" class="row">
        <div class="lbl">互动后漂多久</div>
        <select class="field short" :value="prefs.floatSeconds" @change="(e) => (prefs.floatSeconds = Number((e.target as HTMLSelectElement).value))">
          <option :value="15">15 秒</option>
          <option :value="60">1 分钟</option>
          <option :value="300">5 分钟</option>
        </select>
      </div>
      <div class="row">
        <div class="lbl">减少动态效果<small>关掉漂浮、光晕与逐字浮现</small></div>
        <Toggle :model-value="s.reduceMotion" label="减少动态效果" @update:model-value="(v) => windows.patch({ reduceMotion: v })" />
      </div>
    </section>

    <section style="--i: 3">
      <h3 class="eyebrow"><span class="no">IV</span><b>玩游戏时</b><i>Game</i></h3>
      <div class="row">
        <div class="lbl">全屏游戏时自动隐身</div>
        <Toggle :model-value="s.gameMode.auto" label="自动游戏模式" @update:model-value="(v) => windows.patch({ gameMode: { ...s.gameMode, auto: v } })" />
      </div>
      <div class="row">
        <div class="lbl">现在就隐身</div>
        <Toggle :model-value="s.gameMode.manual" label="游戏模式" @update:model-value="windows.setGameMode" />
      </div>
    </section>

    <section style="--i: 4">
      <h3 class="eyebrow"><span class="no">V</span><b>本地模型</b><i>Model</i></h3>
      <div class="row">
        <div class="lbl">用哪里的模型<small>内置：星笺自带推理，不需要开 LM Studio</small></div>
        <div class="seg">
          <button :class="{ on: s.localLlm.builtin }" @click="setBuiltin(true)">内置</button>
          <button :class="{ on: !s.localLlm.builtin }" @click="setBuiltin(false)">LM Studio</button>
        </div>
      </div>
      <template v-if="s.localLlm.builtin">
        <div class="row">
          <div class="lbl">模型<small>4B 更懂语气与多步指令（约 3 GB 显存）；2B 省显存，日常指令够用</small></div>
          <div class="seg">
            <button v-for="m in MODEL_CHOICES" :key="m.v" :class="{ on: s.localLlm.modelChoice === m.v }"
              :disabled="(m.v === '4b' && packs && !packs.has4b) || (m.v === '2b' && packs && !packs.has2b) || false"
              @click="patchLlm({ modelChoice: m.v })">{{ m.label }}</button>
          </div>
        </div>
        <div v-if="s.localLlm.modelChoice === 'custom'" class="col">
          <div class="lbl">模型文件<small>.gguf 的完整路径；换文件后下一次对话生效</small></div>
          <input class="field mono" :value="s.localLlm.modelPath" placeholder="…\model.gguf" @change="setModelPath" />
        </div>
        <div class="row">
          <div class="lbl">KV 缓存<small>{{ kvTip }}</small></div>
          <div class="seg">
            <button v-for="k in KV_CHOICES" :key="k.v" :class="{ on: s.localLlm.kvCache === k.v }" @click="patchLlm({ kvCache: k.v })">{{ k.label }}</button>
          </div>
        </div>
        <div class="row">
          <div class="lbl">模型常驻<small>开着回话快；关掉则闲置 5 分钟退出、释放显存，下次第一句慢几秒</small></div>
          <Toggle :model-value="s.localLlm.resident" label="模型常驻" @update:model-value="(v) => patchLlm({ resident: v })" />
        </div>
        <div class="row">
          <div class="lbl">模型包
            <small>{{ packs ? (packs.models.length ? `已有：${packs.models.join("、")}` : "还没有模型") : "读取中…" }}</small>
          </div>
          <button class="pill" :disabled="!!importing" @click="importPack('model')">{{ importing === "model" ? "导入中…" : "导入模型包" }}</button>
        </div>
        <p class="tip">4096 上下文、单路、全部放显卡；进游戏模式时自动退出、出来后再用到时重新加载。</p>
      </template>
      <p v-if="packMsg" class="tip">{{ packMsg }}</p>
      <template v-else>
        <div class="col">
          <div class="lbl">LM Studio 地址<small>只接受本机地址</small></div>
          <input class="field mono" :value="s.lmStudio.endpoint" @change="setEndpoint" />
        </div>
        <div class="col">
          <div class="lbl">模型<small>填不对也没关系：找不到时会自动用已加载的对话模型</small></div>
          <div class="inline">
            <input class="field mono" list="yj-models" :value="s.lmStudio.modelId" @change="setModelId" />
            <button class="pill" :disabled="loadingModels" @click="refreshModels">{{ loadingModels ? "读取中…" : "读取列表" }}</button>
          </div>
          <datalist id="yj-models"><option v-for="id in modelIds" :key="id" :value="id" /></datalist>
          <p v-if="modelMsg" class="tip">{{ modelMsg }}</p>
        </div>
        <div class="row">
          <div class="lbl">闲置多久后卸载模型</div>
          <select class="field short" :value="s.lmStudio.ttlSeconds" @change="setTtl">
            <option :value="300">5 分钟</option>
            <option :value="600">10 分钟</option>
            <option :value="0">不卸载</option>
          </select>
        </div>
      </template>
      <div class="col">
        <div class="lbl">Everything 命令行<small>es.exe 的完整路径，留空则自动查找</small></div>
        <input class="field mono" :value="s.everything.esPath" placeholder="…\Everything\es.exe" @change="setEsPath" />
      </div>
    </section>

    <section style="--i: 5">
      <h3 class="eyebrow"><span class="no">VI</span><b>依托的服务</b><i>Services</i></h3>
      <ul class="svc">
        <li v-for="x in assistant.services" :key="x.id">
          <span class="dot" :class="HEALTH[x.health]?.tone" />
          <div class="svc-main">
            <span>{{ x.name }}</span>
            <small class="truncate" :title="x.detail">{{ x.detail }}</small>
          </div>
          <em>{{ HEALTH[x.health]?.label }}</em>
        </li>
      </ul>
      <button class="pill" @click="assistant.refreshHealth()"><AppIcon name="refresh" :size="12" />重新检测</button>
      <p class="tip">
        打开文件不限目录，但 .exe、.bat、.ps1 这类会执行的文件只帮你定位，不替你运行。
      </p>
    </section>

    <footer class="about">
      <p class="name">{{ BRAND.name }}</p>
      <p class="ver">{{ BRAND.latin }} · v0.1.0 · {{ BRAND.motto }}</p>
    </footer>
  </div>
</template>

<style scoped>
.settings {
  height: 100%;
  padding: 0 10px 12px 4px;
  display: grid;
  align-content: start;
  gap: 18px;
  font-family: var(--f-serif);
}

/* 节与节之间一道金色细线 */
section {
  display: grid;
  gap: 4px;
  padding-top: 14px;
  border-top: 1px solid rgba(201, 164, 99, 0.55);
  animation: in 420ms var(--ease) both;
  animation-delay: calc(var(--i) * 40ms);
}

/* 节标题：罗马数字 · 中文，后面斜体英文小标 */
.eyebrow {
  display: flex;
  align-items: baseline;
  gap: 8px;
  margin: 0 0 4px;
  font-weight: 400;
}

.eyebrow .no {
  font: 700 var(--fs-0) var(--f-mono);
  letter-spacing: 0.12em;
  color: var(--gold);
}

.eyebrow .no::after {
  content: " ·";
}

.eyebrow b {
  font-size: var(--fs-3);
  font-weight: 600;
  letter-spacing: 0.18em;
}

.eyebrow i {
  font: italic var(--fs-1) var(--f-display);
  letter-spacing: 0.2em;
  text-transform: uppercase;
  color: var(--gold);
}

.row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  min-height: 40px;
  padding: 4px 0;
  border-bottom: 1px dashed rgba(201, 164, 99, 0.3);
  transition: opacity var(--t);
}

.row.dim {
  opacity: 0.45;
}

.col {
  display: grid;
  gap: 6px;
  padding: 8px 0;
  border-bottom: 1px dashed rgba(201, 164, 99, 0.3);
}

.inline {
  display: flex;
  gap: 8px;
}

.lbl {
  display: grid;
  min-width: 0;
  font-size: var(--fs-2);
  color: var(--ivory);
}

.lbl small {
  font-size: var(--fs-0);
  color: var(--ivory-dim);
}

.lbl b {
  font: 400 var(--fs-1) var(--f-mono);
  color: var(--gold-hi);
}

.short {
  width: 140px;
}

.field.mono {
  font-family: var(--f-mono);
  font-size: var(--fs-1);
}

select.field {
  appearance: none;
  cursor: pointer;
}

/* 她的性格：多行，只能上下拉高；占位文字就是默认人设，淡一点 */
textarea.persona {
  width: 100%;
  min-height: 88px;
  padding: 8px 10px;
  resize: vertical;
  font: var(--fs-1) / 1.6 var(--f-serif);
  color: var(--ivory);
  background: rgba(241, 232, 212, 0.05);
  border: 1px solid rgba(201, 164, 99, 0.35);
}

textarea.persona::placeholder {
  color: rgba(241, 232, 212, 0.38);
}

textarea.persona:focus {
  outline: none;
  border-color: var(--gold);
}

select option {
  color: var(--ivory);
  background: var(--indigo);
}

kbd {
  padding: 2px 10px;
  font: var(--fs-1) var(--f-mono);
  letter-spacing: 0.06em;
  color: var(--gold-hi);
  border: 1px solid rgba(201, 164, 99, 0.55);
}

/* 分段按钮：斜切签 */
/* 分段签不让步：窄窗口下由左边的说明文字换行，签上的字不折（「内置 / LM Studio」曾被挤成竖排） */
.seg {
  display: flex;
  flex: none;
  gap: 4px;
}

.seg button {
  padding: 3px 14px;
  white-space: nowrap;
  font-size: var(--fs-1);
  color: var(--ivory);
  background: rgba(241, 232, 212, 0.1);
  clip-path: polygon(6px 0, 100% 0, calc(100% - 6px) 100%, 0 100%);
  transition: background var(--t-fast), color var(--t-fast);
}

.seg button.on {
  color: var(--night);
  font-weight: 600;
  background: linear-gradient(180deg, var(--gold-hi), var(--gold));
}

.range {
  width: 150px;
  accent-color: var(--gold);
}

.status {
  display: grid;
  gap: 6px;
  margin-top: 8px;
  padding: 10px 12px;
  border: 1px dashed rgba(201, 164, 99, 0.45);
  justify-items: start;
}

.st {
  display: grid;
  grid-template-columns: auto auto 1fr;
  align-items: baseline;
  gap: 8px;
  width: 100%;
  font-size: var(--fs-1);
  color: var(--ivory-dim);
  white-space: nowrap;
}

.st .dot {
  align-self: center;
}

.st em {
  font-style: normal;
  font-size: var(--fs-0);
  color: var(--ivory);
  text-align: right;
  white-space: normal;
  line-height: 1.5;
  /* 右对齐的长原因折成两行时，两行等长，免得第二行只挂半截 */
  text-wrap: balance;
}

.svc em {
  margin-left: auto;
  font: var(--fs-0) var(--f-mono);
  letter-spacing: 0.06em;
  color: var(--ivory);
  white-space: nowrap;
}

.tip {
  margin: 4px 0 0;
  font-size: var(--fs-0);
  color: var(--ivory-dim);
  line-height: 1.6;
}

.tip.err {
  color: var(--rust-soft);
}

.svc {
  list-style: none;
  margin: 0 0 8px;
  padding: 0;
  display: grid;
  gap: 2px;
}

.svc li {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 7px 0;
  border-bottom: 1px dashed rgba(201, 164, 99, 0.3);
}

.svc-main {
  display: grid;
  min-width: 0;
  flex: 1;
  font-size: var(--fs-2);
}

.svc-main small {
  font-size: var(--fs-0);
  color: var(--ivory-dim);
}

/* 错误横幅：朱色描边的纸签，墨字 */
.banner {
  display: flex;
  align-items: center;
  gap: 10px;
  margin: 0;
  padding: 9px 14px;
  font-size: var(--fs-2);
  color: var(--ink);
  background: var(--ivory) var(--paper) 0 0 / 256px;
  box-shadow: 0 3px 6px rgba(0, 0, 0, 0.45), inset 0 0 0 1px var(--rust);
  user-select: text;
}

.banner .pill {
  flex: none;
  margin-left: auto;
  color: var(--ivory);
  background: var(--ink);
}

.about {
  padding-top: 14px;
  border-top: 1px solid rgba(201, 164, 99, 0.55);
}

.about p {
  margin: 0;
}

.about .name {
  font-size: var(--fs-3);
  font-weight: 600;
  letter-spacing: 0.2em;
}

.about .ver {
  margin-top: 2px;
  font: var(--fs-0) var(--f-mono);
  letter-spacing: 0.06em;
  color: var(--ivory-dim);
}

@keyframes in {
  from {
    opacity: 0;
    transform: translateY(10px);
  }
}
</style>
