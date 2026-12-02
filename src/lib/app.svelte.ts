import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api, type HostEntry, type TunnelDef, type TunnelStatus, type PtyTarget } from "./api";
import { TermSession, historyKey, type ConnState, type StateDetail } from "./terminal";
import { applyTheme, loadTheme, nextTheme, watchTheme, type ThemeChoice } from "./theme";
import { dirLabel } from "./command";
import { loadFontSize, saveFontSize, stepFontSize } from "./fontsize";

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

interface SavedLayout {
  selected: string;
  /** User's drag-and-drop order of ssh hosts (names). */
  hostOrder?: string[];
  tabs: { id: string; host: string; title: string; workdir?: string }[];
  activeByHost: Record<string, string>;
}

export type Shortcut =
  | "newTab"
  | "closeTab"
  | "nextTab"
  | "prevTab"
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
  if (!mod || e.altKey) return null;
  const k = e.code;
  if (k === "KeyT") return "newTab";
  if (k === "KeyW") return "closeTab";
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
  tabs = $state<TabInfo[]>([]);
  activeByHost = $state<Record<string, string>>({});
  tunnels = $state<TunnelDef[]>([]);
  statuses = $state<Record<string, TunnelStatus>>({});
  /** Hosts whose ssh connections are failing (absent = fine). */
  hostConn = $state<Record<string, HostConn>>({});
  private hostTimers = new Map<string, ReturnType<typeof setTimeout>>();

  /** Tunnel being edited in the modal (null = closed). */
  editing = $state<TunnelDef | null>(null);
  ready = $state(false);
  theme = $state<ThemeChoice>(loadTheme());
  /** Terminal font size (px), shared by all tabs. */
  fontSize = $state(loadFontSize());

  /** Non-reactive: xterm instances keyed by tab id. */
  sessions = new Map<string, TermSession>();

  hostTabs = $derived(this.tabs.filter((t) => t.host === this.selected));
  active = $derived(this.activeByHost[this.selected] ?? TUNNELS_TAB);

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

    void getCurrentWindow().onCloseRequested(async () => {
      await this.saveAll();
    });
    setInterval(() => void this.saveHistories(), 15_000);
    this.ready = true;
  }

  async reloadHosts() {
    this.hosts = await api.listHosts().catch(() => []);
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

  newTab(host = this.selected) {
    const tab: TabInfo = { id: newId(), host, title: this.defaultTitle(host), state: "connecting" };
    const s = this.makeSession(tab);
    this.tabs.push(tab);
    this.activeByHost[host] = tab.id;
    if (this.selected !== host) this.selected = host;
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
    const siblings = this.tabs.filter((t) => t.host === tab.host);
    const pos = siblings.findIndex((t) => t.id === id);
    this.tabs.splice(idx, 1);
    if (!this.tabs.some((t) => t.host === tab.host)) {
      const timer = this.hostTimers.get(tab.host);
      if (timer) clearTimeout(timer);
      this.hostTimers.delete(tab.host);
      delete this.hostConn[tab.host];
    }
    if (this.activeByHost[tab.host] === id) {
      const next = siblings[pos + 1] ?? siblings[pos - 1];
      this.activeByHost[tab.host] = next && next.id !== id ? next.id : TUNNELS_TAB;
    }
    this.persistLayout();
  }

  activate(id: string) {
    this.activeByHost[this.selected] = id;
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

  /** Ordered ids in the current tab strip (tunnels tab first). */
  private strip() {
    return [TUNNELS_TAB, ...this.hostTabs.map((t) => t.id)];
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
      tabs: this.tabs.map(({ id, host, title, workdir }) => ({ id, host, title, workdir })),
      activeByHost: $state.snapshot(this.activeByHost),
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
    this.selected = layout.selected || LOCAL;
    this.activeByHost = layout.activeByHost ?? {};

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
