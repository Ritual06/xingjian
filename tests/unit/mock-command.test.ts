import { describe, expect, it } from "vitest";
import { mockCommand, mockSearch } from "@/services/mock/mock-command";

/**
 * 预览解析器与 Rust intent 规则必须等价：
 * 这里锁住「搜索优先」「否定澄清」「没有回读就不宣称成功」三条底线。
 */

describe("mock 指令路由", () => {
  it("暂停走固定指令，但预览环境不伪造成功", async () => {
    const out = await mockCommand("暂停音乐");
    expect(out.route).toBe("fixed");
    expect(out.result?.tool).toBe("music.pause");
    expect(out.result?.status).toBe("unverified");
  });

  it("上一首 / 下一首走固定指令", async () => {
    const next = await mockCommand("下一首");
    expect(next.result?.tool).toBe("music.next");
    const prev = await mockCommand("上一首");
    expect(prev.result?.tool).toBe("music.previous");
  });

  it("否定指令要求澄清，不执行", async () => {
    for (const text of ["不要暂停音乐", "别暂停", "请帮我不要切歌"]) {
      const out = await mockCommand(text);
      expect(out.route, text).toBe("clarify");
      expect(out.result, text).toBeUndefined();
    }
  });

  it("搜索优先于音乐关键词", async () => {
    const out = await mockCommand("找暂停记录.txt");
    expect(out.route).toBe("fixed");
    expect(out.result?.tool).toBe("file.search");
  });

  it("播放我喜欢的第一首不得报告成功", async () => {
    const out = await mockCommand("播放我喜欢的第一首");
    expect(out.route).toBe("fixed");
    expect(out.result?.tool).toBe("music.play_liked");
    expect(out.result?.status).toBe("unverified");
    expect(out.result?.message).toContain("第 1 首");
  });

  it("支持中文序数", async () => {
    const out = await mockCommand("播放我喜欢的第二首");
    expect(out.result?.message).toContain("第 2 首");
  });

  it("音量超出范围要求澄清，不再钳制", async () => {
    const out = await mockCommand("音量调到 300");
    expect(out.route).toBe("clarify");
    expect(out.result).toBeUndefined();
  });

  it("音量取第一个数字，未接入时标未验证", async () => {
    const out = await mockCommand("音量调到30，不是60");
    expect(out.result?.status).toBe("unverified");
    expect(out.result?.message).toContain("volume=30");
  });

  it("音量调到-1 要求澄清，不直接执行", async () => {
    const out = await mockCommand("音量调到-1");
    expect(out.route).toBe("clarify");
    expect(out.result).toBeUndefined();
  });

  it("文件搜索返回演示数据并带标记", async () => {
    const out = await mockCommand("找人工智能数学基础报告");
    expect(out.route).toBe("fixed");
    expect(Array.isArray(out.result?.data)).toBe(true);
    const hits = out.result?.data as { demo?: boolean }[];
    expect(hits.length).toBeGreaterThan(0);
    expect(hits.every((h) => h.demo)).toBe(true);
  });

  it("无法理解的指令要求澄清，而不是猜测执行", async () => {
    const out = await mockCommand("把上周的会议记录整理一下");
    expect(out.route).toBe("clarify");
    expect(out.result).toBeUndefined();
  });
});

describe("mock 文件搜索", () => {
  it("空关键词不返回结果", async () => {
    expect(await mockSearch("   ")).toHaveLength(0);
  });

  it("命中演示文件并保留完整路径", async () => {
    const hits = await mockSearch("人工智能数学基础");
    expect(hits[0].path).toContain("人工智能数学基础");
    expect(hits[0].demo).toBe(true);
  });
});
