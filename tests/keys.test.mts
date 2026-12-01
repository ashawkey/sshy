import { macEditSequence } from "../src/lib/keys.ts";
const k = (key: string, m: Partial<Record<"metaKey"|"ctrlKey"|"altKey"|"shiftKey", boolean>> = {}, type = "keydown") =>
  ({ type, key, metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, ...m });
const shell = { alternate: false, appCursor: false, isMac: true };
const vim = { alternate: true, appCursor: true, isMac: true };
const less = { alternate: true, appCursor: false, isMac: true };
const cases: [string, unknown, unknown][] = [
  ["⌘← shell → Ctrl-A", macEditSequence(k("ArrowLeft", { metaKey: true }), shell), "\x01"],
  ["⌘→ shell → Ctrl-E", macEditSequence(k("ArrowRight", { metaKey: true }), shell), "\x05"],
  ["⌘⌫ shell → Ctrl-U", macEditSequence(k("Backspace", { metaKey: true }), shell), "\x15"],
  ["⌥← shell → ESC b", macEditSequence(k("ArrowLeft", { altKey: true }), shell), "\x1bb"],
  ["⌥→ shell → ESC f", macEditSequence(k("ArrowRight", { altKey: true }), shell), "\x1bf"],
  ["⌘← vim(app cursor) → ESC O H", macEditSequence(k("ArrowLeft", { metaKey: true }), vim), "\x1bOH"],
  ["⌘→ vim(app cursor) → ESC O F", macEditSequence(k("ArrowRight", { metaKey: true }), vim), "\x1bOF"],
  ["⌘← less → ESC [ H", macEditSequence(k("ArrowLeft", { metaKey: true }), less), "\x1b[H"],
  ["⌘⌫ in vim → leave to xterm", macEditSequence(k("Backspace", { metaKey: true }), vim), null],
  ["⌥← in vim → leave to xterm", macEditSequence(k("ArrowLeft", { altKey: true }), vim), null],
  ["⌥← on Linux → leave to xterm", macEditSequence(k("ArrowLeft", { altKey: true }), { ...shell, isMac: false }), null],
  ["⌘C → leave (copy)", macEditSequence(k("c", { metaKey: true }), shell), null],
  ["⌘⇧← → leave (selection)", macEditSequence(k("ArrowLeft", { metaKey: true, shiftKey: true }), shell), null],
  ["plain ← → leave", macEditSequence(k("ArrowLeft"), shell), null],
  ["keyup ⌘← → ignored", macEditSequence(k("ArrowLeft", { metaKey: true }, "keyup"), shell), null],
];
let fail = 0;
for (const [name, got, want] of cases) { const ok = got === want; if (!ok) fail++; console.log(ok ? "ok  " : "FAIL", name, ok ? "" : JSON.stringify({ got, want })); }
console.log(fail ? `${fail} failed` : `all ${cases.length} passed`); if (fail) process.exit(1);
// --- appended: keySequence / osc52Text ---
import { keySequence, osc52Text } from "../src/lib/keys.ts";
const extra: [string, unknown, unknown][] = [
  ["Shift+Enter keydown → LF", keySequence(k("Enter", { shiftKey: true }), shell), "\n"],
  ["Shift+Enter keypress → swallowed", keySequence(k("Enter", { shiftKey: true }, "keypress"), shell), ""],
  ["plain Enter → leave", keySequence(k("Enter"), shell), null],
  ["⌘← via keySequence → Ctrl-A", keySequence(k("ArrowLeft", { metaKey: true }), shell), "\x01"],
  ["OSC52 write decodes", osc52Text("c;" + btoa("hello")), "hello"],
  ["OSC52 read request ignored", osc52Text("c;?"), null],
  ["OSC52 garbage ignored", osc52Text("c;%%%"), null],
];
let f2 = 0; for (const [n, g, w] of extra) { const ok = g === w; if (!ok) f2++; console.log(ok ? "ok  " : "FAIL", n); }
if (f2) { console.log(f2 + " extra failed"); process.exit(1); }
