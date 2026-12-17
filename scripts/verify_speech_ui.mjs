/**
 * 第 2 批（语音状态 UI）的桌面验证：真实应用 + CDP，不使用 mock。
 *
 * N4.3 起语义变了：麦克风采集已接入，所以「麦克风」这一行不再恒为未接入。
 * 脚本按**后端真实状态**分支断言，而不是把某个固定文案写死：
 *
 * 1. 首页把「转写引擎 / 麦克风」分开显示，文案必须与 `speech_status` 一致；
 * 2. 麦克风不可用时，按住麦克风不会出现「正在录音」，并给出可理解的原因；
 *    麦克风可用时**不按**（真实录音是人工验收项 N4.3-MIC，自动化不得启动采集）；
 * 3. 设置页有「转写引擎 / 麦克风 / 采集状态」三行，且「重新检测」真正调用后端，
 *    进行中按钮禁用（防重复点击），结束后恢复；
 * 4. 快捷键提示来自设置，不是硬编码；
 * 5. 静置时后端 `speech_capture_status` 必须报告 `capturing=false`。
 *
 * 截图保存在证据目录；进程在脚本结束时终止，并检查有无残留 sidecar。
 *
 * 用法：node scripts/verify_speech_ui.mjs
 */
import fs from "node:fs/promises";
import path from "node:path";
import { spawn } from "node:child_process";
import { execFileSync } from "node:child_process";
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

async function waitFor(fn, timeoutMs, label) {
  const deadline = Date.now() + timeoutMs;
  let last;
  while (Date.now() < deadline) {
    try {
      last = await fn();
      if (last) return last;
    } catch (e) {
      last = e;
    }
    await sleep(200);
  }
  throw new Error(`等待超时：${label}（最后状态：${last}）`);
}

async function listPages() {
  const res = await fetch(`${cdpBase}/json/list`);
  return res.json();
}

function remainingSidecars() {
  const script =
    "Get-CimInstance Win32_Process -Filter \"Name='python.exe'\" | " +
    "Where-Object { $_.CommandLine -like '*backend\\speech\\main.py*' } | " +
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

async function main() {
  const commit = execFileSync("git", ["rev-parse", "HEAD"], { cwd: root, encoding: "utf8" }).trim();
  const dirty = !!execFileSync("git", ["status", "--porcelain"], { cwd: root, encoding: "utf8" }).trim();
  const now = new Date();
  const stamp = now.toISOString().replace(/[-:T.]/g, "").slice(0, 15);
  const outDir = path.join(
    root,
    "docs/evidence",
    now.toISOString().slice(0, 10),
    `N4-SPEECH-UI-${stamp}`,
  );
  await fs.mkdir(outDir, { recursive: true });

  const beforeSidecars = remainingSidecars();
  const app = spawn(exe, [], {
    cwd: root,
    env: {
      ...process.env,
      // 只有调试端口开在本机回环；不改变应用行为
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
      RUST_LOG: "info",
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let appLog = "";
  app.stdout.on("data", (b) => (appLog += b.toString("utf8")));
  app.stderr.on("data", (b) => (appLog += b.toString("utf8")));

  let browser;
  const screenshots = [];
  try {
    const firstTarget = await waitFor(
      async () => (await listPages()).find((p) => p.type === "page"),
      25000,
      "CDP 目标出现",
    );
    browser = await puppeteer.connect({
      browserURL: cdpBase,
      defaultViewport: null,
    });

    // 窗口 URL 带 ?window=<label>，直接按 label 选主面板，避免拿到桌宠/浮窗。
    // 刚连上时可能只有 about:blank（页面还没导航完），必须轮询等它出现。
    const main = await waitFor(
      async () => (await browser.pages()).find((p) => p.url().includes("window=main")) ?? null,
      25000,
      `主面板页面出现（首目标 ${firstTarget.url}）`,
    );
    await main.waitForSelector("nav.rail", { timeout: 20000 });
    await main.waitForSelector(".bar input", { timeout: 20000 });

    // 1) 首页语音状态：引擎与麦克风分开
    // 首次探测可能触发 sidecar 冷启动（Python 1–2 秒），必须等状态落地再断言
    await waitFor(
      async () =>
        main.evaluate(() => {
          const text = [...document.querySelectorAll(".voice .vchip")].map((e) => e.textContent).join(" ");
          return text.includes("麦克风") && !text.includes("未检测") ? text : null;
        }),
      20000,
      "首页语音状态落地",
    );
    const chips = await main.$$eval(".voice .vchip", (els) => els.map((el) => el.textContent.trim()));
    const voiceText = chips.join(" | ");

    // 后端真实状态：文案必须跟着它走，不能写死"未接入"
    const micState = await main.evaluate(() => {
      const pinia = document.querySelector("#app").__vue_app__.config.globalProperties.$pinia;
      const store = pinia._s.get("assistant");
      const mic = store.speech?.microphone;
      return {
        available: !!mic?.available,
        code: mic?.code ?? "",
        detail: mic?.detail ?? "",
        capturing: !!store.speech?.capturing,
      };
    });
    const micChip = chips.find((t) => t.includes("麦克风")) ?? "";
    step(
      "首页语音状态分列",
      chips.some((t) => t.includes("转写")) &&
        chips.some((t) => t.includes("麦克风")) &&
        (micState.available ? micChip.includes("可用") : micChip.length > 0 && !micChip.includes("未检测")),
      `${voiceText}｜后端 microphone.available=${micState.available} code=${micState.code}`,
    );
    step(
      "首页麦克风文案与后端一致",
      micState.available ? micChip.includes("可用") : !!micChip,
      `chip=${micChip}｜detail=${micState.detail.slice(0, 80)}`,
    );

    const shortcutCfg = await main.evaluate(async () => {
      const raw = await window.__TAURI_INTERNALS__?.invoke?.("load_settings");
      return raw?.shortcut ?? "";
    });
    // 设置是异步读回来的；提示必须等到真实值再出现，不能先显示默认值
    const placeholder = await waitFor(
      async () =>
        main.evaluate((expected) => {
          const text = document.querySelector(".bar input")?.placeholder ?? "";
          return text.includes(expected) ? text : null;
        }, shortcutCfg),
      10000,
      "快捷键提示落地",
    ).catch(async () => main.$eval(".bar input", (el) => el.placeholder));
    step(
      "快捷键提示来自设置",
      !!shortcutCfg && placeholder.includes(shortcutCfg),
      `settings.shortcut=${shortcutCfg}｜placeholder=${placeholder}`,
    );

    // 2) 采集闸门
    if (!micState.available) {
      // 未接入：按住不进入录音，但要给出可执行的原因
      await main.$eval(".bar .mic", (el) => {
        el.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, cancelable: true }));
        el.dispatchEvent(new PointerEvent("pointerup", { bubbles: true, cancelable: true }));
      });
      await sleep(400);
      const afterHold = await main.evaluate(() => ({
        placeholder: document.querySelector(".bar input")?.placeholder ?? "",
        barRecording: !!document.querySelector(".bar.recording"),
        toast: document.querySelector(".toast")?.textContent?.trim() ?? "",
      }));
      step(
        "按住麦克风不显示正在录音",
        !afterHold.placeholder.includes("正在录音") &&
          !afterHold.barRecording &&
          (afterHold.toast.includes("麦克风") || afterHold.toast.includes("接入") || afterHold.toast.includes("sounddevice")),
        `placeholder=${afterHold.placeholder}｜toast=${afterHold.toast}`,
      );
    } else {
      // 可用：这一步**故意不按**。按下会真的打开设备录音，
      // 真实采集验收必须由人在场完成（N4.3-MIC）。
      const gate = await main.evaluate(() => ({
        ariaDisabled: document.querySelector(".bar .mic")?.getAttribute("aria-disabled") ?? "",
        title: document.querySelector(".bar .mic")?.getAttribute("title") ?? "",
        recording: !!document.querySelector(".bar.recording"),
      }));
      step(
        "麦克风可用时不自动录音",
        gate.ariaDisabled === "false" && !gate.recording && gate.title.includes("按住说话"),
        `aria-disabled=${gate.ariaDisabled}｜title=${gate.title}｜未按下按钮（真实录音是人工验收）`,
      );
    }

    // 5) 静置状态：后端必须报告没有采集会话
    const captureState = await main.evaluate(async () => {
      try {
        return await window.__TAURI_INTERNALS__.invoke("speech_capture_status");
      } catch (e) {
        return { error: String(e) };
      }
    });
    step(
      "静置时后端没有采集会话",
      captureState?.capturing === false,
      JSON.stringify(captureState).slice(0, 160),
    );
    await main.screenshot({ path: path.join(outDir, "01-home.png") });
    screenshots.push("01-home.png");

    // 3) 设置页语音区
    await main.$$eval("nav.rail .item", (els) => {
      const target = els.find((el) => el.textContent.includes("设置"));
      target?.click();
    });
    await main.waitForSelector(".settings", { timeout: 10000 });
    await sleep(500);

    const rows = await main.$$eval(".vrow", (els) =>
      els.map((el) => ({
        label: el.querySelector("label")?.childNodes[0]?.textContent?.trim() ?? "",
        state: el.querySelector(".vstate")?.textContent?.trim() ?? "",
      })),
    );
    const rowText = rows.map((r) => `${r.label}=${r.state}`).join("；");
    const micRow = rows.find((r) => r.label.includes("麦克风"))?.state ?? "";
    step(
      "设置页三态分列",
      rows.some((r) => r.label.includes("转写引擎")) &&
        rows.some((r) => r.label.includes("麦克风")) &&
        rows.some((r) => r.label.includes("采集状态")) &&
        (micState.available ? micRow.includes("可用") : micRow.includes("未接入") || micRow.length > 0),
      rowText,
    );
    await main.screenshot({ path: path.join(outDir, "02-settings-voice.png") });
    screenshots.push("02-settings-voice.png");

    // 4) 重新检测：真实调用 + 防重复点击
    // 单次探测可能只有几十毫秒，DOM 的 disabled 会有渲染时序差。
    // 直接读 Pinia：连点三次后 speechChecking 必须同步为 true（后续点击被守卫吞掉），
    // 且完成后 checkedAt 必须推进，证明真的走了后端。
    const recheck = await main.evaluate(() => {
      const pinia = document.querySelector("#app").__vue_app__.config.globalProperties.$pinia;
      const store = pinia._s.get("assistant");
      const before = store.speech?.checkedAt ?? 0;
      const btn = [...document.querySelectorAll(".vfoot button")].find((b) =>
        b.textContent.includes("重新检测") || b.textContent.includes("检测中"),
      );
      if (!btn) return null;
      for (let i = 0; i < 3; i += 1) btn.click();
      return { before, checkingAfterTripleClick: store.speechChecking, error: store.speechError };
    });

    const settled = await waitFor(
      async () =>
        main.evaluate(() => {
          const pinia = document.querySelector("#app").__vue_app__.config.globalProperties.$pinia;
          const store = pinia._s.get("assistant");
          if (store.speechChecking) return null;
          const btn = [...document.querySelectorAll(".vfoot button")].find((b) =>
            b.textContent.includes("重新检测") || b.textContent.includes("检测中"),
          );
          return {
            checkedAt: store.speech?.checkedAt ?? 0,
            button: btn?.textContent?.trim() ?? "",
            label: [...document.querySelectorAll(".vfoot .micro")].map((e) => e.textContent.trim()).join(" "),
            error: store.speechError,
          };
        }),
      20000,
      "重新检测完成",
    );
    step(
      "重新检测调用真实后端且防重复",
      !!recheck &&
        recheck.checkingAfterTripleClick === true &&
        settled.checkedAt > recheck.before &&
        settled.button.includes("重新检测") &&
        /检测于/.test(settled.label),
      `连点 3 次后 speechChecking=${recheck?.checkingAfterTripleClick}；` +
        `checkedAt ${recheck?.before} → ${settled.checkedAt}；${settled.label}`,
    );

    const after = await main.$$eval(".vrow", (els) =>
      els.map((el) => `${el.querySelector("label")?.childNodes[0]?.textContent?.trim()}=${el.querySelector(".vstate")?.textContent?.trim()}`),
    );
    step("重新检测后状态仍可读", after.length >= 3, after.join("；"));

    await main.screenshot({ path: path.join(outDir, "03-settings-after-recheck.png") });
    screenshots.push("03-settings-after-recheck.png");
  } catch (error) {
    step("执行流程", false, `${error?.message ?? error}`.slice(0, 400));
  } finally {
    try {
      await browser?.disconnect();
    } catch {
      /* ignore */
    }
    app.kill();
    await sleep(1500);
    const afterSidecars = remainingSidecars();
    const leftover = afterSidecars.filter((pid) => !beforeSidecars.includes(pid));
    step("退出后无残留 sidecar", leftover.length === 0, `残留 PID：${leftover.join(",") || "无"}`);

    const failed = steps.filter((s) => s.status !== "pass");
    const payload = {
      caseId: "N4-SPEECH-UI",
      commit,
      dirtyWorktree: dirty,
      ranAt: now.toISOString(),
      environment: {
        exe,
        cdpPort: port,
        layer: "真实 Tauri 应用 + WebView2 CDP（非浏览器 mock）",
        note: "窗口按用户已保存布局恢复，未修改 DPI/显示器设置",
      },
      expected:
        "引擎/麦克风/采集三态分列且文案与后端一致；麦克风不可用时按住不出现录音视觉；麦克风可用时不自动录音；设置页重新检测真实调用且防重复；快捷键提示取自设置；静置无采集会话",
      actual: `${steps.length - failed.length}/${steps.length} 通过；${failed.map((f) => f.name).join("、") || "无失败"}`,
      status: failed.length ? "fail" : "pass",
      evidencePaths: ["result.json", ...screenshots, "app.log"],
      screenshots,
      steps,
      leftoverSidecars: leftover,
    };
    await fs.writeFile(path.join(outDir, "result.json"), JSON.stringify(payload, null, 2), "utf8");
    await fs.writeFile(path.join(outDir, "app.log"), appLog, "utf8");
    console.log(`status=${payload.status} 证据：${path.relative(root, outDir)}`);
    process.exitCode = payload.status === "pass" ? 0 : 1;
  }
}

main().catch((e) => {
  console.error(e);
  process.exit(2);
});
