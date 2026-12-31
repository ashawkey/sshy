/** Find-in-page for the file viewer: matches over an element's text, painted
 *  with the CSS Custom Highlight API where available. */

import type { DiffRow, SplitRow } from "./diff";

export const MAX_FIND_MATCHES = 5000;

interface TextSpan {
  node: Text;
  start: number;
}

/** Smart case, returning offsets in the original UTF-16 text, not its lowercase copy. */
export function findOffsets(text: string, query: string, limit = MAX_FIND_MATCHES): [number, number][] {
  if (!query) return [];
  const hay = query === query.toLowerCase() ? text.toLowerCase() : text;
  // Only build a mapping when lowercasing expanded a character (e.g. İ → i + ◌̇).
  const offsets: number[] = [];
  if (hay.length !== text.length) {
    let pos = 0;
    for (const c of text) {
      for (let i = 0; i < c.toLowerCase().length; i++) offsets.push(pos + Math.min(i, c.length - 1));
      pos += c.length;
    }
  }
  const hits: [number, number][] = [];
  for (let i = hay.indexOf(query); i >= 0 && hits.length < limit; i = hay.indexOf(query, i + query.length)) {
    const last = i + query.length - 1;
    hits.push([offsets[i] ?? i, (offsets[last] ?? last) + 1]);
  }
  return hits;
}

interface DiffMatch {
  row: number;
  side: number;
  start: number;
  end: number;
}

/** Search in display order, without joining split cells or including folded gaps. */
export function findDiffMatches(rows: (DiffRow | SplitRow)[], query: string): DiffMatch[] {
  const hits: DiffMatch[] = [];
  if (!query || query.includes("\n")) return hits;
  function add(text: string, row: number, side: number) {
    if (!text || hits.length === MAX_FIND_MATCHES) return;
    for (const [start, end] of findOffsets(text, query, MAX_FIND_MATCHES - hits.length)) {
      hits.push({ row, side, start, end });
    }
  }
  for (let i = 0; i < rows.length && hits.length < MAX_FIND_MATCHES; i++) {
    const r = rows[i];
    if (r.kind === "pair") {
      add(r.left.text, i, 0);
      add(r.right.text, i, 1);
    } else if (r.kind !== "gap") add(r.text, i, 0);
  }
  return hits;
}

/** Keep inline highlight spans searchable together, but separate lines, cells and blocks. */
export function findRanges(root: HTMLElement, query: string): Range[] {
  if (!query || query.includes("\n")) return [];
  const spans: TextSpan[] = [];
  let text = "";
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT, {
    acceptNode(n) {
      if (n.nodeType === Node.TEXT_NODE) return NodeFilter.FILTER_ACCEPT;
      const el = n as Element;
      if (el.matches(".n, .sign, .no-find")) return NodeFilter.FILTER_REJECT;
      return el.matches("div, p, li, pre, td, th, h1, h2, h3, h4, h5, h6, br, hr, blockquote") ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP;
    },
  });
  for (let n = walker.nextNode(); n; n = walker.nextNode()) {
    if (n.nodeType !== Node.TEXT_NODE) {
      text += "\n";
    } else if ((n as Text).data) {
      spans.push({ node: n as Text, start: text.length });
      text += (n as Text).data;
    }
  }
  return rangesFromOffsets(spans, findOffsets(text, query));
}

function rangesFromOffsets(spans: TextSpan[], offsets: [number, number][]): Range[] {
  let si = 0;
  const locate = (pos: number): TextSpan => {
    while (si < spans.length - 1 && spans[si + 1].start <= pos) si++;
    return spans[si];
  };
  return offsets.map(([start, end]) => {
    const r = document.createRange();
    const first = locate(start);
    const last = locate(end - 1);
    r.setStart(first.node, start - first.start);
    r.setEnd(last.node, end - last.start);
    return r;
  });
}

/** Keep global match indices, but only create ranges for mounted cells. */
export function diffRanges(root: HTMLElement, hits: DiffMatch[]): Range[] {
  const rows = new Map<number, HTMLElement>();
  for (const el of root.querySelectorAll<HTMLElement>("[data-row]")) rows.set(Number(el.dataset.row), el);
  const ranges = new Array<Range>(hits.length);
  for (let i = 0; i < hits.length;) {
    const { row, side } = hits[i];
    const cell = rows.get(row)?.querySelectorAll(".t")[side];
    if (!cell) {
      i++;
      continue;
    }
    const first = i;
    const offsets: [number, number][] = [];
    while (hits[i]?.row === row && hits[i].side === side) {
      offsets.push([hits[i].start, hits[i].end]);
      i++;
    }
    const walker = document.createTreeWalker(cell, NodeFilter.SHOW_TEXT);
    const spans: TextSpan[] = [];
    let start = 0;
    for (let n = walker.nextNode(); n; n = walker.nextNode()) {
      spans.push({ node: n as Text, start });
      start += (n as Text).length;
    }
    rangesFromOffsets(spans, offsets).forEach((r, j) => { ranges[first + j] = r; });
  }
  return ranges;
}

type HighlightRegistry = Map<string, unknown>;
const registry = (): HighlightRegistry | null => (globalThis.CSS as unknown as { highlights?: HighlightRegistry })?.highlights ?? null;
const HighlightCtor = (globalThis as unknown as { Highlight?: new (...r: Range[]) => unknown }).Highlight;

export function paintMatches(ranges: Range[], current: number) {
  const reg = registry();
  if (!reg || !HighlightCtor) return;
  reg.set("sshy-find", new HighlightCtor(...ranges.filter(Boolean).slice(0, 2000)));
  if (ranges[current]) reg.set("sshy-find-current", new HighlightCtor(ranges[current]));
  else reg.delete("sshy-find-current");
}

export function clearMatches() {
  const reg = registry();
  reg?.delete("sshy-find");
  reg?.delete("sshy-find-current");
}

export function scrollToRange(r: Range) {
  const el = r.startContainer.parentElement;
  el?.scrollIntoView({ block: "center", inline: "nearest" });
}
