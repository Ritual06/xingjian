import type { CommandOutcome, ToolResult } from "@/types/assistant";
import type { FileHit } from "@/types/files";
import { DEMO_FILES } from "./demo-data";

/**
 * 浏览器预览专用的指令解析器。
 *
 * 与 `src-tauri/src/orchestrator/intent.rs` 保持同一套规则与顺序：
 * 搜索优先 → 否定澄清 → 音乐/音量/应用 → 播放收藏 → 模型/澄清。
 * 预览环境没有真实回读，因此音乐、音量、应用启动一律返回 unverified，
 * 不伪造 success。
 */

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

function result(tool: ToolResult["tool"], status: ToolResult["status"], message: string, evidence?: string[]): ToolResult {
  return { tool, status, message, evidence, elapsedMs: 40 + Math.round(Math.random() * 60) };
}

const previewUnverified = (tool: ToolResult["tool"], message: string) =>
  result(tool, "unverified", message, ["preview: no client readback"]);

/** 取第一个连续数字串；紧挨前面的 - － − 或「负」视为负号，中间有空格不算。 */
function firstNumber(text: string): number | undefined {
  const m = text.match(/([-－−负])?(\d+)/);
  if (!m) return undefined;
  const value = Number(m[2]);
  return m[1] ? -value : value;
}

const CN_NUM: Record<string, number> = {
  一: 1, 二: 2, 三: 3, 四: 4, 五: 5, 六: 6, 七: 7, 八: 8, 九: 9, 十: 10,
};

function nthIndex(text: string): number | undefined {
  const m = text.match(/第\s*([0-9]+|[一二三四五六七八九十]+)\s*首/);
  if (!m) return undefined;
  if (/^\d+$/.test(m[1])) return Number(m[1]);
  const s = m[1];
  if (s === "十") return 10;
  if (s.startsWith("十")) return 10 + (CN_NUM[s.slice(1)] ?? 0);
  if (s.endsWith("十")) return (CN_NUM[s[0]] ?? 1) * 10;
  if (s.length === 1) return CN_NUM[s];
  return undefined;
}

function searchQuery(text: string): string | undefined {
  if (!/找|搜索|查找|搜一下/.test(text)) return undefined;
  if (text.includes("打开") && text.includes("文件夹") && !text.includes("找")) return undefined;
  let q = text;
  for (const p of ["请帮我", "帮我找一下", "帮我找", "帮我搜索", "帮我查", "帮我", "麻烦你", "能不能", "你可以"]) {
    if (q.startsWith(p)) q = q.slice(p.length);
  }
  for (const p of ["找一下", "搜一下", "查找", "搜索", "找", "搜"]) {
    if (q.startsWith(p)) q = q.slice(p.length);
  }
  for (const s of ["好吗", "谢谢", "吧", "呢", "一下"]) {
    if (q.endsWith(s) && q.length > s.length + 1) q = q.slice(0, -s.length);
  }
  q = q.trim().replace(/^[，。？！“”"'、\s]+|[，。？！“”"'、\s]+$/g, "");
  return q || undefined;
}

function negated(text: string): boolean {
  const t = text.replace(/^[请帮我你麻烦]+/, "").trim();
  return /^(不要|别|不用|无需|取消)/.test(t);
}

export async function mockCommand(input: string): Promise<CommandOutcome> {
  const text = input.trim();
  await sleep(180);

  if (!text) {
    return { route: "clarify", input, reply: "没有听清，可以再说一次吗？" };
  }

  const query = searchQuery(text);
  if (query) {
    return {
      route: "fixed",
      input,
      reply: `找到 ${DEMO_FILES.length} 个候选（演示数据）。`,
      result: {
        tool: "file.search",
        status: "success",
        message: `Everything 返回 ${DEMO_FILES.length} 条候选（演示数据）`,
        evidence: ["es.exe: demo index"],
        data: DEMO_FILES,
        elapsedMs: 63,
      },
    };
  }

  if (negated(text)) {
    return {
      route: "clarify",
      input,
      reply: "这句话听起来是否定指令，我不确定你想执行哪个操作。",
      candidates: ["暂停音乐", "继续播放", "下一首"],
    };
  }

  if (/暂停|停止播放|pause/i.test(text)) {
    return {
      route: "fixed",
      input,
      reply: "预览模式没有播放器回读，不宣称已经暂停。",
      result: previewUnverified("music.pause", "未连接 QQ 音乐客户端，无法确认暂停状态"),
    };
  }

  if (/继续播放|恢复播放|resume/i.test(text)) {
    return {
      route: "fixed",
      input,
      reply: "预览模式没有播放器回读，不宣称已经继续播放。",
      result: previewUnverified("music.resume", "未连接 QQ 音乐客户端，无法确认播放状态"),
    };
  }

  if (/下一首|切歌|next/i.test(text)) {
    return {
      route: "fixed",
      input,
      reply: "预览模式没有播放器回读，不宣称已经切歌。",
      result: previewUnverified("music.next", "未连接 QQ 音乐客户端，无法确认曲目变化"),
    };
  }

  if (/上一首|前一首/.test(text)) {
    return {
      route: "fixed",
      input,
      reply: "预览模式没有播放器回读，不宣称已经切歌。",
      result: previewUnverified("music.previous", "未连接 QQ 音乐客户端，无法确认曲目变化"),
    };
  }

  if (/音量|声音/.test(text)) {
    const v = firstNumber(text);
    if (v === undefined) {
      return {
        route: "clarify",
        input,
        reply: "要把音量调到多少？",
        candidates: ["音量调到 30", "音量调到 60"],
      };
    }
    if (v < 0 || v > 100) {
      return {
        route: "clarify",
        input,
        reply: `音量 ${v} 超出 0-100，想调到多少？`,
        candidates: ["音量调到 30", "音量调到 60"],
      };
    }
    return {
      route: "fixed",
      input,
      reply: `音量目标 ${v}，但系统音量适配器尚未接入。`,
      result: previewUnverified("system.volume", `目标 volume=${v}，未接入 Windows Core Audio`),
    };
  }

  if (text.includes("下载") && (text.includes("打开") || text.includes("文件夹"))) {
    return {
      route: "fixed",
      input,
      reply: "预览模式不会真的打开资源管理器。",
      result: previewUnverified("app.launch", "浏览器预览无法启动本地程序"),
    };
  }

  if (/^(打开|启动)/.test(text)) {
    return {
      route: "fixed",
      input,
      reply: "预览模式不会真的启动程序。",
      result: previewUnverified("app.launch", "浏览器预览无法启动本地程序"),
    };
  }

  if (/(播放|来一首|听).*(我喜欢|收藏|歌单)/.test(text)) {
    const index = nthIndex(text) ?? firstNumber(text) ?? 1;
    return {
      route: "fixed",
      input,
      reply: "演示模式未连接 QQ 音乐客户端，无法验证收藏顺序与歌曲身份，因此没有播放。",
      result: previewUnverified("music.play_liked", `目标第 ${index} 首：排序与 songid 均未验证`),
    };
  }

  return {
    route: "clarify",
    input,
    reply: "这条指令需要本地模型理解，但当前是演示模式（没有连上本地模型）。可以试试固定指令。",
    candidates: ["暂停音乐", "下一首", "找人工智能数学基础报告", "打开下载文件夹"],
  };
}

export async function mockSearch(query: string): Promise<FileHit[]> {
  await sleep(220);
  const q = query.trim();
  if (!q) return [];
  const hits = DEMO_FILES.filter((f) => f.name.includes(q) || q.includes("人工智能") || q.includes("报告"));
  return (hits.length ? hits : DEMO_FILES).map((f) => ({ ...f }));
}
