import { tick } from "svelte";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api, type HostEntry, type TunnelDef, type TunnelStatus, type PtyTarget } from "./api";
import { TermSession, historyKey, type ConnState } from "./terminal";
import { applyTheme, loadTheme, nextTheme, watchTheme, type ThemeChoice } from "./theme";
import { dirLabel } from "./command";
import { loadFontSize, saveFontSize, stepFontSize } from "./fontsize";
import { moveWithinGroup } from "./order";
import { SessionStore } from "./persistence";
import {
  findNeighbor,
  insertBeside,
  listPanes,
  removePane,
  restoreSession,
  setSplitRatio,
  TUNNELS_TAB,
  type DropZone,
  type LayoutNode,
  type NavDir,
  type SavedTab,
  type SavedTerm,
  type SplitDir,
  type StoredSession,
  type TreePath,
} from "./layout";
import { IconAlert, problemCount } from "./alert";
import { files as filesApi } from "./api";
import { errText, FilesState, type SavedFiles } from "./files.svelte";
import { FileStatCache, type TerminalLink } from "./filelinks";
import { cdCommand, parentPath, relativeTo, resolveWorkdir } from "./paths";
import {
  HOST_RETRY_DELAYS,
  MAX_HOST_FAILURES,
  onHostLost,
  onManualReconnect,
  shouldWakeRetry,
  type HostConn,
} from "./reconnect";

export { HOST_RETRY_DELAYS, MAX_HOST_FAILURES, TUNNELS_TAB, type HostConn };
export const LOCAL = "@local";
const LAYOUT_KEY = "session.json";

/** A tab in the top bar: one terminal, or several split panes. */
export type TabInfo = SavedTab;

/** One terminal (a pane of some tab). */
export interface TermInfo {
  id: string;
  host: string;
  /** Title set by the shell (OSC 0/2), or the host name. */
  title: string;
  /** Running command / foreground process name, VS Code style. */
  proc?: string | null;
  /** ssh tabs: directory from the latest prompt (idle title). */
  cwd?: string;
  /** Shell's working directory, saved so a restored tab starts there. */
  workdir?: string;
  state: ConnState;
  /** Validated link under the pointer, shown in the tab bar. */
  hoveredLink?: TerminalLink | null;
}

export const SIDEBAR_DEFAULT = 272;
export const SIDEBAR_MIN = 190;
export const SIDEBAR_MAX = 440;

export function clampSidebarWidth(w: number): number {
  if (!Number.isFinite(w)) return SIDEBAR_DEFAULT;
  return Math.max(SIDEBAR_MIN, Math.min(SIDEBAR_MAX, Math.round(w)));
}

/** A tab being dragged: reordered within the bar, or dropped on a pane's edge to join that tab. */
export interface TabDrag {
  tabId: string;
  x: number;
  y: number;
  /** Bar slot it would move to (null: not over the bar). */
  insertIndex: number | null;
  /** Pane of the active tab it would be put beside, and on which side. */
  pane: string | null;
  zone: DropZone | null;
}

export interface TerminalContextMenu {
  termId: string;
  x: number;
  y: number;
  link: TerminalLink | null;
}

export interface MenuItem {
  id: string;
  label: string;
  icon: string;
  shortcut?: string;
  disabled?: boolean;
  /** Draw a separator above this item. */
  sep?: boolean;
  run: () => void;
}

/** Context menu with given items (file browser). */
export interface ItemsContextMenu {
  x: number;
  y: number;
  title?: string;
  items: MenuItem[];
}

interface SavedLayout {
  selected: string;
  /** User's drag-and-drop order of ssh hosts (names). */
  hostOrder?: string[];
  sidebarCollapsed?: boolean;
  sidebarWidth?: number;
  /** File panel width and per-host folders. */
  files?: SavedFiles;
  terms: SavedTerm[];
  tabs: SavedTab[];
  activeByHost: Record<string, string>;
}

export type Shortcut =
  | "newTab"
  | "closeTab"
  | "nextTab"
  | "prevTab"
  | "splitH"
  | "splitV"
  | "focusLeft"
  | "focusRight"
  | "focusUp"
  | "focusDown"
  | "find"
  | "toggleSidebar"
  | "quickSwitch"
  | "zoomIn"
  | "zoomOut"
  | "zoomReset"
  | "toggleFiles"
  | "findFile"
  | "syncFiles"
  | `tab${number}`;

const isMac = navigator.userAgent.includes("Mac");

/** App shortcuts: Cmd+<key> on macOS, Ctrl+Shift+<key> elsewhere (so plain
 *  Ctrl+W/T/B still reach the shell). Ctrl+Tab cycles tabs everywhere.
 *  Font size, as in VS Code: Cmd/Ctrl + `=` / `-` / `0` (Shift allowed, so
 *  Ctrl++ works on layouts where + needs Shift). */
export function matchShortcut(e: KeyboardEvent): Shortcut | null {
  if (e.ctrlKey && e.key === "Tab") return e.shiftKey ? "prevTab" : "nextTab";
  const zoomMod = isMac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
  if (zoomMod && !e.altKey) {
    if (e.code === "Equal" || e.code === "NumpadAdd") return "zoomIn";
    if (e.code === "Minus" || e.code === "NumpadSubtract") return "zoomOut";
    if (e.code === "Digit0" || e.code === "Numpad0") return "zoomReset";
  }
  const mod = isMac ? e.metaKey && !e.ctrlKey : e.ctrlKey && e.shiftKey && !e.metaKey;
  if (mod && e.altKey) {
    if (e.key === "ArrowLeft") return "focusLeft";
    if (e.key === "ArrowRight") return "focusRight";
    if (e.key === "ArrowUp") return "focusUp";
    if (e.key === "ArrowDown") return "focusDown";
  }
  if (isMac && e.metaKey && e.shiftKey && !e.ctrlKey && !e.altKey && e.code === "KeyD") {
    return "splitV";
  }
  if (!mod || e.altKey || (isMac && e.shiftKey)) return null;
  const k = e.code;
  if (k === "KeyT") return "newTab";
  if (k === "KeyW") return "closeTab";
  if (k === "KeyD") return "splitH";
  if (!isMac && k === "KeyE") return "splitV";
  if (k === "KeyF") return "find";
  if (k === "KeyB") return "toggleSidebar";
  if (k === "KeyK") return "quickSwitch";
  if (k === "KeyO") return "toggleFiles";
  if (k === "KeyP") return "findFile";
  if (k === "KeyJ") return "syncFiles";
  if (k === "BracketRight") return "nextTab";
  if (k === "BracketLeft") return "prevTab";
  const m = /^Digit([0-9])$/.exec(k);
  if (m) return `tab${Number(m[1])}`;
  return null;
}

function newId() {
  return "tab-" + Date.now().toString(36) + Math.random().toString(36).slice(2, 7);
}

function cleanTitle(t: string) {
  t = t.trim();
  return t.length > 48 ? t.slice(0, 47) + "…" : t;
}

class AppState {
  platform = $state("linux");
  hosts = $state<HostEntry[]>([]);
  selected = $state(LOCAL);
  /** Saved sidebar order of ssh hosts; unlisted hosts follow in config order. */
  hostOrder = $state<string[]>([]);
  /** Top-bar tabs of all hosts, in bar order. */
  tabs = $state<TabInfo[]>([]);
  /** All terminals (panes of the tabs). */
  terms = $state<TermInfo[]>([]);
  /** Active tab per host (a tab id, or TUNNELS_TAB). */
  activeByHost = $state<Record<string, string>>({});
  /** Pointer drag of a tab (null = not dragging). */
  tabDrag = $state<TabDrag | null>(null);
  tunnels = $state<TunnelDef[]>([]);
  statuses = $state<Record<string, TunnelStatus>>({});
  /** Hosts whose ssh connections are failing (absent = fine). */
  hostConn = $state<Record<string, HostConn>>({});
  private hostTimers = new Map<string, ReturnType<typeof setTimeout>>();

  /** Tunnel being edited in the modal (null = closed). */
  editing = $state<TunnelDef | null>(null);
  /** Sidebar layout state (persisted in session.json). */
  sidebarCollapsed = $state(false);
  sidebarWidth = $state(SIDEBAR_DEFAULT);
  /** Floating in-terminal search bar. */
  searchOpen = $state(false);
  /** Quick switcher modal (Mod+K). */
  quickSwitchOpen = $state(false);
  /** Glass right-click context menu for a terminal pane (null = closed). */
  contextMenu = $state<TerminalContextMenu | ItemsContextMenu | null>(null);
  /** File browser (right panel), viewer and transfers. */
  files = new FilesState(() => this.persistLayout());
  /** Short message shown at the bottom (e.g. why syncing failed). */
  toast = $state<string | null>(null);
  private toastTimer: ReturnType<typeof setTimeout> | null = null;
  ready = $state(false);
  theme = $state<ThemeChoice>(loadTheme());
  /** Terminal font size (px), shared by all tabs. */
  fontSize = $state(loadFontSize());

  /** Non-reactive: xterm instances keyed by terminal id. */
  sessions = new Map<string, TermSession>();
  /** Non-reactive: per-host stat cache for terminal file links. */
  private fileStatCaches = new Map<string, FileStatCache>();

  hostTabs = $derived(this.tabs.filter((t) => t.host === this.selected));
  /** Active tab id of the selected host, or TUNNELS_TAB. */
  active = $derived(this.activeByHost[this.selected] ?? TUNNELS_TAB);
  activeTab = $derived(this.tabs.find((t) => t.id === this.active && t.host === this.selected) ?? null);
  /** The terminal that has the keyboard: the active tab's focused pane. */
  focused = $derived(this.activeTab?.focus ?? null);
  /** Terminals on screen: the active tab's panes. */
  visible = $derived(new Set(this.activeTab ? listPanes(this.activeTab.layout) : []));
  /** Gave-up persistent commands and hosts; shown on the app icon. */
  problems = $derived(problemCount(this.tunnels, this.statuses, this.hostConn));

  /** Hosts from ssh config, plus any host that still has tabs or tunnels. */
  allHosts = $derived.by(() => {
    const names = new Set(this.hosts.map((h) => h.name));
    const extra: HostEntry[] = [];
    for (const n of [...this.terms.map((t) => t.host), ...this.tunnels.map((t) => t.host)]) {
      if (n && n !== LOCAL && !names.has(n)) {
        names.add(n);
        extra.push({ name: n, hostname: null, user: null, port: null, proxy_jump: null });
      }
    }
    return [...this.hosts, ...extra];
  });

  private layoutTimer: ReturnType<typeof setTimeout> | null = null;
  private store = new SessionStore(api, (msg, e) => this.showToast(`${msg}: ${errText(e)}`));
  private tunnelUpdates: Promise<unknown> = Promise.resolve();
  private restoring = new Map<string, TermSession>();

  async init() {
    this.platform = await api.platform().catch(() => "linux");
    document.documentElement.dataset.platform = this.platform;

    // Subscribe before taking the snapshot. Newer events may arrive while it is in flight.
    await listen<TunnelStatus>("tunnel-status", ({ payload: status }) => {
      if (!this.statuses[status.id] || this.statuses[status.id].revision <= status.revision) {
        this.statuses[status.id] = status;
      }
    }).catch((e) => this.showToast(errText(e)));
    await Promise.all([this.reloadHosts(), this.reloadTunnels().catch((e) => this.showToast(errText(e)))]);
    // After wake-up or when the network returns, fire any pending retry
    // backoff immediately (hosts that already gave up stay stopped for the user).
    void listen<number>("system-resumed", () => this.retryAllHosts());
    window.addEventListener("online", () => this.retryAllHosts());

    // Shells from a previous page load (webview reload) are unreachable now.
    await api.ptyKillAll().catch(() => {});
    await this.restoreLayout();

    watchTheme(() => {
      for (const s of this.sessions.values()) s.refreshTheme();
    });

    await getCurrentWindow().onCloseRequested(async (e) => {
      e.preventDefault();
      await this.tunnelUpdates;
      await this.saveAll();
      if (this.tunnels.some((t) => t.enabled) && !(await api.quitRequested())) {
        await getCurrentWindow().hide().catch((e) => this.showToast(errText(e)));
      } else {
        await getCurrentWindow().destroy().catch((e) => this.showToast(errText(e)));
      }
    }).catch((e) => this.showToast(errText(e)));
    setInterval(() => void this.saveHistories(), 15_000);
    const alert = new IconAlert(this.platform);
    $effect.root(() => {
      $effect(() => alert.update(this.problems));
    });
    this.ready = true;
    if (this.layoutTimer) this.persistLayout();
  }

  async reloadHosts() {
    try {
      this.hosts = await api.listHosts();
      for (const c of this.fileStatCaches.values()) c.clear();
    } catch (e) {
      this.showToast(errText(e));
    }
  }

  async openSshConfig() {
    await api.openSshConfig().catch(() => {});
  }

  toggleSidebar() {
    this.sidebarCollapsed = !this.sidebarCollapsed;
    this.persistLayout();
  }

  setSidebarWidth(w: number) {
    this.sidebarWidth = clampSidebarWidth(w);
    this.persistLayout();
  }

  closeContextMenu() {
    this.contextMenu = null;
  }

  showToast(msg: string) {
    this.toast = msg;
    if (this.toastTimer) clearTimeout(this.toastTimer);
    this.toastTimer = setTimeout(() => (this.toast = null), 4000);
  }

  // --------------------------------------------------------- file browser

  /** Working directory of the selected host's focused terminal, if any. */
  focusedWorkdir(): string | null {
    const id = this.focused;
    if (!id) return null;
    // TermSession is not reactive; onWorkdir mirrors updates into TermInfo.
    return this.term(id)?.workdir ?? null;
  }

  /** Show / hide the file panel; showing it is what connects to the host. */
  toggleFiles(open = !this.files.open) {
    this.files.open = open;
    if (open) {
      this.fileStatCaches.get(this.selected)?.resetError();
      void this.files.of(this.selected).start(this.focusedWorkdir());
    }
  }

  /** Per-host stat cache for terminal file-link resolution. */
  private statCache(host: string): FileStatCache {
    let c = this.fileStatCaches.get(host);
    if (!c) {
      c = new FileStatCache((paths) => filesApi.statMany(host, paths));
      this.fileStatCaches.set(host, c);
    }
    return c;
  }

  /** Open the file panel on `host`, ensure `filePath` is expanded, select and scroll to it. */
  async revealInFiles(host: string, filePath: string) {
    const dir = parentPath(filePath);
    if (!dir) return;
    if (this.selected !== host) this.selected = host;
    this.files.open = true;
    const f = this.files.of(host);
    this.fileStatCaches.get(host)?.resetError();
    await f.start(dir);
    if (f.error) return;
    f.view = "files";
    f.setQuery("");
    if (f.root && relativeTo(f.root, dir) !== null) {
      // Expand and load every folder along the path from root down to `dir`.
      const chain: string[] = [];
      let cur: string | null = dir;
      while (cur && cur !== f.root) {
        chain.push(cur);
        cur = parentPath(cur);
      }
      chain.reverse();
      const nextOpen = new Set(f.openDirs);
      for (const d of chain) nextOpen.add(d);
      f.openDirs = nextOpen;
      await Promise.all(chain.map((d) => (f.listings[d]?.listing ? Promise.resolve(true) : f.loadDir(d))));
      this.persistLayout();
    } else {
      await f.setRoot(dir);
    }
    f.select(filePath, "single", [filePath]);
    this.files.revealTarget = { host, path: filePath, seq: (this.files.revealTarget?.seq ?? 0) + 1 };
  }

  /** Point the file panel at the focused terminal's directory. */
  async syncFilesToTerminal() {
    const host = this.selected;
    const f = this.files.of(host);
    const dir = this.focusedWorkdir();
    if (!this.files.open) this.toggleFiles(true);
    await f.start(dir);
    if (f.error) return;
    if (!dir) {
      this.showToast("The terminal's directory is not known yet");
      return;
    }
    try {
      const home = f.home ?? (await filesApi.home(host));
      f.home = home;
      const abs = resolveWorkdir(dir, home);
      const st = abs ? await filesApi.stat(host, abs) : null;
      if (!st?.dir) {
        this.showToast(`Cannot find the terminal's directory (${dir})`);
        return;
      }
      f.view = "files";
      await f.setRoot(st.path, { refresh: true });
    } catch (e) {
      this.showToast(errText(e));
    }
  }

  /** Type `cd <dir>` into the focused terminal of the host (at its prompt). */
  cdInTerminal(host: string, dir: string) {
    const id = this.focused;
    const s = id ? this.sessions.get(id) : undefined;
    if (!s || this.term(id!)?.host !== host) {
      this.showToast("No terminal of this host is focused");
      return;
    }
    const pwsh = host === LOCAL && this.platform === "windows";
    if (!s.runCommand(cdCommand(dir, pwsh))) this.showToast("The terminal is busy (not at a prompt)");
  }

  // Restore keyboard focus to the topmost remaining surface, never to a
  // covered terminal. Recheck after Svelte has mounted/unmounted the overlay.
  restoreFocus() {
    void tick().then(() => {
      if (!this.ready || this.editing || this.quickSwitchOpen || this.contextMenu) return;
      if (this.files.viewer) document.querySelector<HTMLElement>(".viewer")?.focus();
      else if (this.searchOpen) document.querySelector<HTMLInputElement>(".search-bar input")?.focus();
      else if (this.focused) this.sessions.get(this.focused)?.focus();
    });
  }

  openSearch() {
    if (!this.focused) return;
    this.quickSwitchOpen = false;
    this.searchOpen = true;
    this.restoreFocus();
  }

  closeSearch() {
    this.searchOpen = false;
    const s = this.focused ? this.sessions.get(this.focused) : undefined;
    s?.clearSearch();
    this.restoreFocus();
  }

  openQuickSwitch() {
    if (this.quickSwitchOpen) this.closeQuickSwitch();
    else this.quickSwitchOpen = true;
  }

  closeQuickSwitch() {
    this.quickSwitchOpen = false;
    this.restoreFocus();
  }

  async reloadTunnels() {
    const snap = await api.tunnelsGet();
    this.tunnels = snap.defs;
    const st: Record<string, TunnelStatus> = {};
    for (const s of snap.statuses) {
      const current = this.statuses[s.id];
      st[s.id] = current && current.revision > s.revision ? current : s;
    }
    this.statuses = st;
  }

  // ------------------------------------------------------------------ tabs

  private target(host: string): PtyTarget {
    return host === LOCAL ? { kind: "local" } : { kind: "ssh", host };
  }

  private makeSession(term: TermInfo): TermSession {
    const find = () => this.terms.find((x) => x.id === term.id);
    const s = new TermSession(term.id, this.target(term.host), {
      onState: (state) => {
        const t = find();
        if (!t) return;
        t.state = state;
        if (state === "exited") this.clearUnusedRetry(term.host);
      },
      onLinkHover: (link) => {
        const t = find();
        if (t) t.hoveredLink = link;
      },
      onTitle: (title) => {
        const t = find();
        if (t && title.trim()) {
          t.title = cleanTitle(title);
          this.persistLayout();
        }
      },
      onProc: (name) => {
        const t = find();
        if (t) t.proc = name;
      },
      onCwd: (cwd) => {
        const t = find();
        if (t) t.cwd = cwd;
      },
      onWorkdir: (dir) => {
        const t = find();
        if (t) {
          t.workdir = dir;
          this.persistLayout();
        }
      },
      onConnLost: (error, healthy) => this.hostLost(term.host, error, healthy),
      onHealthy: () => this.hostHealthy(term.host),
      requestRetry: () => this.reconnectHost(term.host),
      isAppShortcut: (e) => matchShortcut(e) !== null,
      notify: (message) => this.showToast(message),
      onContextMenu: (req) => {
        this.contextMenu = { termId: term.id, ...req };
      },
      fileLinks: {
        peek: (p) => this.statCache(term.host).peek(p),
        resolve: (paths) => this.statCache(term.host).resolve(paths),
        home: () => this.files.hosts[term.host]?.home ?? null,
        openFile: (path, line) => this.files.openViewer({ host: term.host, path, line }),
      },
    }, this.fontSize);
    s.workdir = term.workdir ?? null;
    this.sessions.set(term.id, s);
    return s;
  }

  defaultTitle(host: string) {
    return host === LOCAL ? "local" : host;
  }

  /** Start a terminal (not yet placed in any tab). */
  private newTerm(host: string, workdir?: string): string {
    const term: TermInfo = { id: newId(), host, title: this.defaultTitle(host), workdir, state: "connecting" };
    const s = this.makeSession(term);
    this.terms.push(term);
    void s.connect();
    return term.id;
  }

  newTab(host = this.selected) {
    this.newTabIn(host);
  }

  /** New tab whose shell starts in `workdir` (absolute or `~/…`). */
  newTabIn(host: string, workdir?: string) {
    const id = this.newTerm(host, workdir);
    const tab: TabInfo = { id: newId(), host, layout: { type: "pane", id }, focus: id };
    this.tabs.push(tab);
    this.activeByHost[host] = tab.id;
    if (this.selected !== host) this.selected = host;
    this.persistLayout();
  }

  /** Split the focused pane of the active tab; the new shell starts in its directory. */
  splitTab(dir: SplitDir) {
    const tab = this.activeTab;
    if (!tab) return this.newTab();
    const cur = tab.focus;
    const workdir = this.sessions.get(cur)?.workdir ?? this.terms.find((t) => t.id === cur)?.workdir;
    const id = this.newTerm(tab.host, workdir ?? undefined);
    tab.layout = insertBeside(tab.layout, cur, { type: "pane", id }, dir === "h" ? "right" : "bottom");
    tab.focus = id;
    this.persistLayout();
  }

  private disposeTerm(id: string) {
    if (this.contextMenu && "termId" in this.contextMenu && this.contextMenu.termId === id) this.contextMenu = null;
    this.sessions.get(id)?.dispose();
    this.sessions.delete(id);
    this.restoring.delete(id);
    void this.store.save(historyKey(id), null);
    const idx = this.terms.findIndex((t) => t.id === id);
    if (idx < 0) return;
    const host = this.terms[idx].host;
    this.terms.splice(idx, 1);
    this.clearUnusedRetry(host);
  }

  private clearUnusedRetry(host: string) {
    const c = this.hostConn[host];
    if (!c) return;
    const pending = this.hostTimers.has(host) || c.state === "failed";
    // In-flight attempts temporarily leave `reconnecting` until they settle.
    if (!this.terms.some((t) => t.host === host && (t.state === "reconnecting" || (!pending && t.state !== "exited")))) {
      const timer = this.hostTimers.get(host);
      if (timer) clearTimeout(timer);
      this.hostTimers.delete(host);
      delete this.hostConn[host];
    }
  }

  /** Remove a tab from the bar; its neighbour (or the persistent commands tab) becomes active. */
  private dropTab(tab: TabInfo) {
    const siblings = this.tabs.filter((t) => t.host === tab.host);
    const pos = siblings.indexOf(tab);
    this.tabs.splice(this.tabs.indexOf(tab), 1);
    if (this.activeByHost[tab.host] === tab.id) {
      const next = siblings[pos + 1] ?? siblings[pos - 1];
      this.activeByHost[tab.host] = next ? next.id : TUNNELS_TAB;
    }
  }

  /** Close a tab and every pane in it. */
  closeTab(id: string) {
    const tab = this.tabs.find((t) => t.id === id);
    if (!tab) return;
    for (const pane of listPanes(tab.layout)) this.disposeTerm(pane);
    this.dropTab(tab);
    this.persistLayout();
  }

  /** Close one pane; its tab goes when its last pane does. */
  closePane(id: string) {
    const tab = this.tabs.find((t) => listPanes(t.layout).includes(id));
    if (!tab) return;
    const panes = listPanes(tab.layout);
    const layout = removePane(tab.layout, id);
    this.disposeTerm(id);
    if (!layout) {
      this.dropTab(tab);
    } else {
      tab.layout = layout;
      if (tab.focus === id) {
        const i = panes.indexOf(id);
        tab.focus = panes[i + 1] ?? panes[i - 1];
      }
    }
    this.persistLayout();
  }

  activate(id: string) {
    const tab = this.tabs.find((t) => t.id === id);
    if (tab) this.selected = tab.host;
    else if (id !== TUNNELS_TAB) return;
    this.activeByHost[this.selected] = id;
    this.persistLayout();
  }

  focusPane(id: string) {
    const tab = this.activeTab;
    if (!tab || tab.focus === id || !listPanes(tab.layout).includes(id)) return;
    tab.focus = id;
    this.persistLayout();
  }

  private focusDirection(dir: NavDir) {
    const tab = this.activeTab;
    if (!tab) return;
    const next = findNeighbor(tab.layout, tab.focus, dir);
    if (!next) return;
    this.focusPane(next);
    this.restoreFocus();
  }

  setSplitRatio(path: TreePath, ratio: number) {
    const tab = this.activeTab;
    if (!tab) return;
    tab.layout = setSplitRatio(tab.layout, path, ratio);
    this.persistLayout();
  }

  /** Drag-reorder: move tab `id` to slot `to` among the selected host's tabs. */
  moveTab(id: string, to: number) {
    const ids = this.tabs.map((t) => t.id);
    const group = this.hostTabs.map((t) => t.id);
    const order = moveWithinGroup(ids, group, group.indexOf(id), to);
    if (order === ids) return;
    const byId = new Map(this.tabs.map((t) => [t.id, t]));
    this.tabs = order.map((x) => byId.get(x)!);
    this.persistLayout();
  }

  /** Drop tab `id` onto the `zone` edge of pane `target` in the active tab: its panes join that tab. */
  mergeTab(id: string, target: string, zone: DropZone) {
    const src = this.tabs.find((t) => t.id === id);
    const dst = this.activeTab;
    if (!src || !dst || src === dst || src.host !== dst.host) return;
    // Closing or switching panes mid-drag can invalidate the hit test.
    const layout = insertBeside(dst.layout, target, src.layout, zone);
    if (layout === dst.layout) return;
    dst.layout = layout;
    dst.focus = src.focus;
    this.tabs.splice(this.tabs.indexOf(src), 1);
    this.persistLayout();
  }

  selectHost(host: string) {
    this.selected = host;
    if (!this.tabs.some((t) => t.host === host)) this.newTab(host);
    this.persistLayout();
  }

  cycleTheme() {
    this.theme = nextTheme(this.theme);
    applyTheme(this.theme);
  }

  zoom(dir: 1 | -1 | 0) {
    this.fontSize = stepFontSize(this.fontSize, dir);
    saveFontSize(this.fontSize);
    for (const s of this.sessions.values()) s.setFontSize(this.fontSize);
  }

  setHostOrder(order: string[]) {
    this.hostOrder = order;
    this.persistLayout();
  }

  runShortcut(s: Shortcut) {
    const strip = [TUNNELS_TAB, ...this.hostTabs.map((t) => t.id)];
    const cur = strip.indexOf(this.active);
    switch (s) {
      case "newTab":
        return this.newTab();
      case "closeTab":
        if (this.files.viewer) {
          this.files.closeViewer();
          return;
        }
        if (this.focused) this.closePane(this.focused);
        return;
      case "splitH":
        return this.splitTab("h");
      case "splitV":
        return this.splitTab("v");
      case "focusLeft":
        return this.focusDirection("left");
      case "focusRight":
        return this.focusDirection("right");
      case "focusUp":
        return this.focusDirection("up");
      case "focusDown":
        return this.focusDirection("down");
      case "find":
        if (this.files.viewer) {
          this.files.viewerFind++;
          return;
        }
        return this.openSearch();
      case "toggleFiles":
        return this.toggleFiles();
      case "findFile": {
        this.toggleFiles(true);
        const f = this.files.of(this.selected);
        f.view = "files";
        this.files.focusFind++;
        return;
      }
      case "syncFiles":
        return void this.syncFilesToTerminal();
      case "toggleSidebar":
        return this.toggleSidebar();
      case "quickSwitch":
        return this.openQuickSwitch();
      case "nextTab":
        return this.activate(strip[(cur + 1) % strip.length]);
      case "prevTab":
        return this.activate(strip[(cur - 1 + strip.length) % strip.length]);
      case "zoomIn":
        return this.zoom(1);
      case "zoomOut":
        return this.zoom(-1);
      case "zoomReset":
        return this.zoom(0);
      default: {
        const n = Number(s.slice(3));
        // 1..8 → that tab (1 = tunnels), 9 → last tab
        const target = n === 9 ? strip[strip.length - 1] : strip[n - 1];
        if (target) this.activate(target);
      }
    }
  }

  // ------------------------------------------------- host reconnection

  /**
   * An ssh connection to `host` failed or dropped. All of the host's waiting
   * tabs share one retry schedule: a failure starts the next round (counted
   * once, however many tabs failed), and after MAX_HOST_FAILURES we stop and
   * wait for the user.
   */
  private hostLost(host: string, error: string, healthy: boolean) {
    const { conn, delayMs } = onHostLost(
      this.hostConn[host],
      error,
      healthy,
      this.hostTimers.has(host),
    );
    if (delayMs !== null) {
      this.hostTimers.set(
        host,
        setTimeout(() => {
          this.hostTimers.delete(host);
          this.runAttempt(host);
        }, delayMs),
      );
    }
    this.hostConn[host] = conn;
    return conn.state;
  }

  /** Reconnect every waiting terminal of `host` (one attempt round). */
  private runAttempt(host: string) {
    const c = this.hostConn[host];
    if (c) this.hostConn[host] = { ...c, retryAt: undefined };
    for (const t of this.terms) {
      if (t.host === host && t.state === "reconnecting") void this.sessions.get(t.id)?.connect();
    }
  }

  /** User asked to reconnect now: reset the failure count and try. */
  reconnectHost(host: string) {
    const timer = this.hostTimers.get(host);
    if (timer) clearTimeout(timer);
    this.hostTimers.delete(host);
    const next = onManualReconnect(this.hostConn[host]);
    if (next) this.hostConn[host] = next;
    this.runAttempt(host);
  }

  private retryAllHosts() {
    for (const c of this.fileStatCaches.values()) c.clear();
    // Only wake hosts still waiting on a backoff timer: never revive hosts that
    // already gave up, and never reset the failure count (otherwise repeated
    // wake / online events loop forever in the background).
    for (const host of Object.keys(this.hostConn)) {
      if (!shouldWakeRetry(this.hostConn[host], this.hostTimers.has(host))) continue;
      clearTimeout(this.hostTimers.get(host)!);
      this.hostTimers.delete(host);
      this.runAttempt(host);
    }
    if (this.files.open && this.files.hosts[this.selected]?.error) {
      void this.files.hosts[this.selected].retry(this.focusedWorkdir());
    }
  }

  /** A connection to `host` has stayed up: the host is fine again. */
  private hostHealthy(host: string) {
    if (!this.hostConn[host]) return;
    const timer = this.hostTimers.get(host);
    if (timer) clearTimeout(timer);
    this.hostTimers.delete(host);
    delete this.hostConn[host];
    // Terminals that were still waiting can follow now.
    for (const t of this.terms) {
      if (t.host === host && t.state === "reconnecting") void this.sessions.get(t.id)?.connect();
    }
    if (this.files.open && this.selected === host && this.files.hosts[host]?.error) {
      void this.files.hosts[host].retry(this.focusedWorkdir());
    }
  }

  /**
   * Label for a terminal, VS Code style: the running command (local: the
   * foreground process, e.g. "zsh" when idle). Idle ssh terminals show the
   * prompt's directory; otherwise the shell's title / host name.
   */
  termLabel(t: TermInfo) {
    if (t.proc) return t.proc;
    if (t.cwd) return dirLabel(t.cwd);
    return t.title;
  }

  term(id: string) {
    return this.terms.find((t) => t.id === id);
  }

  /** A tab is labelled by its focused pane. */
  tabTerm(tab: TabInfo) {
    return this.term(tab.focus);
  }

  tabLabel(tab: TabInfo) {
    const t = this.tabTerm(tab);
    return t ? this.termLabel(t) : "";
  }

  /** Dot state of a tab: the worst of its panes. */
  tabState(tab: TabInfo): string {
    const states: string[] = listPanes(tab.layout).map((id) => {
      const t = this.term(id);
      if (!t) return "exited";
      return t.state === "reconnecting" && this.hostConn[t.host]?.state === "failed" ? "error" : t.state;
    });
    for (const s of ["error", "reconnecting", "exited", "connecting"]) if (states.includes(s)) return s;
    return "connected";
  }

  // ------------------------------------------------------------- tunnels

  tunnelsFor(host: string) {
    return this.tunnels.filter((t) => t.host === host);
  }

  /** Aggregate tunnel health for the sidebar dot. */
  hostTunnelHealth(host: string): "ok" | "warn" | "error" | null {
    const key = host === LOCAL ? "" : host; // host-less commands belong to this computer
    const enabled = this.tunnels.filter((t) => t.host === key && t.enabled);
    if (!enabled.length) return null;
    const states = enabled.map((t) => this.statuses[t.id]?.state ?? "stopped");
    if (states.includes("error")) return "error";
    if (states.some((s) => s !== "running")) return "warn";
    return "ok";
  }

  // The native command handlers run on workers; keep fast consecutive UI
  // changes ordered and reconcile optimistic switches even on save failure.
  private updateTunnels<T>(change: () => Promise<T>) {
    const job = this.tunnelUpdates.then(async () => {
      try {
        return await change();
      } finally {
        await this.reloadTunnels().catch((e) => this.showToast(errText(e)));
      }
    });
    this.tunnelUpdates = job.catch(() => {});
    return job;
  }

  saveTunnel(def: TunnelDef) {
    const snapshot = $state.snapshot(def) as TunnelDef;
    return this.updateTunnels(() => api.tunnelUpsert(snapshot));
  }

  deleteTunnel(id: string) {
    return this.updateTunnels(() => api.tunnelDelete(id)).catch((e) => this.showToast(errText(e)));
  }

  setTunnelEnabled(id: string, enabled: boolean) {
    const t = this.tunnels.find((x) => x.id === id);
    if (t) t.enabled = enabled;
    return this.updateTunnels(() => api.tunnelSetEnabled(id, enabled)).catch((e) => this.showToast(errText(e)));
  }

  // --------------------------------------------------------- persistence

  persistLayout() {
    if (this.layoutTimer) clearTimeout(this.layoutTimer);
    this.layoutTimer = setTimeout(() => {
      // Restoring one pane can already produce a new title while the rest of
      // the layout is still loading. Never persist a partial list of panes.
      if (!this.ready) return;
      this.layoutTimer = null;
      void this.writeLayout();
    }, 300);
  }

  private async writeLayout() {
    const layout: SavedLayout = {
      selected: this.selected,
      hostOrder: $state.snapshot(this.hostOrder),
      sidebarCollapsed: this.sidebarCollapsed,
      sidebarWidth: this.sidebarWidth,
      files: this.files.snapshot(),
      terms: this.terms.map(({ id, host, title, workdir }) => ({ id, host, title, workdir })),
      tabs: $state.snapshot(this.tabs),
      activeByHost: $state.snapshot(this.activeByHost),
    };
    await this.store.save(LAYOUT_KEY, JSON.stringify(layout));
  }

  private async restoreLayout() {
    const layout = await this.store.read(LAYOUT_KEY, (raw) => {
      const saved: StoredSession & Partial<SavedLayout> = JSON.parse(raw);
      if (!saved || !Array.isArray(saved.tabs)) throw new Error("Invalid session layout");
      return saved;
    });
    if (!layout) {
      this.newTab(LOCAL);
      return;
    }
    this.hostOrder = Array.isArray(layout.hostOrder) ? layout.hostOrder : [];
    this.sidebarCollapsed = Boolean(layout.sidebarCollapsed);
    if (typeof layout.sidebarWidth === "number") {
      this.sidebarWidth = clampSidebarWidth(layout.sidebarWidth);
    }
    this.files.restore(layout.files);
    this.selected = layout.selected || LOCAL;

    const saved = restoreSession(layout);
    this.tabs = saved.tabs;
    this.activeByHost = saved.activeByHost;
    // Fetch the visible panes first and bound simultaneous history reads and
    // spawns. Keep the stored tab order independent of connection timing.
    const visible = this.visible;
    const ordered = saved.terms.sort((a, b) => Number(visible.has(b.id)) - Number(visible.has(a.id)));
    for (let i = 0; i < ordered.length; i += 4) {
      const batch = ordered.slice(i, i + 4);
      const histories = await Promise.all(batch.map(({ id }) => this.store.read(historyKey(id), (text) => text)));
      batch.forEach(({ id, host, title, workdir }, j) => {
        const term: TermInfo = { id, host, title, workdir, state: "connecting" };
        const session = this.makeSession(term);
        if (histories[j]) session.restoreHistory(histories[j]!);
        this.terms.push(term);
        if (visible.has(id)) void session.connect();
        else this.restoring.set(id, session);
      });
    }
    // Do not keep the UI inert while ssh -G runs for background tabs.
    const worker = async () => {
      for (const [id, session] of this.restoring) {
        this.restoring.delete(id);
        await session.connect();
      }
    };
    for (let i = 0; i < 4; i++) void worker();
    if (!this.activeByHost[this.selected]) this.selectHost(this.selected);
  }

  // If the user activates a tab while background restores are still queued,
  // start its shell now, before the pane can accept input.
  showSession(id: string, visible: boolean) {
    const session = this.sessions.get(id);
    if (!session) return;
    if (visible && this.restoring.delete(id)) void session.connect();
    session.setVisible(visible);
  }

  async saveHistories(all = false) {
    const jobs: Promise<void>[] = [];
    for (const [id, s] of this.sessions) {
      if (!all && !s.dirty) continue;
      const text = s.serialize();
      s.dirty = false;
      jobs.push(this.store.save(historyKey(id), text, () => { s.dirty = true; }));
    }
    await Promise.all(jobs);
  }

  async saveAll() {
    if (this.layoutTimer) clearTimeout(this.layoutTimer);
    await Promise.all([this.writeLayout(), this.saveHistories(true), this.store.flush()]);
  }
}

export const app = new AppState();
