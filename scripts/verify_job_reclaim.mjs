/**
 * Job Object 强杀回收验证（N4.1b）。
 *
 * `Link::drop` 只覆盖正常退出。父进程被强杀（任务管理器、崩溃、taskkill /F）时不会执行 Drop，
 * 必须由 Windows Job Object 的 KILL_ON_JOB_CLOSE 让内核回收子进程。
 *
 * 为什么不用 UI 点击触发：探测是否真的拉起 sidecar 取决于前端初始化时序，
 * 这里直接通过 IPC 调 `speech_status`，让「先有 sidecar」成为确定前提，
 * 再只验证「强杀父进程后子进程是否消失」这一件事。
 *
 * 前置：需要有调试端口的验证构建（见 docs/开发日志.md 的构建方式），
 * 端口由 QDC_CDP_PORT 指定，默认 9333。
 */
import fs from "node:fs/promises";
import path from "node:path";
import { execFileSync, spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import puppeteer from "puppeteer-core";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const exe = process.env.QDC_UI_EXE || path.join(root, "src-tauri/target/debug/qwen-desktop-companion.exe");
const port = Number(process.env.QDC_CDP_PORT || 9333);
const cdpBase = `http://127.0.0.1:${port}`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const steps = [];
function step(name, ok, detail) {
  steps.push({ name, status: ok ? "pass" : "fail", detail });
  console.log(`${ok ? "pass" : "fail"}  ${name}  ${detail}`);
}

function sidecarPids() {
  // 打包后 sidecar 是独立的 speech-sidecar.exe（不是 python.exe）。
  // 开发形态会退回 .venv-speech 的 python，两种都算，避免漏报。
  const script =
    "Get-CimInstance Win32_Process | " +
    "Where-Object { ($_.Name -eq 'speech-sidecar.exe') -or ($_.Name -eq 'python.exe' -and $_.CommandLine -like '*backend\\speech\\main.py*') } | " +
    "ForEach-Object { $_.ProcessId }";
  try {
    const out = execFileSync("powershell", ["-NoProfile", "-NonInteractive", "-Command", script], {
      encoding: "utf8",
    });
    return out.split(/\s+/).filter((t) => /^\d+$/.test(t)).map(Number);
  } catch {
    return [];
  }
}

function alive(pid) {
  try {
    const out = execFileSync("tasklist", ["/FI", `PID eq ${pid}`, "/NH"], { encoding: "utf8" });
    return out.includes(String(pid));
  } catch {
    return false;
  }
}

async function waitFor(fn, timeoutMs, label) {
  const deadline = Date.now() + timeoutMs;
  let last;
  while (Date.now() < deadline) {
    last = await fn();
    if (last) return last;
    await sleep(250);
  }
  throw new Error(`等待超时：${label}（最后：${last}）`);
}

async function main() {
  const commit = execFileSync("git", ["rev-parse", "HEAD"], { cwd: root, encoding: "utf8" }).trim();
  const dirty = !!execFileSync("git", ["status", "--porcelain"], { cwd: root, encoding: "utf8" }).trim();
  const now = new Date();
  const stamp = now.toISOString().replace(/[-:T.]/g, "").slice(0, 15);
  const outDir = path.join(root, "docs/evidence", now.toISOString().slice(0, 10), `N4-JOB-RECLAIM-${stamp}`);
  await fs.mkdir(outDir, { recursive: true });

  const before = sidecarPids();
  const app = spawn(exe, [], {
    cwd: root,
    env: { ...process.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`, RUST_LOG: "info" },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let appLog = "";
  app.stdout.on("data", (b) => (appLog += b.toString("utf8")));
  app.stderr.on("data", (b) => (appLog += b.toString("utf8")));

  let browser;
  let spawned = [];
  let reclaimMs = null;
  let leftover = [];
  try {
    await waitFor(
      async () => {
        try {
          return (await fetch(`${cdpBase}/json/list`)).ok;
        } catch {
          return false;
        }
      },
      25000,
      "CDP 端口就绪",
    );
    browser = await puppeteer.connect({ browserURL: cdpBase, defaultViewport: null });
    const page = await waitFor(
      async () => (await browser.pages()).find((p) => p.url().includes("window=main")) ?? null,
      25000,
      "主面板页面",
    );
    await page.waitForSelector("nav.rail", { timeout: 20000 });

    // 通过 IPC 触发一次真实探测：返回体里能看到 engine/mic/capturing
    const status = await page.evaluate(async () => {
      return await window.__TAURI_INTERNALS__.invoke("speech_status", { force: true });
    });
    step("speech_status 可调用", !!status && typeof status.engine === "object", JSON.stringify(status).slice(0, 200));

    spawned = await waitFor(
      async () => {
        const now = sidecarPids().filter((pid) => !before.includes(pid));
        return now.length ? now : null;
      },
      20000,
      "sidecar 进程出现",
    );
    step("sidecar 已拉起", spawned.length > 0, `pids=${spawned.join(",")}`);

    // 强杀父进程：不给 Tauri 任何 ExitRequested / Drop 机会
    const killStarted = Date.now();
    execFileSync("taskkill", ["/F", "/PID", String(app.pid)], { encoding: "utf8" });
    await sleep(500);
    await waitFor(async () => !alive(spawned[0]) || null, 10000, "子进程被回收").catch(() => null);
    reclaimMs = Date.now() - killStarted;
    leftover = spawned.filter(alive);
    step(
      "强杀父进程后无残留 sidecar",
      leftover.length === 0,
      `sidecar=${spawned.join(",")} 残留=${leftover.join(",") || "无"} 用时≈${reclaimMs}ms`,
    );

    step(
      "Job 加入未报错",
      !appLog.includes("未能加入 Job Object"),
      appLog.includes("未能加入 Job Object") ? "日志出现加入失败告警" : "无加入失败告警",
    );
  } catch (error) {
    step("执行流程", false, `${error?.message ?? error}`.slice(0, 400));
  } finally {
    try {
      await browser?.disconnect();
    } catch {
      /* ignore */
    }
    try {
      app.kill();
    } catch {
      /* ignore */
    }
    await sleep(800);
    leftover = [...new Set([...leftover, ...spawned.filter(alive)])];
  }

  const failed = steps.filter((s) => s.status !== "pass");
  const payload = {
    caseId: "N4-JOB-RECLAIM",
    commit,
    dirtyWorktree: dirty,
    ranAt: now.toISOString(),
    environment: {
      exe,
      os: process.platform,
      method: "taskkill /F（绕过 Drop）",
      trigger: "IPC speech_status(force=true) 而非 UI 点击，避免初始化时序干扰",
      note: "应用为临时开启调试端口的验证构建；Job Object 行为由 Rust 代码决定，与非调试构建一致",
    },
    expected: "父进程被强杀后，Job Object 在 10 秒内回收 sidecar，不留孤儿 Python 进程",
    actual: `拉起=${spawned.join(",") || "无"}；残留=${leftover.join(",") || "无"}；回收耗时≈${reclaimMs ?? "n/a"}ms`,
    status: failed.length ? "fail" : "pass",
    evidencePaths: ["result.json", "app.log"],
    steps,
    sidecarPids: spawned,
    leftoverPids: leftover,
    reclaimMs,
  };
  await fs.writeFile(path.join(outDir, "result.json"), JSON.stringify(payload, null, 2), "utf8");
  await fs.writeFile(path.join(outDir, "app.log"), appLog, "utf8");
  console.log(`status=${payload.status} 证据：${path.relative(root, outDir)}`);
  process.exitCode = payload.status === "pass" ? 0 : 1;
}

main().catch((e) => {
  console.error(e);
  process.exit(2);
});
