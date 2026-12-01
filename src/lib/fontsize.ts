/** Terminal font size (px), shared by all tabs and remembered across runs. */
export const DEFAULT_FONT_SIZE = 12.5;
export const MIN_FONT_SIZE = 8;
export const MAX_FONT_SIZE = 32;
const KEY = "sshy.fontSize";

/** Next size for zoom in (1), zoom out (-1) or reset (0). */
export function stepFontSize(size: number, dir: 1 | -1 | 0): number {
  if (dir === 0) return DEFAULT_FONT_SIZE;
  return Math.min(MAX_FONT_SIZE, Math.max(MIN_FONT_SIZE, size + dir));
}

export function loadFontSize(): number {
  try {
    const v = Number(localStorage.getItem(KEY));
    if (v >= MIN_FONT_SIZE && v <= MAX_FONT_SIZE) return v;
  } catch {
    /* storage unavailable */
  }
  return DEFAULT_FONT_SIZE;
}

export function saveFontSize(size: number) {
  try {
    if (size === DEFAULT_FONT_SIZE) localStorage.removeItem(KEY);
    else localStorage.setItem(KEY, String(size));
  } catch {
    /* storage unavailable: still applies for this session */
  }
}
