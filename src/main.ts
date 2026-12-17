import { createApp } from "vue";
import { createPinia } from "pinia";
import App from "./App.vue";
import { bridgeTauriEvents } from "./services/events";
import "./styles/theme.css";
import { initSparkle } from "./services/sparkle";
import { initUiSounds } from "./services/sfx";

initSparkle();
initUiSounds();
createApp(App).use(createPinia()).mount("#app");

// 每个 WebView 都要订阅 Rust 事件并转发到本地总线：
// 桌宠、独立结果窗口靠它拿到其他窗口的状态与搜索结果。
void bridgeTauriEvents().catch(() => {
  /* 浏览器预览没有 Tauri 事件通道，本地总线仍然可用 */
});
