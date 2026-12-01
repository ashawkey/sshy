import { moveWithinGroup, sortByOrder } from "../src/lib/order.ts";
const eq = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
let fail = 0; const t = (n: string, got: unknown, want: unknown) => { const ok = eq(got, want); if (!ok) fail++; console.log(ok ? "ok  " : "FAIL", n, ok ? "" : JSON.stringify({ got, want })); };
const all = ["a", "B1", "c", "B2", "d", "B3"];          // B* = one group, interleaved with others
t("move last of group to first", moveWithinGroup(all, ["B1","B2","B3"], 2, 0), ["a","B3","c","B1","d","B2"]);
t("others keep their slots", moveWithinGroup(all, ["B1","B2","B3"], 0, 2).filter(x=>!x.startsWith("B")), ["a","c","d"]);
t("no-op same index", moveWithinGroup(all, ["B1","B2"], 1, 1), all);
t("out of range ignored", moveWithinGroup(all, ["B1"], 0, 5), all);
const hosts = [{n:"x"},{n:"y"},{n:"z"},{n:"new"}];
t("saved order first, unknown after in config order", sortByOrder(hosts, ["z","x","gone"], h=>h.n).map(h=>h.n), ["z","x","y","new"]);
t("empty order keeps config order", sortByOrder(hosts, [], h=>h.n).map(h=>h.n), ["x","y","z","new"]);
console.log(fail ? `${fail} failed` : "all passed"); process.exit(fail ? 1 : 0);
