/**
 * File browser state: one `HostFiles` per host (shared by all of the host's
 * tabs), the panel's layout, the file viewer and transfers. Everything is
 * lazy: nothing is listed, indexed or run until the panel is open on a host
 * and the user asks.
 */
import { Channel } from "@tauri-apps/api/core";
import {
  files as api,
  type FileEntry,
  type GitStatus,
  type Listing,
  type SearchOpts,
  type SearchResult,
  type TransferEvent,
} from "./api";
import { FuzzyIndex, type FuzzyHit } from "./fuzzy";
import { baseName, joinPath, parentPath, relativeTo, resolveWorkdir } from "./paths";

export const FILES_LOCAL = "@local";
export const FILES_DEFAULT_W = 300;
export const FILES_MIN_W = 220;
export const FILES_MAX_W = 640;
/** Remembered open folders per host. */
const MAX_REMEMBERED_OPEN = 200;
/** Fuzzy-find index is rebuilt after this long. */
const INDEX_TTL = 30_000;

export type SortKey = "name" | "mtime" | "size";
export type FilesView = "files" | "search" | "git";

export function clampFilesWidth(w: number): number {
  if (!Number.isFinite(w)) return FILES_DEFAULT_W;
  return Math.max(FILES_MIN_W, Math.min(FILES_MAX_W, Math.round(w)));
}

const byName = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
// Listings are immutable and replaced on refresh. Let old sorted views expire with them.
const sorted = new WeakMap<FileEntry[], Partial<Record<SortKey, FileEntry[]>>>();

export function sortEntries(entries: FileEntry[], key: SortKey): FileEntry[] {
  const views = sorted.get(entries) ?? {};
  if (views[key]) return views[key];
  const result = [...entries].sort((a, b) => {
    if (a.dir !== b.dir) return a.dir ? -1 : 1;
    if (key === "mtime" && a.mtime !== b.mtime) return b.mtime - a.mtime;
    if (key === "size" && !a.dir && a.size !== b.size) return b.size - a.size;
    return byName.compare(a.name, b.name);
  });
  views[key] = result;
  sorted.set(entries, views);
  return result;
}

export interface DirState {
  listing: Listing | null;
  loading: boolean;
  error: string | null;
}

/** Saved per host in session.json. */
export interface SavedHostFiles {
  root?: string;
  open?: string[];
}

export interface SavedFiles {
  width?: number;
  hosts?: Record<string, SavedHostFiles>;
}

export function errText(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : String(e);
}

export class HostFiles {
  home = $state<string | null>(null);
  /** Folder at the top of the tree. */
  root = $state<string | null>(null);
  listings = $state.raw<Record<string, DirState>>({});
  openDirs = $state.raw<Set<string>>(new Set());
  view = $state<FilesView>("files");
  /** Connection / root error (shown instead of the tree). */
  error = $state<string | null>(null);
  starting = $state(false);
  /** Selected paths (Ctrl/Cmd-click, Shift-click). */
  selection = $state.raw<Set<string>>(new Set());
  /** Last clicked row, anchor for Shift-click. */
  anchor: string | null = null;

  // fuzzy find
  query = $state("");
  hits = $state.raw<FuzzyHit[]>([]);
  private building = $state(false);
  private filtering = $state(false);
  indexing = $derived(this.building || this.filtering);
  indexError = $state<string | null>(null);
  indexTruncated = $state(false);
  private index: { root: string; fuzzy: FuzzyIndex; at: number } | null = null;
  private indexSeq = 0;

  // content search
  search = $state<SearchOpts>({ query: "", regex: false, caseSensitive: false, word: false, include: [], exclude: [] });
  searchResult = $state.raw<SearchResult | null>(null);
  searching = $state(false);
  searchError = $state<string | null>(null);
  // Non-reactive: component teardown can still see the previous render's `searching`.
  private searchJob: symbol | null = null;
  private searchTimer: ReturnType<typeof setTimeout> | null = null;

  // git (only when asked)
  git = $state.raw<GitStatus | null>(null);
  gitLoading = $state(false);
  gitError = $state<string | null>(null);
  /** Directory git status was checked for. */
  gitFor = $state<string | null>(null);
  private gitSeq = 0;

  private started = false;
  private startJob: Promise<void> | null = null;
  private nextListing = 0;
  private dirSeq = new Map<string, number>();
  private savedOpen: string[] = [];

  constructor(
    readonly host: string,
    saved: SavedHostFiles | undefined,
    private onChange: () => void,
  ) {
    if (saved?.root) this.root = saved.root;
    this.savedOpen = saved?.open ?? [];
  }

  get local() {
    return this.host === FILES_LOCAL;
  }

  snapshot(): SavedHostFiles {
    const open = this.savedOpen.length ? this.savedOpen : [...this.openDirs];
    return { root: this.root ?? undefined, open: open.slice(-MAX_REMEMBERED_OPEN) };
  }

  /** First use (panel opened on this host): connect, then show the tree. */
  async start(workdir: string | null): Promise<void> {
    if (this.startJob) return this.startJob;
    if (this.started) return;
    this.started = true;
    this.starting = true;
    this.error = null;
    this.startJob = (async () => {
      try {
        this.home = await api.home(this.host);
        if (!this.root) this.root = resolveWorkdir(workdir, this.home) ?? this.home;
        const root = this.root;
        let ok = await this.loadDir(root);
        if (this.root !== root) return;
        if (!ok && this.root !== this.home) {
          // The saved folder is gone: start at home.
          this.invalidateSearch();
          this.root = this.home;
          this.onChange();
          ok = await this.loadDir(this.root);
          if (this.root !== this.home) return;
        }
        if (!ok) {
          this.error = this.listings[this.root]?.error ?? `Cannot open ${this.root}`;
          this.started = false;
          return;
        }
        if (this.savedOpen.length) {
          const next = new Set(this.openDirs);
          for (const d of this.savedOpen) next.add(d);
          this.openDirs = next;
          this.savedOpen = [];
        }
        await this.loadOpenDirs();
      } catch (e) {
        this.error = errText(e);
        this.started = false;
      } finally {
        this.starting = false;
        this.startJob = null;
      }
    })();
    return this.startJob;
  }

  /** Retry after a connection error. */
  retry(workdir: string | null): Promise<void> {
    if (this.startJob) return this.startJob;
    this.started = false;
    this.error = null;
    return this.start(workdir);
  }

  isUnderRoot(p: string) {
    return this.root !== null && relativeTo(this.root, p) !== null;
  }

  loadDir(dir: string): Promise<boolean> {
    return this.loadDirs([dir]);
  }

  private async loadOpenDirs(refresh = false) {
    const dirs = [...this.openDirs].filter((d) =>
      d !== this.root && this.isUnderRoot(d) && (refresh || (!this.listings[d]?.listing && !this.listings[d]?.loading)),
    );
    const root = this.root;
    for (let i = 0; i < dirs.length && root === this.root; i += 8) {
      await this.loadDirs(dirs.slice(i, i + 8), true);
    }
  }

  /** Publish a refresh together, not one full tree rebuild per directory. */
  private async loadDirs(dirs: string[], quiet = false): Promise<boolean> {
    if (!dirs.length) return true;
    let pending: Record<string, DirState> | undefined;
    const jobs = dirs.map(async (dir) => {
      const seq = ++this.nextListing;
      this.dirSeq.set(dir, seq);
      // Keep existing listings visible without invalidating the tree for a spinner it won't show.
      if (!this.listings[dir]?.listing) {
        pending ??= { ...this.listings };
        pending[dir] = { listing: null, loading: true, error: null };
      }
      try {
        const listing = await api.list(this.host, dir);
        return { dir, seq, listing, error: null };
      } catch (e) {
        return { dir, seq, listing: null, error: errText(e) };
      }
    });
    if (pending) this.listings = pending;
    const results = (await Promise.all(jobs)).filter((r) => this.dirSeq.get(r.dir) === r.seq);
    if (!results.length) return true; // superseded
    const next = { ...this.listings };
    let open: Set<string> | undefined;
    for (const { dir, listing, error } of results) {
      if (!listing && quiet && this.openDirs.has(dir)) {
        // A remembered folder vanished.
        (open ??= new Set(this.openDirs)).delete(dir);
        delete next[dir];
      } else {
        next[dir] = { listing, loading: false, error };
      }
    }
    if (open) this.openDirs = open;
    for (const { dir } of results) this.dirSeq.delete(dir);
    // Never evict a visible listing or an in-flight request. Keep only a
    // bounded set of previously visited folders for instant reopening.
    const cached = Object.keys(next);
    let excess = cached.length - MAX_REMEMBERED_OPEN;
    for (const dir of cached) {
      if (excess <= 0) break;
      if (dir === this.root || this.dirSeq.has(dir) || (this.openDirs.has(dir) && this.isUnderRoot(dir))) continue;
      delete next[dir];
      excess--;
    }
    this.listings = next;
    return results.every((r) => r.listing !== null);
  }

  toggleDir(dir: string, open?: boolean) {
    const next = new Set(this.openDirs);
    const want = open ?? !next.has(dir);
    if (want) next.add(dir);
    else next.delete(dir);
    this.openDirs = next;
    if (want && !this.listings[dir]?.listing && !this.listings[dir]?.loading) void this.loadDir(dir);
    this.onChange();
  }

  invalidateIndex() {
    this.indexSeq++;
    this.index?.fuzzy.dispose();
    this.index = null;
    this.hits = [];
    this.building = this.filtering = false;
    this.indexError = null;
    this.indexTruncated = false;
  }

  async setRoot(dir: string, { refresh = false } = {}) {
    if (this.root !== dir) this.invalidateSearch();
    this.root = dir;
    this.query = "";
    this.clearSelection();
    this.error = null;
    this.onChange();
    if (refresh) {
      await this.refresh();
    } else {
      this.invalidateIndex();
      if ((await this.loadDir(dir)) && this.root === dir) await this.loadOpenDirs();
    }
  }

  /** Re-list the root and every open folder below it (or retry if disconnected). */
  async refresh(workdir: string | null = null) {
    if (this.error || !this.root) {
      await this.retry(workdir);
      return;
    }
    this.invalidateIndex();
    const root = this.root;
    if (!(await this.loadDir(root)) || this.root !== root) return;
    await this.loadOpenDirs(true);
    if (this.root !== root) return;
    if ((this.git || this.gitError) && this.gitFor === root) void this.checkGit(root);
    if (this.query.trim() && !this.index) void this.runFind();
  }

  /** Reload the folder containing uploaded items, optionally expanding it when under `root`. */
  async reloadFolder(dir: string, expand = false) {
    this.invalidateIndex();
    if (expand && dir !== this.root && this.isUnderRoot(dir) && !this.openDirs.has(dir)) {
      const next = new Set(this.openDirs);
      next.add(dir);
      this.openDirs = next;
      this.onChange();
    }
    if (expand || this.listings[dir]) await this.loadDir(dir);
    if (this.query.trim() && !this.index) void this.runFind();
  }

  // ------------------------------------------------------------ fuzzy find

  setQuery(q: string) {
    this.query = q;
    // Enter must never open a hit from the previous query.
    this.hits = [];
    if (!q.trim()) {
      this.index?.fuzzy.dispose();
      this.filtering = false;
      return;
    }
    void this.runFind();
  }

  private filterIndex() {
    const index = this.index;
    const query = this.query;
    if (!index || !query.trim()) return;
    this.filtering = true;
    index.fuzzy.filter(query, (hits) => {
      this.filtering = false;
      if (this.root === index.root && this.query === query) this.hits = hits;
    });
  }

  private async runFind() {
    const root = this.root;
    if (!root) return;
    if (this.index?.root === root) {
      const fresh = Date.now() - this.index.at < INDEX_TTL;
      if (fresh || this.index.fuzzy.loaded) this.filterIndex();
      if (fresh) return;
    }
    // One continuation per build, always filtering the latest query.
    if (this.building) return;
    const seq = ++this.indexSeq;
    this.building = true;
    this.indexError = null;
    try {
      const r = await api.find(this.host, root);
      if (seq !== this.indexSeq || this.root !== root) return;
      this.index?.fuzzy.dispose();
      this.filtering = false;
      this.hits = [];
      const fuzzy = new FuzzyIndex(r.paths, () =>
        new Worker(new URL("./fuzzy.worker.ts", import.meta.url), { type: "module" }),
      );
      this.index = { root, fuzzy, at: Date.now() };
      this.indexTruncated = r.truncated;
      this.filterIndex();
    } catch (e) {
      if (seq === this.indexSeq && this.root === root) this.indexError = errText(e);
    } finally {
      if (seq === this.indexSeq) this.building = false;
    }
  }

  // ---------------------------------------------------------------- search

  /** Invalidate immediately, including during debounce and when leaving Search. */
  invalidateSearch() {
    if (this.searchTimer) clearTimeout(this.searchTimer);
    this.searchTimer = null;
    if (this.searchJob) void api.cancelSearch(this.host).catch(() => {});
    this.searchJob = null;
    this.searching = false;
    this.searchResult = null;
    this.searchError = null;
  }

  scheduleSearch() {
    this.invalidateSearch();
    if (this.search.query) this.searchTimer = setTimeout(() => void this.runSearch(), 350);
  }

  leaveSearch() {
    if (this.searchTimer || this.searchJob) this.invalidateSearch();
  }

  async runSearch() {
    const root = this.root;
    const opts = $state.snapshot(this.search) as SearchOpts;
    if (!root || !opts.query) return this.invalidateSearch();
    if (this.searchTimer) clearTimeout(this.searchTimer);
    this.searchTimer = null;
    const job = Symbol();
    this.searchJob = job;
    const current = () => job === this.searchJob && root === this.root && JSON.stringify(opts) === JSON.stringify(this.search);
    this.searching = true;
    this.searchError = null;
    try {
      const r = await api.search(this.host, root, opts);
      if (!current()) return;
      this.searchResult = r;
    } catch (e) {
      if (!current()) return;
      this.searchResult = null;
      this.searchError = errText(e);
    } finally {
      if (job === this.searchJob) {
        this.searchJob = null;
        this.searching = false;
      }
    }
  }

  // ------------------------------------------------------------------- git

  async checkGit(dir = this.root) {
    if (!dir) return;
    const seq = ++this.gitSeq;
    this.gitLoading = true;
    this.gitError = null;
    if (this.gitFor !== dir) this.git = null;
    this.gitFor = dir;
    try {
      const g = await api.gitStatus(this.host, dir);
      if (seq !== this.gitSeq) return;
      this.git = g;
    } catch (e) {
      if (seq !== this.gitSeq) return;
      this.git = null;
      this.gitError = errText(e);
    } finally {
      if (seq === this.gitSeq) this.gitLoading = false;
    }
  }

  /** Git status letter of a file, when status was checked. */
  gitMark(path: string): string | null {
    const g = this.git;
    if (!g?.root) return null;
    return this.gitIndex.get(path) ?? null;
  }

  /** A folder contains changes. */
  gitDirty(dir: string): boolean {
    return this.dirtyDirs.has(dir);
  }

  private dirtyDirs = $derived.by(() => {
    const dirty = new Set<string>();
    if (this.git?.root) {
      for (const c of this.git.changes) {
        for (let d = parentPath(c.path); d && !dirty.has(d); d = parentPath(d)) dirty.add(d);
      }
    }
    return dirty;
  });

  private gitIndex = $derived(new Map((this.git?.changes ?? []).map((c) => [c.path, c.status])));

  // ---------------------------------------------------------------- select

  select(path: string, mode: "single" | "toggle" | "range", order: string[]) {
    if (mode === "toggle") {
      const s = new Set(this.selection);
      if (s.has(path)) s.delete(path);
      else s.add(path);
      this.selection = s;
      this.anchor = path;
    } else if (mode === "range" && this.anchor) {
      const a = order.indexOf(this.anchor);
      const b = order.indexOf(path);
      if (a >= 0 && b >= 0) this.selection = new Set(order.slice(Math.min(a, b), Math.max(a, b) + 1));
    } else {
      this.selection = new Set([path]);
      this.anchor = path;
    }
  }

  clearSelection() {
    this.selection = new Set();
    this.anchor = null;
  }
}

export interface Viewer {
  host: string;
  path: string;
  /** Line to scroll to (1-based). */
  line?: number;
  tab?: "file" | "changes" | "history";
  /** Git panel comparisons: HEAD ↔ index or index ↔ worktree. Omit for HEAD ↔ worktree. */
  staged?: boolean;
}

export interface Transfer {
  id: string;
  host: string;
  /** Upload into `dir` on host, or download to this computer. */
  dir: "up" | "down";
  label: string;
  target: string;
  done: number;
  total: number;
  files: number;
  file: string;
  state: "running" | "done" | "error" | "cancelled";
  error?: string;
}

let seq = 0;

export class FilesState {
  /** Panel shown (always starts closed: opening it is what connects). */
  open = $state(false);
  width = $state(FILES_DEFAULT_W);
  showHidden = $state(localStorage.getItem("sshy.files.hidden") === "1");
  sort = $state<SortKey>((localStorage.getItem("sshy.files.sort") as SortKey) || "name");
  /** Non-reactive: per-host state (each HostFiles owns its own runes), so `of()` is safe inside `$derived`. */
  hosts: Record<string, HostFiles> = {};
  viewer = $state<Viewer | null>(null);
  transfers = $state<Transfer[]>([]);
  /** Bumped to focus the find box (Mod+P). */
  focusFind = $state(0);
  /** Bumped to open find-in-file in the viewer (Mod+F). */
  viewerFind = $state(0);
  /** Target path to scroll into view in the file tree (set by Reveal in Files). */
  revealTarget = $state<{ host: string; path: string; seq: number } | null>(null);
  /** Briefly highlights newly uploaded items / destination folder in the file tree. */
  recentUpload = $state<{ host: string; dir: string; paths: Set<string>; seq: number } | null>(null);
  /** Folder getting a new subfolder (inline name prompt). */
  mkdir = $state<{ host: string; dir: string } | null>(null);
  private saved: Record<string, SavedHostFiles> = {};
  private uploadSeq = 0;
  private recentUploadTimer: ReturnType<typeof setTimeout> | null = null;

  constructor(private persist: () => void) {}

  restore(saved: SavedFiles | undefined) {
    if (!saved || typeof saved !== "object") return;
    if (typeof saved.width === "number") this.width = clampFilesWidth(saved.width);
    if (saved.hosts && typeof saved.hosts === "object") this.saved = saved.hosts;
  }

  snapshot(): SavedFiles {
    const hosts: Record<string, SavedHostFiles> = { ...this.saved };
    for (const [h, f] of Object.entries(this.hosts)) hosts[h] = f.snapshot();
    return { width: this.width, hosts };
  }

  /** State of `host` (created on first use, without connecting). */
  of(host: string): HostFiles {
    let f = this.hosts[host];
    if (!f) {
      f = new HostFiles(host, this.saved[host], this.persist);
      this.hosts[host] = f;
    }
    return f;
  }

  setWidth(w: number) {
    this.width = clampFilesWidth(w);
    this.persist();
  }

  setHidden(v: boolean) {
    this.showHidden = v;
    localStorage.setItem("sshy.files.hidden", v ? "1" : "0");
  }

  setSort(s: SortKey) {
    this.sort = s;
    localStorage.setItem("sshy.files.sort", s);
  }

  openViewer(v: Viewer) {
    this.viewer = v;
  }

  closeViewer() {
    this.viewer = null;
  }

  startMkdir(host: string, dir: string) {
    const f = this.of(host);
    if (dir !== f.root && !f.openDirs.has(dir)) f.toggleDir(dir, true);
    this.mkdir = { host, dir };
  }

  async finishMkdir(name: string | null) {
    const m = this.mkdir;
    this.mkdir = null;
    if (!m || !name?.trim()) return;
    await api.mkdir(m.host, m.dir, name.trim());
    const f = this.of(m.host);
    await f.reloadFolder(m.dir, true);
  }

  // ------------------------------------------------------------- transfers

  markUploaded(host: string, dir: string, destPaths: string[]) {
    const nextSeq = ++this.uploadSeq;
    this.recentUpload = { host, dir, paths: new Set(destPaths), seq: nextSeq };
    if (this.recentUploadTimer) clearTimeout(this.recentUploadTimer);
    this.recentUploadTimer = setTimeout(() => {
      if (this.recentUpload?.seq === nextSeq) this.recentUpload = null;
    }, 2600);
  }

  /**
   * Copy `sources` from `from` into folder `destDir` on `to` (one side is
   * this computer). `destName` renames a single source.
   */
  transfer(
    host: string, kind: "up" | "down", from: string, to: string, sources: string[],
    destDir: string, destName: string | null, approved: string[], onDone?: (ok: boolean) => void,
  ) {
    const id = `tr-${Date.now().toString(36)}-${seq++}`;
    const label = sources.length === 1 ? (destName ?? baseName(sources[0])) : `${sources.length} items`;
    const t: Transfer = { id, host, dir: kind, label, target: destDir, done: 0, total: 0, files: 0, file: "", state: "running" };
    this.transfers.push(t);
    const x = this.transfers[this.transfers.length - 1];
    const ch = new Channel<TransferEvent>();
    const handle = (ev: TransferEvent) => {
      if (x.state !== "running") return;
      if (ev.type === "progress") {
        x.done = ev.done;
        x.total = ev.total;
        x.files = ev.files;
        x.file = ev.file;
      } else if (ev.type === "done") {
        x.state = "done";
        onDone?.(true);
        // Finished transfers clear themselves after a while.
        setTimeout(() => this.dismiss(id), 6000);
      } else {
        x.state = ev.message === "cancelled" ? "cancelled" : "error";
        x.error = ev.message;
        onDone?.(false);
      }
    };
    ch.onmessage = handle;
    // The command may reject before its terminal channel event arrives.
    api.transfer(id, from, to, sources, destDir, destName, ch, approved)
      .catch((e) => handle({ type: "error", message: errText(e) }));
  }

  cancelTransfer(id: string) {
    void api.cancel(id).catch(() => {});
  }

  dismiss(id: string) {
    const i = this.transfers.findIndex((x) => x.id === id);
    if (i >= 0) this.transfers.splice(i, 1);
  }
}

export { joinPath, parentPath };
