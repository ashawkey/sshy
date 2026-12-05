import { Terminal, type ITheme } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { SearchAddon, type ISearchOptions } from "@xterm/addon-search";
import { SerializeAddon } from "@xterm/addon-serialize";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { WebglAddon } from "@xterm/addon-webgl";
import { openUrl } from "@tauri-apps/plugin-opener";
import { readText, writeText } from "@tauri-apps/plugin-clipboard-manager";
import { Menu, MenuItem } from "@tauri-apps/api/menu";
import { api, Channel, type PtyEvent, type PtyTarget } from "./api";
import { isDark } from "./theme";
import { keySequence, osc52Text } from "./keys";
import { isPromptLine, osc7Cwd, osc9Cwd, parseSubmittedLine, promptCwd, windowsPromptCwd } from "./command";

export type ConnState = "connecting" | "connected" | "reconnecting" | "exited";

export interface StateDetail {
  /** Exit code when `exited`. */
  code?: number;
  /** When the next reconnect attempt fires (ms epoch), when `reconnecting`. */
  retryAt?: number;
  attempt?: number;
}

export interface SessionHooks {
  onState(s: ConnState, detail: StateDetail): void;
  onTitle(t: string): void;
  /** Name of the running command / foreground process (null: none known). */
  onProc(name: string | null): void;
  /** ssh tabs: working directory shown by the latest prompt. */
  onCwd(cwd: string): void;
  /** The shell's working directory changed (see `TermSession.workdir`). */
  onWorkdir(dir: string): void;
  /** ssh failed to connect or dropped (exit 255). `healthy`: it had been up a while. */
  onConnLost(error: string, healthy: boolean): void;
  /** ssh has stayed connected long enough to call the connection working. */
  onHealthy(): void;
  /** User pressed Enter while waiting to reconnect. */
  requestRetry(): void;
  /** Return true if the key event is an app shortcut (terminal must ignore it). */
  isAppShortcut(e: KeyboardEvent): boolean;
}

// A connection that has stayed up this long is considered working (ssh's
// ConnectTimeout is 10s, so a failed connect exits before this).
const HEALTHY_AFTER = 12_000;
// Resize the shell once a window/panel resize settles: every size change
// makes the running program redraw, and each redraw over re-wrapped lines
// can leave a stray copy behind.
const RESIZE_DEBOUNCE = 120;
const HISTORY_ROWS = 3000;
const isMac = navigator.userAgent.includes("Mac");
const isWin = navigator.userAgent.includes("Windows");

const LIGHT: ITheme = {
  background: "#fbfcfe",
  foreground: "#1d2330",
  cursor: "#0a7aff",
  cursorAccent: "#fbfcfe",
  selectionBackground: "rgba(10, 122, 255, 0.22)",
  scrollbarSliderBackground: "rgba(15, 23, 42, 0.12)",
  scrollbarSliderHoverBackground: "rgba(15, 23, 42, 0.22)",
  scrollbarSliderActiveBackground: "rgba(15, 23, 42, 0.3)",
  black: "#1d2330",
  red: "#c62f32",
  green: "#1f8a4c",
  yellow: "#a86a00",
  blue: "#0a63d1",
  magenta: "#8e44c9",
  cyan: "#0f8790",
  white: "#c8ccd4",
  brightBlack: "#6b7280",
  brightRed: "#e5383b",
  brightGreen: "#25a35a",
  brightYellow: "#c98a00",
  brightBlue: "#2f86ff",
  brightMagenta: "#a55ee0",
  brightCyan: "#16a3ad",
  brightWhite: "#f3f4f6",
};

const DARK: ITheme = {
  background: "#11141b",
  foreground: "#dfe3ec",
  cursor: "#5aa2ff",
  cursorAccent: "#11141b",
  selectionBackground: "rgba(90, 162, 255, 0.3)",
  scrollbarSliderBackground: "rgba(255, 255, 255, 0.12)",
  scrollbarSliderHoverBackground: "rgba(255, 255, 255, 0.2)",
  scrollbarSliderActiveBackground: "rgba(255, 255, 255, 0.28)",
  black: "#1b1f29",
  red: "#f0686a",
  green: "#4cc583",
  yellow: "#e5b45a",
  blue: "#5aa2ff",
  magenta: "#c08cf5",
  cyan: "#4ec6cf",
  white: "#c9ceda",
  brightBlack: "#6b7385",
  brightRed: "#ff8587",
  brightGreen: "#6fd99c",
  brightYellow: "#f2c874",
  brightBlue: "#7db6ff",
  brightMagenta: "#d2a8ff",
  brightCyan: "#72d8e0",
  brightWhite: "#ffffff",
};

export const terminalTheme = (): ITheme => (isDark() ? DARK : LIGHT);

const dim = (s: string) => `\x1b[2m${s}\x1b[0m`;
const warn = (s: string) => `\x1b[33m${s}\x1b[0m`;
// eslint-disable-next-line no-control-regex
const ANSI = /\x1b\[[0-9;?]*[ -\/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]/g;

/** ssh's last words before exiting, e.g. "ssh: connect to host x port 22: Connection refused". */
function lastErrorLine(tail: string): string {
  const lines = tail
    .replace(ANSI, "")
    .split(/\r?\n|\r/)
    .map((l) => l.trim())
    .filter((l) => l && !l.startsWith("[connect"));
  return (lines[lines.length - 1] ?? "").slice(0, 240);
}

const RESTORED_MARK = "restored from previous session";

export function historyKey(id: string) {
  return `history/${id}.txt`;
}

// Windows/Linux right-click menu. The webview's own one labels Copy/Paste
// Ctrl+C/V, which in a terminal are interrupt and a literal ^V. One native
// menu is shared by all terminals; its actions go to the one that opened it.
let contextMenu: Promise<{ menu: Menu; copy: MenuItem }> | null = null;
let menuTarget: TermSession | null = null;

function terminalMenu() {
  contextMenu ??= (async () => {
    const copy = await MenuItem.new({ text: "Copy", accelerator: "Ctrl+Shift+C", action: () => menuTarget?.copy() });
    const paste = await MenuItem.new({ text: "Paste", accelerator: "Ctrl+Shift+V", action: () => menuTarget?.paste() });
    return { menu: await Menu.new({ items: [copy, paste] }), copy };
  })();
  return contextMenu;
}

export class TermSession {
  readonly el: HTMLDivElement;
  readonly term: Terminal;
  private fit = new FitAddon();
  private search = new SearchAddon();
  private serializer = new SerializeAddon();
  private webgl: WebglAddon | null = null;
  private webglDisabled = false;
  private visible = false;
  private opened = false;
  private gen = 0;
  private ptyId: string | null = null;
  private connectedAt = 0;
  private lostBefore = false;
  private healthyTimer: ReturnType<typeof setTimeout> | null = null;
  /** Recent output of this connection, to report ssh's error message. */
  private tail = "";
  /** ssh tabs: name of the command submitted at the prompt, until a prompt returns. */
  private cmd: string | null = null;
  private cmdPrompt = "";
  private cmdTimer: ReturnType<typeof setTimeout> | null = null;
  private promptTimer: ReturnType<typeof setTimeout> | null = null;
  private lastCwd = "";
  private resizeTimer: ReturnType<typeof setTimeout> | null = null;
  private resizeObs: ResizeObserver;
  /** Last size sent to the pty, to skip redundant resizes. */
  private sentSize = "";
  /** A program other than the shell owns the terminal (local shells only). */
  private programRunning = false;
  /** Restored history is being parsed: xterm may answer queries in it, and
   *  those answers must not reach the shell as typed input. */
  private replaying = false;
  /** Where the shell is: the local shell's cwd, or for ssh the prompt's
   *  directory. New shells (restarts, reconnects, restored tabs) start there. */
  workdir: string | null = null;
  state: ConnState = "connecting";
  dirty = false;
  disposed = false;

  constructor(
    readonly id: string,
    readonly target: PtyTarget,
    private hooks: SessionHooks,
    fontSize: number,
  ) {
    this.el = document.createElement("div");
    this.el.className = "xterm-host";
    const mono = getComputedStyle(document.documentElement).getPropertyValue("--mono").trim();
    this.term = new Terminal({
      // The Unicode 11 width table is a proposed API.
      allowProposedApi: true,
      fontFamily: mono || "monospace",
      fontSize,
      lineHeight: 1.15,
      cursorBlink: true,
      scrollback: 10000,
      macOptionIsMeta: true,
      theme: terminalTheme(),
    });
    this.term.loadAddon(this.fit);
    this.term.loadAddon(this.search);
    this.term.loadAddon(this.serializer);
    // Emoji and CJK take the widths current programs assume; the default
    // Unicode 6 table misplaces the cursor after them.
    this.term.loadAddon(new Unicode11Addon());
    this.term.unicode.activeVersion = "11";
    this.term.loadAddon(new WebLinksAddon((_e, uri) => void openUrl(uri)));

    this.term.onData((d) => this.onInput(d));
    this.term.onBinary((d) => this.onBinary(d));
    this.term.onTitleChange((t) => this.hooks.onTitle(t));
    this.term.attachCustomKeyEventHandler((e) => this.onKey(e));
    // OSC 52: programs (tmux, vim, …) copy to the system clipboard. Reads are
    // swallowed unanswered.
    this.term.parser.registerOscHandler(52, (payload) => {
      const text = osc52Text(payload);
      if (text !== null && !this.replaying) void writeText(text).catch(() => {});
      return true;
    });
    // OSC 7 (file://host/path) & OSC 9;9 (Windows Terminal / PowerShell):
    // shells that emit these report their working directory directly.
    this.term.parser.registerOscHandler(7, (payload) => {
      if (!this.replaying) {
        const dir = osc7Cwd(payload);
        if (dir) this.setWorkdir(dir);
      }
      return true;
    });
    this.term.parser.registerOscHandler(9, (payload) => {
      const dir = osc9Cwd(payload);
      if (dir === null) return false;
      if (!this.replaying) this.setWorkdir(dir);
      return true;
    });

    if (!isMac) this.el.addEventListener("contextmenu", (e) => this.showMenu(e));

    this.resizeObs = new ResizeObserver(() => this.scheduleFit());
    this.resizeObs.observe(this.el);
  }

  private showMenu(e: MouseEvent) {
    e.preventDefault();
    menuTarget = this;
    const hasSelection = this.term.hasSelection();
    void terminalMenu()
      .then(async ({ menu, copy }) => {
        await copy.setEnabled(hasSelection);
        await menu.popup();
      })
      .catch(() => {});
  }

  /** Copy the selection to the system clipboard. */
  copy() {
    const sel = this.term.getSelection();
    if (sel) void writeText(sel).catch(() => {});
    this.term.focus();
  }

  /** Paste text from the system clipboard. */
  paste() {
    void readText()
      .then((t) => t && this.term.paste(t))
      .catch(() => {});
    this.term.focus();
  }

  get isSsh() {
    return this.target.kind === "ssh";
  }

  /** Put the terminal into `container` (opening xterm on first attach). */
  attach(container: HTMLElement) {
    if (this.el.parentElement !== container) container.appendChild(this.el);
    if (this.opened) return;
    this.term.open(this.el);
    this.opened = true;
    if (this.visible) this.enableWebgl();
    // Glyph metrics can change once the monospace font finishes loading.
    document.fonts?.ready.then(() => this.scheduleFit()).catch(() => {});
    this.scheduleFit();
  }

  private enableWebgl() {
    if (this.webgl || this.webglDisabled || !this.opened) return;
    // GPU rendering keeps typing and heavy output responsive; fall back to the
    // DOM renderer when WebGL is unavailable or its context is lost.
    try {
      const webgl = new WebglAddon();
      webgl.onContextLoss(() => {
        webgl.dispose();
        if (this.webgl === webgl) this.webgl = null;
      });
      this.term.loadAddon(webgl);
      this.webgl = webgl;
    } catch {
      this.webglDisabled = true;
    }
  }

  private disableWebgl() {
    if (!this.webgl) return;
    this.webgl.dispose();
    this.webgl = null;
  }

  /** Only the visible terminal holds a WebGL context, avoiding browser limits. */
  setVisible(visible: boolean) {
    if (this.visible === visible) return;
    this.visible = visible;
    if (visible) {
      this.enableWebgl();
      this.fitNow();
    } else {
      this.disableWebgl();
    }
  }

  private searchDecorations(): ISearchOptions["decorations"] {
    return isDark()
      ? {
          matchBackground: "#4b3d17",
          matchBorder: "#8a6d1f",
          matchOverviewRuler: "#e5b45a",
          activeMatchBackground: "#d99b1e",
          activeMatchBorder: "#ffd470",
          activeMatchColorOverviewRuler: "#ffd470",
        }
      : {
          matchBackground: "#fde68a",
          matchBorder: "#d97706",
          matchOverviewRuler: "#d97706",
          activeMatchBackground: "#f59e0b",
          activeMatchBorder: "#b45309",
          activeMatchColorOverviewRuler: "#b45309",
        };
  }

  findNext(term: string, opts: { caseSensitive?: boolean; regex?: boolean } = {}): boolean {
    if (!term) {
      this.search.clearDecorations();
      return false;
    }
    return this.search.findNext(term, {
      ...opts,
      decorations: this.searchDecorations(),
    });
  }

  findPrevious(term: string, opts: { caseSensitive?: boolean; regex?: boolean } = {}): boolean {
    if (!term) {
      this.search.clearDecorations();
      return false;
    }
    return this.search.findPrevious(term, {
      ...opts,
      decorations: this.searchDecorations(),
    });
  }

  clearSearch() {
    this.search.clearDecorations();
  }

  onSearchResults(cb: (res: { resultIndex: number; resultCount: number }) => void) {
    return this.search.onDidChangeResults(cb);
  }

  private scheduleFit() {
    if (this.resizeTimer) clearTimeout(this.resizeTimer);
    this.resizeTimer = setTimeout(() => this.fitNow(), RESIZE_DEBOUNCE);
  }

  /**
   * Fit to the host and tell the pty. Narrowing normally re-wraps every line,
   * which a shell prompt redraws over correctly. A program that repaints its
   * own region (a prompt with a toolbar, a TUI) erases by its old row count
   * instead, so while one runs, narrowed lines are clipped rather than
   * re-wrapped; the clipped text returns when the terminal widens again.
   */
  fitNow() {
    if (!this.opened || !this.el.offsetParent) return; // hidden: keep the last size
    const size = this.fit.proposeDimensions();
    if (!size || !(size.cols > 0) || !(size.rows > 0)) return;
    const clip = this.programRunning && size.cols < this.term.cols && this.term.buffer.active.type === "normal";
    // `windowsMode` is xterm's switch for resizing without reflow. xterm 6
    // dropped it from the public typings but still registers and honours it.
    const opts = this.term.options as { windowsMode?: boolean };
    if (clip) opts.windowsMode = true;
    try {
      this.fit.fit();
    } catch {
      return;
    } finally {
      if (clip) opts.windowsMode = false;
    }
    this.sendSize();
  }

  private sendSize() {
    const key = `${this.term.cols}x${this.term.rows}`;
    if (!this.ptyId || key === this.sentSize) return;
    this.sentSize = key;
    void api.ptyResize(this.ptyId, this.term.cols, this.term.rows).catch(() => {});
  }

  focus() {
    this.term.focus();
  }

  refreshTheme() {
    this.term.options.theme = terminalTheme();
  }

  /** Change the font size; the grid is refitted (hidden tabs refit when shown). */
  setFontSize(size: number) {
    if (this.term.options.fontSize === size) return;
    this.term.options.fontSize = size;
    this.fitNow();
  }

  restoreHistory(text: string) {
    this.replaying = true;
    this.term.write(text);
    // Don't stack dividers across restarts when nothing happened in between
    // (only the divider and a fresh prompt or two since the last restore).
    const tail = text.replace(/\x1b\[[0-9;?]*[A-Za-z]/g, "").trimEnd().split(/\r?\n/).slice(-3);
    if (!tail.some((l) => l.includes(RESTORED_MARK))) {
      this.term.write("\r\n" + dim(`──────── ${RESTORED_MARK} ────────`) + "\r\n");
    }
    this.term.write("", () => {
      this.replaying = false;
    });
  }

  serialize(): string {
    return this.serializer.serialize({ scrollback: HISTORY_ROWS, excludeAltBuffer: true, excludeModes: true });
  }

  private setState(s: ConnState, detail: StateDetail = {}) {
    this.state = s;
    this.hooks.onState(s, detail);
  }

  async connect() {
    if (this.disposed) return;
    if (this.healthyTimer) clearTimeout(this.healthyTimer);
    if (this.ptyId) void api.ptyKill(this.ptyId).catch(() => {});
    this.tail = "";
    this.setCmd(null);

    const gen = ++this.gen;
    const ptyId = `${this.id}-${gen}`;
    this.ptyId = ptyId;
    this.sentSize = "";
    this.programRunning = false;
    this.setState("connecting");
    if (this.isSsh && this.lostBefore) this.term.write(dim(`[connecting…]`) + "\r\n");

    const ch = new Channel<PtyEvent>();
    ch.onmessage = (ev) => {
      if (gen !== this.gen) return;
      if (ev.type === "data") {
        this.term.write(ev.data);
        this.dirty = true;
        this.tail = (this.tail + ev.data).slice(-2048);
        if (this.state === "connecting") {
          this.connectedAt = Date.now();
          this.setState("connected");
          if (this.isSsh) {
            this.healthyTimer = setTimeout(() => {
              if (gen === this.gen && this.state === "connected") this.hooks.onHealthy();
            }, HEALTHY_AFTER);
          }
        }
        if (this.isSsh || isWin) this.schedulePromptCheck();
      } else if (ev.type === "cwd") {
        this.setWorkdir(ev.path);
      } else if (ev.type === "foreground") {
        this.programRunning = ev.busy;
        if (!this.isSsh) this.hooks.onProc(ev.name);
      } else {
        this.onExit(ev.code);
      }
    };
    try {
      await api.ptySpawn(ptyId, this.target, this.term.cols, this.term.rows, this.workdir, ch);
      if (gen !== this.gen) return;
      this.sentSize = `${this.term.cols}x${this.term.rows}`;
      // The view may have been resized while the process was starting.
      this.fitNow();
    } catch (e) {
      if (gen !== this.gen) return;
      this.term.write("\r\n" + warn(`[failed to start: ${e}]`) + "\r\n");
      this.onExit(-1);
    }
  }

  private onExit(code: number) {
    if (this.disposed) return;
    this.ptyId = null;
    this.programRunning = false;
    if (this.healthyTimer) clearTimeout(this.healthyTimer);
    const uptime = this.connectedAt ? Date.now() - this.connectedAt : 0;
    this.connectedAt = 0;
    this.setCmd(null);
    if (!this.isSsh) this.hooks.onProc(null);

    // ssh exits with 255 on connection errors / dropped connections; any
    // other code is the remote shell's own exit status (user typed `exit`).
    if (this.isSsh && code === 255) {
      const error = lastErrorLine(this.tail);
      this.lostBefore = true;
      this.term.write("\r\n" + warn(`[connection lost${error ? `: ${error}` : ""}]`) + "\r\n");
      // The host's reconnect schedule (shared by its tabs) decides when to retry.
      this.setState("reconnecting");
      this.hooks.onConnLost(error, uptime > HEALTHY_AFTER);
    } else {
      const what = this.isSsh ? "session closed" : "process exited";
      this.term.write("\r\n" + dim(`[${what} with code ${code} — press Enter to ${this.isSsh ? "reconnect" : "restart"}]`) + "\r\n");
      this.setState("exited", { code });
    }
    this.dirty = true;
  }

  /** Reconnect / restart right away. */
  retryNow() {
    void this.connect();
  }

  private onInput(d: string) {
    if (this.replaying) return;
    if (this.state === "connected" || this.state === "connecting") {
      if (d.includes("\r")) this.trackSubmit();
      if (this.ptyId) void api.ptyWrite(this.ptyId, d).catch(() => {});
    } else if (d === "\r") {
      if (this.state === "reconnecting") this.hooks.requestRetry();
      else this.retryNow();
    }
  }

  // ------------------------------------------------ ssh command titles

  private setCmd(name: string | null) {
    if (this.cmdTimer) clearTimeout(this.cmdTimer);
    if (this.promptTimer) clearTimeout(this.promptTimer);
    const had = this.cmd !== null;
    this.cmd = name;
    if (!this.isSsh) return;
    if (name) {
      // Only title commands that keep running (not `ls`, `cd`, …).
      this.cmdTimer = setTimeout(() => this.cmd === name && this.hooks.onProc(name), 400);
    } else if (had) {
      this.hooks.onProc(null);
    }
  }

  /** The logical line under the cursor (joining soft-wrapped rows). */
  private cursorLine(): string {
    const b = this.term.buffer.active;
    let y = b.baseY + b.cursorY;
    const rows: string[] = [];
    for (let line = b.getLine(y); line; line = b.getLine(--y)) {
      rows.unshift(line.translateToString(true));
      if (!line.isWrapped) break;
    }
    return rows.join("");
  }

  /** Enter at a shell prompt over ssh: remember which command started. */
  private trackSubmit() {
    if (!this.isSsh || this.cmd || this.term.buffer.active.type !== "normal") return;
    const parsed = parseSubmittedLine(this.cursorLine());
    if (!parsed) return;
    this.cmdPrompt = parsed.prompt;
    this.setCmd(parsed.name);
  }

  /** The logical line before the cursor (joining soft-wrapped rows). */
  private cursorBefore(): string {
    const b = this.term.buffer.active;
    let y = b.baseY + b.cursorY;
    const cur = b.getLine(y);
    if (!cur) return "";
    const rows = [cur.translateToString(false, 0, b.cursorX)];
    for (let line = cur; line.isWrapped && y > 0; ) {
      line = b.getLine(--y)!;
      if (!line) break;
      rows.unshift(line.translateToString(false));
    }
    return rows.join("");
  }

  private schedulePromptCheck() {
    if (this.promptTimer) clearTimeout(this.promptTimer);
    this.promptTimer = setTimeout(() => {
      const b = this.term.buffer.active;
      if (b.type !== "normal") return;
      const before = this.cursorBefore();
      if (!this.isSsh) {
        const cwd = windowsPromptCwd(before);
        if (cwd) this.setWorkdir(cwd);
        return;
      }
      if (!isPromptLine(before, this.cmd ? this.cmdPrompt : "")) return;
      if (this.cmd) this.setCmd(null);
      const cwd = promptCwd(before);
      if (cwd && cwd !== this.lastCwd) {
        this.lastCwd = cwd;
        this.hooks.onCwd(cwd);
      }
      if (cwd) this.setWorkdir(cwd);
    }, 150);
  }

  private setWorkdir(dir: string) {
    if (dir === this.workdir) return;
    this.workdir = dir;
    this.hooks.onWorkdir(dir);
  }

  /** xterm's onBinary: one char per byte (e.g. legacy mouse reports >= 0x80). */
  private onBinary(d: string) {
    if (this.replaying || !this.ptyId || (this.state !== "connected" && this.state !== "connecting")) return;
    const bytes = Array.from(d, (c) => c.charCodeAt(0) & 0xff);
    void api.ptyWriteBinary(this.ptyId, bytes).catch(() => {});
  }

  private onKey(e: KeyboardEvent): boolean {
    if (e.type === "keydown" && this.hooks.isAppShortcut(e)) return false;
    // Keys xterm.js doesn't distinguish: Shift+Enter, macOS ⌘/⌥ line editing.
    const seq = keySequence(e, {
      alternate: this.term.buffer.active.type === "alternate",
      appCursor: this.term.modes.applicationCursorKeysMode,
      isMac,
    });
    if (seq !== null) {
      e.preventDefault(); // keep WebKit from moving the hidden textarea's caret
      if (seq) {
        this.term.scrollToBottom();
        this.onInput(seq);
      }
      return false;
    }
    if (e.type !== "keydown") return true;
    // Linux/Windows copy & paste: Ctrl+Shift+C / Ctrl+Shift+V. (macOS uses
    // Cmd+C/V through the native Edit menu.)
    if (!isMac && e.ctrlKey && e.shiftKey && !e.altKey) {
      const k = e.key.toLowerCase();
      if (k === "c" || k === "v") {
        e.preventDefault();
        if (k === "c") this.copy();
        else this.paste();
        return false;
      }
    }
    return true;
  }

  dispose() {
    this.disposed = true;
    this.gen++;
    for (const t of [this.healthyTimer, this.resizeTimer, this.cmdTimer, this.promptTimer]) if (t) clearTimeout(t);
    if (this.ptyId) void api.ptyKill(this.ptyId).catch(() => {});
    this.disableWebgl();
    this.resizeObs.disconnect();
    this.term.dispose();
    this.el.remove();
  }
}
