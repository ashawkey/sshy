import { getCurrentWindow } from "@tauri-apps/api/window";

export type ThemeChoice = "system" | "light" | "dark";
const KEY = "sshy.theme";

export function loadTheme(): ThemeChoice {
  try {
    const v = localStorage.getItem(KEY);
    return v === "light" || v === "dark" ? v : "system";
  } catch {
    return "system";
  }
}

/** Apply a theme choice: `system` follows the OS via prefers-color-scheme. */
export function applyTheme(choice: ThemeChoice) {
  try {
    if (choice === "system") localStorage.removeItem(KEY);
    else localStorage.setItem(KEY, choice);
  } catch {
    /* storage unavailable: still apply for this session */
  }
  const root = document.documentElement;
  if (choice === "system") root.removeAttribute("data-theme");
  else root.setAttribute("data-theme", choice);
  // Keep the native title bar in sync (null = follow the OS).
  void getCurrentWindow()
    .setTheme(choice === "system" ? null : choice)
    .catch(() => {});
}

export const nextTheme = (c: ThemeChoice): ThemeChoice =>
  c === "system" ? "light" : c === "light" ? "dark" : "system";

export function isDark() {
  return getComputedStyle(document.documentElement).colorScheme.includes("dark");
}

/** Call `fn` whenever the effective theme changes (explicit choice or OS). */
export function watchTheme(fn: () => void) {
  const observer = new MutationObserver(fn);
  observer.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
  const media = window.matchMedia?.("(prefers-color-scheme: dark)");
  media?.addEventListener?.("change", fn);
  return () => {
    observer.disconnect();
    media?.removeEventListener?.("change", fn);
  };
}
