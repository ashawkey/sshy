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
    return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    return null;
  }
}
