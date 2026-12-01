import { DEFAULT_FONT_SIZE, MAX_FONT_SIZE, MIN_FONT_SIZE, stepFontSize } from "../src/lib/fontsize.ts";
const eq = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
let fail = 0; const t = (n: string, got: unknown, want: unknown) => { const ok = eq(got, want); if (!ok) fail++; console.log(ok ? "ok  " : "FAIL", n, ok ? "" : JSON.stringify({ got, want })); };
t("zoom in", stepFontSize(DEFAULT_FONT_SIZE, 1), DEFAULT_FONT_SIZE + 1);
t("zoom out", stepFontSize(DEFAULT_FONT_SIZE, -1), DEFAULT_FONT_SIZE - 1);
t("reset", stepFontSize(20, 0), DEFAULT_FONT_SIZE);
t("clamped at max", stepFontSize(MAX_FONT_SIZE, 1), MAX_FONT_SIZE);
t("clamped at min", stepFontSize(MIN_FONT_SIZE + 0.5, -1), MIN_FONT_SIZE);
console.log(fail ? `${fail} failed` : "all passed"); process.exit(fail ? 1 : 0);
