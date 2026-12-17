/// <reference types="vitest/config" />
import { defineConfig } from "vite";
import vue from "@vitejs/plugin-vue";
import { fileURLToPath, URL } from "node:url";

// Tauri 期望固定端口，端口被占用时直接失败而不是静默换端口
const host = process.env.TAURI_DEV_HOST;

export default defineConfig({
  plugins: [vue()],
  resolve: {
    alias: {
      "@": fileURLToPath(new URL("./src", import.meta.url)),
    },
  },
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    // 明确监听 IPv4 回环：Windows 上 tauri 与 WebView2 探测 localhost 常解析到
    // 127.0.0.1，而 vite 默认可能只监听 [::1]（IPv6），导致 "Waiting for dev server"。
    host: host || "127.0.0.1",
    hmr: host ? { protocol: "ws", host, port: 1421 } : undefined,
    // 生图源文件、证据与构建产物不参与热更新；复制大图时文件被占用（EBUSY）曾让开发服务直接崩掉
    watch: { ignored: ["**/src-tauri/**", "**/assets/art-src/**", "**/docs/**", "**/build/**"] },
  },
  envPrefix: ["VITE_", "TAURI_ENV_*"],
  build: {
    target: "chrome110",
    sourcemap: !!process.env.TAURI_ENV_DEBUG,
    minify: process.env.TAURI_ENV_DEBUG ? false : "esbuild",
  },
  test: {
    environment: "node",
    include: ["tests/unit/**/*.test.ts"],
  },
});
