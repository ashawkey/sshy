/**
 * macOS text-editing shortcuts that xterm.js drops or encodes in a way shells
 * don't understand:
 *
 *   ⌘← / ⌘→  start / end of line   (xterm.js sends nothing for ⌘+arrows)
 *   ⌘⌫       delete to line start   (xterm.js sends a single DEL)
 *   ⌥← / ⌥→  previous / next word   (xterm.js sends ESC[1;3D, unbound in bash/zsh)
 *
 * At a shell prompt (normal screen) we send readline/zle sequences, which
 * bash, zsh, fish and most REPLs bind by default. Full-screen programs (vim,
 * less, nano, tmux; they use the alternate screen) get real Home/End keys
 * instead, where Ctrl-A would mean something else (vim increment, tmux prefix).
 *
 * Returns the bytes to send, or null to leave the key to xterm.js.
 */
export interface KeyLike {
  type: string;
  key: string;
  metaKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
}

export interface TermState {
  /** Active buffer is the alternate screen (a full-screen program). */
  alternate: boolean;
  /** DECCKM: application cursor keys mode. */
  appCursor: boolean;
  isMac: boolean;
}

export function macEditSequence(e: KeyLike, t: TermState): string | null {
  if (e.type !== "keydown" || e.ctrlKey || e.shiftKey) return null;

  if (e.metaKey && !e.altKey) {
    switch (e.key) {
      case "ArrowLeft":
        return t.alternate ? (t.appCursor ? "\x1bOH" : "\x1b[H") : "\x01"; // Home / Ctrl-A
      case "ArrowRight":
        return t.alternate ? (t.appCursor ? "\x1bOF" : "\x1b[F") : "\x05"; // End / Ctrl-E
      case "Backspace":
        return t.alternate ? null : "\x15"; // Ctrl-U: kill to line start
    }
    return null;
  }

  if (t.isMac && e.altKey && !e.metaKey && !t.alternate) {
    if (e.key === "ArrowLeft") return "\x1bb"; // ESC b: backward-word
    if (e.key === "ArrowRight") return "\x1bf"; // ESC f: forward-word
  }
  return null;
}

/**
 * Bytes for keys xterm.js does not distinguish, or null to leave the key to
 * xterm.js: Shift+Enter becomes a line feed (Ctrl+J), a new line in Claude
 * Code / Codex prompts and the same as Enter for a shell; then the macOS
 * line-editing shortcuts above. An empty string swallows the event.
 */
export function keySequence(e: KeyLike, t: TermState): string | null {
  if (e.key === "Enter" && e.shiftKey && !e.metaKey && !e.ctrlKey && !e.altKey) {
    return e.type === "keydown" ? "\n" : "";
  }
  return macEditSequence(e, t);
}

/**
 * The text an OSC 52 sequence (`Pc;Pd`) asks to put on the clipboard, or null
 * for a read request, an empty payload, or malformed data. Reads are never
 * answered: a program in the terminal must not see the clipboard.
 */
export function osc52Text(data: string): string | null {
  const sep = data.indexOf(";");
  if (sep < 0) return null;
  const payload = data.slice(sep + 1);
  if (payload === "?" || payload === "") return null;
  try {
    const bytes = Uint8Array.from(atob(payload), (c) => c.charCodeAt(0));
    return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch {
    return null;
  }
}

/** Return a normalized `http:`/`https:` URL suitable for `openUrl`, or null. */
export function safeWebUrl(uri: string): string | null {
  try {
    const u = new URL(uri);
    if (u.protocol !== "http:" && u.protocol !== "https:") return null;
    return u.href;
  } catch {
    return null;
  }
}

export interface InputEventLike {
  inputType: string;
  data: string | null;
  isComposing: boolean;
}

/**
 * Recovers direct-commit IME `insertText` input dropped by xterm.js 6 on
 * macOS WebKit (WKWebView / Safari; upstream xtermjs/xterm.js#5887, #5374).
 *
 * Root cause: under a CJK IME, punctuation that commits directly without a
 * composition session (e.g. Shift+/ → `？`, Shift+1 → `！`, Shift+9 → `（`,
 * Shift+; → `：`, or rollover typing) triggers `input` (`inputType="insertText"`,
 * `composed=true`, `isComposing=false`) *before* `keydown` (`keyCode=229`) on
 * WebKit, with no `keypress` or `composition*` events:
 *
 *   1. Holding Shift fires `keydown(Shift)` and sets xterm's `_keyDownSeen = true`.
 *   2. `input` arrives: xterm's `_inputEvent` checks `!ev.composed || !_keyDownSeen`,
 *      so it drops the event.
 *   3. `keydown(229)` arrives after the textarea already holds the new text, so
 *      `CompositionHelper._handleAnyTextareaChanges` sees `oldValue === newValue`
 *      and emits nothing.
 *   4. Only after the punctuation key's `keyup` resets `_keyDownSeen = false`
 *      does a second rapid press (while still holding Shift) pass `_inputEvent`.
 *
 * Fix: observe xterm's `onData` around `keydown`/`keypress`, `composition*`,
 * and `input` on xterm's hidden textarea. When a non-composing `insertText`
 * event produces no `onData` synchronously (via `_keyPress`/`_keyDown` or
 * `_inputEvent`) and none in already-queued macrotasks (Chrome's `keydown(229)`
 * textarea-diff path or `compositionend`), emit `ev.data` on the next macrotask.
 */
export class ImeInputGuard {
  private xtermSeq = 0;
  private lastXtermData = "";
  private composing = false;
  private seqBeforeKey = 0;
  private keyEventData: string | null = null;
  private seqBeforeInput = 0;
  private timers = new Set<ReturnType<typeof setTimeout>>();
  private readonly emit: (data: string) => void;
  private readonly schedule: (fn: () => void) => ReturnType<typeof setTimeout>;
  private readonly cancel: (id: ReturnType<typeof setTimeout>) => void;

  constructor(
    emit: (data: string) => void,
    schedule: (fn: () => void) => ReturnType<typeof setTimeout> = (fn) => setTimeout(fn, 0),
    cancel: (id: ReturnType<typeof setTimeout>) => void = (id) => clearTimeout(id),
  ) {
    this.emit = emit;
    this.schedule = schedule;
    this.cancel = cancel;
  }

  /** Call whenever xterm itself emits data (`term.onData`). */
  onXtermData(data: string) {
    this.xtermSeq++;
    this.lastXtermData = data;
  }

  onCompositionStart() {
    this.composing = true;
    this.keyEventData = null;
  }

  onCompositionEnd() {
    this.composing = false;
  }

  onKeyUp() {
    this.keyEventData = null;
  }

  /** Capture phase (before xterm's `_keyDown` / `_keyPress`). */
  beforeKey() {
    this.seqBeforeKey = this.xtermSeq;
    this.keyEventData = null;
  }

  /** Bubble phase (after xterm's `_keyDown` / `_keyPress`). */
  afterKey(defaultPrevented: boolean) {
    if (!defaultPrevented && this.xtermSeq > this.seqBeforeKey) {
      this.keyEventData = this.lastXtermData;
    }
  }

  /** Capture phase (before xterm's `_inputEvent`). */
  beforeInput() {
    this.seqBeforeInput = this.xtermSeq;
  }

  /** Bubble phase (after xterm's `_inputEvent`). */
  afterInput(ev: InputEventLike) {
    const data = ev.data;
    if (ev.inputType !== "insertText" || !data || ev.isComposing || this.composing) {
      this.keyEventData = null;
      return;
    }
    // xterm's `_inputEvent` already delivered this event synchronously.
    if (this.xtermSeq > this.seqBeforeInput) {
      this.keyEventData = null;
      return;
    }
    // xterm's `_keyPress` (e.g. A–Z or Space) or `_keyDown` just delivered this
    // character without preventDefault, so the browser still fired `input`.
    if (this.keyEventData === data) {
      this.keyEventData = null;
      return;
    }
    this.keyEventData = null;
    const seqAtInput = this.xtermSeq;
    const id = this.schedule(() => {
      this.timers.delete(id);
      if (this.composing || this.xtermSeq !== seqAtInput) return;
      this.emit(data);
    });
    this.timers.add(id);
  }

  dispose() {
    for (const id of this.timers) this.cancel(id);
    this.timers.clear();
  }
}
