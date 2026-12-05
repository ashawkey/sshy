import { problemCount } from "../src/lib/alert.ts";
let fail = 0; const t = (n: string, got: unknown, want: unknown) => { const ok = got === want; if (!ok) fail++; console.log(ok ? "ok  " : "FAIL", n, ok ? "" : JSON.stringify({ got, want })); };
const tunnels = [{ id: "a", enabled: true }, { id: "b", enabled: true }, { id: "c", enabled: false }];
t("nothing wrong", problemCount(tunnels, { a: { state: "running" }, b: { state: "retrying" } }, {}), 0);
t("enabled errors count", problemCount(tunnels, { a: { state: "error" }, b: { state: "error" } }, {}), 2);
t("disabled ones don't", problemCount(tunnels, { c: { state: "error" } }, {}), 0);
t("failed hosts count, retrying don't", problemCount([], {}, { h1: { state: "failed" }, h2: { state: "retrying" } }), 1);
t("both", problemCount(tunnels, { a: { state: "error" } }, { h1: { state: "failed" } }), 2);
console.log(fail ? `${fail} failed` : "all passed"); process.exit(fail ? 1 : 0);
