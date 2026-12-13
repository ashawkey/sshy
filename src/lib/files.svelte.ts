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
import { fuzzyFilter, type FuzzyHit } from "./fuzzy";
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

export function sortEntries(entries: FileEntry[], key: SortKey): FileEntry[] {
  const byName = (a: FileEntry, b: FileEntry) => a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" });
  return [...entries].sort((a, b) => {
    if (a.dir !== b.dir) return a.dir ? -1 : 1;
    if (key === "mtime" && a.mtime !== b.mtime) return b.mtime - a.mtime;
    if (key === "size" && !a.dir && a.size !== b.size) return b.size - a.size;
    return byName(a, b);
  });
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
  indexing = $state(false);
  indexError = $state<string | null>(null);
  indexTruncated = $state(false);
  private index: { root: string; paths: string[]; at: number } | null = null;
  private indexJob: Promise<void> | null = null;
  private indexJobRoot: string | null = null;
  private indexSeq = 0;

  // content search
  search = $state<SearchOpts>({ query: "", regex: false, caseSensitive: false, word: false, include: [], exclude: [] });
  searchResult = $state.raw<SearchResult | null>(null);
  searching = $state(false);
  searchError = $state<string | null>(null);
  private searchSeq = 0;

  // git (only when asked)
  git = $state.raw<GitStatus | null>(null);
  gitLoading = $state(false);
  gitError = $state<string | null>(null);
  /** Directory git status was checked for. */
  gitFor: string | null = null;
  private gitSeq = 0;

  private started = false;
  private startJob: Promise<void> | null = null;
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
        let ok = await this.loadDir(this.root);
        if (!ok && this.root !== this.home) {
          // The saved folder is gone: start at home.
          this.root = this.home;
          this.onChange();
          ok = await this.loadDir(this.root);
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
        await Promise.all([...this.openDirs].filter((d) => this.isUnderRoot(d)).map((d) => this.loadDir(d, true)));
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

  /** List `dir`; returns false on error. Folders that vanished are closed quietly. */
  async loadDir(dir: string, quiet = false): Promise<boolean> {
    const seq = (this.dirSeq.get(dir) ?? 0) + 1;
    this.dirSeq.set(dir, seq);
    const prev = this.listings[dir];
    this.listings = { ...this.listings, [dir]: { listing: prev?.listing ?? null, loading: true, error: null } };
    try {
      const listing = await api.list(this.host, dir);
      if (this.dirSeq.get(dir) !== seq) return true;
      this.listings = { ...this.listings, [dir]: { listing, loading: false, error: null } };
      return true;
    } catch (e) {
      if (this.dirSeq.get(dir) !== seq) return false;
      const error = errText(e);
      if (quiet && this.openDirs.has(dir)) {
        const open = new Set(this.openDirs);
        open.delete(dir);
        this.openDirs = open;
        const { [dir]: _, ...rest } = this.listings;
        this.listings = rest;
      } else {
        this.listings = { ...this.listings, [dir]: { listing: null, loading: false, error } };
      }
      return false;
    }
  }

  toggleDir(dir: string, open?: boolean) {
    const next = new Set(this.openDirs);
    const want = open ?? !next.has(dir);
    if (want) next.add(dir);
    else next.delete(dir);
    this.openDirs = next;
    if (want && !this.listings[dir]?.listing) void this.loadDir(dir);
    this.onChange();
  }

  invalidateIndex() {
    this.indexSeq++;
    this.index = null;
    this.indexJob = null;
    this.indexJobRoot = null;
    this.indexing = false;
    this.indexError = null;
    this.indexTruncated = false;
  }

  async setRoot(dir: string, { refresh = false } = {}) {
    this.root = dir;
    this.query = "";
    this.hits = [];
    this.selection = new Set();
    this.anchor = null;
    this.error = null;
    this.onChange();
    if (refresh) {
      await this.refresh();
    } else {
      this.invalidateIndex();
      await this.loadDir(dir);
    }
  }

  /** Re-list the root and every open folder below it (or retry if disconnected). */
  async refresh(workdir: string | null = null) {
    if (this.error || !this.root) {
      await this.retry(workdir);
      return;
    }
    this.invalidateIndex();
    const dirs = [this.root, ...[...this.openDirs].filter((d) => d !== this.root && this.isUnderRoot(d))];
    const ok = await this.loadDir(this.root);
    if (!ok) return;
    await Promise.all(dirs.slice(1).map((d) => this.loadDir(d, true)));
    if ((this.git || this.gitError) && this.gitFor) void this.checkGit();
    if (this.query.trim()) void this.runFind();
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
  }

  // ------------------------------------------------------------ fuzzy find

  setQuery(q: string) {
    this.query = q;
    if (!q.trim()) {
      this.hits = [];
      return;
    }
    void this.runFind();
  }

  private async ensureIndex() {
    const root = this.root;
    if (!root) return;
    if (this.index && this.index.root === root && Date.now() - this.index.at < INDEX_TTL) return;
    if (this.indexJob && this.indexJobRoot === root) return this.indexJob;
    const seq = ++this.indexSeq;
    this.indexJobRoot = root;
    this.indexing = true;
    this.indexError = null;
    const job = api
      .find(this.host, root)
      .then((r) => {
        if (seq !== this.indexSeq || this.root !== root) return;
        this.index = { root, paths: r.paths, at: Date.now() };
        this.indexTruncated = r.truncated;
      })
      .catch((e) => {
        if (seq !== this.indexSeq || this.root !== root) return;
        this.indexError = errText(e);
      })
      .finally(() => {
        if (seq === this.indexSeq) {
          this.indexing = false;
          this.indexJob = null;
          this.indexJobRoot = null;
        }
      });
    this.indexJob = job;
    return job;
  }

  private async runFind() {
    const root = this.root;
    if (!root) return;
    const hadIndex = this.index !== null && this.index.root === root;
    if (hadIndex) this.hits = fuzzyFilter(this.index!.paths, this.query);
    await this.ensureIndex();
    if (this.index && this.index.root === this.root && this.query.trim()) {
      this.hits = fuzzyFilter(this.index.paths, this.query);
    }
  }

  // ---------------------------------------------------------------- search

  async runSearch() {
    const root = this.root;
    const opts = $state.snapshot(this.search) as SearchOpts;
    if (!root || !opts.query) {
      this.searchResult = null;
      this.searchError = null;
      return;
    }
    const seq = ++this.searchSeq;
    this.searching = true;
    this.searchError = null;
    try {
      const r = await api.search(this.host, root, opts);
      if (seq !== this.searchSeq) return;
      this.searchResult = r;
    } catch (e) {
      if (seq !== this.searchSeq) return;
      this.searchResult = null;
      this.searchError = errText(e);
    } finally {
      if (seq === this.searchSeq) this.searching = false;
    }
  }

  // ------------------------------------------------------------------- git

  async checkGit(dir = this.root) {
    if (!dir) return;
    const seq = ++this.gitSeq;
    this.gitLoading = true;
    this.gitError = null;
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
    const g = this.git;
    if (!g?.root) return false;
    for (const c of g.changes) if (relativeTo(dir, c.path)) return true;
    return false;
  }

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
    if (m.dir !== f.root && !f.openDirs.has(m.dir)) {
      const next = new Set(f.openDirs);
      next.add(m.dir);
      f.openDirs = next;
      this.persist();
    }
    f.invalidateIndex();
    await f.loadDir(m.dir);
  }

  // ------------------------------------------------------------- transfers

  markUploaded(host: string, dir: string, destPaths: string[]) {
    const nextSeq = (this.recentUpload?.seq ?? 0) + 1;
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
  transfer(host: string, kind: "up" | "down", from: string, to: string, sources: string[], destDir: string, destName: string | null, onDone?: (ok: boolean) => void) {
    const id = `tr-${Date.now().toString(36)}-${seq++}`;
    const label = sources.length === 1 ? (destName ?? baseName(sources[0])) : `${sources.length} items`;
    const t: Transfer = { id, host, dir: kind, label, target: destDir, done: 0, total: 0, files: 0, file: "", state: "running" };
    this.transfers.push(t);
    const find = () => this.transfers.find((x) => x.id === id);
    const ch = new Channel<TransferEvent>();
    ch.onmessage = (ev) => {
      const x = find();
      if (!x) return;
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
    api.transfer(id, from, to, sources, destDir, destName, ch).catch((e) => {
      const x = find();
      if (x && x.state === "running") {
        x.state = "error";
        x.error = errText(e);
      }
    });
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
