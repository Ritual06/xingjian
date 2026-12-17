import { describe, expect, it } from "vitest";
import {
  PET_H,
  PET_W,
  clampPetPosition,
  defaultPetPosition,
  dialogAnchor,
  fileMeta,
  fileSize,
  parentDir,
  sideOf,
} from "@/components/stage/layout";

const STAGE = { w: 1707, h: 919 };
const PET = { w: PET_W, h: PET_H };

describe("桌宠位置", () => {
  it("默认在舞台右下角，整个人都在舞台里", () => {
    const p = defaultPetPosition(STAGE, PET);
    expect(p.x + PET.w).toBe(STAGE.w - 70);
    expect(p.y + PET.h).toBe(STAGE.h - 8);
    expect(clampPetPosition(p, STAGE, PET)).toEqual(p);
  });

  it("拖出舞台会被夹回来", () => {
    expect(clampPetPosition({ x: -50, y: -50 }, STAGE, PET)).toEqual({ x: 0, y: 0 });
    expect(clampPetPosition({ x: 9999, y: 9999 }, STAGE, PET)).toEqual({ x: STAGE.w - PET.w, y: STAGE.h - PET.h });
  });

  it("舞台比人物还小时贴左上角，不出现负坐标", () => {
    expect(clampPetPosition({ x: 100, y: 100 }, { w: 200, h: 300 }, PET)).toEqual({ x: 0, y: 0 });
  });

  it("放大后的桌宠同样夹在舞台里", () => {
    const big = { w: PET_W * 1.4, h: PET_H * 1.4 };
    const p = clampPetPosition(defaultPetPosition(STAGE, big), STAGE, big);
    expect(p.x + big.w).toBeLessThanOrEqual(STAGE.w);
    expect(p.y + big.h).toBeLessThanOrEqual(STAGE.h);
  });

  it("中线过了舞台中线算右侧", () => {
    expect(sideOf(STAGE.w - 70 - PET.w, PET.w, STAGE.w)).toBe("right");
    expect(sideOf(70, PET.w, STAGE.w)).toBe("left");
    // 正好压在中线上算左侧（只有「过了」才换）
    expect(sideOf(STAGE.w / 2 - PET.w / 2, PET.w, STAGE.w)).toBe("left");
  });
});

describe("对话框锚定", () => {
  it("桌宠在右侧：对话框右缘贴着桌宠左缘，底边比脚底高", () => {
    const pet = defaultPetPosition(STAGE, PET);
    const a = dialogAnchor(pet, PET, STAGE, "right", 440);
    expect(a.edge).toBe("right");
    // 对话框右缘的 x = 舞台宽 − inset，应在桌宠左缘左边 3 px
    expect(STAGE.w - a.inset).toBe(pet.x - 3);
    expect(a.bottom).toBe(8 + 116);
  });

  it("桌宠在左侧：对话框左缘贴着桌宠右缘", () => {
    const pet = { x: 70, y: STAGE.h - 8 - PET.h };
    const a = dialogAnchor(pet, PET, STAGE, "left", 440);
    expect(a.edge).toBe("left");
    expect(a.inset).toBe(pet.x + PET.w + 3);
  });

  it("桌宠靠近中线、对话框很宽时，对话框不会伸出舞台", () => {
    const pet = { x: STAGE.w / 2 - PET.w / 2 + 1, y: 300 };
    const a = dialogAnchor(pet, PET, STAGE, "right", 900);
    // 用 right 定位：左缘 = 舞台宽 − inset − 宽 ≥ 8
    expect(STAGE.w - a.inset - 900).toBeGreaterThanOrEqual(8);
  });

  it("桌宠拖到很高的位置时，对话框底边不会高到把自己顶出上缘", () => {
    const a = dialogAnchor({ x: 1200, y: 0 }, PET, STAGE, "right", 440);
    expect(a.bottom).toBeLessThanOrEqual(STAGE.h - 440);
    expect(a.bottom).toBeGreaterThanOrEqual(12);
  });

  it("舞台很矮时底边退到最小值，不出现负数", () => {
    const a = dialogAnchor({ x: 300, y: 0 }, PET, { w: 800, h: 400 }, "right", 440);
    expect(a.bottom).toBe(12);
    expect(a.inset).toBeGreaterThanOrEqual(8);
  });
});

describe("结果卡上的文字", () => {
  it("路径去掉文件名只留文件夹", () => {
    expect(parentDir("D:\\文档\\天文社\\星图观测笔记.docx", "星图观测笔记.docx")).toBe("D:\\文档\\天文社");
    expect(parentDir("C:\\a.txt", "a.txt")).toBe("C:\\");
    // 路径不以文件名结尾（例如只给了文件夹）就原样返回
    expect(parentDir("D:\\文档", "别的.txt")).toBe("D:\\文档");
  });

  it("大小按量级换单位", () => {
    expect(fileSize(512)).toBe("512 B");
    expect(fileSize(48 * 1024)).toBe("48 KB");
    expect(fileSize(6.4 * 1024 ** 2)).toBe("6.4 MB");
    expect(fileSize(3 * 1024 ** 3)).toBe("3.0 GB");
  });

  it("今年的文件只写月-日，往年的带年份", () => {
    const now = new Date(2026, 10, 14);
    const thisYear = new Date(2026, 10, 8, 12).getTime();
    const lastYear = new Date(2025, 11, 3, 12).getTime();
    expect(fileMeta({ modifiedAt: thisYear, sizeBytes: 112 * 1024, kind: "file" }, now)).toBe("11-08 · 112 KB");
    expect(fileMeta({ modifiedAt: lastYear, sizeBytes: 41 * 1024, kind: "file" }, now)).toBe("2025-12-03 · 41 KB");
  });

  it("读不到修改时间就不写日期，文件夹不写大小", () => {
    expect(fileMeta({ modifiedAt: null, sizeBytes: 2048, kind: "file" })).toBe("2 KB");
    expect(fileMeta({ modifiedAt: undefined, kind: "folder" })).toBe("文件夹");
    expect(fileMeta({ modifiedAt: 0, kind: "file" })).toBe("");
  });
});
