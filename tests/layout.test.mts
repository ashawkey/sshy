import {
  detectDropZone,
  dividers,
  findNeighbor,
  insertBeside,
  listPanes,
  normalizeLayout,
  paneRects,
  removePane,
  restoreSession,
  setSplitRatio,
  type LayoutNode,
} from "../src/lib/layout.ts";

let fail = 0;
const t = (name: string, got: unknown, want: unknown) => {
  const ok = JSON.stringify(got) === JSON.stringify(want);
  if (!ok) fail++;
  console.log(ok ? "ok  " : "FAIL", name, ok ? "" : JSON.stringify({ got, want }));
};
const pane = (id: string): LayoutNode => ({ type: "pane", id });

// Splitting: p1 | p2, then p2 split down -> p1 | (p2 / p3)
const s1 = insertBeside(pane("p1"), "p1", pane("p2"), "right");
t("split right", s1, { type: "split", dir: "h", ratio: 0.5, a: pane("p1"), b: pane("p2") });
const s2 = insertBeside(s1, "p2", pane("p3"), "bottom");
t("panes in order", listPanes(s2), ["p1", "p2", "p3"]);
t("left/top insert before", insertBeside(pane("p1"), "p1", pane("p0"), "top"), {
  type: "split",
  dir: "v",
  ratio: 0.5,
  a: pane("p0"),
  b: pane("p1"),
});
t("unknown target is a no-op", insertBeside(s1, "nope", pane("x"), "left"), s1);

// Removing promotes the sibling
t("remove promotes sibling", removePane(s2, "p2"), { ...s1, b: pane("p3") });
t("remove last pane", removePane(pane("p1"), "p1"), null);

// Ratios are clamped, and nested paths work
t("ratio clamped", (setSplitRatio(s1, [], 0.99) as { ratio: number }).ratio, 0.85);
t("nested ratio", ((setSplitRatio(s2, ["b"], 0.3) as { b: { ratio: number } }).b).ratio, 0.3);

// Geometry: p1 left half, p2 top right, p3 bottom right
const rects = paneRects(s2);
t("rect p1", rects.get("p1"), { x: 0, y: 0, w: 0.5, h: 1 });
t("rect p3", rects.get("p3"), { x: 0.5, y: 0.5, w: 0.5, h: 0.5 });
t("dividers", dividers(s2).map((d) => [d.path.join(""), d.dir]), [["", "h"], ["b", "v"]]);

// Neighbour navigation
t("p1 -> right", ["p2", "p3"].includes(findNeighbor(s2, "p1", "right")!), true);
t("p2 -> left", findNeighbor(s2, "p2", "left"), "p1");
t("p3 -> left", findNeighbor(s2, "p3", "left"), "p1");
t("p2 -> down", findNeighbor(s2, "p2", "down"), "p3");
t("p3 -> up", findNeighbor(s2, "p3", "up"), "p2");
t("p1 -> left: none", findNeighbor(s2, "p1", "left"), null);

// Drop zones: the nearest edge
const box = { left: 0, top: 0, width: 400, height: 200 };
t("zone left", detectDropZone(box, 20, 100), "left");
t("zone right", detectDropZone(box, 380, 100), "right");
t("zone top", detectDropZone(box, 200, 10), "top");
t("zone bottom", detectDropZone(box, 200, 190), "bottom");

// Saved layouts are validated: unknown panes dropped, junk rejected
t("normalize drops panes", normalizeLayout(s2, (id) => id !== "p2"), { ...s1, b: pane("p3") });
t("normalize junk", normalizeLayout({ type: "group", groupId: "g1" }, () => true), null);

// Sessions from before split panes: one tab per terminal, active tab kept
const terms = [
  { id: "t1", host: "h", title: "a" },
  { id: "t2", host: "h", title: "b" },
];
const legacy = restoreSession({ selected: "h", tabs: terms, activeByHost: { h: "t2" } });
t("legacy terms", legacy.terms.map((x) => x.id), ["t1", "t2"]);
t("legacy tabs", legacy.tabs.map((x) => [x.id, x.focus]), [["t1", "t1"], ["t2", "t2"]]);
t("legacy active", legacy.activeByHost, { h: "t2" });

// v0.1.7 tab groups: active terminal taken from the active group, or tunnels
const v017 = restoreSession({
  selected: "h",
  tabs: terms,
  groups: { g1: { activeTabId: "t2" } },
  activeGroupByHost: { h: "g1" },
});
t("v0.1.7 active from group", v017.activeByHost, { h: "t2" });
t("v0.1.7 tunnels open", restoreSession({ selected: "h", tabs: terms, tunnelsOpen: true }).activeByHost, {
  h: "@tunnels",
});

// Current format: a split tab; a pane of another host and a duplicate are dropped,
// a terminal no tab holds gets its own tab, a missing active tab falls back.
const cur = restoreSession({
  selected: "h",
  terms: [...terms, { id: "t3", host: "h", title: "c" }, { id: "x", host: "other", title: "x" }],
  tabs: [
    { id: "A", host: "h", layout: { type: "split", dir: "h", ratio: 0.4, a: pane("t1"), b: pane("x") }, focus: "x" },
    { id: "B", host: "h", layout: { type: "split", dir: "v", ratio: 0.5, a: pane("t2"), b: pane("t1") }, focus: "t2" },
  ],
  activeByHost: { h: "gone" },
});
t("current tabs", cur.tabs.map((x) => [x.id, x.layout.type, x.focus]), [
  ["A", "pane", "t1"],
  ["B", "pane", "t2"],
  ["t3", "pane", "t3"],
  ["x", "pane", "x"],
]);
t("current active fallback", cur.activeByHost, { h: "A", other: "x" });
t("closing the last SSH pane preserves the pinned tab on restore", restoreSession({
  selected: "h", terms: [], tabs: [], activeByHost: { h: "@tunnels" },
}), { terms: [], tabs: [], activeByHost: { h: "@tunnels" } });

console.log(fail ? `${fail} failed` : "all passed");
if (fail) process.exit(1);
