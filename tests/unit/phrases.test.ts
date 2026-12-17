import { describe, expect, it } from "vitest";
import { normalize, record, score, top, type PhraseBook } from "@/services/phrases";

const DAY = 86_400_000;

describe("常用说法", () => {
  it("只收短句，空白归一", () => {
    expect(normalize("  放一首   晴天 ")).toBe("放一首 晴天");
    expect(normalize("")).toBeNull();
    expect(normalize("这是一句特别特别长的话，长到当不了快捷说法的程度了吧")).toBeNull();
  });

  it("次数多、说得近的排前面", () => {
    const now = 100 * DAY;
    let book: PhraseBook = {};
    book = record(book, "打开微信", now - 30 * DAY);
    book = record(book, "打开微信", now - 30 * DAY);
    book = record(book, "打开微信", now - 30 * DAY);
    book = record(book, "放首歌", now - DAY);
    book = record(book, "放首歌", now);
    expect(top(book, 2, now, [])).toEqual(["放首歌", "打开微信"]);
    expect(score(book["放首歌"], now)).toBeGreaterThan(score(book["打开微信"], now));
  });

  it("不够时用示例补齐且不重复", () => {
    const book = record({}, "放一首晴天", 0);
    expect(top(book, 3, 0, ["放一首晴天", "调音量", "找文件"])).toEqual(["放一首晴天", "调音量", "找文件"]);
  });

  it("超过上限只留分数高的", () => {
    let book: PhraseBook = {};
    for (let i = 0; i < 70; i++) book = record(book, `说法${i}`, i * 1000);
    expect(Object.keys(book).length).toBe(60);
    expect(book["说法69"]).toBeDefined();
    expect(book["说法0"]).toBeUndefined();
  });
});
