import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api, type HostEntry, type TunnelDef, type TunnelStatus, type PtyTarget } from "./api";
import { TermSession, historyKey, type ConnState, type StateDetail } from "./terminal";
import { applyTheme, loadTheme, nextTheme, watchTheme, type ThemeChoice } from "./theme";
import { dirLabel } from "./command";
import { loadFontSize, saveFontSize, stepFontSize } from "./fontsize";
import {
  findGroupNeighbor,
  findGroupOfTab,
  listGroupIds,
  moveTab,
  normalizeHostLayout,
  removeTabFromLayout,
  setSplitRatio,
  splitGroupWithNewTab,
  type DropZone,
  type LayoutNode,
  type NavDir,
  type SplitDir,
  type TabGroup,
  type TreePath,
} from "./layout";

export const LOCAL = "@local";
export const TUNNELS_TAB = "@tunnels";
const LAYOUT_KEY = "session.json";

export interface TabInfo {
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
  /** Extra state info, e.g. exit code. */
  detail?: StateDetail;
}

/** Per-host reconnect state, shared by all of the host's tabs. */
export interface HostConn {
  /** retrying: waiting for / running the next attempt. failed: gave up, waits for the user. */
  state: "retrying" | "failed";
  failures: number;
  /** When the next attempt fires (ms epoch); unset while an attempt runs. */
  retryAt?: number;
  /** ssh's last error message. */
  error?: string;
}

/** Delay before reconnect attempt n (seconds); after the last one we stop. */
export const HOST_RETRY_DELAYS = [1, 3, 5, 10, 20, 30];
export const MAX_HOST_FAILURES = HOST_RETRY_DELAYS.length;

export const SIDEBAR_DEFAULT = 272;
export const SIDEBAR_MIN = 190;
export const SIDEBAR_MAX = 440;

export function clampSidebarWidth(w: number): number {
  if (!Number.isFinite(w)) return SIDEBAR_DEFAULT;
  return Math.max(SIDEBAR_MIN, Math.min(SIDEBAR_MAX, Math.round(w)));
}

export interface TabDrag {
  tabId: string;
  fromGroupId: string;
  x: number;
  y: number;
  targetGroupId: string | null;
  zone: DropZone | null;
  insertIndex: number | null;
}

interface SavedLayout {
  selected: string;
  /** User's drag-and-drop order of ssh hosts (names). */
  hostOrder?: string[];
  sidebarCollapsed?: boolean;
  sidebarWidth?: number;
  tabs: { id: string; host: string; title: string; workdir?: string }[];
  activeByHost?: Record<string, string>;
  layoutByHost?: Record<string, LayoutNode>;
  groups?: Record<string, TabGroup>;
  activeGroupByHost?: Record<string, string>;
  tunnelsOpen?: boolean;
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
  if (k === "BracketRight") return "nextTab";
  if (k === "BracketLeft") return "prevTab";
  const m = /^Digit([0-9])$/.exec(k);
  if (m) return `tab${Number(m[1])}`;
  return null;
}

function newId() {
  return "tab-" + Date.now().toString(36) + Math.random().toString(36).slice(2, 7);
}

function newGroupId() {
  return "grp-" + Date.now().toString(36) + Math.random().toString(36).slice(2, 7);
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
  tabs = $state<TabInfo[]>([]);
  /** VS Code–style tab groups and split layout trees per host. */
  groups = $state<Record<string, TabGroup>>({});
  layoutByHost = $state<Record<string, LayoutNode>>({});
  activeGroupByHost = $state<Record<string, string>>({});
  tunnelsOpen = $state(false);
  /** Active pointer drag of a tab (null = not dragging). */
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
  ready = $state(false);
  theme = $state<ThemeChoice>(loadTheme());
  /** Terminal font size (px), shared by all tabs. */
  fontSize = $state(loadFontSize());

  /** Non-reactive: xterm instances keyed by tab id. */
  sessions = new Map<string, TermSession>();

  hostTabs = $derived(this.tabs.filter((t) => t.host === this.selected));
  currentLayout = $derived<LayoutNode | null>(this.layoutByHost[this.selected] ?? null);
  isSplit = $derived(this.currentLayout?.type === "split");
  activeGroupId = $derived.by(() => {
    const gid = this.activeGroupByHost[this.selected];
    if (gid && this.groups[gid]) return gid;
    return listGroupIds(this.currentLayout)[0] ?? "";
  });
  active = $derived(
    this.tunnelsOpen ? TUNNELS_TAB : (this.groups[this.activeGroupId]?.activeTabId ?? TUNNELS_TAB),
  );
  /** All tab ids currently visible on screen (one per split group on the selected host). */
  visibleTabIds = $derived.by(() => {
    const out = new Set<string>();
    if (this.tunnelsOpen) return out;
    for (const gid of listGroupIds(this.currentLayout)) {
      const tid = this.groups[gid]?.activeTabId;
      if (tid) out.add(tid);
    }
    return out;
  });

  /** Hosts from ssh config, plus any host that still has tabs or tunnels. */
  allHosts = $derived.by(() => {
    const names = new Set(this.hosts.map((h) => h.name));
    const extra: HostEntry[] = [];
    for (const n of [...this.tabs.map((t) => t.host), ...this.tunnels.map((t) => t.host)]) {
      if (n && n !== LOCAL && !names.has(n)) {
        names.add(n);
        extra.push({ name: n, hostname: null, user: null, port: null, proxy_jump: null });
      }
    }
    return [...this.hosts, ...extra];
  });

  private layoutTimer: ReturnType<typeof setTimeout> | null = null;

  async init() {
    this.platform = await api.platform().catch(() => "linux");
    document.documentElement.dataset.platform = this.platform;

    await Promise.all([this.reloadHosts(), this.reloadTunnels()]);

    void listen<TunnelStatus>("tunnel-status", (e) => {
      this.statuses[e.payload.id] = e.payload;
    });
    // After wake-up or when the network returns, retry failing hosts now,
    // including ones that had given up.
    void listen<number>("system-resumed", () => this.retryAllHosts());
    window.addEventListener("online", () => this.retryAllHosts());

    // Shells from a previous page load (webview reload) are unreachable now.
    await api.ptyKillAll().catch(() => {});
    await this.restoreLayout();

    watchTheme(() => {
      for (const s of this.sessions.values()) s.refreshTheme();
    });

    void getCurrentWindow().onCloseRequested(async (e) => {
      e.preventDefault();
      await this.saveAll();
      if (this.tunnels.some((t) => t.enabled)) {
        await getCurrentWindow().hide().catch(() => {});
      } else {
        await getCurrentWindow().destroy().catch(() => {});
      }
    });
    setInterval(() => void this.saveHistories(), 15_000);
    this.ready = true;
  }

  async reloadHosts() {
    this.hosts = await api.listHosts().catch(() => []);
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

  openSearch() {
    if (this.active === TUNNELS_TAB) return;
    this.quickSwitchOpen = false;
    this.searchOpen = true;
  }

  closeSearch() {
    this.searchOpen = false;
    this.sessions.get(this.active)?.clearSearch();
    this.sessions.get(this.active)?.focus();
  }

  openQuickSwitch() {
    this.quickSwitchOpen = !this.quickSwitchOpen;
  }

  closeQuickSwitch() {
    this.quickSwitchOpen = false;
    if (this.active !== TUNNELS_TAB) this.sessions.get(this.active)?.focus();
  }

  async reloadTunnels() {
    const snap = await api.tunnelsGet();
    this.tunnels = snap.defs;
    const st: Record<string, TunnelStatus> = {};
    for (const s of snap.statuses) st[s.id] = s;
    this.statuses = st;
  }

  // ------------------------------------------------------------------ tabs

  private target(host: string): PtyTarget {
    return host === LOCAL ? { kind: "local" } : { kind: "ssh", host };
  }

  private makeSession(tab: TabInfo): TermSession {
    const s = new TermSession(tab.id, this.target(tab.host), {
      onState: (state, detail) => {
        const t = this.tabs.find((x) => x.id === tab.id);
        if (t) {
          t.state = state;
          t.detail = detail;
        }
      },
      onTitle: (title) => {
        const t = this.tabs.find((x) => x.id === tab.id);
        if (t && title.trim()) {
          t.title = cleanTitle(title);
          this.persistLayout();
        }
      },
      onProc: (name) => {
        const t = this.tabs.find((x) => x.id === tab.id);
        if (t) t.proc = name;
      },
      onCwd: (cwd) => {
        const t = this.tabs.find((x) => x.id === tab.id);
        if (t) t.cwd = cwd;
      },
      onWorkdir: (dir) => {
        const t = this.tabs.find((x) => x.id === tab.id);
        if (t) {
          t.workdir = dir;
          this.persistLayout();
        }
      },
      onConnLost: (error, healthy) => this.hostLost(tab.host, error, healthy),
      onHealthy: () => this.hostHealthy(tab.host),
      requestRetry: () => this.reconnectHost(tab.host),
      isAppShortcut: (e) => matchShortcut(e) !== null,
    }, this.fontSize);
    s.workdir = tab.workdir ?? null;
    this.sessions.set(tab.id, s);
    return s;
  }

  defaultTitle(host: string) {
    return host === LOCAL ? "local" : host;
  }

  newTab(host = this.selected, targetGroupId?: string, workdir?: string) {
    const tab: TabInfo = {
      id: newId(),
      host,
      title: this.defaultTitle(host),
      workdir,
      state: "connecting",
    };
    const s = this.makeSession(tab);
    this.tabs.push(tab);

    const hostLayout = this.layoutByHost[host];
    const hostGroupIds = listGroupIds(hostLayout);
    let gid =
      targetGroupId && hostGroupIds.includes(targetGroupId)
        ? targetGroupId
        : this.activeGroupByHost[host] && hostGroupIds.includes(this.activeGroupByHost[host])
          ? this.activeGroupByHost[host]
          : hostGroupIds[0];

    if (!gid || !this.groups[gid]) {
      gid = newGroupId();
      this.groups = { ...this.groups, [gid]: { id: gid, tabIds: [tab.id], activeTabId: tab.id } };
      this.layoutByHost = { ...this.layoutByHost, [host]: { type: "group", groupId: gid } };
    } else {
      const g = this.groups[gid];
      this.groups = {
        ...this.groups,
        [gid]: { ...g, tabIds: [...g.tabIds, tab.id], activeTabId: tab.id },
      };
    }

    this.activeGroupByHost = { ...this.activeGroupByHost, [host]: gid };
    this.tunnelsOpen = false;
    if (this.selected !== host) this.selected = host;
    void s.connect();
    this.persistLayout();
  }

  /** Split the target (or active) group in `dir` with a fresh terminal inheriting workdir. */
  splitTab(dir: SplitDir, targetGroupId?: string) {
    const host = this.selected;
    const layout = this.layoutByHost[host];
    const gid = targetGroupId ?? this.activeGroupId;
    if (!layout || !gid || !this.groups[gid]) {
      this.newTab(host);
      return;
    }
    const curTabId = this.groups[gid].activeTabId;
    const curWorkdir = this.sessions.get(curTabId)?.workdir ?? this.tabs.find((t) => t.id === curTabId)?.workdir;

    const tab: TabInfo = {
      id: newId(),
      host,
      title: this.defaultTitle(host),
      workdir: curWorkdir ?? undefined,
      state: "connecting",
    };
    const s = this.makeSession(tab);
    this.tabs.push(tab);

    const newGid = newGroupId();
    const res = splitGroupWithNewTab(layout, this.groups, gid, newGid, tab.id, dir);
    this.layoutByHost = { ...this.layoutByHost, [host]: res.layout };
    this.groups = res.groups;
    this.activeGroupByHost = { ...this.activeGroupByHost, [host]: newGid };
    this.tunnelsOpen = false;
    void s.connect();
    this.persistLayout();
  }

  closeTab(id: string) {
    const idx = this.tabs.findIndex((t) => t.id === id);
    if (idx < 0) return;
    const tab = this.tabs[idx];
    this.sessions.get(id)?.dispose();
    this.sessions.delete(id);
    void api.storeRemove(historyKey(id)).catch(() => {});
    this.tabs.splice(idx, 1);

    const layout = this.layoutByHost[tab.host];
    if (layout) {
      const res = removeTabFromLayout(layout, this.groups, id);
      this.groups = res.groups;
      if (res.layout) {
        this.layoutByHost = { ...this.layoutByHost, [tab.host]: res.layout };
        if (res.nextActiveGroupId && !this.groups[this.activeGroupByHost[tab.host]]) {
          this.activeGroupByHost = { ...this.activeGroupByHost, [tab.host]: res.nextActiveGroupId };
        }
      } else {
        const nextLayouts = { ...this.layoutByHost };
        delete nextLayouts[tab.host];
        this.layoutByHost = nextLayouts;
        const nextActive = { ...this.activeGroupByHost };
        delete nextActive[tab.host];
        this.activeGroupByHost = nextActive;
        if (this.selected === tab.host) this.tunnelsOpen = true;
      }
    }

    if (!this.tabs.some((t) => t.host === tab.host)) {
      const timer = this.hostTimers.get(tab.host);
      if (timer) clearTimeout(timer);
      this.hostTimers.delete(tab.host);
      delete this.hostConn[tab.host];
    }
    this.persistLayout();
  }

  activate(id: string, groupId?: string) {
    if (id === TUNNELS_TAB) {
      this.tunnelsOpen = true;
      this.persistLayout();
      return;
    }
    this.tunnelsOpen = false;
    const tab = this.tabs.find((t) => t.id === id);
    if (tab && tab.host !== this.selected) this.selected = tab.host;
    const gid = groupId ?? findGroupOfTab(this.groups, id);
    if (gid && this.groups[gid]) {
      this.groups = { ...this.groups, [gid]: { ...this.groups[gid], activeTabId: id } };
      this.activeGroupByHost = { ...this.activeGroupByHost, [this.selected]: gid };
    }
    this.persistLayout();
  }

  focusGroup(groupId: string) {
    const g = this.groups[groupId];
    if (!g) return;
    this.tunnelsOpen = false;
    this.activeGroupByHost = { ...this.activeGroupByHost, [this.selected]: groupId };
    this.persistLayout();
  }

  focusGroupDirection(dir: NavDir) {
    if (!this.currentLayout || !this.activeGroupId) return;
    const next = findGroupNeighbor(this.currentLayout, this.activeGroupId, dir);
    if (!next) return;
    this.focusGroup(next);
    const tid = this.groups[next]?.activeTabId;
    if (tid) this.sessions.get(tid)?.focus();
  }

  setSplitRatio(path: TreePath, ratio: number) {
    const layout = this.layoutByHost[this.selected];
    if (!layout) return;
    this.layoutByHost = { ...this.layoutByHost, [this.selected]: setSplitRatio(layout, path, ratio) };
    this.persistLayout();
  }

  moveTabByDrop(
    tabId: string,
    fromGroupId: string,
    targetGroupId: string,
    zone: DropZone,
    insertIndex?: number | null,
  ) {
    const layout = this.layoutByHost[this.selected];
    if (!layout) return;
    const res = moveTab(layout, this.groups, tabId, fromGroupId, targetGroupId, zone, newGroupId(), insertIndex);
    this.layoutByHost = { ...this.layoutByHost, [this.selected]: res.layout };
    this.groups = res.groups;
    this.activeGroupByHost = { ...this.activeGroupByHost, [this.selected]: res.activeGroupId };
    this.tunnelsOpen = false;
    this.persistLayout();
  }

  selectHost(host: string) {
    this.selected = host;
    this.tunnelsOpen = false;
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

  /** Ordered ids in the active group's tab strip (tunnels tab first). */
  private strip() {
    const g = this.groups[this.activeGroupId];
    return [TUNNELS_TAB, ...(g ? g.tabIds : this.hostTabs.map((t) => t.id))];
  }

  runShortcut(s: Shortcut) {
    const strip = this.strip();
    const cur = strip.indexOf(this.active);
    switch (s) {
      case "newTab":
        return this.newTab();
      case "closeTab":
        if (this.active !== TUNNELS_TAB) this.closeTab(this.active);
        return;
      case "splitH":
        return this.splitTab("h");
      case "splitV":
        return this.splitTab("v");
      case "focusLeft":
        return this.focusGroupDirection("left");
      case "focusRight":
        return this.focusGroupDirection("right");
      case "focusUp":
        return this.focusGroupDirection("up");
      case "focusDown":
        return this.focusGroupDirection("down");
      case "find":
        return this.openSearch();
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
    const prev = this.hostConn[host];
    const c: HostConn = prev ? { ...prev } : { state: "retrying", failures: 0 };
    if (error) c.error = error;
    if (this.hostTimers.has(host) || c.state === "failed") {
      this.hostConn[host] = c; // this round is already scheduled, or we gave up
      return;
    }
    // A connection that had been working dropped: start counting afresh.
    if (healthy) c.failures = 0;
    c.failures++;
    if (c.failures > MAX_HOST_FAILURES) {
      c.state = "failed";
      c.retryAt = undefined;
    } else {
      const delay = HOST_RETRY_DELAYS[c.failures - 1] * 1000;
      c.state = "retrying";
      c.retryAt = Date.now() + delay;
      this.hostTimers.set(
        host,
        setTimeout(() => {
          this.hostTimers.delete(host);
          this.runAttempt(host);
        }, delay),
      );
    }
    this.hostConn[host] = c;
  }

  /** Reconnect every waiting tab of `host` (one attempt round). */
  private runAttempt(host: string) {
    const c = this.hostConn[host];
    if (c) this.hostConn[host] = { ...c, retryAt: undefined };
    for (const t of this.tabs) {
      if (t.host === host && t.state === "reconnecting") void this.sessions.get(t.id)?.connect();
    }
  }

  /** User asked to reconnect now: reset the failure count and try. */
  reconnectHost(host: string) {
    const timer = this.hostTimers.get(host);
    if (timer) clearTimeout(timer);
    this.hostTimers.delete(host);
    const c = this.hostConn[host];
    if (c) this.hostConn[host] = { state: "retrying", failures: 0, error: c.error };
    this.runAttempt(host);
  }

  private retryAllHosts() {
    for (const host of Object.keys(this.hostConn)) this.reconnectHost(host);
  }

  /** A connection to `host` has stayed up: the host is fine again. */
  private hostHealthy(host: string) {
    if (!this.hostConn[host]) return;
    const timer = this.hostTimers.get(host);
    if (timer) clearTimeout(timer);
    this.hostTimers.delete(host);
    delete this.hostConn[host];
    // Tabs that were still waiting can follow now.
    for (const t of this.tabs) {
      if (t.host === host && t.state === "reconnecting") void this.sessions.get(t.id)?.connect();
    }
  }

  /**
   * Label for a tab, VS Code style: the running command (local: the
   * foreground process, e.g. "zsh" when idle). Idle ssh tabs show the
   * prompt's directory; otherwise the shell's title / host name.
   */
  tabLabel(t: TabInfo) {
    if (t.proc) return t.proc;
    if (t.cwd) return dirLabel(t.cwd);
    return t.title;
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

  async saveTunnel(def: TunnelDef) {
    const saved = await api.tunnelUpsert($state.snapshot(def) as TunnelDef);
    await this.reloadTunnels();
    return saved;
  }

  async deleteTunnel(id: string) {
    await api.tunnelDelete(id);
    await this.reloadTunnels();
  }

  async setTunnelEnabled(id: string, enabled: boolean) {
    const t = this.tunnels.find((x) => x.id === id);
    if (t) t.enabled = enabled;
    await api.tunnelSetEnabled(id, enabled);
  }

  // --------------------------------------------------------- persistence

  persistLayout() {
    if (this.layoutTimer) clearTimeout(this.layoutTimer);
    this.layoutTimer = setTimeout(() => void this.writeLayout(), 300);
  }

  private async writeLayout() {
    const layout: SavedLayout = {
      selected: this.selected,
      hostOrder: $state.snapshot(this.hostOrder),
      sidebarCollapsed: this.sidebarCollapsed,
      sidebarWidth: this.sidebarWidth,
      tabs: this.tabs.map(({ id, host, title, workdir }) => ({ id, host, title, workdir })),
      layoutByHost: $state.snapshot(this.layoutByHost),
      groups: $state.snapshot(this.groups),
      activeGroupByHost: $state.snapshot(this.activeGroupByHost),
      tunnelsOpen: this.tunnelsOpen,
    };
    await api.storeWrite(LAYOUT_KEY, JSON.stringify(layout)).catch(() => {});
  }

  private async restoreLayout() {
    let layout: SavedLayout | null = null;
    try {
      const raw = await api.storeRead(LAYOUT_KEY);
      layout = raw ? JSON.parse(raw) : null;
    } catch {
      layout = null;
    }
    if (!layout || !Array.isArray(layout.tabs)) {
      this.newTab(LOCAL);
      return;
    }
    this.hostOrder = Array.isArray(layout.hostOrder) ? layout.hostOrder : [];
    this.sidebarCollapsed = Boolean(layout.sidebarCollapsed);
    if (typeof layout.sidebarWidth === "number") {
      this.sidebarWidth = clampSidebarWidth(layout.sidebarWidth);
    }
    this.selected = layout.selected || LOCAL;

    const histories = await Promise.all(
      layout.tabs.map((t) => api.storeRead(historyKey(t.id)).catch(() => null)),
    );
    layout.tabs.forEach((saved, i) => {
      const tab: TabInfo = { ...saved, state: "connecting" };
      const s = this.makeSession(tab);
      if (histories[i]) s.restoreHistory(histories[i]!);
      this.tabs.push(tab);
      void s.connect();
    });

    // Reconcile per-host split trees (also migrates legacy session.json seamlessly).
    const nextLayouts: Record<string, LayoutNode> = {};
    const nextGroups: Record<string, TabGroup> = {};
    const nextActiveGroup: Record<string, string> = {};
    const hosts = [...new Set(this.tabs.map((t) => t.host))];
    for (const host of hosts) {
      const hostTabIds = this.tabs.filter((t) => t.host === host).map((t) => t.id);
      const norm = normalizeHostLayout(
        hostTabIds,
        layout.layoutByHost?.[host],
        layout.groups,
        layout.activeByHost?.[host],
        newGroupId,
      );
      if (norm) {
        nextLayouts[host] = norm.layout;
        Object.assign(nextGroups, norm.groups);
        const savedGid = layout.activeGroupByHost?.[host];
        nextActiveGroup[host] = savedGid && norm.groups[savedGid] ? savedGid : listGroupIds(norm.layout)[0];
      }
    }
    this.layoutByHost = nextLayouts;
    this.groups = nextGroups;
    this.activeGroupByHost = nextActiveGroup;
    this.tunnelsOpen =
      typeof layout.tunnelsOpen === "boolean"
        ? layout.tunnelsOpen
        : layout.activeByHost?.[this.selected] === TUNNELS_TAB;

    if (!this.tabs.some((t) => t.host === this.selected)) this.selectHost(this.selected);
  }

  async saveHistories(all = false) {
    const jobs: Promise<unknown>[] = [];
    for (const [id, s] of this.sessions) {
      if (!all && !s.dirty) continue;
      s.dirty = false;
      jobs.push(api.storeWrite(historyKey(id), s.serialize()).catch(() => {}));
    }
    await Promise.all(jobs);
  }

  async saveAll() {
    if (this.layoutTimer) clearTimeout(this.layoutTimer);
    await Promise.all([this.writeLayout(), this.saveHistories(true)]);
  }
}

export const app = new AppState();
