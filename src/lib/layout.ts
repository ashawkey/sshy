/**
 * Pure binary-tree layout engine for VS Code–style tab groups.
 *
 * Each host workspace is a tree of `TabGroup` leaves connected by horizontal
 * (`h`) or vertical (`v`) splits. Every terminal stays a plain tab id — no
 * extra pane layer is needed.
 */

export type SplitDir = "h" | "v";
export type DropZone = "center" | "left" | "right" | "top" | "bottom";
export type NavDir = "left" | "right" | "up" | "down";

export interface TabGroup {
  id: string;
  tabIds: string[];
  activeTabId: string;
}

export type LayoutNode =
  | { type: "group"; groupId: string }
  | { type: "split"; dir: SplitDir; ratio: number; a: LayoutNode; b: LayoutNode };

export type TreePath = ("a" | "b")[];

export const MIN_RATIO = 0.15;
export const MAX_RATIO = 0.85;

export function clampRatio(r: number): number {
  if (!Number.isFinite(r)) return 0.5;
  return Math.max(MIN_RATIO, Math.min(MAX_RATIO, r));
}

export function listGroupIds(node: LayoutNode | null | undefined): string[] {
  if (!node) return [];
  if (node.type === "group") return [node.groupId];
  return [...listGroupIds(node.a), ...listGroupIds(node.b)];
}

export function findGroupOfTab(groups: Record<string, TabGroup>, tabId: string): string | null {
  for (const g of Object.values(groups)) {
    if (g.tabIds.includes(tabId)) return g.id;
  }
  return null;
}

/** Remove a group leaf from the tree, promoting its sibling. Returns null if empty. */
export function pruneGroup(node: LayoutNode, groupId: string): LayoutNode | null {
  if (node.type === "group") {
    return node.groupId === groupId ? null : node;
  }
  const a = pruneGroup(node.a, groupId);
  const b = pruneGroup(node.b, groupId);
  if (!a && !b) return null;
  if (!a) return b;
  if (!b) return a;
  if (a === node.a && b === node.b) return node;
  return { ...node, a, b };
}

/** Replace a specific group leaf with another subtree. */
export function replaceGroup(node: LayoutNode, targetGroupId: string, replacement: LayoutNode): LayoutNode {
  if (node.type === "group") {
    return node.groupId === targetGroupId ? replacement : node;
  }
  const a = replaceGroup(node.a, targetGroupId, replacement);
  const b = replaceGroup(node.b, targetGroupId, replacement);
  if (a === node.a && b === node.b) return node;
  return { ...node, a, b };
}

/** Update the split ratio at `path`. */
export function setSplitRatio(node: LayoutNode, path: TreePath, ratio: number): LayoutNode {
  if (node.type !== "split") return node;
  if (path.length === 0) {
    return { ...node, ratio: clampRatio(ratio) };
  }
  const [head, ...rest] = path;
  if (head === "a") {
    const a = setSplitRatio(node.a, rest, ratio);
    return a === node.a ? node : { ...node, a };
  }
  const b = setSplitRatio(node.b, rest, ratio);
  return b === node.b ? node : { ...node, b };
}

/** Split `targetGroupId` to create a new sibling group containing `newTabId`. */
export function splitGroupWithNewTab(
  layout: LayoutNode,
  groups: Record<string, TabGroup>,
  targetGroupId: string,
  newGroupId: string,
  newTabId: string,
  dir: SplitDir,
): { layout: LayoutNode; groups: Record<string, TabGroup> } {
  const nextGroups: Record<string, TabGroup> = {
    ...groups,
    [newGroupId]: { id: newGroupId, tabIds: [newTabId], activeTabId: newTabId },
  };
  const nextLayout = replaceGroup(layout, targetGroupId, {
    type: "split",
    dir,
    ratio: 0.5,
    a: { type: "group", groupId: targetGroupId },
    b: { type: "group", groupId: newGroupId },
  });
  return { layout: nextLayout, groups: nextGroups };
}

/**
 * Move a tab via drag-and-drop:
 * - `zone === "center"`: reorder inside the same group or merge into `targetGroupId`
 * - `zone === "left" | "right" | "top" | "bottom"`: split `targetGroupId` in that direction
 * Empty source groups are pruned automatically.
 */
export function moveTab(
  layout: LayoutNode,
  groups: Record<string, TabGroup>,
  tabId: string,
  fromGroupId: string,
  targetGroupId: string,
  zone: DropZone,
  newGroupId: string,
  insertIndex?: number | null,
): { layout: LayoutNode; groups: Record<string, TabGroup>; activeGroupId: string } {
  const src = groups[fromGroupId];
  const dst = groups[targetGroupId];
  if (!src || !dst || !src.tabIds.includes(tabId)) {
    return { layout, groups, activeGroupId: targetGroupId };
  }

  // Splitting a 1-tab group against itself is a no-op.
  if (zone !== "center" && fromGroupId === targetGroupId && src.tabIds.length <= 1) {
    return { layout, groups, activeGroupId: fromGroupId };
  }

  // Reorder within the same group.
  if (zone === "center" && fromGroupId === targetGroupId) {
    const fromIdx = src.tabIds.indexOf(tabId);
    const list = src.tabIds.filter((id) => id !== tabId);
    const rawIdx = insertIndex == null ? list.length : insertIndex > fromIdx ? insertIndex - 1 : insertIndex;
    const idx = Math.max(0, Math.min(list.length, rawIdx));
    list.splice(idx, 0, tabId);
    return {
      layout,
      groups: { ...groups, [fromGroupId]: { ...src, tabIds: list, activeTabId: tabId } },
      activeGroupId: fromGroupId,
    };
  }

  // Remove tab from source group.
  const nextGroups: Record<string, TabGroup> = { ...groups };
  const srcIdx = src.tabIds.indexOf(tabId);
  const srcRest = src.tabIds.filter((id) => id !== tabId);
  let nextLayout = layout;

  if (srcRest.length === 0) {
    delete nextGroups[fromGroupId];
    const pruned = pruneGroup(nextLayout, fromGroupId);
    if (pruned) nextLayout = pruned;
  } else {
    const nextActive =
      src.activeTabId === tabId ? (srcRest[srcIdx] ?? srcRest[srcIdx - 1] ?? srcRest[0]) : src.activeTabId;
    nextGroups[fromGroupId] = { ...src, tabIds: srcRest, activeTabId: nextActive };
  }

  // Merge into target group.
  if (zone === "center") {
    const curDst = nextGroups[targetGroupId];
    const list = [...curDst.tabIds];
    const idx = insertIndex == null ? list.length : Math.max(0, Math.min(list.length, insertIndex));
    list.splice(idx, 0, tabId);
    nextGroups[targetGroupId] = { ...curDst, tabIds: list, activeTabId: tabId };
    return { layout: nextLayout, groups: nextGroups, activeGroupId: targetGroupId };
  }

  // Split target group into a new group.
  nextGroups[newGroupId] = { id: newGroupId, tabIds: [tabId], activeTabId: tabId };
  const dir: SplitDir = zone === "left" || zone === "right" ? "h" : "v";
  const newLeaf: LayoutNode = { type: "group", groupId: newGroupId };
  const targetLeaf: LayoutNode = { type: "group", groupId: targetGroupId };
  const splitNode: LayoutNode =
    zone === "left" || zone === "top"
      ? { type: "split", dir, ratio: 0.5, a: newLeaf, b: targetLeaf }
      : { type: "split", dir, ratio: 0.5, a: targetLeaf, b: newLeaf };

  nextLayout = replaceGroup(nextLayout, targetGroupId, splitNode);
  return { layout: nextLayout, groups: nextGroups, activeGroupId: newGroupId };
}

/** Remove a closed tab from the host's layout, pruning its group if it becomes empty. */
export function removeTabFromLayout(
  layout: LayoutNode,
  groups: Record<string, TabGroup>,
  tabId: string,
): { layout: LayoutNode | null; groups: Record<string, TabGroup>; nextActiveGroupId: string | null } {
  const gid = findGroupOfTab(groups, tabId);
  if (!gid) {
    const ids = listGroupIds(layout);
    return { layout, groups, nextActiveGroupId: ids[0] ?? null };
  }
  const g = groups[gid];
  const idx = g.tabIds.indexOf(tabId);
  const rest = g.tabIds.filter((id) => id !== tabId);
  const nextGroups = { ...groups };

  if (rest.length > 0) {
    const nextActive = g.activeTabId === tabId ? (rest[idx] ?? rest[idx - 1] ?? rest[0]) : g.activeTabId;
    nextGroups[gid] = { ...g, tabIds: rest, activeTabId: nextActive };
    return { layout, groups: nextGroups, nextActiveGroupId: gid };
  }

  delete nextGroups[gid];
  const nextLayout = pruneGroup(layout, gid);
  const remaining = listGroupIds(nextLayout);
  return { layout: nextLayout, groups: nextGroups, nextActiveGroupId: remaining[0] ?? null };
}

interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

function collectRects(node: LayoutNode, rect: Rect, out: Map<string, Rect>) {
  if (node.type === "group") {
    out.set(node.groupId, rect);
    return;
  }
  if (node.dir === "h") {
    const aw = rect.w * node.ratio;
    collectRects(node.a, { x: rect.x, y: rect.y, w: aw, h: rect.h }, out);
    collectRects(node.b, { x: rect.x + aw, y: rect.y, w: rect.w - aw, h: rect.h }, out);
  } else {
    const ah = rect.h * node.ratio;
    collectRects(node.a, { x: rect.x, y: rect.y, w: rect.w, h: ah }, out);
    collectRects(node.b, { x: rect.x, y: rect.y + ah, w: rect.w, h: rect.h - ah }, out);
  }
}

/** Find the geometrically adjacent group in `dir` for keyboard navigation. */
export function findGroupNeighbor(layout: LayoutNode, groupId: string, dir: NavDir): string | null {
  const rects = new Map<string, Rect>();
  collectRects(layout, { x: 0, y: 0, w: 1, h: 1 }, rects);
  const cur = rects.get(groupId);
  if (!cur) return null;

  const cx = cur.x + cur.w / 2;
  const cy = cur.y + cur.h / 2;
  let bestId: string | null = null;
  let bestScore = Infinity;

  for (const [id, r] of rects) {
    if (id === groupId) continue;
    const rx = r.x + r.w / 2;
    const ry = r.y + r.h / 2;
    const eps = 1e-4;
    let primary = 0;
    let crossOverlap = 0;
    let crossDist = 0;

    if (dir === "left") {
      if (r.x + r.w > cur.x + eps) continue;
      primary = cur.x - (r.x + r.w);
      crossOverlap = Math.min(cur.y + cur.h, r.y + r.h) - Math.max(cur.y, r.y);
      crossDist = Math.abs(cy - ry);
    } else if (dir === "right") {
      if (r.x < cur.x + cur.w - eps) continue;
      primary = r.x - (cur.x + cur.w);
      crossOverlap = Math.min(cur.y + cur.h, r.y + r.h) - Math.max(cur.y, r.y);
      crossDist = Math.abs(cy - ry);
    } else if (dir === "up") {
      if (r.y + r.h > cur.y + eps) continue;
      primary = cur.y - (r.y + r.h);
      crossOverlap = Math.min(cur.x + cur.w, r.x + r.w) - Math.max(cur.x, r.x);
      crossDist = Math.abs(cx - rx);
    } else {
      if (r.y < cur.y + cur.h - eps) continue;
      primary = r.y - (cur.y + cur.h);
      crossOverlap = Math.min(cur.x + cur.w, r.x + r.w) - Math.max(cur.x, r.x);
      crossDist = Math.abs(cx - rx);
    }

    const penalty = crossOverlap > eps ? 0 : 10;
    const score = primary * 100 + penalty + crossDist;
    if (score < bestScore) {
      bestScore = score;
      bestId = id;
    }
  }
  return bestId;
}

/** Determine the VS Code–style drop zone for a pointer inside a group rect. */
export function detectDropZone(
  rect: { left: number; top: number; width: number; height: number },
  clientX: number,
  clientY: number,
): DropZone {
  if (rect.width <= 0 || rect.height <= 0) return "center";
  const rx = (clientX - rect.left) / rect.width;
  const ry = (clientY - rect.top) / rect.height;
  const edge = 0.25;
  const dLeft = rx;
  const dRight = 1 - rx;
  const dTop = ry;
  const dBottom = 1 - ry;
  const minEdge = Math.min(dLeft, dRight, dTop, dBottom);
  if (minEdge > edge) return "center";
  if (minEdge === dLeft) return "left";
  if (minEdge === dRight) return "right";
  if (minEdge === dTop) return "top";
  return "bottom";
}

/**
 * Reconcile saved layout/groups for a host against its actual tab ids.
 * Also migrates legacy layouts (where no `layoutByHost` existed).
 */
export function normalizeHostLayout(
  hostTabIds: string[],
  savedLayout: LayoutNode | undefined,
  savedGroups: Record<string, TabGroup> | undefined,
  fallbackActiveTabId: string | undefined,
  makeGroupId: () => string,
): { layout: LayoutNode; groups: Record<string, TabGroup> } | null {
  if (hostTabIds.length === 0) return null;
  const validSet = new Set(hostTabIds);
  const seen = new Set<string>();
  const outGroups: Record<string, TabGroup> = {};

  function cleanNode(node: LayoutNode): LayoutNode | null {
    if (node.type === "group") {
      const raw = savedGroups?.[node.groupId];
      if (!raw || !Array.isArray(raw.tabIds)) return null;
      const tabIds = raw.tabIds.filter((id) => validSet.has(id) && !seen.has(id));
      for (const id of tabIds) seen.add(id);
      if (tabIds.length === 0) return null;
      const activeTabId = tabIds.includes(raw.activeTabId) ? raw.activeTabId : tabIds[0];
      outGroups[node.groupId] = { id: node.groupId, tabIds, activeTabId };
      return { type: "group", groupId: node.groupId };
    }
    const a = cleanNode(node.a);
    const b = cleanNode(node.b);
    if (!a && !b) return null;
    if (!a) return b;
    if (!b) return a;
    return { type: "split", dir: node.dir === "v" ? "v" : "h", ratio: clampRatio(node.ratio), a, b };
  }

  let layout = savedLayout ? cleanNode(savedLayout) : null;
  const missing = hostTabIds.filter((id) => !seen.has(id));

  if (!layout) {
    const gid = makeGroupId();
    const activeTabId =
      fallbackActiveTabId && validSet.has(fallbackActiveTabId) ? fallbackActiveTabId : hostTabIds[0];
    outGroups[gid] = { id: gid, tabIds: [...hostTabIds], activeTabId };
    layout = { type: "group", groupId: gid };
  } else if (missing.length > 0) {
    const firstId = listGroupIds(layout)[0];
    outGroups[firstId] = {
      ...outGroups[firstId],
      tabIds: [...outGroups[firstId].tabIds, ...missing],
    };
  }

  return { layout, groups: outGroups };
}
