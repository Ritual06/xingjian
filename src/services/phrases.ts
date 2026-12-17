/**
 * 输入框上方的「常用说法」：按你自己说过的话的次数与新近程度排序，不够再用示例补齐。
 *
 * 只存在本机 localStorage（与界面偏好同一取舍，D26）：不进设置文件、不上传。
 * 只收短句（≤ 24 字）：长句子当不了快捷说法，也免得把私事原样钉在界面上。
 */
import { SUGGESTIONS } from "./labels";

const KEY = "yunjian.phrases.v1";
const MAX_KEEP = 60;
const MAX_LEN = 24;
/** 新近度半衰：一周前说过的话分量减半 */
const HALF_LIFE_DAYS = 7;

export type PhraseStat = { n: number; last: number };
export type PhraseBook = Record<string, PhraseStat>;

export function normalize(text: string): string | null {
  const t = text.trim().replace(/\s+/g, " ");
  if (!t || t.length > MAX_LEN) return null;
  return t;
}

/** 记一次：次数 +1、刷新时间；超出上限时丢掉分数最低的 */
export function record(book: PhraseBook, text: string, now = Date.now()): PhraseBook {
  const t = normalize(text);
  if (!t) return book;
  const next: PhraseBook = { ...book, [t]: { n: (book[t]?.n ?? 0) + 1, last: now } };
  const keys = Object.keys(next);
  if (keys.length <= MAX_KEEP) return next;
  const keep = keys.sort((a, b) => score(next[b], now) - score(next[a], now)).slice(0, MAX_KEEP);
  return Object.fromEntries(keep.map((k) => [k, next[k]]));
}

export function score(s: PhraseStat, now = Date.now()): number {
  const days = Math.max(0, (now - s.last) / 86_400_000);
  return s.n * Math.pow(0.5, days / HALF_LIFE_DAYS);
}

/** 排前 k 个；不够 k 个时用示例补齐（不和已有的重复） */
export function top(book: PhraseBook, k = 4, now = Date.now(), fallback: readonly string[] = SUGGESTIONS): string[] {
  const mine = Object.keys(book)
    .sort((a, b) => score(book[b], now) - score(book[a], now) || book[b].last - book[a].last)
    .slice(0, k);
  for (const s of fallback) {
    if (mine.length >= k) break;
    if (!mine.includes(s)) mine.push(s);
  }
  return mine;
}

export function load(): PhraseBook {
  try {
    const raw = JSON.parse(localStorage.getItem(KEY) ?? "{}") as unknown;
    if (!raw || typeof raw !== "object") return {};
    const out: PhraseBook = {};
    for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
      const s = v as Partial<PhraseStat>;
      if (typeof s?.n === "number" && typeof s?.last === "number") out[k] = { n: s.n, last: s.last };
    }
    return out;
  } catch {
    return {};
  }
}

/** 记下一句寄出的话（舞台与信笺本都走 assistant.send，所以只在那里调一次） */
export function remember(text: string) {
  try {
    localStorage.setItem(KEY, JSON.stringify(record(load(), text)));
  } catch {
    /* 存不上只是不更新排序 */
  }
}

export const PHRASES_KEY = KEY;
