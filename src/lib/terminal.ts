import { Terminal, type ITheme } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { SerializeAddon } from "@xterm/addon-serialize";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { openUrl } from "@tauri-apps/plugin-opener";
import { readText, writeText } from "@tauri-apps/plugin-clipboard-manager";
import { api, Channel, type PtyEvent, type PtyTarget } from "./api";
import { isDark } from "./theme";

export type ConnState = "connecting" | "connected" | "reconnecting" | "exited";

export interface SessionHooks {
  onState(s: ConnState): void;
  onTitle(t: string): void;
  /** Return true if the key event is an app shortcut (terminal must ignore it). */
  isAppShortcut(e: KeyboardEvent): boolean;
}

const RECONNECT_DELAYS = [1, 2, 5, 10, 20, 30];
const HISTORY_ROWS = 3000;
const isMac = navigator.userAgent.includes("Mac");

const LIGHT: ITheme = {
  background: "#00000000",
  foreground: "#1d2330",
  cursor: "#0a7aff",
  cursorAccent: "#fbfcfe",
  selectionBackground: "rgba(10, 122, 255, 0.22)",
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
  background: "#00000000",
  foreground: "#dfe3ec",
  cursor: "#5aa2ff",
  cursorAccent: "#11141b",
  selectionBackground: "rgba(90, 162, 255, 0.3)",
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

const RESTORED_MARK = "restored from previous session";

export function historyKey(id: string) {
  return `history/${id}.txt`;
}

export class TermSession {
  readonly el: HTMLDivElement;
  readonly term: Terminal;
  private fit = new FitAddon();
  private serializer = new SerializeAddon();
  private opened = false;
  private gen = 0;
  private ptyId: string | null = null;
  private attempts = 0;
  private connectedAt = 0;
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private resizeObs: ResizeObserver;
  state: ConnState = "connecting";
  dirty = false;
  disposed = false;

  constructor(
    readonly id: string,
    readonly target: PtyTarget,
    private hooks: SessionHooks,
  ) {
    this.el = document.createElement("div");
    this.el.className = "xterm-host";
    this.term = new Terminal({
      allowTransparency: true,
      fontFamily:
        '"JetBrains Mono", "SF Mono", Menlo, "Cascadia Mono", Consolas, "DejaVu Sans Mono", "Noto Sans Mono CJK SC", monospace',
      fontSize: 13,
      lineHeight: 1.15,
      cursorBlink: true,
      cursorStyle: "bar",
      scrollback: 10000,
      macOptionIsMeta: true,
      theme: terminalTheme(),
    });
    this.term.loadAddon(this.fit);
    this.term.loadAddon(this.serializer);
    this.term.loadAddon(new WebLinksAddon((_e, uri) => void openUrl(uri)));

    this.term.onData((d) => this.onInput(d));
    this.term.onBinary((d) => this.onInput(d));
    this.term.onResize(({ cols, rows }) => {
      if (this.ptyId) void api.ptyResize(this.ptyId, cols, rows).catch(() => {});
    });
    this.term.onTitleChange((t) => this.hooks.onTitle(t));
    this.term.attachCustomKeyEventHandler((e) => this.onKey(e));

    this.resizeObs = new ResizeObserver(() => this.fitNow());
    this.resizeObs.observe(this.el);
  }

  get isSsh() {
    return this.target.kind === "ssh";
  }

  /** Put the terminal into `container` (opening xterm on first attach). */
  attach(container: HTMLElement) {
    if (this.el.parentElement !== container) container.appendChild(this.el);
    if (!this.opened) {
      this.term.open(this.el);
      this.opened = true;
    }
    requestAnimationFrame(() => this.fitNow());
  }

  fitNow() {
    if (!this.opened || this.el.clientWidth === 0 || this.el.clientHeight === 0) return;
    try {
      this.fit.fit();
    } catch {
      /* not visible yet */
    }
  }

  focus() {
    this.term.focus();
  }

  refreshTheme() {
    this.term.options.theme = terminalTheme();
  }

  restoreHistory(text: string) {
    this.term.write(text);
    // Don't stack dividers across restarts when nothing happened in between
    // (only the divider and a fresh prompt or two since the last restore).
    const tail = text.replace(/\x1b\[[0-9;?]*[A-Za-z]/g, "").trimEnd().split(/\r?\n/).slice(-3);
    if (!tail.some((l) => l.includes(RESTORED_MARK))) {
      this.term.write("\r\n" + dim(`──────── ${RESTORED_MARK} ────────`) + "\r\n");
    }
  }

  serialize(): string {
    return this.serializer.serialize({ scrollback: HISTORY_ROWS, excludeAltBuffer: true, excludeModes: true });
  }

  private setState(s: ConnState) {
    this.state = s;
    this.hooks.onState(s);
  }

  async connect() {
    if (this.disposed) return;
    if (this.retryTimer) clearTimeout(this.retryTimer);
    this.retryTimer = null;
    if (this.ptyId) void api.ptyKill(this.ptyId).catch(() => {});

    const gen = ++this.gen;
    const ptyId = `${this.id}-${gen}`;
    this.ptyId = ptyId;
    this.setState("connecting");
    if (this.isSsh && this.attempts > 0) this.term.write(dim(`[connecting…]`) + "\r\n");

    const ch = new Channel<PtyEvent>();
    ch.onmessage = (ev) => {
      if (gen !== this.gen) return;
      if (ev.type === "data") {
        this.term.write(ev.data);
        this.dirty = true;
        if (this.state === "connecting") {
          this.connectedAt = Date.now();
          this.setState("connected");
        }
      } else {
        this.onExit(ev.code);
      }
    };
    try {
      await api.ptySpawn(ptyId, this.target, this.term.cols, this.term.rows, ch);
      // The view may have been resized while the process was starting.
      if (gen === this.gen) void api.ptyResize(ptyId, this.term.cols, this.term.rows).catch(() => {});
    } catch (e) {
      if (gen !== this.gen) return;
      this.term.write("\r\n" + warn(`[failed to start: ${e}]`) + "\r\n");
      this.onExit(-1);
    }
  }

  private onExit(code: number) {
    if (this.disposed) return;
    this.ptyId = null;
    // A session that stayed up for a while resets the backoff.
    if (this.connectedAt && Date.now() - this.connectedAt > 20_000) this.attempts = 0;
    this.connectedAt = 0;

    // ssh exits with 255 on connection errors / dropped connections; any
    // other code is the remote shell's own exit status (user typed `exit`).
    if (this.isSsh && code === 255) {
      const delay = RECONNECT_DELAYS[Math.min(this.attempts, RECONNECT_DELAYS.length - 1)];
      this.attempts++;
      this.term.write(
        "\r\n" + warn(`[connection lost — reconnecting in ${delay}s (attempt ${this.attempts}); press Enter to retry now]`) + "\r\n",
      );
      this.setState("reconnecting");
      this.retryTimer = setTimeout(() => void this.connect(), delay * 1000);
    } else {
      const what = this.isSsh ? "session closed" : "process exited";
      this.term.write("\r\n" + dim(`[${what} with code ${code} — press Enter to ${this.isSsh ? "reconnect" : "restart"}]`) + "\r\n");
      this.attempts = 0;
      this.setState("exited");
    }
    this.dirty = true;
  }

  /** System woke up: don't wait for the backoff timer. */
  onResume() {
    if (this.state === "reconnecting") {
      this.attempts = 0;
      void this.connect();
    }
  }

  private onInput(d: string) {
    if (this.state === "connected" || this.state === "connecting") {
      if (this.ptyId) void api.ptyWrite(this.ptyId, d).catch(() => {});
    } else if (d === "\r") {
      this.attempts = 0;
      void this.connect();
    }
  }

  private onKey(e: KeyboardEvent): boolean {
    if (e.type !== "keydown") return true;
    if (this.hooks.isAppShortcut(e)) return false;
    // Linux/Windows copy & paste: Ctrl+Shift+C / Ctrl+Shift+V. (macOS uses
    // Cmd+C/V through the native Edit menu.)
    if (!isMac && e.ctrlKey && e.shiftKey && !e.altKey) {
      const k = e.key.toLowerCase();
      if (k === "c") {
        const sel = this.term.getSelection();
        if (sel) void writeText(sel);
        e.preventDefault();
        return false;
      }
      if (k === "v") {
        e.preventDefault();
        void readText()
          .then((t) => t && this.term.paste(t))
          .catch(() => {});
        return false;
      }
    }
    return true;
  }

  dispose() {
    this.disposed = true;
    this.gen++;
    if (this.retryTimer) clearTimeout(this.retryTimer);
    if (this.ptyId) void api.ptyKill(this.ptyId).catch(() => {});
    this.resizeObs.disconnect();
    this.term.dispose();
    this.el.remove();
  }
}
