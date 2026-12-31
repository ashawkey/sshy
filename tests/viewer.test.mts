import assert from "node:assert/strict";
import { test } from "node:test";
import { parseCsv } from "../src/lib/csv.ts";
import { diffRows, diffStats, foldRows, splitRows } from "../src/lib/diff.ts";
import { findDiffMatches, findOffsets, MAX_FIND_MATCHES } from "../src/lib/find.ts";
import { renderMarkdown, renderNotebook } from "../src/lib/highlight.ts";

test("CSV preserves a final quoted empty record, but not a phantom trailing row", () => {
  for (const end of ["", "\n", "\r\n"]) {
    assert.deepEqual(parseCsv(`a\r\n""${end}`).rows, [["a"], [""]]);
  }
  assert.deepEqual(parseCsv('""').rows, [[""]]);
  assert.deepEqual(parseCsv("").rows, []);
  assert.deepEqual(parseCsv('a\n""', ",", 1), { rows: [["a"]], truncated: true });
});

test("find returns original UTF-16 boundaries across expanding lowercase mappings", () => {
  assert.deepEqual(findOffsets("İx😀İX", "x"), [[1, 2], [5, 6]]);
  assert.deepEqual(findOffsets("İx😀İX", "X"), [[5, 6]]);
  assert.deepEqual(findOffsets("İx", "i"), [[0, 1]]);
  assert.deepEqual(findOffsets("😀İx", "i\u0307x"), [[2, 4]]);
  assert.deepEqual(findOffsets("foo\nbar", "foobar"), []);
  assert.deepEqual(findOffsets("aaaa", "aa"), [[0, 2], [2, 4]]);
  assert.equal(findOffsets("a".repeat(MAX_FIND_MATCHES + 1), "a").length, MAX_FIND_MATCHES);
});

test("diff find keeps display order, cell boundaries and original offsets", () => {
  const prefix = "hidden\n".repeat(12);
  const rows = diffRows(prefix + "İXx\n", prefix + "x!\n");
  assert.ok(rows);
  const folded = foldRows(rows);
  const split = splitRows(folded);
  assert.deepEqual(findDiffMatches(split, "x"), [
    { row: 4, side: 0, start: 1, end: 2 },
    { row: 4, side: 0, start: 2, end: 3 },
    { row: 4, side: 1, start: 0, end: 1 },
  ]);
  assert.deepEqual(findDiffMatches(split, "xx!"), []);
  assert.deepEqual(findDiffMatches(folded, "X"), [{ row: 4, side: 0, start: 1, end: 2 }]);
  assert.equal(findDiffMatches(folded, "hidden").length, 3);
  assert.equal(findDiffMatches(rows, "hidden").length, 12);
});

test("diff find caps hits across rows and within the final cell", () => {
  const rows = diffRows("", "x\n".repeat(MAX_FIND_MATCHES - 1) + "xxx\nx\n");
  assert.ok(rows);
  const hits = findDiffMatches(splitRows(rows), "x");
  assert.equal(hits.length, MAX_FIND_MATCHES);
  assert.deepEqual(hits.at(-1), { row: MAX_FIND_MATCHES - 1, side: 1, start: 0, end: 1 });
});

test("a timed-out comparison is not a whole-file replacement", () => {
  assert.equal(diffRows("old\n", "new\n", -1), null);
  const deleted = diffRows("first\nlast\n", "");
  assert.ok(deleted);
  assert.deepEqual(diffStats(deleted), { added: 0, removed: 2 });
  assert.deepEqual(deleted.map((r) => r.kind), ["del", "del"]);
});

test("large unchanged gaps expand without spreading rows as function arguments", () => {
  const text = "x\n".repeat(150_000);
  const rows = diffRows(text, text);
  assert.ok(rows);
  assert.deepEqual(foldRows(rows), [{ kind: "gap", count: 150_000, id: 0 }]);
  assert.equal(foldRows(rows, new Set([0])).length, 150_000);
});

test("Markdown keeps fragments and assigns stable, collision-free heading ids", () => {
  const source = "# **Intro** `Here`!\n## Intro Here-1\n## Intro Here\n# 世界\n[local](#intro-here) [next](dir/other.md#intro-here-2)";
  const html = renderMarkdown(source, () => false);
  assert.deepEqual([...html.matchAll(/<h\d id="([^"]+)"/g)].map((m) => m[1]), ["intro-here", "intro-here-1", "intro-here-2", "世界"]);
  assert.match(html, /href="#intro-here" data-external/);
  assert.match(html, /data-rel="dir\/other.md#intro-here-2"/);
  assert.equal(renderMarkdown(source, () => false), html);
});

test("notebook Markdown shares heading ids across cells and outputs", () => {
  const notebook = { cells: [
    { cell_type: "markdown", source: "# Title" },
    { cell_type: "code", source: "", outputs: [{ data: { "text/markdown": "# Title" } }] },
    { cell_type: "markdown", source: "# Title" },
  ] };
  const html = renderNotebook(JSON.stringify(notebook), () => false);
  assert.deepEqual([...html.matchAll(/<h1 id="([^"]+)"/g)].map((m) => m[1]), ["title", "title-1", "title-2"]);
});
