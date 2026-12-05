import {
  detectDropZone,
  findGroupNeighbor,
  listGroupIds,
  moveTab,
  normalizeHostLayout,
  removeTabFromLayout,
  setSplitRatio,
  splitGroupWithNewTab,
  type LayoutNode,
  type TabGroup,
} from "../src/lib/layout.ts";

let fail = 0;
const t = (name: string, got: unknown, want: unknown) => {
  const ok = JSON.stringify(got) === JSON.stringify(want);
  if (!ok) fail++;
  console.log(ok ? "ok  " : "FAIL", name, ok ? "" : JSON.stringify({ got, want }));
};

// Split a single group into two horizontal groups
const g1: TabGroup = { id: "g1", tabIds: ["t1", "t2"], activeTabId: "t1" };
const l0: LayoutNode = { type: "group", groupId: "g1" };
const s1 = splitGroupWithNewTab(l0, { g1 }, "g1", "g2", "t3", "h");
t("split creates two groups", listGroupIds(s1.layout), ["g1", "g2"]);
t("new group has new tab", s1.groups.g2, { id: "g2", tabIds: ["t3"], activeTabId: "t3" });

// Resize ratio is clamped
const resized = setSplitRatio(s1.layout, [], 0.99);
t("ratio clamped max", resized.type === "split" ? resized.ratio : 0, 0.85);
const resizedMin = setSplitRatio(s1.layout, [], 0.01);
t("ratio clamped min", resizedMin.type === "split" ? resizedMin.ratio : 0, 0.15);

// Drag tab from g2 back into g1 (merge) -> g2 is pruned automatically
const merged = moveTab(s1.layout, s1.groups, "t3", "g2", "g1", "center", "g3", 1);
t("merge prunes empty source group", merged.layout, { type: "group", groupId: "g1" });
t("merge inserts at index", merged.groups.g1.tabIds, ["t1", "t3", "t2"]);
t("merge removes empty group entry", "g2" in merged.groups, false);

// Reorder within same group
const reordered = moveTab(merged.layout, merged.groups, "t2", "g1", "g1", "center", "g4", 0);
t("reorder within group", reordered.groups.g1.tabIds, ["t2", "t1", "t3"]);

// Drag tab to bottom edge of same group -> vertical split
const vSplit = moveTab(reordered.layout, reordered.groups, "t3", "g1", "g1", "bottom", "g5");
t("drag to bottom splits vertically", vSplit.layout, {
  type: "split",
  dir: "v",
  ratio: 0.5,
  a: { type: "group", groupId: "g1" },
  b: { type: "group", groupId: "g5" },
});
t("source group lost moved tab", vSplit.groups.g1.tabIds, ["t2", "t1"]);
t("new group got moved tab", vSplit.groups.g5.tabIds, ["t3"]);

// Splitting a 1-tab group against itself is a no-op
const noop = moveTab(vSplit.layout, vSplit.groups, "t3", "g5", "g5", "right", "g6");
t("self-split of 1-tab group is no-op", noop.layout, vSplit.layout);

// Close last tab in g5 -> prunes g5 back to g1
const closed = removeTabFromLayout(vSplit.layout, vSplit.groups, "t3");
t("closing last tab prunes group", closed.layout, { type: "group", groupId: "g1" });
t("next active group is g1", closed.nextActiveGroupId, "g1");

// Geometric neighbor navigation in a 3-group layout: g1 | (g2 / g3)
const three: LayoutNode = {
  type: "split",
  dir: "h",
  ratio: 0.5,
  a: { type: "group", groupId: "g1" },
  b: {
    type: "split",
    dir: "v",
    ratio: 0.5,
    a: { type: "group", groupId: "g2" },
    b: { type: "group", groupId: "g3" },
  },
};
t("g1 -> right -> g2/g3", findGroupNeighbor(three, "g1", "right") !== null, true);
t("g2 -> left -> g1", findGroupNeighbor(three, "g2", "left"), "g1");
t("g3 -> left -> g1", findGroupNeighbor(three, "g3", "left"), "g1");
t("g2 -> down -> g3", findGroupNeighbor(three, "g2", "down"), "g3");
t("g3 -> up -> g2", findGroupNeighbor(three, "g3", "up"), "g2");
t("g1 -> left -> null", findGroupNeighbor(three, "g1", "left"), null);

// Drop zone detection
const box = { left: 0, top: 0, width: 400, height: 200 };
t("zone center", detectDropZone(box, 200, 100), "center");
t("zone left", detectDropZone(box, 20, 100), "left");
t("zone right", detectDropZone(box, 380, 100), "right");
t("zone top", detectDropZone(box, 200, 10), "top");
t("zone bottom", detectDropZone(box, 200, 190), "bottom");

// Legacy session migration
let seq = 0;
const migrated = normalizeHostLayout(["t1", "t2"], undefined, undefined, "t2", () => `g${++seq}`);
t("legacy migration creates single group", migrated?.layout, { type: "group", groupId: "g1" });
t("legacy migration preserves activeTabId", migrated?.groups.g1.activeTabId, "t2");

console.log(fail ? `${fail} failed` : "all passed");
if (fail) process.exit(1);
