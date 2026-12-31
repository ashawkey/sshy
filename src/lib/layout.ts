/**
 * Split layout of one tab: a binary tree whose leaves are terminals (panes).
 * `h` splits put their children side by side, `v` splits stack them.
 */

export type SplitDir = "h" | "v";
export type DropZone = "left" | "right" | "top" | "bottom";
export type NavDir = "left" | "right" | "up" | "down";

export type LayoutNode =
  | { type: "pane"; id: string }
  | { type: "split"; dir: SplitDir; ratio: number; a: LayoutNode; b: LayoutNode };

export type TreePath = ("a" | "b")[];

/** A rectangle in fractions (0..1) of the tab's area. */
export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** A split's divider: the split's own area, its direction and ratio. */
export interface Divider {
  path: TreePath;
  dir: SplitDir;
  ratio: number;
  rect: Rect;
}

export const MIN_RATIO = 0.15;
export const MAX_RATIO = 0.85;

export function clampRatio(r: number): number {
  if (!Number.isFinite(r)) return 0.5;
  return Math.max(MIN_RATIO, Math.min(MAX_RATIO, r));
}

export function listPanes(node: LayoutNode): string[] {
  return node.type === "pane" ? [node.id] : [...listPanes(node.a), ...listPanes(node.b)];
}

/** Remove a pane, promoting its sibling. Returns null when nothing is left. */
export function removePane(node: LayoutNode, id: string): LayoutNode | null {
  if (node.type === "pane") return node.id === id ? null : node;
  const a = removePane(node.a, id);
  const b = removePane(node.b, id);
  if (!a || !b) return a ?? b;
  return a === node.a && b === node.b ? node : { ...node, a, b };
}

/** Put `node` next to pane `target`, on the `zone` side. */
export function insertBeside(layout: LayoutNode, target: string, node: LayoutNode, zone: DropZone): LayoutNode {
  if (layout.type === "pane") {
    if (layout.id !== target) return layout;
    const dir: SplitDir = zone === "left" || zone === "right" ? "h" : "v";
    const first = zone === "left" || zone === "top";
    return { type: "split", dir, ratio: 0.5, a: first ? node : layout, b: first ? layout : node };
  }
  const a = insertBeside(layout.a, target, node, zone);
  const b = insertBeside(layout.b, target, node, zone);
  return a === layout.a && b === layout.b ? layout : { ...layout, a, b };
}

/** Update the ratio of the split at `path`. */
export function setSplitRatio(node: LayoutNode, path: TreePath, ratio: number): LayoutNode {
  if (node.type !== "split") return node;
  if (path.length === 0) return { ...node, ratio: clampRatio(ratio) };
  const [head, ...rest] = path;
  const child = setSplitRatio(node[head], rest, ratio);
  return child === node[head] ? node : { ...node, [head]: child };
}

function halves(node: Extract<LayoutNode, { type: "split" }>, r: Rect): [Rect, Rect] {
  if (node.dir === "h") {
    const w = r.w * node.ratio;
    return [
      { x: r.x, y: r.y, w, h: r.h },
      { x: r.x + w, y: r.y, w: r.w - w, h: r.h },
    ];
  }
  const h = r.h * node.ratio;
  return [
    { x: r.x, y: r.y, w: r.w, h },
    { x: r.x, y: r.y + h, w: r.w, h: r.h - h },
  ];
}

const FULL: Rect = { x: 0, y: 0, w: 1, h: 1 };

/** Where each pane sits. */
export function paneRects(layout: LayoutNode): Map<string, Rect> {
  const out = new Map<string, Rect>();
  const walk = (node: LayoutNode, r: Rect) => {
    if (node.type === "pane") {
      out.set(node.id, r);
      return;
    }
    const [a, b] = halves(node, r);
    walk(node.a, a);
    walk(node.b, b);
  };
  walk(layout, FULL);
  return out;
}

/** Every split's divider, outermost first. */
export function dividers(layout: LayoutNode): Divider[] {
  const out: Divider[] = [];
  const walk = (node: LayoutNode, r: Rect, path: TreePath) => {
    if (node.type === "pane") return;
    out.push({ path, dir: node.dir, ratio: node.ratio, rect: r });
    const [a, b] = halves(node, r);
    walk(node.a, a, [...path, "a"]);
    walk(node.b, b, [...path, "b"]);
  };
  walk(layout, FULL, []);
  return out;
}

/** The pane geometrically next to `id` in direction `dir`, for keyboard navigation. */
export function findNeighbor(layout: LayoutNode, id: string, dir: NavDir): string | null {
  const rects = paneRects(layout);
  const cur = rects.get(id);
  if (!cur) return null;
  const cx = cur.x + cur.w / 2;
  const cy = cur.y + cur.h / 2;
  const eps = 1e-4;
  let best: string | null = null;
  let bestScore = Infinity;

  for (const [other, r] of rects) {
    if (other === id) continue;
    let gap: number;
    let overlap: number;
    let offset: number;
    if (dir === "left" || dir === "right") {
      if (dir === "left" ? r.x + r.w > cur.x + eps : r.x < cur.x + cur.w - eps) continue;
      gap = dir === "left" ? cur.x - (r.x + r.w) : r.x - (cur.x + cur.w);
      overlap = Math.min(cur.y + cur.h, r.y + r.h) - Math.max(cur.y, r.y);
      offset = Math.abs(cy - (r.y + r.h / 2));
    } else {
      if (dir === "up" ? r.y + r.h > cur.y + eps : r.y < cur.y + cur.h - eps) continue;
      gap = dir === "up" ? cur.y - (r.y + r.h) : r.y - (cur.y + cur.h);
      overlap = Math.min(cur.x + cur.w, r.x + r.w) - Math.max(cur.x, r.x);
      offset = Math.abs(cx - (r.x + r.w / 2));
    }
    const score = gap * 100 + (overlap > eps ? 0 : 10) + offset;
    if (score < bestScore) {
      bestScore = score;
      best = other;
    }
  }
  return best;
}

/** Id of the pinned persistent-commands tab. */
export const TUNNELS_TAB = "@tunnels";

export interface SavedTerm {
  id: string;
  host: string;
  title: string;
  workdir?: string;
}

export interface SavedTab {
  id: string;
  host: string;
  layout: LayoutNode;
  /** The focused pane. */
  focus: string;
}

/** session.json as written by any version; fields of older ones are optional. */
export interface StoredSession {
  selected?: string;
  terms?: SavedTerm[];
  /** Tabs; before split panes (no `terms`) the terminals, one per tab. */
  tabs?: unknown[];
  /** Active tab per host: a tab id, or TUNNELS_TAB. */
  activeByHost?: Record<string, string>;
  /** v0.1.7 tab groups, read only to find the active terminal. */
  groups?: Record<string, { activeTabId?: string }>;
  activeGroupByHost?: Record<string, string>;
  tunnelsOpen?: boolean;
}

/**
 * Terminals, tabs and active tabs from a saved session, checked against each
 * other. Sessions from before split panes become one tab per terminal (with
 * the terminal's id), and a terminal no tab refers to gets a tab of its own.
 */
export function restoreSession(saved: StoredSession): {
  terms: SavedTerm[];
  tabs: SavedTab[];
  activeByHost: Record<string, string>;
} {
  const legacy = !Array.isArray(saved.terms);
  const raw = (legacy ? saved.tabs : saved.terms) ?? [];
  const terms = (raw as SavedTerm[]).filter((t) => typeof t?.id === "string" && typeof t?.host === "string");
  const hostOf = new Map(terms.map((t) => [t.id, t.host]));
  const used = new Set<string>();
  const tabs: SavedTab[] = [];

  if (!legacy) {
    for (const t of (saved.tabs ?? []) as Partial<SavedTab>[]) {
      if (typeof t?.id !== "string" || typeof t.host !== "string") continue;
      const layout = normalizeLayout(t.layout, (id) => {
        if (hostOf.get(id) !== t.host || used.has(id)) return false;
        used.add(id);
        return true;
      });
      if (!layout) continue;
      const panes = listPanes(layout);
      tabs.push({ id: t.id, host: t.host, layout, focus: panes.includes(t.focus!) ? t.focus! : panes[0] });
    }
  }
  for (const t of terms) {
    if (!used.has(t.id)) tabs.push({ id: t.id, host: t.host, layout: { type: "pane", id: t.id }, focus: t.id });
  }

  const activeByHost: Record<string, string> = {};
  for (const host of new Set(tabs.map((t) => t.host))) {
    const groupId = saved.activeGroupByHost?.[host];
    const want =
      saved.activeByHost?.[host] ??
      (saved.tunnelsOpen && host === saved.selected
        ? TUNNELS_TAB
        : groupId
          ? saved.groups?.[groupId]?.activeTabId
          : undefined);
    const ok = want === TUNNELS_TAB || tabs.some((t) => t.id === want && t.host === host);
    activeByHost[host] = ok ? want! : tabs.find((t) => t.host === host)!.id;
  }
  // Closing the selected host's last pane intentionally leaves the pinned
  // tab active. Restoring that selection must not initiate a new SSH session.
  if (saved.selected && saved.activeByHost?.[saved.selected] === TUNNELS_TAB) {
    activeByHost[saved.selected] = TUNNELS_TAB;
  }
  return { terms, tabs, activeByHost };
}

/** The edge of `rect` nearest to the pointer: where a dropped tab goes. */
export function detectDropZone(
  rect: { left: number; top: number; width: number; height: number },
  clientX: number,
  clientY: number,
): DropZone {
  const rx = rect.width > 0 ? (clientX - rect.left) / rect.width : 0.5;
  const ry = rect.height > 0 ? (clientY - rect.top) / rect.height : 0.5;
  const d = { left: rx, right: 1 - rx, top: ry, bottom: 1 - ry };
  return (Object.keys(d) as DropZone[]).reduce((a, b) => (d[b] < d[a] ? b : a));
}

/**
 * Validate a layout read from disk. Panes for which `keep` is false are
 * dropped (their sibling takes the space); null when no pane is left.
 */
export function normalizeLayout(node: unknown, keep: (id: string) => boolean): LayoutNode | null {
  if (!node || typeof node !== "object") return null;
  const n = node as Record<string, unknown>;
  if (n.type === "pane") return typeof n.id === "string" && keep(n.id) ? { type: "pane", id: n.id } : null;
  if (n.type !== "split") return null;
  const a = normalizeLayout(n.a, keep);
  const b = normalizeLayout(n.b, keep);
  if (!a || !b) return a ?? b;
  return { type: "split", dir: n.dir === "v" ? "v" : "h", ratio: clampRatio(Number(n.ratio)), a, b };
}
