import { prefs } from "./prefs";

/**
 * 界面音效：全部用 Web Audio 现场合成，不带任何音频文件。
 *
 * 音色统一成「玻璃风铃 + 木质轻叩」：五声音阶（宫商角徵羽）上的短促钟音，
 * 每个音只有几十到几百毫秒，叠在用户自己的音乐上也不刺耳。
 * 播报与录音期间由调用方决定是否静音（录音时不播，避免录进麦克风）。
 */

type Wave = OscillatorType;

let ctx: AudioContext | null = null;
let master: GainNode | null = null;
let muted = false;

function audio(): AudioContext | null {
  if (typeof window === "undefined" || !("AudioContext" in window)) return null;
  if (!ctx) {
    ctx = new AudioContext({ latencyHint: "interactive" });
    master = ctx.createGain();
    // 轻微压限：多个音叠在一起时不爆
    const comp = ctx.createDynamicsCompressor();
    comp.threshold.value = -18;
    comp.ratio.value = 4;
    master.connect(comp).connect(ctx.destination);
  }
  if (ctx.state === "suspended") void ctx.resume();
  return ctx;
}

/** 录音期间临时静音 */
export function setSfxMuted(value: boolean) {
  muted = value;
}

function ready(): AudioContext | null {
  if (!prefs.sfx || muted || prefs.sfxVolume <= 0) return null;
  const ac = audio();
  if (!ac || !master) return null;
  master.gain.value = prefs.sfxVolume * 0.5;
  return ac;
}

interface ToneOpts {
  type?: Wave;
  gain?: number;
  attack?: number;
  /** 钟音：额外的非谐波泛音 */
  bell?: boolean;
  pan?: number;
  glideTo?: number;
}

function tone(ac: AudioContext, freq: number, at: number, dur: number, o: ToneOpts = {}) {
  const t0 = ac.currentTime + at;
  const peak = o.gain ?? 0.22;
  const attack = o.attack ?? 0.006;
  const partials = o.bell ? [1, 2.76, 5.4, 8.93] : [1];
  const amps = o.bell ? [1, 0.42, 0.18, 0.07] : [1];
  const out = ac.createGain();
  out.gain.setValueAtTime(0.0001, t0);
  out.gain.exponentialRampToValueAtTime(peak, t0 + attack);
  out.gain.exponentialRampToValueAtTime(0.0001, t0 + dur);
  let node: AudioNode = out;
  if (o.pan) {
    const p = ac.createStereoPanner();
    p.pan.value = o.pan;
    out.connect(p);
    node = p;
  }
  node.connect(master!);
  partials.forEach((ratio, i) => {
    const osc = ac.createOscillator();
    osc.type = o.type ?? "sine";
    osc.frequency.setValueAtTime(freq * ratio, t0);
    if (o.glideTo) osc.frequency.exponentialRampToValueAtTime(o.glideTo * ratio, t0 + dur * 0.8);
    const g = ac.createGain();
    // 高次泛音衰减更快，钟声才「亮而不尖」
    g.gain.setValueAtTime(amps[i], t0);
    g.gain.exponentialRampToValueAtTime(0.0001, t0 + dur / (1 + i * 0.9));
    osc.connect(g).connect(out);
    osc.start(t0);
    osc.stop(t0 + dur + 0.05);
  });
}

/** 一段带滤波扫频的气声：抽屉/面板滑动 */
function breath(ac: AudioContext, at: number, dur: number, from: number, to: number, gain = 0.08) {
  const t0 = ac.currentTime + at;
  const len = Math.ceil(ac.sampleRate * dur);
  const buf = ac.createBuffer(1, len, ac.sampleRate);
  const data = buf.getChannelData(0);
  for (let i = 0; i < len; i++) data[i] = Math.random() * 2 - 1;
  const src = ac.createBufferSource();
  src.buffer = buf;
  const bp = ac.createBiquadFilter();
  bp.type = "bandpass";
  bp.Q.value = 1.4;
  bp.frequency.setValueAtTime(from, t0);
  bp.frequency.exponentialRampToValueAtTime(to, t0 + dur);
  const g = ac.createGain();
  g.gain.setValueAtTime(0.0001, t0);
  g.gain.exponentialRampToValueAtTime(gain, t0 + dur * 0.35);
  g.gain.exponentialRampToValueAtTime(0.0001, t0 + dur);
  src.connect(bp).connect(g).connect(master!);
  src.start(t0);
  src.stop(t0 + dur + 0.02);
}

/**
 * 表芯齿轮的一声「咔」：12 ms 的窄带噪声（擒纵叉撞齿的金属擦击）+ 极短的高音金属余振。
 * pitch 越高越「脆」；gain 很小，叠在音乐上也只是一点点颗粒感。
 */
function click(ac: AudioContext, at: number, pitch: number, gain = 0.09) {
  const t0 = ac.currentTime + at;
  const len = Math.ceil(ac.sampleRate * 0.012);
  const buf = ac.createBuffer(1, len, ac.sampleRate);
  const data = buf.getChannelData(0);
  for (let i = 0; i < len; i++) data[i] = (Math.random() * 2 - 1) * (1 - i / len) ** 3;
  const src = ac.createBufferSource();
  src.buffer = buf;
  const bp = ac.createBiquadFilter();
  bp.type = "bandpass";
  bp.frequency.value = pitch;
  bp.Q.value = 6;
  const g = ac.createGain();
  g.gain.value = gain;
  src.connect(bp).connect(g).connect(master!);
  src.start(t0);
  src.stop(t0 + 0.02);
  tone(ac, pitch * 1.48, at, 0.028, { type: "sine", gain: gain * 0.35, attack: 0.0008 });
}

// 五声音阶（D 宫）：D E F# A B
const N = { D5: 587.33, E5: 659.26, Fs5: 739.99, A5: 880, B5: 987.77, D6: 1174.66, E6: 1318.51, Fs6: 1479.98, A6: 1760, A4: 440, Fs4: 369.99, D4: 293.66 };

/** 全局点按音刚响过的时刻：组件自己再调 tap() 时不重复响 */
let lastPress = 0;
let lastHover = 0;

export const sfx = {
  /** 轻叩：开关、选项 */
  tap() {
    if (performance.now() - lastPress < 60) return;
    const ac = ready();
    if (!ac) return;
    tone(ac, 1900, 0, 0.05, { type: "triangle", gain: 0.06, attack: 0.002 });
  },
  /** 按下任意按钮：木质轻叩 + 一点高频，比 tap 实一点 */
  press() {
    const ac = ready();
    if (!ac) return;
    lastPress = performance.now();
    tone(ac, 1250, 0, 0.07, { type: "triangle", gain: 0.07, attack: 0.002 });
    tone(ac, 2600, 0.004, 0.035, { type: "sine", gain: 0.03, attack: 0.001 });
  },
  /** 鼠标移上按钮：极轻的一下，70 ms 内只响一次，划过一排钮不会连成噪音 */
  hover() {
    const now = performance.now();
    if (now - lastHover < 70) return;
    const ac = ready();
    if (!ac) return;
    lastHover = now;
    tone(ac, 2900, 0, 0.035, { type: "sine", gain: 0.022, attack: 0.002 });
  },
  /** 星盘展开：像给怀表上弦——七声齿轮咔哒，越拨越快、略微升高，最后落一声清脆的「嗒」 */
  dial() {
    const ac = ready();
    if (!ac) return;
    let t = 0;
    for (let i = 0; i < 7; i++) {
      click(ac, t, 3600 + i * 140, 0.07 + i * 0.006);
      t += 0.052 - i * 0.004;
    }
    click(ac, t + 0.03, 5200, 0.12);
  },
  /** 星盘收起：四声往下走、逐渐放慢的咔哒，像表冠松开 */
  dialClose() {
    const ac = ready();
    if (!ac) return;
    [0, 0.05, 0.11, 0.19].forEach((at, i) => click(ac, at, 4400 - i * 320, 0.08 - i * 0.012));
  },
  /** 指针转到一颗钮上：擒纵「咔」一下 */
  tick() {
    const ac = ready();
    if (!ac) return;
    click(ac, 0, 4600, 0.07);
  },
  /** 发出：两个音向上 */
  send() {
    const ac = ready();
    if (!ac) return;
    tone(ac, N.A5, 0, 0.18, { type: "triangle", gain: 0.1 });
    tone(ac, N.E6, 0.06, 0.26, { bell: true, gain: 0.09, pan: 0.2 });
  },
  /** 收到回信：风铃两声 */
  receive() {
    const ac = ready();
    if (!ac) return;
    tone(ac, N.Fs6, 0, 0.9, { bell: true, gain: 0.07, pan: -0.15 });
    tone(ac, N.B5, 0.09, 1.1, { bell: true, gain: 0.08, pan: 0.15 });
  },
  /** 办成了：宫商角上行 */
  success() {
    const ac = ready();
    if (!ac) return;
    [N.D6, N.E6, N.A6].forEach((f, i) => tone(ac, f, i * 0.075, 0.7, { bell: true, gain: 0.07, pan: -0.2 + i * 0.2 }));
  },
  /** 没办成：低两声，往下走，不刺耳 */
  error() {
    const ac = ready();
    if (!ac) return;
    tone(ac, N.A4, 0, 0.32, { type: "triangle", gain: 0.1 });
    tone(ac, N.Fs4, 0.12, 0.42, { type: "triangle", gain: 0.1 });
  },
  /** 开始聆听：上滑的气泡音 */
  listenOn() {
    const ac = ready();
    if (!ac) return;
    tone(ac, N.D5, 0, 0.22, { type: "sine", gain: 0.12, glideTo: N.A5 });
  },
  /** 结束聆听：下滑 */
  listenOff() {
    const ac = ready();
    if (!ac) return;
    tone(ac, N.A5, 0, 0.2, { type: "sine", gain: 0.1, glideTo: N.D5 });
  },
  /** 面板展开 */
  open() {
    const ac = ready();
    if (!ac) return;
    breath(ac, 0, 0.32, 600, 3200, 0.05);
    tone(ac, N.D6, 0.08, 0.6, { bell: true, gain: 0.04 });
  },
  /** 面板收起 */
  close() {
    const ac = ready();
    if (!ac) return;
    breath(ac, 0, 0.26, 2800, 500, 0.04);
  },
  /** 窗口出现：一串轻灵的上行 */
  appear() {
    const ac = ready();
    if (!ac) return;
    [N.D5, N.Fs5, N.A5, N.D6].forEach((f, i) => tone(ac, f, i * 0.05, 0.8, { bell: true, gain: 0.045, pan: -0.3 + i * 0.2 }));
  },
};

/** 会响「悬停/点按」的东西：按钮、星盘钮、邮票、列表项 */
const INTERACTIVE = "button, [role='button'], .app, .ring-btn, .list li, a[href]";

/**
 * 全局交互音：鼠标移上可点的东西轻响一下，按下时叩一下。
 * 只认「新进入」的元素（在同一颗钮里挪动不重复响）；禁用的、输入框不响。
 */
export function initUiSounds() {
  let current: Element | null = null;
  window.addEventListener(
    "pointerover",
    (e) => {
      const el = (e.target as Element | null)?.closest?.(INTERACTIVE) ?? null;
      if (el === current) return;
      current = el;
      if (el && !(el as HTMLButtonElement).disabled) sfx.hover();
    },
    { passive: true },
  );
  window.addEventListener(
    "pointerdown",
    (e) => {
      if (e.button !== 0) return;
      const el = (e.target as Element | null)?.closest?.(INTERACTIVE) as HTMLButtonElement | null;
      if (el && !el.disabled) sfx.press();
    },
    { passive: true },
  );
}
