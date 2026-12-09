/** Line diffs for the file viewer, with unchanged runs folded. */
import { diffLines } from "diff";

export type DiffRow =
  | { kind: "same" | "add" | "del"; text: string; oldNo: number | null; newNo: number | null }
  | { kind: "gap"; count: number; id: number };

/** Unchanged lines kept around each change. */
export const CONTEXT = 3;
const DIFF_TIMEOUT_MS = 1000;

function lines(s: string): string[] {
  const l = s.split("\n");
  if (l.length && l[l.length - 1] === "") l.pop();
  return l;
}

/** All rows of the diff from `a` to `b` (no folding). */
export function diffRows(a: string, b: string): DiffRow[] {
  const rows: DiffRow[] = [];
  let o = 1;
  let n = 1;
  const parts = diffLines(a, b, { timeout: DIFF_TIMEOUT_MS }) as { value: string; added?: boolean; removed?: boolean }[] | undefined;
  // On timeout: everything replaced.
  const chunks = parts ?? [
    { value: a, removed: true },
    { value: b, added: true },
  ];
  for (const p of chunks) {
    for (const text of lines(p.value)) {
      if (p.added) rows.push({ kind: "add", text, oldNo: null, newNo: n++ });
      else if (p.removed) rows.push({ kind: "del", text, oldNo: o++, newNo: null });
      else rows.push({ kind: "same", text, oldNo: o++, newNo: n++ });
    }
  }
  return rows;
}

/** Fold unchanged runs longer than 2×CONTEXT, except gaps listed in `open`. */
export function foldRows(rows: DiffRow[], open: Set<number> = new Set()): DiffRow[] {
  const out: DiffRow[] = [];
  let i = 0;
  let gapId = 0;
  while (i < rows.length) {
    if (rows[i].kind !== "same") {
      out.push(rows[i++]);
      continue;
    }
    let j = i;
    while (j < rows.length && rows[j].kind === "same") j++;
    const head = i === 0 ? 0 : CONTEXT;
    const tail = j === rows.length ? 0 : CONTEXT;
    const id = gapId++;
    if (j - i > head + tail + 1 && !open.has(id)) {
      out.push(...rows.slice(i, i + head));
      out.push({ kind: "gap", count: j - i - head - tail, id });
      out.push(...rows.slice(j - tail, j));
    } else {
      out.push(...rows.slice(i, j));
    }
    i = j;
  }
  return out;
}

export function diffStats(rows: DiffRow[]): { added: number; removed: number } {
  let added = 0;
  let removed = 0;
  for (const r of rows) {
    if (r.kind === "add") added++;
    else if (r.kind === "del") removed++;
  }
  return { added, removed };
}

export type Side = { kind: "same" | "add" | "del" | "empty"; text: string; no: number | null };
export type SplitRow = { kind: "pair"; left: Side; right: Side } | { kind: "gap"; count: number; id: number };

/** Side-by-side rows: each run of deletions is paired with the additions after it. */
export function splitRows(rows: DiffRow[]): SplitRow[] {
  const out: SplitRow[] = [];
  const empty: Side = { kind: "empty", text: "", no: null };
  let i = 0;
  while (i < rows.length) {
    const r = rows[i];
    if (r.kind === "gap") {
      out.push(r);
      i++;
    } else if (r.kind === "same") {
      out.push({ kind: "pair", left: { kind: "same", text: r.text, no: r.oldNo }, right: { kind: "same", text: r.text, no: r.newNo } });
      i++;
    } else {
      const dels: Side[] = [];
      const adds: Side[] = [];
      for (let d = rows[i]; d?.kind === "del"; d = rows[++i]) dels.push({ kind: "del", text: d.text, no: d.oldNo });
      for (let a = rows[i]; a?.kind === "add"; a = rows[++i]) adds.push({ kind: "add", text: a.text, no: a.newNo });
      for (let k = 0; k < Math.max(dels.length, adds.length); k++) {
        out.push({ kind: "pair", left: dels[k] ?? empty, right: adds[k] ?? empty });
      }
    }
  }
  return out;
}
