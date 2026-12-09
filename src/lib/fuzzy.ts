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

const SEP = /[/\\_\-. ]/;

function matchFrom(lower: string, q: string, start: number): number[] | null {
  const pos: number[] = [];
  let j = start;
  for (const c of q) {
    const k = lower.indexOf(c, j);
    if (k < 0) return null;
    pos.push(k);
    j = k + 1;
  }
  return pos;
}

function score(path: string, pos: number[]): number {
  const base = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) + 1;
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
  const q = query.toLowerCase().replace(/\s+/g, "");
  if (!q) return { path, score: 0, positions: [] };
  const lower = path.toLowerCase();
  // Prefer the match whose last part lands in the file name.
  const base = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) + 1;
  let best: number[] | null = null;
  let bestScore = -Infinity;
  const starts = new Set<number>([0]);
  const first = q[0];
  for (let i = lower.indexOf(first); i >= 0 && starts.size < 8; i = lower.indexOf(first, i + 1)) starts.add(i);
  if (base > 0) {
    const k = lower.indexOf(first, base);
    if (k >= 0) starts.add(k);
  }
  for (const st of starts) {
    const pos = matchFrom(lower, q, st);
    if (!pos) continue;
    const sc = score(path, pos);
    if (sc > bestScore) {
      bestScore = sc;
      best = pos;
    }
  }
  return best ? { path, score: bestScore, positions: best } : null;
}

/** Best `limit` matches of `query` among `paths`. */
export function fuzzyFilter(paths: string[], query: string, limit = 50): FuzzyHit[] {
  const hits: FuzzyHit[] = [];
  for (const p of paths) {
    const h = fuzzyMatch(p, query);
    if (h) hits.push(h);
  }
  hits.sort((a, b) => b.score - a.score || a.path.length - b.path.length || a.path.localeCompare(b.path));
  return hits.slice(0, limit);
}

/** Split `text` into runs, marking those at `positions`. */
export function markRuns(text: string, positions: number[]): { text: string; hit: boolean }[] {
  const set = new Set(positions);
  const runs: { text: string; hit: boolean }[] = [];
  for (let i = 0; i < text.length; i++) {
    const hit = set.has(i);
    const last = runs[runs.length - 1];
    if (last && last.hit === hit) last.text += text[i];
    else runs.push({ text: text[i], hit });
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
