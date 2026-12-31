import {
  FileStatCache,
  findFileCandidates,
  normalizePath,
  parseFileUri,
  resolveFileCandidates,
} from "../src/lib/filelinks.ts";

let fail = 0;
const t = (name: string, got: unknown, want: unknown) => {
  const ok = JSON.stringify(got) === JSON.stringify(want);
  if (!ok) fail++;
  console.log(ok ? "ok  " : "FAIL", name, ok ? "" : JSON.stringify({ got, want }));
};

// --- parseFileUri ---
t("file uri posix", parseFileUri("file:///home/dev/train.py"), { path: "/home/dev/train.py" });
t("file uri remote host", parseFileUri("file://gpu-node-01/home/dev/train.py"), { path: "/home/dev/train.py" });
t("file uri encoded space + cjk", parseFileUri("file:///tmp/my%20dir/%E4%B8%AD%E6%96%87.md"), { path: "/tmp/my dir/中文.md" });
t("file uri #L42", parseFileUri("file:///home/dev/train.py#L42"), { path: "/home/dev/train.py", line: 42 });
t("file uri #L42C10", parseFileUri("file:///home/dev/train.py#L42C10"), { path: "/home/dev/train.py", line: 42 });
t("file uri #L42-L50", parseFileUri("file:///home/dev/train.py#L42-L50"), { path: "/home/dev/train.py", line: 42 });
t("file uri :42:10", parseFileUri("file:///home/dev/train.py:42:10"), { path: "/home/dev/train.py", line: 42 });
t("file uri windows", parseFileUri("file:///C:/Users/me/foo.ts#L10"), { path: "C:\\Users\\me\\foo.ts", line: 10 });
t("file uri normalize ..", parseFileUri("file:///home/dev/a/../train.py"), { path: "/home/dev/train.py" });
t("file uri rejects http", parseFileUri("https://example.com/a.py"), null);
t("file uri rejects js", parseFileUri("javascript:alert(1)"), null);
t("file uri rejects root", parseFileUri("file:///"), null);
t("file uri rejects bad percent", parseFileUri("file:///tmp/%ZZ.txt"), null);

// --- normalizePath ---
t("norm posix", normalizePath("/a/b/../c/./d"), "/a/c/d");
t("norm posix top", normalizePath("/../../etc//hosts"), "/etc/hosts");
t("norm tilde", normalizePath("~/a/b/../c"), "~/a/c");
t("norm tilde escape kept", normalizePath("~/a/../../other.txt"), "~/../other.txt");
t("norm win", normalizePath("C:\\Users\\me\\a\\..\\b.ts"), "C:\\Users\\me\\b.ts");

// --- resolveFileCandidates ---
t("resolve abs without workdir", resolveFileCandidates("/etc/hosts", null, null), ["/etc/hosts"]);
t("resolve tilde without home", resolveFileCandidates("~/README.md", null, null), ["~/README.md"]);
t("resolve tilde with home", resolveFileCandidates("~/README.md", null, "/home/dev"), ["/home/dev/README.md"]);
t("resolve rel without workdir", resolveFileCandidates("train.py", null, "/home/dev"), []);
t("resolve rel with ~ workdir (no home)", resolveFileCandidates("logs/train.log", "~/projects/diffusion", null), [
  "~/projects/diffusion/logs/train.log",
]);
t("resolve rel with ~ workdir (with home)", resolveFileCandidates("../other.py", "~/projects/diffusion", "/home/dev"), [
  "/home/dev/projects/other.py",
]);
t("resolve rel with abs workdir", resolveFileCandidates("./train.py", "/home/dev/projects/diffusion", "/home/dev"), [
  "/home/dev/projects/diffusion/train.py",
]);
t("resolve git diff a/ fallback", resolveFileCandidates("a/src/app.ts", "/repo", "/home/dev"), [
  "/repo/a/src/app.ts",
  "/repo/src/app.ts",
]);
t("resolve git diff b/ fallback", resolveFileCandidates("b/train.py", "~/proj", "/home/dev"), [
  "/home/dev/proj/b/train.py",
  "/home/dev/proj/train.py",
]);
t("resolve windows rel", resolveFileCandidates(".\\src\\main.rs", "C:\\Users\\me\\app", "C:\\Users\\me"), [
  "C:\\Users\\me\\app\\src\\main.rs",
]);

// --- findFileCandidates ---
const found = (line: string, win = false) =>
  findFileCandidates(line, win).map((c) => (c.line ? `${c.rawPath}:${c.line}` : c.rawPath));

t("ls output", found("configs  data  logs  README.md  train.py  eval.py  requirements.txt  .env  Makefile"), [
  "README.md",
  "train.py",
  "eval.py",
  "requirements.txt",
  ".env",
  "Makefile",
]);
t("relative + line:col", found("error in src/lib/terminal.ts:42:10: unexpected token"), [
  "src/lib/terminal.ts:42",
]);
t("grep no space after colon", found("train.py:8:opt = torch.optim.AdamW(model.parameters(), lr=lr)"), [
  "train.py:8",
]);
t("ts/msbuild parens", found("src/App.svelte(12, 4): warning"), ["src/App.svelte:12"]);
t("github hash line", found("see docs/guide.md#L25-L30."), ["docs/guide.md:25"]);
t("python traceback quoted", found('  File "/home/dev/my project/train.py", line 14, in main'), [
  "/home/dev/my project/train.py:14",
]);
t("node stack trace", found("    at openLink (/home/dev/sshy/src/lib/terminal.ts:255:5)"), [
  "/home/dev/sshy/src/lib/terminal.ts:255",
]);
t("cli flag key=value", found("python train.py --config=configs/base.yaml --lr=1.2e-4"), [
  "train.py",
  "configs/base.yaml",
]);
t("urls skipped, file:// accepted", found("see https://example.com/a/b.py and file:///tmp/demo.txt and README.md"), [
  "/tmp/demo.txt",
  "README.md",
]);
t("markdown link", found("See [README](README.md) and [site](https://example.com/plain)."), [
  "README",
  "README.md",
]);
t("numbers, floats, ips, dates, methods ignored", found("[step 41200] loss=0.0821 lr=1.2e-4 10.20.1.11 v1.2.3 2026/12/09 1/10 loss.item() dev@gpu-node-01"), []);
t("windows paths", found("C:\\Users\\me\\proj\\main.rs:12:4 .\\src\\lib.rs", true), [
  "C:\\Users\\me\\proj\\main.rs:12",
  ".\\src\\lib.rs",
]);
t("windows forward-slash drive preserved", found("D:/project/main.rs:12 gpu:/project/main.rs:13", true), ["D:/project/main.rs:12", "/project/main.rs:13"]);
t("windows drive resolves", resolveFileCandidates("D:/project/main.rs", "C:\\work", null), ["D:\\project\\main.rs"]);
t("posix backslash in tilde path", normalizePath("~/proj/a\\b"), "~/proj/a\\b");
t("posix backslash in workdir", resolveFileCandidates("x.rs", "/tmp/foo\\", null), ["/tmp/foo\\/x.rs"]);
t("exact slice offsets", (() => {
  const line = "  see (src/app.ts:10) ok";
  const [c] = findFileCandidates(line);
  return { slice: line.slice(c.start, c.end), rawPath: c.rawPath, line: c.line };
})(), { slice: "src/app.ts:10", rawPath: "src/app.ts", line: 10 });

// --- FileStatCache ---
let clock = 1000;
let calls: string[][] = [];
let shouldFail = false;
const stat = (p: string) => ({ path: p, dir: false, size: 10, mtime: 1 });
const cache = new FileStatCache(
  async (paths) => {
    calls.push([...paths]);
    if (shouldFail) throw new Error("ssh failed");
    return paths.map((p) => (p.endsWith(".py") ? stat(p) : null));
  },
  5000,
  30_000,
  100,
  () => clock,
);

t("peek miss initially", cache.peek("/a.py"), undefined);
const r1 = await cache.resolve(["/a.py", "/nope.txt", "/a.py"]);
t("first resolve deduplicates", calls, [["/a.py", "/nope.txt"]]);
t("first resolve result", r1?.map((x) => x?.path ?? null), ["/a.py", null, "/a.py"]);
t("peek hit positive", cache.peek("/a.py")?.path, "/a.py");
t("peek hit negative", cache.peek("/nope.txt"), null);

// Cached second call makes 0 backend calls.
const r2 = await cache.resolve(["/a.py", "/nope.txt"]);
t("cached resolve skips backend", calls.length, 1);
t("cached resolve matches", r2?.map((x) => x?.path ?? null), ["/a.py", null]);

// After TTL expires, re-fetches.
clock += 6000;
t("peek expired", cache.peek("/a.py"), undefined);
await cache.resolve(["/a.py"]);
t("re-fetched after ttl", calls.length, 2);

// Concurrent in-flight deduplication.
calls = [];
const slowCache = new FileStatCache(
  async (paths) => {
    calls.push([...paths]);
    await new Promise((r) => setTimeout(r, 10));
    return paths.map((p) => stat(p));
  },
  5000,
  30_000,
  100,
  () => clock,
);
const [c1, c2] = await Promise.all([slowCache.resolve(["/x.py"]), slowCache.resolve(["/x.py", "/y.py"])]);
t("in-flight dedupe calls", calls, [["/x.py"], ["/y.py"]]);
t("in-flight results", [c1?.[0]?.path, c2?.map((x) => x?.path)], ["/x.py", ["/x.py", "/y.py"]]);

// Connection error triggers backoff, resetError clears it.
calls = [];
shouldFail = true;
const errRes = await cache.resolve(["/z.py"]);
t("error returns null", errRes, null);
t("error sets backoff", cache.isBackedOff(), true);
const skipRes = await cache.resolve(["/w.py"]);
t("backoff skips backend", [skipRes, calls.length], [null, 1]);
shouldFail = false;
cache.resetError();
const afterReset = await cache.resolve(["/w.py"]);
t("resetError resumes", afterReset?.[0]?.path, "/w.py");

// More than 64 uncached candidates must be split, not cached as misses.
calls = [];
const many = Array.from({ length: 131 }, (_, i) => `/${i}.py`);
const batched = await cache.resolve([...many, many[0]]);
t("bounded stat batches", calls.map((b) => b.length), [64, 64, 3]);
t("batch order and duplicates", batched?.map((s) => s?.path), [...many, many[0]]);
t("last batch cached", cache.peek(many[130]), stat(many[130]));
const short = new FileStatCache(async () => [null]);
t("short response rejected", await short.resolve(["/a", "/b"]), null);
t("no invented miss", short.peek("/b"), undefined);

// Different paths arriving during an active request share the next dispatch.
calls = [];
const first = slowCache.resolve(["/one"]);
const second = slowCache.resolve(["/two"]);
const third = slowCache.resolve(["/two", "/three"]);
t("one active batch", calls, [["/one"]]);
await Promise.all([first, second, third]);
t("coalesced queued hovers", calls, [["/one"], ["/two", "/three"]]);
calls = [];
shouldFail = true;
t("failure drains queue", await Promise.all([cache.resolve(["/first"]), cache.resolve(["/next"])]), [null, null]);
t("queued hover respects backoff", calls, [["/first"]]);
const partial = new FileStatCache(async (batch) => {
  if (batch.includes("/bad")) throw new Error("failed second batch");
  return batch.map(stat);
});
const [valid, failed] = await Promise.all([partial.resolve(["/ok"]), partial.resolve(["/bad"])]);
t("later failure preserves successful batch", [valid, failed, partial.peek("/ok")], [[stat("/ok")], null, stat("/ok")]);

for (const reject of [false, true]) {
  const old = Promise.withResolvers<ReturnType<typeof stat>[]>();
  let attempts = 0;
  const resumed = new FileStatCache((paths) => ++attempts === 1 ? old.promise : Promise.resolve(paths.map(stat)));
  const stale = resumed.resolve(["/same"]);
  const queued = resumed.resolve(["/other"]);
  resumed.clear();
  const fresh = resumed.resolve(["/same"]);
  if (reject) old.reject(new Error("pre-resume failure"));
  else old.resolve([stat("/stale")]);
  t(`clear detaches pending (${reject})`, await Promise.all([stale, queued, fresh]), [null, null, [stat("/same")]]);
  t(`clear isolates cache (${reject})`, [attempts, resumed.peek("/same"), resumed.isBackedOff()], [2, stat("/same"), false]);
}

console.log(fail ? `${fail} failed` : "all passed");
if (fail) process.exit(1);
