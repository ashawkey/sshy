/**
 * Fuzzy path matching (fzf-like subsequence): characters of the query must
 * appear in order; matches in the file name, at word starts and in runs
 * score higher.
 */

export interface FuzzyHit {
  path: string;
  score: number;
  /** Matched character indices in `path`. */
  positions: number[];
}

// The file index uses '/' even for local Windows walks and git ls-files.
const SEP = /[/_\-. ]/;

export interface FuzzyPath {
  path: string;
  lower: string;
  base: number;
  offsets?: number[];
}

export function preparePath(path: string): FuzzyPath {
  const lower = path.toLowerCase();
  const item: FuzzyPath = { path, lower, base: path.lastIndexOf("/") + 1 };
  // Only pay for an offset map when folding expands characters (e.g. İ).
  if (lower.length !== path.length) {
    const offsets: number[] = [];
    let at = 0;
    for (const c of path) {
      for (let i = 0; i < c.toLowerCase().length; i++) offsets.push(at);
      at += c.length;
    }
    item.offsets = offsets;
  }
  return item;
}

function matchFrom(item: FuzzyPath, q: string[], start: number, pos: number[]): boolean {
  let j = start;
  pos.length = 0;
  for (const c of q) {
    const k = item.lower.indexOf(c, j);
    if (k < 0) return false;
    const p = item.offsets?.[k] ?? k;
    if (p !== pos[pos.length - 1]) pos.push(p);
    j = k + c.length;
  }
  return true;
}

function score({ path, base }: FuzzyPath, pos: number[]): number {
  let s = 0;
  for (let i = 0; i < pos.length; i++) {
    const p = pos[i];
    s += 1;
    if (p >= base) s += 2;
    if (p === base) s += 4;
    if (p > 0 && SEP.test(path[p - 1])) s += 3;
    else if (p > 0 && path[p] !== path[p].toLowerCase() && path[p - 1] === path[p - 1].toLowerCase()) s += 2;
    if (i > 0 && pos[i - 1] === p - 1) s += 3;
  }
  return s * 10 - path.length / 10 - (pos[pos.length - 1] - pos[0]) / 4;
}

export function fuzzyMatch(path: string, query: string): FuzzyHit | null {
  return fuzzyFilter([path], query, 1)[0] ?? null;
}

/** Best `limit` matches. Reuse scratch positions; retain only the top hits. */
export function fuzzyFilter(paths: string[] | FuzzyPath[], query: string, limit = 50): FuzzyHit[] {
  if (limit <= 0) return [];
  const q = Array.from(query.toLowerCase().replace(/\s+/g, ""));
  const hits: FuzzyHit[] = [];
  let pos: number[] = [];
  let best: number[] = [];
  for (const p of paths) {
    const item = typeof p === "string" ? preparePath(p) : p;
    const { path, lower } = item;
    let bestScore = q.length ? -Infinity : 0;
    if (q.length) {
      let start = lower.indexOf(q[0]);
      if (start < 0) continue;
      // Try up to eight starts, always including the first in the file name.
      const base = item.offsets ? lower.lastIndexOf("/") + 1 : item.base;
      for (let i = start === 0 ? 0 : 1; start >= 0; i++) {
        if (!matchFrom(item, q, start, pos)) break;
        const sc = score(item, pos);
        if (sc > bestScore) {
          bestScore = sc;
          [best, pos] = [pos, best];
        }
        if (i >= 7 && start >= base) break;
        start = lower.indexOf(q[0], i >= 7 ? base : start + 1);
      }
      if (bestScore === -Infinity) continue;
    }
    const compare = (h: FuzzyHit) => h.score - bestScore || path.length - h.path.length || path.localeCompare(h.path);
    if (hits.length === limit && compare(hits[limit - 1]) >= 0) continue;
    let lo = 0, hi = hits.length;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (compare(hits[mid]) < 0) hi = mid;
      else lo = mid + 1;
    }
    if (hits.length === limit) hits.pop();
    hits.splice(lo, 0, { path, score: bestScore, positions: best.slice() });
  }
  return hits;
}

/** One immutable file list. Keep small searches synchronous and send large
 * lists to the worker only once, in batches to bound structured-clone time. */
export class FuzzyIndex {
  private readonly paths: string[];
  private readonly createWorker: () => Worker;
  private local?: FuzzyPath[];
  private worker?: Worker;
  private timer?: ReturnType<typeof setTimeout>;
  private pending?: { query: string; done: (hits: FuzzyHit[]) => void };

  constructor(paths: string[], createWorker: () => Worker) {
    this.paths = paths;
    this.createWorker = createWorker;
    if (paths.length < 5_000) this.local = paths.map(preparePath);
  }

  /** An expired index is only worth searching if it's already loaded. */
  get loaded() {
    return !!(this.local || this.worker);
  }

  filter(query: string, done: (hits: FuzzyHit[]) => void) {
    if (this.local) return done(fuzzyFilter(this.local, query));
    // One request in flight. Keystrokes during setup or filtering replace
    // the desired query instead of queuing a scan per character.
    const busy = !!this.pending;
    this.pending = { query, done };
    if (busy) return;
    clearTimeout(this.timer);
    if (this.worker) return this.sendQuery(this.worker, query);

    try {
      const worker = this.createWorker();
      this.worker = worker;
      worker.onerror = () => {
        if (worker === this.worker) this.fallback();
      };
      const sendPaths = (start: number) => {
        if (worker !== this.worker || !this.pending) return;
        const end = start + 16_000;
        worker.postMessage(this.paths.slice(start, end));
        if (end < this.paths.length) this.timer = setTimeout(() => sendPaths(end), 0);
        else this.sendQuery(worker, this.pending.query);
      };
      sendPaths(0);
    } catch {
      this.fallback();
    }
  }

  private sendQuery(worker: Worker, query: string) {
    worker.onmessage = ({ data }: MessageEvent<FuzzyHit[]>) => {
      const latest = this.pending;
      if (worker !== this.worker || !latest) return;
      if (latest.query !== query) return this.sendQuery(worker, latest.query);
      this.pending = undefined;
      // Host state outlives the panel. Don't keep an idle thread per host.
      this.timer = setTimeout(() => this.dispose(), 30_000);
      latest.done(data);
    };
    worker.postMessage(query);
  }

  private fallback() {
    const latest = this.pending;
    this.dispose();
    this.local = this.paths.map(preparePath);
    if (latest) latest.done(fuzzyFilter(this.local, latest.query));
  }

  dispose() {
    clearTimeout(this.timer);
    this.worker?.terminate();
    this.worker = undefined;
    this.pending = undefined;
  }
}

/** Split `text` into runs, marking those at `positions`. */
export function markRuns(text: string, positions: number[]): { text: string; hit: boolean }[] {
  const set = new Set(positions);
  const runs: { text: string; hit: boolean }[] = [];
  let i = 0;
  for (const c of text) {
    const hit = set.has(i);
    const last = runs[runs.length - 1];
    if (last && last.hit === hit) last.text += c;
    else runs.push({ text: c, hit });
    i += c.length;
  }
  return runs;
}

/** Split `text` into runs, marking the given [start, end) ranges. */
export function rangeRuns(text: string, ranges: [number, number][]): { text: string; hit: boolean }[] {
  const runs: { text: string; hit: boolean }[] = [];
  let at = 0;
  for (const [s, e] of [...ranges].sort((a, b) => a[0] - b[0])) {
    if (s < at) continue;
    if (s > at) runs.push({ text: text.slice(at, s), hit: false });
    if (e > s) runs.push({ text: text.slice(s, e), hit: true });
    at = Math.max(at, e);
  }
  if (at < text.length) runs.push({ text: text.slice(at), hit: false });
  return runs;
}
