import { reactive, watch } from "vue";

/**
 * 只关乎「这台机器上的观感」的偏好：音效开关与音量。
 * 存 localStorage（五个窗口同源，storage 事件实时同步），不进 settings.json——
 * 与旧主题偏好同一取舍（D26）：换机/重装回默认。
 */
const KEY = "yunjian.prefs.v1";

export interface UiPrefs {
  sfx: boolean;
  /** 0–1 */
  sfxVolume: number;
  /** 对话框名牌上的星座（英文名，见 constellations.PLATE_CHOICES）；RANDOM = 每次打开换一个 */
  plateConstellation: string;
  /** 桌宠漂浮：off 不漂（默认，最省 CPU）；after 互动后漂一阵；always 一直漂 */
  petFloat: "off" | "after" | "always";
  /** after 模式下互动后漂多少秒 */
  floatSeconds: number;
  /** 输入框上方显示「常用说法」 */
  showPhrases: boolean;
}

const DEFAULTS: UiPrefs = { sfx: true, sfxVolume: 0.55, plateConstellation: "LEO", petFloat: "off", floatSeconds: 15, showPhrases: true };
const FLOAT_MODES = ["off", "after", "always"] as const;

function read(): UiPrefs {
  try {
    const raw = localStorage.getItem(KEY);
    if (!raw) return { ...DEFAULTS };
    const v = JSON.parse(raw) as Partial<UiPrefs>;
    return {
      sfx: typeof v.sfx === "boolean" ? v.sfx : DEFAULTS.sfx,
      sfxVolume:
        typeof v.sfxVolume === "number" && Number.isFinite(v.sfxVolume)
          ? Math.min(1, Math.max(0, v.sfxVolume))
          : DEFAULTS.sfxVolume,
      plateConstellation:
        typeof v.plateConstellation === "string" && v.plateConstellation ? v.plateConstellation : DEFAULTS.plateConstellation,
      petFloat: FLOAT_MODES.includes(v.petFloat as UiPrefs["petFloat"]) ? (v.petFloat as UiPrefs["petFloat"]) : DEFAULTS.petFloat,
      floatSeconds:
        typeof v.floatSeconds === "number" && v.floatSeconds >= 5 && v.floatSeconds <= 3600 ? v.floatSeconds : DEFAULTS.floatSeconds,
      showPhrases: typeof v.showPhrases === "boolean" ? v.showPhrases : DEFAULTS.showPhrases,
    };
  } catch {
    return { ...DEFAULTS };
  }
}

export const prefs = reactive<UiPrefs>(read());

let applying = false;
watch(
  () => ({ ...prefs }),
  (v) => {
    if (applying) return;
    try {
      localStorage.setItem(KEY, JSON.stringify(v));
    } catch {
      /* 存储不可用时只在本窗口生效 */
    }
  },
);

if (typeof window !== "undefined") {
  window.addEventListener("storage", (e) => {
    if (e.key !== KEY) return;
    applying = true;
    Object.assign(prefs, read());
    applying = false;
  });
}
