import { Terminal, type ILink, type ITheme } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { SearchAddon, type ISearchOptions } from "@xterm/addon-search";
import { SerializeAddon } from "@xterm/addon-serialize";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { WebglAddon } from "@xterm/addon-webgl";
import { openUrl } from "@tauri-apps/plugin-opener";
import { readText, writeText } from "@tauri-apps/plugin-clipboard-manager";
import { api, Channel, type FileStat, type PtyEvent, type PtyTarget } from "./api";
import { isDark } from "./theme";
import { ImeInputGuard, keySequence, osc52Text, safeWebUrl } from "./keys";
import { isIdlePrompt, isPromptLine, osc7Cwd, osc9Cwd, parseSubmittedLine, promptCwd, windowsPromptCwd } from "./command";
import { findFileCandidates, parseFileUri, resolveFileCandidates, type TerminalLink } from "./filelinks";
import { MAX_HOST_FAILURES, type HostConn } from "./reconnect";
import { TerminalSelection } from "./terminalSelection";

export type ConnState = "connecting" | "connected" | "reconnecting" | "exited";

export interface FileLinkResolver {
  /** Synchronous cache lookup: undefined = miss, null = missing, FileStat = found. */
  peek(path: string): FileStat | null | undefined;
  /** Batch stat paths on this host (null when host is unreachable / backed off). */
  resolve(paths: string[]): Promise<(FileStat | null)[] | null>;
  /** Cached home directory for this host, if known. */
  home(): string | null;
  /** Open a file in the built-in preview viewer. */
  openFile(path: string, line?: number): void;
}

export interface SessionHooks {
  onState(s: ConnState): void;
  onLinkHover(link: TerminalLink | null): void;
  onTitle(t: string): void;
  /** Name of the running command / foreground process (null: none known). */
  onProc(name: string | null): void;
  /** ssh tabs: working directory shown by the latest prompt. */
  onCwd(cwd: string): void;
  /** The shell's working directory changed (see `TermSession.workdir`). */
  onWorkdir(dir: string): void;
  /** ssh failed to connect or dropped (exit 255). `healthy`: it had been up a while. */
  onConnLost(error: string, healthy: boolean): HostConn["state"];
  /** ssh has stayed connected long enough to call the connection working. */
  onHealthy(): void;
  /** User pressed Enter while waiting to reconnect. */
  requestRetry(): void;
  /** Return true if the key event is an app shortcut (terminal must ignore it). */
  isAppShortcut(e: KeyboardEvent): boolean;
  notify(message: string): void;
  /** Right-click on the terminal: open the glass context menu at `(x, y)`. */
  onContextMenu(req: { x: number; y: number; link: TerminalLink | null }): void;
  /** File-path link resolution & preview opening on this terminal's host. */
  fileLinks: FileLinkResolver;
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

export class TermSession {
  readonly el: HTMLDivElement;
  readonly term: Terminal;
  private fit = new FitAddon();
  private search = new SearchAddon();
  private searchFlags = { caseSensitive: false, regex: false };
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
  private imeGuard: ImeInputGuard;
  private hoveredLink: TerminalLink | null = null;
  private pendingFile: Promise<TerminalLink | null> | null = null;
  private filePress: MouseEvent | null = null;
  private linkProvideSeq = 0;
  /** Last size sent to the pty, to skip redundant resizes. */
  private sentSize = "";
  /** A program other than the shell owns the terminal (local shells only). */
  private programRunning = false;
  private foregroundKnown = false;
  private inputRevision = 0;
  private parsedRevision = -1;
  private pendingOutput = 0;
  /** Restored history is being parsed: xterm may answer queries in it, and
   *  those answers must not reach the shell as typed input. */
  private replaying = false;
  private drainId = 0;
  private pendingPaste: { queue: Array<() => void> | null; size: number; accepting: boolean } | null = null;
  private selection = new TerminalSelection();
  private copyKeyDown = false;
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
      // OSC 8 hyperlinks (used by Markdown renderers, Claude Code, git, ls --hyperlink, …).
      // Without `linkHandler`, xterm falls back to `confirm()` + `window.open()`,
      // which WKWebView blocks silently. `allowNonHttpProtocols` lets `file://`
      // reach our handler; non-http(s) links are NEVER passed to `openUrl` —
      // only validated `file://` links open in the read-only preview viewer.
      linkHandler: {
        allowNonHttpProtocols: true,
        activate: (e, uri) => this.openLink(e, uri),
        hover: (_, uri) => this.hoverLink(uri),
        leave: () => this.leaveLink(),
      },
      theme: terminalTheme(),
    });
    this.term.loadAddon(this.fit);
    this.term.loadAddon(this.search);
    this.term.loadAddon(this.serializer);
    // Emoji and CJK take the widths current programs assume; the default
    // Unicode 6 table misplaces the cursor after them.
    this.term.loadAddon(new Unicode11Addon());
    this.term.unicode.activeVersion = "11";
    this.term.loadAddon(
      new WebLinksAddon((e, uri) => this.openLink(e, uri), {
        hover: (_, uri) => this.hoverLink(uri),
        leave: () => this.leaveLink(),
      }),
    );
    // Registered after WebLinksAddon so http(s) links always take priority.
    this.term.registerLinkProvider({
      provideLinks: (y, cb) => this.provideFileLinks(y, cb),
    });

    this.imeGuard = new ImeInputGuard((d) => {
      if (this.disposed) return;
      this.term.scrollToBottom();
      this.onInput(d);
    });
    this.term.onData((d) => {
      this.imeGuard.onXtermData(d);
      this.onInput(d);
    });
    this.term.onBinary((d) => this.onBinary(d));
    this.term.onTitleChange((t) => this.hooks.onTitle(t));
    this.term.attachCustomKeyEventHandler((e) => this.onKey(e));
    this.term.buffer.onBufferChange(() => this.resetSelection());
    this.term.parser.registerOscHandler(777, (data) => {
      if (this.replaying || this.disposed || !this.ptyId) return false;
      const previous = this.selection.profile;
      const handled = this.selection.report(data, this.term.buffer.active.type === "alternate");
      if (previous !== this.selection.profile) {
        this.copyKeyDown = false;
        this.pendingPaste = null;
        this.term.clearSelection();
        this.leaveLink();
      }
      return handled;
    });
    // OSC 52: programs (tmux, vim, …) copy to the system clipboard. Reads are
    // swallowed unanswered.
    this.term.parser.registerOscHandler(52, (payload) => {
      if (this.replaying || this.disposed || !this.ptyId) return true;
      const text = osc52Text(payload);
      if (text !== null) {
        if (!this.selection.profile) void writeText(text).catch(() => {});
        else if (this.activeProfile && this.hasInputFocus) this.writeSelection(text);
      }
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

    // Capture before xterm's WebKit right-click handler can select a word.
    // A normal application right-click still travels through xterm's SGR path.
    this.el.addEventListener("mousedown", (e) => {
      if (!this.activeProfile) return;
      if (e.button === 2 && !this.delegateMenu(e)) {
        e.preventDefault();
        e.stopPropagation();
      } else if (e.button === 0) {
        const native = isMac ? e.altKey && this.term.options.macOptionClickForcesSelection : e.shiftKey;
        if (!native) {
          this.term.clearSelection();
          this.selection.invalidate();
        }
      }
    }, true);
    this.el.addEventListener("contextmenu", (e) => {
      if (this.activeProfile) this.showMenu(e);
    }, true);
    // Outside the profile let xterm handle its own selection before opening the menu.
    this.el.addEventListener("contextmenu", (e) => this.showMenu(e));
    // The native macOS Edit menu may dispatch Copy without a DOM keydown.
    this.el.addEventListener("copy", (e) => {
      if (!this.activeProfile || !this.hasInputFocus) return;
      e.preventDefault();
      e.stopPropagation();
      if (!this.copyKeyDown) this.copy();
    }, true);
    // Native Paste (notably macOS's Edit menu) must use the same ordering
    // barrier as the keyboard shortcut and context menu.
    this.el.addEventListener("paste", (e) => {
      if (!e.clipboardData || !this.hasInputFocus) return;
      e.preventDefault();
      e.stopPropagation();
      this.paste(e.clipboardData.getData("text/plain"));
    }, true);
    this.el.addEventListener("focusout", () => {
      this.copyKeyDown = false;
      this.pendingPaste = null;
    });
    this.el.addEventListener("mouseleave", () => this.invalidateLinks());
    this.term.onScroll(() => this.invalidateLinks());

    this.resizeObs = new ResizeObserver(() => this.scheduleFit());
    this.resizeObs.observe(this.el);
  }

  private openLink(e: MouseEvent, uri: string) {
    // xterm's Linkifier fires `activate` on any mouseup inside a link, even
    // right-clicks or drag selections.
    if (e.button !== 0 || this.term.hasSelection() || this.activeProfile) return;
    const url = safeWebUrl(uri);
    if (url) {
      void openUrl(url).catch(() => {});
      return;
    }
    if (parseFileUri(uri)) void this.activateFile(e);
  }

  private attachFileClicks() {
    // xterm's Linkifier sees presses on the screen. Stop a preview gesture there,
    // before the outer .xterm extends a selection or reports a click to the PTY.
    const screen = this.el.querySelector<HTMLElement>(".xterm-screen")!;
    screen.addEventListener("mousedown", (e) => {
      this.filePress = null;
      if (e.button !== 0 || !e.shiftKey || this.activeProfile || this.term.hasSelection()) return;
      if (this.hoveredLink?.kind !== "file" && !this.pendingFile) return;
      this.filePress = e;
      e.preventDefault();
      e.stopPropagation();
      this.term.focus();
    });
    const cancelDrag = (e: MouseEvent) => {
      const start = this.filePress;
      if (start && Math.hypot(e.clientX - start.clientX, e.clientY - start.clientY) >= 4) this.filePress = null;
    };
    screen.addEventListener("mousemove", cancelDrag);
    screen.addEventListener("mouseup", cancelDrag, true);
  }

  private async activateFile(e: MouseEvent) {
    const press = this.filePress;
    this.filePress = null;
    if (!press || !e.shiftKey || e.button !== 0 || this.term.hasSelection() || this.activeProfile) return;
    // An OSC 8 link can be clicked before its remote stat has returned.
    const link = this.hoveredLink ?? (await this.pendingFile);
    if (link?.kind === "file" && this.visible && !this.disposed) this.hooks.fileLinks.openFile(link.path, link.line);
  }

  private setHoveredLink(link: TerminalLink | null) {
    if (link === this.hoveredLink) return;
    this.hoveredLink = link;
    this.hooks.onLinkHover(link);
  }

  private hoverLink(uri: string) {
    if (this.activeProfile) return;
    this.pendingFile = null;
    const url = safeWebUrl(uri);
    if (url) {
      this.setHoveredLink({ kind: "web", url });
      return;
    }
    const file = parseFileUri(uri);
    if (!file) {
      this.leaveLink();
      return;
    }
    this.setHoveredLink(null);
    const pending = this.hooks.fileLinks.resolve([file.path]).then((res): TerminalLink | null => {
      const st = res?.[0];
      return st && !st.dir ? { kind: "file", path: st.path, line: file.line } : null;
    });
    this.pendingFile = pending;
    void pending.then((link) => {
      if (this.pendingFile !== pending) return;
      this.pendingFile = null;
      this.setHoveredLink(link);
    });
  }

  private invalidateLinks() {
    this.linkProvideSeq++;
    this.leaveLink();
  }

  private leaveLink() {
    this.pendingFile = null;
    this.filePress = null;
    this.setHoveredLink(null);
  }

  /**
   * Read the logical wrapped line containing `lineIndex` (0-based), together
   * with the `[row, col]` buffer cell for every UTF-16 code unit in `text`.
   */
  private readLogicalLine(lineIndex: number): { text: string; cells: [number, number][] } | null {
    const buf = this.term.buffer.active;
    let line = buf.getLine(lineIndex);
    if (!line) return null;
    let top = lineIndex;
    while (line.isWrapped && top > 0 && lineIndex - top < 16) {
      const prev = buf.getLine(top - 1);
      if (!prev) break;
      top--;
      line = prev;
    }
    let bottom = lineIndex;
    while (bottom - top < 32) {
      const next = buf.getLine(bottom + 1);
      if (!next || !next.isWrapped) break;
      bottom++;
    }
    const cell = buf.getNullCell();
    let text = "";
    const cells: [number, number][] = [];
    for (let y = top; y <= bottom; y++) {
      const row = buf.getLine(y);
      if (!row) break;
      const nextRow = y < bottom ? buf.getLine(y + 1) : undefined;
      const isLast = y === bottom;
      let endCol = row.length;
      if (isLast) {
        while (endCol > 0) {
          row.getCell(endCol - 1, cell);
          if (cell.getWidth() !== 0 && cell.getChars() !== "" && cell.getChars() !== " ") break;
          endCol--;
        }
      }
      for (let x = 0; x < endCol; x++) {
        row.getCell(x, cell);
        if (cell.getWidth() === 0) continue;
        const ch = cell.getChars();
        // Early-wrapped wide char leaves an empty padding cell at the last column.
        if (!isLast && x === row.length - 1 && ch === "" && nextRow?.isWrapped) {
          nextRow.getCell(0, cell);
          if (cell.getWidth() === 2) continue;
        }
        const s = ch || " ";
        text += s;
        for (let k = 0; k < s.length; k++) cells.push([y, x]);
      }
    }
    return text ? { text, cells } : null;
  }

  private provideFileLinks(bufferLineNumber: number, callback: (links: ILink[] | undefined) => void) {
    const seq = ++this.linkProvideSeq;
    const logical = this.activeProfile ? null : this.readLogicalLine(bufferLineNumber - 1);
    if (!logical) {
      callback(undefined);
      return;
    }
    const candidates = findFileCandidates(logical.text, isWin && !this.isSsh);
    if (!candidates.length) {
      callback(undefined);
      return;
    }
    const home = this.hooks.fileLinks.home();
    const resolved = candidates
      .map((cand) => ({ cand, paths: resolveFileCandidates(cand.rawPath, this.workdir, home) }))
      .filter((item) => item.paths.length > 0);
    if (!resolved.length) {
      callback(undefined);
      return;
    }

    const allPaths: string[] = [];
    const seen = new Set<string>();
    let allCached = true;
    for (const item of resolved) {
      for (const p of item.paths) {
        if (!seen.has(p)) {
          seen.add(p);
          allPaths.push(p);
          if (this.hooks.fileLinks.peek(p) === undefined) allCached = false;
        }
      }
    }

    const buf = this.term.buffer.active;
    const nullCell = buf.getNullCell();
    const buildLinks = (lookup: (p: string) => FileStat | null | undefined): ILink[] | undefined => {
      const links: ILink[] = [];
      for (const { cand, paths } of resolved) {
        let hit: FileStat | null = null;
        for (const p of paths) {
          const st = lookup(p);
          if (st && !st.dir) {
            hit = st;
            break;
          }
        }
        if (!hit) continue;
        const sc = logical.cells[cand.start];
        const ec = logical.cells[cand.end - 1];
        if (!sc || !ec) continue;
        const endRow = buf.getLine(ec[0]);
        const endWidth = endRow ? (endRow.getCell(ec[1], nullCell)?.getWidth() || 1) : 1;
        const link: TerminalLink = { kind: "file", path: hit.path, line: cand.line };
        links.push({
          text: cand.text,
          range: {
            start: { x: sc[1] + 1, y: sc[0] + 1 },
            end: { x: ec[1] + endWidth, y: ec[0] + 1 },
          },
          activate: (e) => void this.activateFile(e),
          hover: () => this.setHoveredLink(link),
          leave: () => this.leaveLink(),
        });
      }
      return links.length ? links : undefined;
    };

    if (allCached) {
      callback(buildLinks((p) => this.hooks.fileLinks.peek(p)));
      return;
    }

    void this.hooks.fileLinks.resolve(allPaths).then((stats) => {
      // Never invoke a stale callback: xterm's Linkifier writes replies into
      // the active line's map without checking if the mouse moved to another row.
      if (seq !== this.linkProvideSeq || this.disposed) return;
      if (!stats) {
        callback(undefined);
        return;
      }
      const map = new Map<string, FileStat | null>();
      for (let i = 0; i < allPaths.length; i++) map.set(allPaths[i], stats[i] ?? null);
      callback(buildLinks((p) => map.get(p)));
    });
  }

  private get activeProfile() {
    return this.visible && !this.replaying && !this.disposed && this.state === "connected"
      && this.term.buffer.active.type === "alternate" ? this.selection.profile : null;
  }

  private get hasInputFocus() {
    return document.hasFocus() && document.activeElement === this.term.textarea;
  }

  private resetSelection() {
    this.selection.reset();
    this.copyKeyDown = false;
    this.pendingPaste = null;
  }

  private delegateMenu(e: MouseEvent) {
    return this.activeProfile?.appMenu && !e.shiftKey && !this.term.hasSelection()
      && this.term.modes.mouseTrackingMode !== "none";
  }

  private showMenu(e: MouseEvent) {
    e.preventDefault();
    if (this.activeProfile) {
      e.stopPropagation();
      this.term.focus();
      if (this.delegateMenu(e)) return;
    }
    this.hooks.onContextMenu({ x: e.clientX, y: e.clientY, link: this.hoveredLink });
  }

  /** Copy arbitrary text (e.g. a hovered link URL) to the system clipboard. */
  copyText(text: string) {
    if (text) void writeText(text).catch(() => {});
    this.term.focus();
  }

  /** Open a validated web link in the system browser. */
  openLinkUrl(uri: string) {
    const url = safeWebUrl(uri);
    if (url) void openUrl(url).catch(() => {});
    this.term.focus();
  }

  /** Clear scrollback and screen. */
  clear() {
    this.term.clear();
    this.dirty = true;
    this.term.focus();
  }

  get canCopy() {
    return this.term.hasSelection() || (!!this.activeProfile && this.selection.canCopy);
  }

  private writeSelection(text: string) {
    const profile = this.activeProfile;
    void writeText(text).then(
      () => { if (profile === this.activeProfile) this.hooks.notify("Copied selection"); },
      () => { if (profile === this.activeProfile) this.hooks.notify("Could not copy selection"); },
    );
  }

  /** A copy key must be ordered after mouse-up and other recent PTY input. */
  copy() {
    this.term.focus();
    const native = this.term.getSelection();
    if (!this.activeProfile) {
      if (native) void writeText(native).catch(() => {});
      return;
    }
    const action = this.selection.copy(native);
    if ("input" in action) {
      this.imeGuard.flush();
      this.onInput(action.input);
    } else if ("text" in action) this.writeSelection(action.text);
    else this.hooks.notify(action.error);
  }

  /** Paste text from the system clipboard. */
  paste(nativeText?: string) {
    this.term.focus();
    if (!this.ptyId || this.disposed || this.replaying) return;
    this.imeGuard.flush();
    if (this.deferInput(() => this.paste(nativeText), nativeText?.length ?? 0)) return;
    // A later key (notably Copy or Save) must not overtake the clipboard read.
    // Replacing the profile or PTY drops the queue, including the clipboard data.
    const queued: NonNullable<typeof this.pendingPaste> = { queue: [], size: 0, accepting: false };
    this.pendingPaste = queued;
    if (this.activeProfile) {
      this.term.clearSelection();
      this.selection.invalidate();
    }
    const clipboard = nativeText === undefined ? readText() : Promise.resolve(nativeText);
    void clipboard.then((text) => {
      if (this.pendingPaste !== queued) return;
      // Let xterm parse a queued exit or buffer switch before delivering input.
      this.display("", (parsed) => {
        if (this.pendingPaste !== queued) return;
        if (!queued.queue || !text || !parsed || !this.ptyId || !this.visible || this.replaying || !this.hasInputFocus) {
          this.pendingPaste = null;
          return;
        }
        // xterm synchronously emits one normalized, possibly bracketed onData.
        queued.accepting = true;
        try {
          this.term.paste(text);
        } finally {
          if (queued.accepting) this.pendingPaste = null; // no data emitted
        }
      });
    }, () => {
      if (this.pendingPaste !== queued) return;
      this.pendingPaste = null;
      this.hooks.notify("Could not paste clipboard");
    });
  }

  private deferInput(send: () => void, size: number): boolean {
    const pending = this.pendingPaste;
    if (!pending) return false;
    if (!pending.queue) return true;
    if (pending.queue.length >= 4096 || pending.size + size > (4 << 20)) {
      // Don't release a later Enter after dropping only part of the input.
      pending.queue = null;
      this.hooks.notify("Terminal input queue full");
    } else {
      pending.size += size;
      pending.queue.push(send);
    }
    return true;
  }

  get isSsh() {
    return this.target.kind === "ssh";
  }

  /** The shell is waiting at its prompt (nothing else owns the terminal). */
  get atPrompt(): boolean {
    if (!this.ptyId || this.disposed || this.state !== "connected" || this.replaying || this.pendingOutput
      || this.pendingPaste || this.imeGuard.busy || this.parsedRevision !== this.inputRevision) return false;
    if (!this.isSsh && !isWin && (!this.foregroundKnown || this.programRunning)) return false;
    const b = this.term.buffer.active;
    if (b.type !== "normal" || this.term.modes.mouseTrackingMode !== "none") return false;
    const y = b.baseY + b.cursorY;
    if (b.getLine(y)?.translateToString(true, b.cursorX) || b.getLine(y + 1)?.isWrapped) return false;
    return isIdlePrompt(this.cursorLine(true), isWin && !this.isSsh);
  }

  /** Type a command line at the prompt and run it. */
  runCommand(line: string) {
    if (!this.atPrompt || /[\x00-\x1f\x7f]/.test(line)) return false;
    this.onInput(line + "\r");
    this.term.focus();
    return true;
  }

  /** Put the terminal into `container` (opening xterm on first attach). */
  attach(container: HTMLElement) {
    if (this.el.parentElement !== container) container.appendChild(this.el);
    if (this.opened) return;
    this.term.open(this.el);
    this.opened = true;
    this.attachFileClicks();
    this.attachImeGuard();
    if (this.visible) this.enableWebgl();
    // Glyph metrics can change once the monospace font finishes loading.
    document.fonts?.ready.then(() => this.scheduleFit()).catch(() => {});
    this.scheduleFit();
  }

  /**
   * Wire `ImeInputGuard` around xterm's hidden textarea. Capture listeners on
   * `this.el` (strict ancestor of `textarea`) run before xterm's capture
   * listeners on `textarea`; bubble listeners on `textarea` run after them.
   */
  private attachImeGuard() {
    const ta = this.term.textarea;
    if (!ta) return;
    const g = this.imeGuard;
    const onKeyCapture = (e: KeyboardEvent) => {
      if (e.target === ta) g.beforeKey();
    };
    const onKeyBubble = (e: KeyboardEvent) => g.afterKey(e.defaultPrevented);
    const onInputCapture = (e: Event) => {
      if (e.target === ta) g.beforeInput();
    };
    const onInputBubble = (e: Event) => {
      if (this.term.options.screenReaderMode) return;
      g.afterInput(e as InputEvent);
    };
    this.el.addEventListener("keydown", onKeyCapture, true);
    this.el.addEventListener("keypress", onKeyCapture, true);
    this.el.addEventListener("input", onInputCapture, true);
    ta.addEventListener("keydown", onKeyBubble);
    ta.addEventListener("keypress", onKeyBubble);
    ta.addEventListener("keyup", () => g.onKeyUp());
    ta.addEventListener("input", onInputBubble);
    ta.addEventListener("compositionstart", () => g.onCompositionStart());
    ta.addEventListener("compositionend", () => g.onCompositionEnd());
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
      this.pendingPaste = null;
      this.invalidateLinks();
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

  private searchOptions(opts: { caseSensitive?: boolean; regex?: boolean }): ISearchOptions {
    const flags = { caseSensitive: !!opts.caseSensitive, regex: !!opts.regex };
    // addon-search updates lastSearchOptions before comparing them. Drop its
    // cached term on flag changes, but keep it for next/previous navigation.
    if (flags.caseSensitive !== this.searchFlags.caseSensitive || flags.regex !== this.searchFlags.regex) {
      this.clearSearch();
    }
    this.searchFlags = flags;
    return { ...flags, decorations: this.searchDecorations() };
  }

  findNext(term: string, opts: { caseSensitive?: boolean; regex?: boolean } = {}): boolean {
    if (!term) {
      this.search.clearDecorations();
      return false;
    }
    return this.search.findNext(term, this.searchOptions(opts));
  }

  findPrevious(term: string, opts: { caseSensitive?: boolean; regex?: boolean } = {}): boolean {
    if (!term) {
      this.search.clearDecorations();
      return false;
    }
    return this.search.findPrevious(term, this.searchOptions(opts));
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
    this.resetSelection();
    this.replaying = true;
    this.display(text);
    // Don't stack dividers across restarts when nothing happened in between
    // (only the divider and a fresh prompt or two since the last restore).
    const tail = text.replace(/\x1b\[[0-9;?]*[A-Za-z]/g, "").trimEnd().split(/\r?\n/).slice(-3);
    if (!tail.some((l) => l.includes(RESTORED_MARK))) {
      this.display("\r\n" + dim(`──────── ${RESTORED_MARK} ────────`) + "\r\n");
    }
    this.drainOutput();
  }

  /** A rejected write has no completion callback. Don't strand PTY credits,
   * replay suppression or the reconnect state machine if xterm refuses it. */
  private display(text: string, done?: (parsed: boolean) => void) {
    try {
      this.term.write(text, done && (() => done(true)));
    } catch (error) {
      console.error("Terminal write failed", error);
      done?.(false);
    }
  }

  private drainOutput() {
    // CAN aborts partial escapes. DECSC saves into the *active* buffer: on
    // normal it makes 1049l a no-op, on alternate it leaves 1049h's saved
    // normal cursor intact. DECSTR resets modes and margins, not scrollback.
    const id = ++this.drainId;
    this.replaying = true;
    this.display("\x18\x1b7\x1b[?1049;1000;1006;2026l\x1b[!p\x1b[?12;25h\x1b[0m", () => {
      if (id === this.drainId) this.replaying = false;
    });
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
    if (this.healthyTimer) clearTimeout(this.healthyTimer);
    if (this.ptyId) void api.ptyKill(this.ptyId).catch(() => {});
    this.tail = "";
    this.connectedAt = 0;
    this.setCmd(null);

    const gen = ++this.gen;
    this.resetSelection();
    if (gen > 1) this.drainOutput();
    // A webview reload reuses terminal ids and restarts generation counters.
    const ptyId = `${this.id}-${crypto.getRandomValues(new Uint32Array(4)).join("-")}`;
    this.foregroundKnown = false;
    this.parsedRevision = -1;
    this.pendingOutput = 0;
    this.imeGuard.dispose();
    this.ptyId = ptyId;
    this.sentSize = "";
    this.programRunning = false;
    this.setState("connecting");
    if (this.isSsh && this.lostBefore) this.display(dim(`[connecting…]`) + "\r\n");

    const ch = new Channel<PtyEvent>();
    let credit = 0;
    ch.onmessage = (ev) => {
      if (gen !== this.gen || this.ptyId !== ptyId) return;
      if (ev.type === "data") {
        // Output already queued before a keystroke cannot be its echo.
        const revision = this.inputRevision;
        this.pendingOutput++;
        this.display(ev.data, (parsed) => {
          if (gen !== this.gen) return;
          this.pendingOutput--;
          credit += ev.bytes ?? 0;
          if (credit && (!this.pendingOutput || credit >= 64 * 1024)) {
            // A lost acknowledgement permanently shrinks the window. Close a
            // broken transport rather than leaving a silent, frozen terminal.
            void api.ptyAck(ptyId, credit).catch(() => {
              if (this.disposed || this.ptyId !== ptyId) return;
              void api.ptyKill(ptyId).catch(() => {});
              this.onExit(-1);
            });
            credit = 0;
          }
          this.dirty = true;
          this.parsedRevision = parsed ? revision : -1;
          if (!this.pendingOutput && this.ptyId === ptyId && (this.isSsh || isWin)) this.schedulePromptCheck();
        });
        if (this.isSsh) this.tail = (this.tail + ev.data).slice(-2048);
        if (this.state === "connecting") {
          this.connectedAt = Date.now();
          this.setState("connected");
          if (this.isSsh) {
            this.healthyTimer = setTimeout(() => {
              if (gen === this.gen && this.state === "connected") this.hooks.onHealthy();
            }, HEALTHY_AFTER);
          }
        }
      } else if (ev.type === "cwd") {
        this.setWorkdir(ev.path);
      } else if (ev.type === "foreground") {
        this.foregroundKnown = true;
        this.programRunning = ev.busy;
        if (!this.isSsh) this.hooks.onProc(ev.name);
      } else {
        this.onExit(ev.code);
      }
    };
    try {
      const { cols, rows } = this.term;
      await api.ptySpawn(ptyId, this.target, cols, rows, this.workdir, ch);
      if (gen !== this.gen) {
        void api.ptyKill(ptyId).catch(() => {});
        return;
      }
      if (!this.ptyId) return;
      this.sentSize = `${cols}x${rows}`;
      // The view may have been resized while the process was starting.
      this.fitNow();
    } catch (e) {
      if (gen !== this.gen) return;
      this.display("\r\n" + warn(`[failed to start: ${e}]`) + "\r\n");
      this.onExit(-1);
    }
  }

  private onExit(code: number) {
    if (this.disposed || !this.ptyId) return;
    this.ptyId = null;
    this.imeGuard.dispose();
    this.resetSelection();
    this.programRunning = false;
    if (this.healthyTimer) clearTimeout(this.healthyTimer);
    const uptime = this.connectedAt ? Date.now() - this.connectedAt : 0;
    this.connectedAt = 0;
    this.setCmd(null);
    if (!this.isSsh) this.hooks.onProc(null);
    // Return to the normal buffer before writing the only manual retry prompt.
    this.drainOutput();

    // ssh exits with 255 on connection errors / dropped connections; any
    // other code is the remote shell's own exit status (user typed `exit`).
    if (this.isSsh && code === 255) {
      const error = lastErrorLine(this.tail);
      this.lostBefore = true;
      this.display("\r\n" + warn(`[connection lost${error ? `: ${error}` : ""}]`) + "\r\n");
      // The host's reconnect schedule (shared by its tabs) decides when to retry.
      this.setState("reconnecting");
      if (this.hooks.onConnLost(error, uptime > HEALTHY_AFTER) === "failed") {
        this.writeExitPrompt(`stopped after ${MAX_HOST_FAILURES} retries`);
      }
    } else {
      const what = this.isSsh ? "session closed" : "process exited";
      this.display("\r\n");
      this.writeExitPrompt(`${what} with code ${code}`);
      this.setState("exited");
    }
    this.dirty = true;
  }

  private writeExitPrompt(reason: string) {
    const action = this.isSsh ? "reconnect" : "restart";
    this.display(`[${reason} — press Enter to ${action}]\r\n`, () => this.term.scrollToBottom());
  }

  /** Reconnect / restart right away. */
  retryNow() {
    void this.connect();
  }

  private onInput(d: string) {
    if (this.replaying) return;
    if (this.state === "connected" || this.state === "connecting") {
      // Include IME, native paste and navigation, not just mapped shortcuts.
      if (this.selection.profile?.editKeys && !this.selection.profile.copyKey && d !== "\x13" && !d.startsWith("\x1b[<")) {
        this.selection.invalidate();
      }
      const paste = this.pendingPaste;
      if (paste?.accepting) paste.accepting = false;
      else if (this.deferInput(() => this.onInput(d), d.length)) return;
      if (d.includes("\r")) this.trackSubmit();
      const sent = this.sendInput(d);
      // An Enter queued behind a rejected paste could run a partial command.
      if (paste) void sent.then((ok) => {
        if (this.pendingPaste !== paste) return;
        this.pendingPaste = null;
        if (ok && paste.queue && this.hasInputFocus) {
          for (const send of paste.queue) send();
        }
      });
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

  /** Inspect only complete logical lines inside a small window. A suffix
   * of a long wrapped line must never be mistaken for a fresh prompt. */
  private cursorLine(before = false): string {
    const b = this.term.buffer.active;
    let y = b.baseY + b.cursorY;
    const rows: string[] = [];
    let remaining = 2048;
    while (y >= 0 && rows.length < 16) {
      const line = b.getLine(y--);
      if (!line) break;
      const end = before && !rows.length ? b.cursorX : line.length;
      if (end > remaining) break;
      const text = line.translateToString(!before, 0, end);
      remaining -= text.length;
      if (remaining < 0) break;
      rows.push(text);
      if (!line.isWrapped) return rows.reverse().join("");
    }
    return "";
  }

  /** Enter at a shell prompt over ssh: remember which command started. */
  private trackSubmit() {
    if (!this.isSsh || this.cmd || this.term.buffer.active.type !== "normal") return;
    const parsed = parseSubmittedLine(this.cursorLine());
    if (!parsed) return;
    this.cmdPrompt = parsed.prompt;
    this.setCmd(parsed.name);
  }

  private schedulePromptCheck() {
    if (this.promptTimer) clearTimeout(this.promptTimer);
    this.promptTimer = setTimeout(() => {
      const b = this.term.buffer.active;
      if (b.type !== "normal") return;
      const before = this.cursorLine(true);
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
    this.imeGuard.flush();
    if (this.deferInput(() => this.onBinary(d), d.length)) return;
    this.sendInput(Array.from(d, (c) => c.charCodeAt(0) & 0xff));
  }

  private async sendInput(data: string | number[]) {
    const id = this.ptyId;
    if (!id) return false;
    this.inputRevision++;
    try {
      if (typeof data === "string") await api.ptyWrite(id, data);
      else await api.ptyWriteBinary(id, data);
      return true;
    } catch (e) {
      if (this.ptyId === id && !this.disposed) this.hooks.notify(String(e));
      return false;
    }
  }

  /** Window capture must defer only shortcuts targeting this terminal's input. */
  ownsShortcut(e: KeyboardEvent): boolean {
    return e.target === this.term.textarea && !!this.activeProfile && this.selection.shortcut(e) !== null;
  }

  private onKey(e: KeyboardEvent): boolean {
    if (e.type === "keyup" || e.type === "keydown") this.copyKeyDown = false;
    if (this.activeProfile) {
      const action = this.selection.shortcut(e);
      if (action !== null) {
        e.preventDefault();
        if (e.type !== "keydown") return false;
        if (action === "copy") {
          this.copyKeyDown = true;
          if (!e.repeat) this.copy();
        } else if (action === "paste") {
          if (!e.repeat) this.paste();
        } else if (action) {
          this.term.input(action); // xterm clears any native selection on user input
        }
        return false;
      }
    }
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
        if (this.activeProfile) this.term.input(seq);
        else {
          this.imeGuard.flush();
          this.term.scrollToBottom();
          this.onInput(seq);
        }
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
    this.resetSelection();
    this.gen++;
    for (const t of [this.healthyTimer, this.resizeTimer, this.cmdTimer, this.promptTimer]) if (t) clearTimeout(t);
    if (this.ptyId) void api.ptyKill(this.ptyId).catch(() => {});
    this.leaveLink();
    this.imeGuard.dispose();
    this.disableWebgl();
    this.resizeObs.disconnect();
    this.term.dispose();
    this.el.remove();
  }
}
