import crypto from "node:crypto";
import os from "node:os";
import fs from "node:fs/promises";
import path from "node:path";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import puppeteer from "puppeteer-core";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const cdp = process.argv[2] || "http://127.0.0.1:9228";
const profile = (process.argv[3] || "debug").toLowerCase();
if (!new Set(["debug", "release"]).has(profile)) throw new Error("profile 参数必须是 debug 或 release");
const conf = JSON.parse(await fs.readFile(path.join(root, "src-tauri/tauri.conf.json"), "utf8"));
const candidate = process.env.Q10_CSP_CANDIDATE || path.join(root, "src-tauri", "target", profile, `${conf.mainBinaryName}.exe`);
const expectedKinds = conf.app.windows.map((window) => window.label);
const requiredAssets = ["character.png", "stage/panel-frame.webp"];
const distHtml = await fs.readFile(path.join(root, "dist/index.html"), "utf8");
const packageInfo = JSON.parse(await fs.readFile(path.join(root, "node_modules/@tauri-apps/cli/package.json"), "utf8"));
const commit = execFileSync("git", ["rev-parse", "HEAD"], { cwd: root, encoding: "utf8" }).trim();
const dirtyWorktree = !!execFileSync("git", ["status", "--porcelain"], { cwd: root, encoding: "utf8" }).trim();

function policyText(value) {
  if (typeof value === "string") return value;
  return Object.entries(value || {}).map(([key, sources]) => `${key} ${Array.isArray(sources) ? sources.join(" ") : sources}`).join("; ");
}

function parsePolicy(value) {
  return Object.fromEntries(String(value || "").split(";").map((part) => {
    const [name, ...sources] = part.trim().split(/\s+/);
    return name ? [name.toLowerCase(), sources] : null;
  }).filter(Boolean));
}

function has(policy, directive, token) {
  return (policy[directive] || []).includes(token);
}

const failures = [];
const prod = parsePolicy(policyText(conf.app?.security?.csp));
const dev = policyText(conf.app?.security?.devCsp);
if (!conf.app?.security?.csp) failures.push("生产 CSP 为空");
for (const [directive, token] of [
  ["default-src", "'self'"], ["script-src", "'self'"],
  ["style-src", "'unsafe-inline'"], ["img-src", "'self'"],
  ["connect-src", "ipc:"], ["connect-src", "http://ipc.localhost"],
  ["object-src", "'none'"], ["base-uri", "'none'"],
  ["form-action", "'none'"], ["frame-ancestors", "'none'"],
]) if (!has(prod, directive, token)) failures.push(`生产 CSP 缺少 ${directive} ${token}`);
const allowedProductionSources = new Set(["'self'", "'none'", "ipc:", "http://ipc.localhost"]);
function allowedProductionSource(directive, source) {
  return allowedProductionSources.has(source)
    || (directive === "style-src" && source === "'unsafe-inline'")
    || /^'sha(?:256|384|512)-[A-Za-z0-9+/=]+'$/.test(source)
    || /^'nonce-[A-Za-z0-9+/_=-]+'$/.test(source);
}
for (const [directive, sources] of Object.entries(prod)) for (const source of sources) {
  if (!allowedProductionSource(directive, source)) failures.push(`生产 CSP 出现未允许来源 ${directive} ${source}`);
}
if ((prod["script-src"] || []).some((source) => source === "'unsafe-inline'" || source === "'unsafe-eval'")) {
  failures.push("生产 script-src 不得开放 unsafe-inline/unsafe-eval");
}
if (!dev.includes("http://127.0.0.1:1420") || !dev.includes("ws://127.0.0.1:1420")) {
  failures.push("devCsp 未明确允许本机 Vite 与 HMR");
}
const devPolicy = parsePolicy(dev);
const allowedDevSources = new Set(["'self'", "'none'", "'unsafe-inline'", "ipc:", "http://ipc.localhost", "http://127.0.0.1:1420", "ws://127.0.0.1:1420"]);
for (const [directive, sources] of Object.entries(devPolicy)) for (const source of sources) {
  if (!allowedDevSources.has(source)) failures.push(`devCsp 出现未允许来源 ${directive} ${source}`);
}
if (!(devPolicy["connect-src"] || []).includes("ipc:")
  || (devPolicy["script-src"] || []).some((source) => source === "'unsafe-inline'" || source === "'unsafe-eval'")) {
  failures.push("devCsp IPC 或脚本策略不符合限制");
}

const bundledRefs = [...distHtml.matchAll(/(?:src|href)="([^"]+)"/g)]
  .map((match) => match[1]).filter((ref) => ref.startsWith("/"));
for (const ref of bundledRefs) {
  if (!(await fs.stat(path.join(root, "dist", ref.slice(1))).catch(() => null))) {
    failures.push(`dist 缺少构建引用资源 ${ref}`);
  }
}
for (const asset of requiredAssets) {
  if (!(await fs.stat(path.join(root, "dist/assets", asset)).catch(() => null))) {
    failures.push(`dist 缺少本地资源 assets/${asset}`);
  }
}

let browser;
let runtime = {};
try {
  const versionResponse = await fetch(new URL("/json/version", cdp));
  if (!versionResponse.ok) throw new Error(`CDP endpoint HTTP ${versionResponse.status}`);
  const version = await versionResponse.json();
  browser = await puppeteer.connect({ browserWSEndpoint: version.webSocketDebuggerUrl });
  const pages = (await browser.pages()).filter((page) => {
    try { return new URL(page.url()).hostname === "tauri.localhost"; } catch { return false; }
  });
  const pageKinds = new Map(pages.map((page) => [new URL(page.url()).searchParams.get("window"), page]));
  const missingKinds = expectedKinds.filter((kind) => !pageKinds.has(kind));
  if (missingKinds.length) failures.push(`CDP 缺少 Tauri 窗口：${missingKinds.join(", ")}`);
  const main = pages.find((page) => page.url().includes("window=main")) || pages.find((page) => page.url() !== "about:blank");
  if (!main) throw new Error("CDP 中未找到已加载的 Tauri 页面");

  const session = await main.createCDPSession();
  await session.send("Network.enable");
  const appRequests = [];
  let cspHeader = "";
  session.on("Network.requestWillBeSent", (event) => {
    if (event.type !== "Document" && !event.request.url.includes("csp-probe.invalid")) appRequests.push(event.request.url);
  });
  session.on("Network.responseReceived", (event) => {
    if (event.type !== "Document") return;
    const entry = Object.entries(event.response.headers || {}).find(([name]) => name.toLowerCase() === "content-security-policy");
    if (entry) cspHeader = String(entry[1]);
  });

  // Force the embedded custom-protocol document through Tauri's response-header CSP path.
  await main.reload({ waitUntil: "domcontentloaded", timeout: 20000 });
  const headerPolicy = parsePolicy(cspHeader);
  if (!cspHeader) failures.push("custom-protocol document 响应没有 CSP header");
  for (const [directive, token] of [
    ["script-src", "'self'"], ["style-src", "'unsafe-inline'"],
    ["img-src", "'self'"], ["connect-src", "ipc:"],
    ["object-src", "'none'"], ["frame-ancestors", "'none'"],
  ]) if (!has(headerPolicy, directive, token)) failures.push(`实际 document CSP header 缺少 ${directive} ${token}`);
  for (const [directive, sources] of Object.entries(headerPolicy)) for (const source of sources) {
    if (!allowedProductionSource(directive, source)) failures.push(`实际生产 CSP header 出现未允许来源 ${directive} ${source}`);
  }
  if ((headerPolicy["script-src"] || []).some((source) => source === "'unsafe-inline'" || source === "'unsafe-eval'")) {
    failures.push("实际生产 script-src 开放了 unsafe-inline/unsafe-eval");
  }

  for (const page of pages) {
    await page.waitForFunction(() => [...document.images].every((image) => image.complete), { timeout: 10000 }).catch(() => {});
  }
  const resourcePages = [];
  for (const page of pages) {
    resourcePages.push(await page.evaluate(() => ({
      url: location.href,
      images: [...document.images].map((image) => ({
        src: image.currentSrc,
        width: image.naturalWidth,
        height: image.naturalHeight,
        loaded: image.complete && image.naturalWidth > 0,
      })),
    })));
  }
  const images = resourcePages.flatMap((page) => page.images);
  const appImages = images.filter((image) => /\/assets\/character\.png(?:\?|$)/.test(image.src));
  if (!appImages.length || appImages.some((image) => !image.loaded)) failures.push("未能在 WebView2 加载透明角色 PNG");
  if (images.some((image) => /\/assets\//.test(image.src) && !image.loaded)) failures.push("存在未加载的本地图片资源");

  const styleProbe = await main.evaluate(() => {
    const node = document.createElement("div");
    node.setAttribute("style", "color:rgb(1, 2, 3);width:37px;position:fixed;left:-10000px");
    document.body.append(node);
    const style = getComputedStyle(node);
    const result = { color: style.color, width: style.width };
    node.remove();
    return result;
  });
  if (styleProbe.color !== "rgb(1, 2, 3)" || styleProbe.width !== "37px") failures.push("Vue 所需 inline style attribute 未生效");

  const tauriIpc = [];
  for (const kind of expectedKinds) {
    const page = pageKinds.get(kind);
    if (!page) continue;
    const result = await page.evaluate(async () => {
    const invoke = window.__TAURI_INTERNALS__?.invoke;
    if (typeof invoke !== "function") return { available: false };
    const settings = await invoke("load_settings");
    const snapshot = await invoke("files_snapshot");
    return { available: true, settingsObject: !!settings && typeof settings === "object", snapshotNullOrObject: snapshot === null || typeof snapshot === "object" };
    }).catch((error) => ({ available: false, error: String(error) }));
    tauriIpc.push({ kind, ...result });
    if (!result.available || !result.settingsObject || !result.snapshotNullOrObject) failures.push(`${kind} 窗口只读 Tauri IPC 探测失败`);
  }

  // CDP Fetch aborts the reserved .invalid probes before any socket request can leave the machine.
  const violations = [];
  const probeClient = await main.createCDPSession();
  await probeClient.send("Network.enable");
  await probeClient.send("Fetch.enable", { patterns: [{ urlPattern: "https://csp-probe.invalid/*", requestStage: "Request" }] });
  probeClient.on("Fetch.requestPaused", ({ requestId }) => {
    void probeClient.send("Fetch.failRequest", { requestId, errorReason: "BlockedByClient" }).catch(() => {});
  });
  const remoteProbe = await main.evaluate(async () => {
    const seen = [];
    const listener = (event) => seen.push({ directive: event.effectiveDirective, blockedURI: event.blockedURI });
    document.addEventListener("securitypolicyviolation", listener);
    window.__q10RemoteScriptExecuted = false;
    const script = document.createElement("script");
    script.src = "https://csp-probe.invalid/probe.js";
    document.head.append(script);
    let fetchRejected = false;
    try { await fetch("https://csp-probe.invalid/probe.json"); } catch { fetchRejected = true; }
    await new Promise((resolve) => setTimeout(resolve, 250));
    script.remove();
    document.removeEventListener("securitypolicyviolation", listener);
    return { violations: seen, fetchRejected, scriptExecuted: window.__q10RemoteScriptExecuted };
  });
  await probeClient.send("Fetch.disable").catch(() => {});
  const scriptBlocked = remoteProbe.violations.some((v) => v.directive.startsWith("script-src") && v.blockedURI.includes("csp-probe.invalid"));
  const connectBlocked = remoteProbe.violations.some((v) => v.directive === "connect-src" && v.blockedURI.includes("csp-probe.invalid"));
  if (!scriptBlocked || !connectBlocked || !remoteProbe.fetchRejected || remoteProbe.scriptExecuted) {
    failures.push("远端脚本/连接反例未同时被 CSP 拦截");
  }

  const pageOrigin = new URL(main.url()).origin;
  const externalAppRequests = [...new Set(appRequests)].filter((url) => {
    try {
      const origin = new URL(url).origin;
      return origin !== pageOrigin && origin !== "http://ipc.localhost";
    } catch { return false; }
  });
  if (externalAppRequests.length) failures.push("应用加载了非本地脚本/资源请求");
  runtime = {
    pageUrls: pages.map((page) => page.url()),
    cspHeader,
    imageCount: images.length,
    appImages,
    styleProbe,
    tauriIpc,
    remoteProbe,
    externalAppRequests,
    browserVersion: version.Browser,
  };
  await session.detach().catch(() => {});
  await probeClient.detach().catch(() => {});
} catch (error) {
  failures.push(`CDP 候选验证异常：${error?.stack || error}`);
} finally {
  browser?.disconnect();
}

function localIso(date) {
  const pad = (value) => String(value).padStart(2, "0");
  const offset = -date.getTimezoneOffset();
  const sign = offset >= 0 ? "+" : "-";
  const absOffset = Math.abs(offset);
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}.${String(date.getMilliseconds()).padStart(3, "0")}${sign}${pad(Math.floor(absOffset / 60))}:${pad(absOffset % 60)}`;
}
const ranAt = localIso(new Date());
const localDate = ranAt.slice(0, 10);
const stamp = ranAt.slice(0, 19).replace(/[-:]/g, "");
const evidenceDay = path.join(root, "docs/evidence", localDate);
await fs.mkdir(evidenceDay, { recursive: true });
let evidenceDir = path.join(evidenceDay, `Q10-CSP-${profile}-${stamp}`);
for (let suffix = 1; await fs.stat(evidenceDir).catch(() => null); suffix++) evidenceDir = path.join(evidenceDay, `Q10-CSP-${profile}-${stamp}-${suffix}`);
await fs.mkdir(evidenceDir, { recursive: false });
const candidateSha256 = await fs.readFile(candidate).then((bytes) => crypto.createHash("sha256").update(bytes).digest("hex")).catch(() => null);
if (!candidateSha256) failures.push(`候选可执行文件不存在：${candidate}`);
const report = {
  caseId: `Q10-CSP-${profile.toUpperCase()}`,
  commit,
  dirtyWorktree,
  ranAt,
  environment: { os: `${os.platform()} ${os.release()}`, node: process.version, tauriCli: packageInfo.version, cdp },
  candidate: { profile, path: path.relative(root, candidate), sha256: candidateSha256 },
  cspConfig: { production: policyText(conf.app?.security?.csp), development: policyText(conf.app?.security?.devCsp) },
  dist: { html: "dist/index.html", bundledRefs, resources: requiredAssets },
  status: failures.length ? "fail" : "pass",
  failures,
  runtime,
  notRun: [
    ...(profile === "debug" ? ["release profile WebView2"] : []),
    "安装/升级/卸载",
    "其他 Windows/WebView2 版本",
  ],
};
await fs.writeFile(path.join(evidenceDir, "result.json"), `${JSON.stringify(report, null, 2)}\n`, "utf8");
process.stdout.write(`${JSON.stringify({ status: report.status, evidence: path.relative(root, path.join(evidenceDir, "result.json")), failures, runtime }, null, 2)}\n`);
if (failures.length) process.exitCode = 1;
