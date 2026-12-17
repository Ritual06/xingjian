/**
 * 点击星芒：按下按钮时在指针处放一圈金色星点（星夜主题原有效果，纯装饰，620 ms 后自删）。
 * 减少动态效果时不放。
 */
const TARGET = ".pill, .icon-btn, .orb, .send, .play, .seg button, .tg, .menu button";

function calm(): boolean {
  return (
    document.documentElement.classList.contains("calm") ||
    Boolean(window.matchMedia?.("(prefers-reduced-motion: reduce)").matches)
  );
}

function burst(e: PointerEvent) {
  if (e.button !== 0 || calm()) return;
  const t = e.target as Element | null;
  const hit = t?.closest?.(TARGET) as HTMLButtonElement | null;
  if (!hit || hit.disabled) return;
  const el = document.createElement("span");
  el.className = "lux-burst";
  el.style.left = `${e.clientX}px`;
  el.style.top = `${e.clientY}px`;
  el.appendChild(document.createElement("b"));
  const n = 8;
  for (let i = 0; i < n; i++) {
    const p = document.createElement("i");
    p.style.setProperty("--a", `${(360 / n) * i + Math.random() * 18}deg`);
    p.style.setProperty("--d", `${16 + Math.random() * 14}px`);
    el.appendChild(p);
  }
  document.body.appendChild(el);
  window.setTimeout(() => el.remove(), 700);
}

export function initSparkle() {
  window.addEventListener("pointerdown", burst, { passive: true });
}
