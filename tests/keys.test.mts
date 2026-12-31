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
import { ImeInputGuard, keySequence, osc52Text, safeWebUrl } from "../src/lib/keys.ts";
const extra: [string, unknown, unknown][] = [
  ["Shift+Enter keydown → LF", keySequence(k("Enter", { shiftKey: true }), shell), "\n"],
  ["Shift+Enter keypress → swallowed", keySequence(k("Enter", { shiftKey: true }, "keypress"), shell), ""],
  ["plain Enter → leave", keySequence(k("Enter"), shell), null],
  ["⌘← via keySequence → Ctrl-A", keySequence(k("ArrowLeft", { metaKey: true }), shell), "\x01"],
  ["OSC52 write decodes", osc52Text("c;" + btoa("hello")), "hello"],
  ["OSC52 preserves a selected BOM", osc52Text("c;77u/5LitCQo="), "\ufeff中\t\n"],
  ["OSC52 invalid UTF-8 ignored", osc52Text("c;/w=="), null],
  ["OSC52 read request ignored", osc52Text("c;?"), null],
  ["OSC52 garbage ignored", osc52Text("c;%%%"), null],
  ["safeWebUrl https", safeWebUrl("https://example.com/docs?a=1#h"), "https://example.com/docs?a=1#h"],
  ["safeWebUrl http", safeWebUrl("http://localhost:8080/x"), "http://localhost:8080/x"],
  ["safeWebUrl encodes unicode", safeWebUrl("https://example.com/中文"), "https://example.com/%E4%B8%AD%E6%96%87"],
  ["safeWebUrl rejects file://", safeWebUrl("file:///Users/a/b.ts"), null],
  ["safeWebUrl rejects javascript:", safeWebUrl("javascript:alert(1)"), null],
  ["safeWebUrl rejects garbage", safeWebUrl("not a url"), null],
];
let f2 = 0; for (const [n, g, w] of extra) { const ok = g === w; if (!ok) f2++; console.log(ok ? "ok  " : "FAIL", n); }
if (f2) { console.log(f2 + " extra failed"); process.exit(1); }

// --- appended: ImeInputGuard ---
function makeGuard() {
  const sent: string[] = [];
  const queue: { id: number; fn: () => void; cancelled: boolean }[] = [];
  let nextId = 1;
  const g = new ImeInputGuard(
    (d) => sent.push(d),
    (fn) => {
      const item = { id: nextId++, fn, cancelled: false };
      queue.push(item);
      return item.id as unknown as ReturnType<typeof setTimeout>;
    },
    (id) => {
      const item = queue.find((q) => q.id === (id as unknown as number));
      if (item) item.cancelled = true;
    },
  );
  const flush = () => {
    while (queue.length) {
      const item = queue.shift()!;
      if (!item.cancelled) item.fn();
    }
  };
  return { g, sent, flush, queue };
}

const imeCases: [string, () => string[]][] = [
  [
    "WebKit Chinese IME Shift+/ (？): input before keydown(229) is recovered",
    () => {
      const { g, sent, flush } = makeGuard();
      // keydown(Shift)
      g.beforeKey(); g.afterKey(false);
      // input(insertText, "？"): xterm drops it (composed && _keyDownSeen)
      g.beforeInput(); g.afterInput({ inputType: "insertText", data: "？", isComposing: false });
      // keydown(229): xterm textarea diff is empty, emits nothing
      g.beforeKey(); g.afterKey(false);
      flush();
      g.onKeyUp();
      return sent;
    },
  ],
  [
    "WebKit multi-char punctuation (…… / ——) is recovered whole",
    () => {
      const { g, sent, flush } = makeGuard();
      g.beforeKey(); g.afterKey(false);
      g.beforeInput(); g.afterInput({ inputType: "insertText", data: "……", isComposing: false });
      g.beforeKey(); g.afterKey(false);
      flush();
      return sent;
    },
  ],
  [
    "WebKit rollover Shift+9 then Shift+0 (（）) recovers both",
    () => {
      const { g, sent, flush } = makeGuard();
      g.beforeKey(); g.afterKey(false); // Shift
      g.beforeInput(); g.afterInput({ inputType: "insertText", data: "（", isComposing: false });
      g.beforeKey(); g.afterKey(false); // keydown(229) for 9
      g.beforeInput(); g.afterInput({ inputType: "insertText", data: "）", isComposing: false });
      g.beforeKey(); g.afterKey(false); // keydown(229) for 0
      flush();
      return sent;
    },
  ],
  [
    "WebKit non-Shift punctuation (，): xterm emits synchronously, guard does not duplicate",
    () => {
      const { g, sent, flush } = makeGuard();
      g.beforeInput();
      g.onXtermData("，"); // xterm's _inputEvent delivered it
      g.afterInput({ inputType: "insertText", data: "，", isComposing: false });
      flush();
      return sent;
    },
  ],
  [
    "English Shift+A / Space: xterm keypress emits without preventDefault, guard does not duplicate",
    () => {
      const { g, sent, flush } = makeGuard();
      // keydown('A') — A-Z hack skips emit
      g.beforeKey(); g.afterKey(false);
      // keypress('A') — emits 'A', does not preventDefault
      g.beforeKey(); g.onXtermData("A"); g.afterKey(false);
      // browser still fires insertText('A')
      g.beforeInput(); g.afterInput({ inputType: "insertText", data: "A", isComposing: false });
      // Space
      g.beforeKey(); g.afterKey(false);
      g.beforeKey(); g.onXtermData(" "); g.afterKey(false);
      g.beforeInput(); g.afterInput({ inputType: "insertText", data: " ", isComposing: false });
      flush();
      return sent;
    },
  ],
  [
    "Chrome order (keydown(229) before input): xterm timer emits first, guard skips",
    () => {
      const { g, sent, flush, queue } = makeGuard();
      g.beforeKey(); g.afterKey(false); // Shift
      g.beforeKey(); g.afterKey(false); // keydown(229) queues xterm's textarea-diff timer
      queue.push({ id: 999, fn: () => g.onXtermData("？"), cancelled: false });
      g.beforeInput(); g.afterInput({ inputType: "insertText", data: "？", isComposing: false });
      flush();
      return sent;
    },
  ],
  [
    "Active composition ignores insertText and insertCompositionText",
    () => {
      const { g, sent, flush } = makeGuard();
      g.onCompositionStart();
      g.beforeInput(); g.afterInput({ inputType: "insertCompositionText", data: "ni", isComposing: true });
      g.beforeInput(); g.afterInput({ inputType: "insertText", data: "你", isComposing: false });
      g.onCompositionEnd();
      flush();
      return sent;
    },
  ],
  [
    "compositionend timer runs before guard timer when trailing insertText fires",
    () => {
      const { g, sent, flush, queue } = makeGuard();
      g.onCompositionStart();
      g.onCompositionEnd();
      // xterm's _finalizeComposition queues setTimeout(0)
      queue.push({ id: 998, fn: () => g.onXtermData("你好？"), cancelled: false });
      g.beforeInput(); g.afterInput({ inputType: "insertText", data: "？", isComposing: false });
      flush();
      return sent;
    },
  ],
  [
    "a terminal reply and a later key follow the missing commit, not suppress it",
    () => {
      const { g, sent, flush } = makeGuard();
      for (const key of ["\x1b[1;2R", "x"]) {
        g.beforeInput(); g.afterInput({ inputType: "insertText", data: "？", isComposing: false });
        g.onXtermData(key);
        sent.push(key);
      }
      flush();
      return sent;
    },
  ],
  [
    "one deferred delivery does not cancel both pending commits",
    () => {
      const { g, sent, flush } = makeGuard();
      for (const data of ["（", "）"]) {
        g.beforeInput(); g.afterInput({ inputType: "insertText", data, isComposing: false });
      }
      g.onXtermData("）");
      flush();
      return sent;
    },
  ],
  [
    "a deferred first commit leaves the next commit pending",
    () => {
      const { g, sent, flush } = makeGuard();
      for (const data of ["（", "）"]) {
        g.beforeInput(); g.afterInput({ inputType: "insertText", data, isComposing: false });
      }
      g.onXtermData("（");
      sent.push("（");
      g.onXtermData("）");
      sent.push("）");
      flush();
      return sent;
    },
  ],
  [
    "dispose cancels pending fallback timer",
    () => {
      const { g, sent, flush } = makeGuard();
      g.beforeKey(); g.afterKey(false);
      g.beforeInput(); g.afterInput({ inputType: "insertText", data: "？", isComposing: false });
      g.dispose();
      flush();
      return sent;
    },
  ],
];

const expectedIme: string[][] = [
  ["？"],
  ["……"],
  ["（", "）"],
  [],
  [],
  [],
  [],
  [],
  ["？", "\x1b[1;2R", "？", "x"],
  ["（"],
  ["（", "）"],
  [],
];

let f3 = 0;
imeCases.forEach(([name, run], i) => {
  const got = run();
  const want = expectedIme[i];
  const ok = JSON.stringify(got) === JSON.stringify(want);
  if (!ok) f3++;
  console.log(ok ? "ok  " : "FAIL", name, ok ? "" : JSON.stringify({ got, want }));
});
if (f3) { console.log(`${f3} IME cases failed`); process.exit(1); }
