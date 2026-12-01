import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api, type HostEntry, type TunnelDef, type TunnelStatus, type PtyTarget } from "./api";
import { TermSession, historyKey, type ConnState } from "./terminal";
import { applyTheme, loadTheme, nextTheme, watchTheme, type ThemeChoice } from "./theme";

export const LOCAL = "@local";
export const TUNNELS_TAB = "@tunnels";
const LAYOUT_KEY = "session.json";

export interface TabInfo {
  id: string;
  host: string;
  title: string;
  state: ConnState;
}

interface SavedLayout {
  selected: string;
  collapsed: boolean;
  tabs: { id: string; host: string; title: string }[];
  activeByHost: Record<string, string>;
}

export type Shortcut = "newTab" | "closeTab" | "toggleSidebar" | "nextTab" | "prevTab" | `tab${number}`;

const isMac = navigator.userAgent.includes("Mac");

/** App shortcuts: Cmd+<key> on macOS, Ctrl+Shift+<key> elsewhere (so plain
 *  Ctrl+W/T/B still reach the shell). Ctrl+Tab cycles tabs everywhere. */
export function matchShortcut(e: KeyboardEvent): Shortcut | null {
  if (e.ctrlKey && e.key === "Tab") return e.shiftKey ? "prevTab" : "nextTab";
  const mod = isMac ? e.metaKey && !e.ctrlKey : e.ctrlKey && e.shiftKey && !e.metaKey;
  if (!mod || e.altKey) return null;
  const k = e.code;
  if (k === "KeyT") return "newTab";
  if (k === "KeyW") return "closeTab";
  if (k === "KeyB") return "toggleSidebar";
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
  collapsed = $state(false);
  tabs = $state<TabInfo[]>([]);
  activeByHost = $state<Record<string, string>>({});
  tunnels = $state<TunnelDef[]>([]);
  statuses = $state<Record<string, TunnelStatus>>({});
  /** Tunnel being edited in the modal (null = closed). */
  editing = $state<TunnelDef | null>(null);
  ready = $state(false);
  theme = $state<ThemeChoice>(loadTheme());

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
    void listen<number>("system-resumed", () => {
      for (const s of this.sessions.values()) s.onResume();
    });
    // Coming back online also deserves an immediate retry.
    window.addEventListener("online", () => {
      for (const s of this.sessions.values()) s.onResume();
    });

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
      onState: (state) => {
        const t = this.tabs.find((x) => x.id === tab.id);
        if (t) t.state = state;
      },
      onTitle: (title) => {
        const t = this.tabs.find((x) => x.id === tab.id);
        if (t && title.trim()) {
          t.title = cleanTitle(title);
          this.persistLayout();
        }
      },
      isAppShortcut: (e) => matchShortcut(e) !== null,
    });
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

  toggleSidebar() {
    this.collapsed = !this.collapsed;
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
      case "toggleSidebar":
        return this.toggleSidebar();
      case "nextTab":
        return this.activate(strip[(cur + 1) % strip.length]);
      case "prevTab":
        return this.activate(strip[(cur - 1 + strip.length) % strip.length]);
      default: {
        const n = Number(s.slice(3));
        // 1..8 → that tab (1 = tunnels), 9 → last tab
        const target = n === 9 ? strip[strip.length - 1] : strip[n - 1];
        if (target) this.activate(target);
      }
    }
  }

  // ------------------------------------------------------------- tunnels

  tunnelsFor(host: string) {
    return this.tunnels.filter((t) => t.host === host);
  }

  /** Aggregate tunnel health for the sidebar dot. */
  hostTunnelHealth(host: string): "ok" | "warn" | "error" | null {
    const enabled = this.tunnels.filter((t) => t.host === host && t.enabled);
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
      collapsed: this.collapsed,
      tabs: this.tabs.map(({ id, host, title }) => ({ id, host, title })),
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
    this.collapsed = !!layout.collapsed;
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
