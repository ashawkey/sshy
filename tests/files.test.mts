import { FuzzyIndex, fuzzyFilter, fuzzyMatch, markRuns, preparePath, rangeRuns, type FuzzyHit } from "../src/lib/fuzzy.ts";
import { diffRows, foldRows, diffStats, splitRows } from "../src/lib/diff.ts";
import { parseCsv } from "../src/lib/csv.ts";
import { languageFor, fileIcon, formatSize, csvDelimiter } from "../src/lib/filetype.ts";
import { resolveWorkdir, joinPath, relativeTo, baseName, parentPath, pathCrumbs, tildePath, cdCommand, dragClientPoint, dropFolderLabel, splitDisplayPath } from "../src/lib/paths.ts";

let fail = 0;
const t = (n: string, g: unknown, w: unknown) => {
  const ok = JSON.stringify(g) === JSON.stringify(w);
  if (!ok) fail++;
  console.log(ok ? "ok  " : "FAIL", n, ok ? "" : JSON.stringify({ g, w }));
};

// fuzzy
t("subsequence", fuzzyMatch("src/lib/app.svelte.ts", "app")?.positions, [8, 9, 10]);
t("no match", fuzzyMatch("src/main.ts", "xyz"), null);
t("file name first", fuzzyFilter(["app/main.rs", "src/app.ts", "a/p/p.txt"], "app").map((h) => h.path)[0], "src/app.ts");
t("limit", fuzzyFilter(["a1", "a2", "a3"], "a", 2).length, 2);
t("empty query", fuzzyMatch("x", "")?.positions, []);
t("zero limit", fuzzyFilter(["abc"], "a", 0), []);
t("folded positions stay in original path", fuzzyMatch("İx", "x")?.positions, [1]);
t("folded query maps once per character", fuzzyMatch("İ/İx", "İx")?.positions, [2, 3]);
t("match in basename after many starts", fuzzyMatch("aaaaaaaaaa/abc", "abc")?.positions, [11, 12, 13]);
t("astral highlight", markRuns("x😀", [1]), [{ text: "x", hit: false }, { text: "😀", hit: true }]);
const paths = Array.from({ length: 300 }, (_, i) => `${i % 3 ? "src" : "lib"}/${300 - i}/file${i}.ts`);
const index = paths.map(preparePath);
for (const q of ["f", "s T", "i1", "zz"]) {
  const ranked = paths.flatMap((p) => fuzzyMatch(p, q) ?? [])
    .sort((a, b) => b.score - a.score || a.path.length - b.path.length || a.path.localeCompare(b.path));
  t(`bounded index matches full ranking: ${q}`, fuzzyFilter(index, q), ranked.slice(0, 50));
}

// Delay replies to exercise typing, cancellation and index reuse deterministically.
const sent: (string | string[])[] = [];
let stopped = 0;
const worker = {
  postMessage: (data: string | string[]) => sent.push(data),
  onmessage: (_event: { data: FuzzyHit[] }) => {},
  terminate: () => stopped++,
};
const large = [...paths, ...Array(6_000).fill("other.txt")];
const remote = new FuzzyIndex(large, () => worker as unknown as Worker);
const results: FuzzyHit[][] = [];
const collect = (hits: FuzzyHit[]) => results.push(hits);
new FuzzyIndex(paths, () => worker as unknown as Worker).filter("i1", collect);
t("small index answers synchronously without a worker", [results.pop(), sent], [fuzzyFilter(paths, "i1"), []]);
for (const q of ["f", "fi", "file1"]) remote.filter(q, collect);
t("send paths once and one query at a time", [JSON.stringify(sent[0]) === JSON.stringify(large), sent.slice(1)], [true, ["f"]]);
worker.onmessage({ data: fuzzyFilter(index, "f") });
t("skip superseded reply and intermediate query", [results, sent.slice(1)], [[], ["f", "file1"]]);
worker.onmessage({ data: fuzzyFilter(index, "file1") });
t("publish latest ranking", results.pop(), fuzzyFilter(large, "file1"));
remote.filter("i1", collect);
t("reuse worker index", sent.slice(1), ["f", "file1", "i1"]);
remote.dispose();
worker.onmessage({ data: fuzzyFilter(index, "i1") });
t("discard late reply after disposal", [stopped, remote.loaded, results], [1, false, []]);
new FuzzyIndex(large, () => { throw Error("worker unavailable"); }).filter("f", collect);
t("worker fallback preserves ordering", results.pop(), fuzzyFilter(large, "f"));

t("runs", markRuns("abc", [1]), [{ text: "a", hit: false }, { text: "b", hit: true }, { text: "c", hit: false }]);
t("range runs", rangeRuns("hello world", [[6, 11]]), [{ text: "hello ", hit: false }, { text: "world", hit: true }]);

// diff
const rows = diffRows("a\nb\nc\n", "a\nB\nc\nd\n");
t("diff kinds", rows.map((r) => r.kind), ["same", "del", "add", "same", "add"]);
t("diff numbers", rows.map((r) => ("oldNo" in r ? [r.oldNo, r.newNo] : null)), [[1, 1], [2, null], [null, 2], [3, 3], [null, 4]]);
t("stats", diffStats(rows), { added: 2, removed: 1 });
const long = Array.from({ length: 30 }, (_, i) => `l${i}`).join("\n") + "\n";
const folded = foldRows(diffRows(long, long.replace("l15\n", "X\n")));
t("folded", folded.map((r) => (r.kind === "gap" ? `gap${r.count}` : r.kind)).join(","),
  "gap12,same,same,same,del,add,same,same,same,gap11");
t("open gap", foldRows(diffRows(long, long.replace("l15\n", "X\n")), new Set([0])).filter((r) => r.kind === "gap").length, 1);

const sp = splitRows(diffRows("a\nb\nc\n", "a\nB\nC\nD\n"));
t("split pairs", sp.map((r) => (r.kind === "pair" ? `${r.left.kind}:${r.right.kind}` : "gap")), ["same:same", "del:add", "del:add", "empty:add"]);

// csv
t("csv", parseCsv('a,b\n"x, y","say ""hi"""\r\n1,2').rows, [["a", "b"], ["x, y", 'say "hi"'], ["1", "2"]]);
t("csv limit", parseCsv("1\n2\n3\n", ",", 2), { rows: [["1"], ["2"]], truncated: true });
t("tsv", parseCsv("a\tb\n", "\t").rows, [["a", "b"]]);

// filetype
t("lang ext", languageFor("main.rs"), "rust");
t("lang name", languageFor("Dockerfile"), "dockerfile");
t("lang none", languageFor("notes.xyz"), null);
t("icon", [fileIcon("a.png", false), fileIcon("x", true), fileIcon("a.bin", false)], ["image", "folder", "file"]);
t("size", [formatSize(10), formatSize(1536), formatSize(5 * 1024 * 1024)], ["10 B", "1.5 KB", "5.0 MB"]);
t("csv delim", [csvDelimiter("a.CSV"), csvDelimiter("a.tsv"), csvDelimiter("a.txt")], [",", "\t", null]);

// paths
t("workdir ~", resolveWorkdir("~/proj", "/home/me"), "/home/me/proj");
t("workdir home", resolveWorkdir("~", "/home/me"), "/home/me");
t("workdir abs", resolveWorkdir("/var/log", "/home/me"), "/var/log");
t("workdir relative", resolveWorkdir("proj", "/home/me"), null);
t("workdir win", resolveWorkdir("~\\code", "C:\\Users\\me"), "C:\\Users\\me\\code");
t("join", [joinPath("/", "a"), joinPath("/x", "a"), joinPath("C:\\", "a")], ["/a", "/x/a", "C:\\a"]);
t("relative", [relativeTo("/a", "/a/b/c"), relativeTo("/a", "/a"), relativeTo("/a", "/ab"), relativeTo("/", "/x")], ["b/c", "", null, "x"]);
t("base", [baseName("/a/b.txt"), baseName("/"), baseName("C:\\x\\y")], ["b.txt", "/", "y"]);
t("parent", [parentPath("/a/b"), parentPath("/a"), parentPath("/"), parentPath("C:\\x"), parentPath("C:\\")], ["/a", "/", null, "C:\\", null]);
t("tilde", [tildePath("/home/me/x", "/home/me"), tildePath("/etc", "/home/me")], ["~/x", "/etc"]);
t("posix literal backslash", [baseName("/a/b\\c"), baseName("b\\c"), parentPath("/a/b\\c")], ["b\\c", "b\\c", "/a"]);
t("posix trailing backslash", [joinPath("/a\\", "b"), baseName("/a\\"), relativeTo("/a\\", "/a\\/b"), relativeTo("/a", "/a\\b")],
  ["/a\\/b", "a\\", "b", null]);
t("posix display leaf", splitDisplayPath("~/proj/a\\b"), { prefix: "~/proj", leaf: "/a\\b" });
t("windows relative display", splitDisplayPath("proj\\src", true), { prefix: "proj", leaf: "\\src" });
t("windows mixed separators", relativeTo("D:/work", "D:\\work\\file.rs"), "file.rs");
t("crumbs posix", pathCrumbs("/home/me/proj"), [
  { label: "/", path: "/" },
  { label: "home", path: "/home" },
  { label: "me", path: "/home/me" },
  { label: "proj", path: "/home/me/proj" },
]);
t("crumbs win", pathCrumbs("C:\\Users\\me"), [
  { label: "C:\\", path: "C:\\" },
  { label: "Users", path: "C:\\Users" },
  { label: "me", path: "C:\\Users\\me" },
]);
t("cd", cdCommand("/it's", false), "cd -- '/it'\\''s'");
t("cd pwsh", cdCommand("C:\\it's", true), "Set-Location -LiteralPath 'C:\\it''s'");
t("drag pt macos", dragClientPoint(1050, 300, "macos", 2), { x: 1050, y: 300 });
t("drag pt linux", dragClientPoint(1050, 300, "linux", 2), { x: 1050, y: 300 });
t("drag pt win", dragClientPoint(2100, 600, "windows", 2), { x: 1050, y: 300 });
t("drag pt win bad dpr", dragClientPoint(500, 200, "windows", 0), { x: 500, y: 200 });
t("drop label root", dropFolderLabel("/home/me/proj", "/home/me/proj", "/home/me"), "proj");
t("drop label home", dropFolderLabel("/home/me", "/home/me", "/home/me"), "~");
t("drop label sub", dropFolderLabel("/home/me/proj/src/ui", "/home/me/proj", "/home/me"), "src/ui");
t("drop label crumb", dropFolderLabel("/home/me/other", "/home/me/proj", "/home/me"), "~/other");
t("split path nested", splitDisplayPath("~/projects/diffusion/src"), { prefix: "~/projects/diffusion", leaf: "/src" });
t("split path top", splitDisplayPath("/tmp"), { prefix: "", leaf: "/tmp" });
t("split path home", splitDisplayPath("~"), { prefix: "", leaf: "~" });
t("split path win", splitDisplayPath("C:\\Users\\me\\docs"), { prefix: "C:\\Users\\me", leaf: "\\docs" });
t("split path win root", splitDisplayPath("C:\\"), { prefix: "", leaf: "C:\\" });

console.log(fail ? `${fail} failed` : "all passed");
if (fail) process.exit(1);
