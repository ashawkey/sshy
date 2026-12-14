import {
  HOST_RETRY_DELAYS,
  MAX_HOST_FAILURES,
  onHostLost,
  onManualReconnect,
  shouldWakeRetry,
  type HostConn,
} from "../src/lib/reconnect.ts";

const eq = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
let fail = 0;
const t = (n: string, got: unknown, want: unknown) => {
  const ok = eq(got, want);
  if (!ok) fail++;
  console.log(ok ? "ok  " : "FAIL", n, ok ? "" : JSON.stringify({ got, want }));
};

// Full retry schedule: 3 retries (1s, 5s, 10s), then give up.
let c: HostConn | undefined;
const delays: (number | null)[] = [];
for (let i = 0; i < MAX_HOST_FAILURES + 1; i++) {
  const r = onHostLost(c, "Could not resolve hostname", false, false, 1000 * i);
  c = r.conn;
  delays.push(r.delayMs);
}
t(
  "schedules configured backoff delays then stops",
  delays,
  [...HOST_RETRY_DELAYS.map((s) => s * 1000), null],
);
t("state becomes failed after MAX_HOST_FAILURES retries", c?.state, "failed");
t("retryAt cleared on failure", c?.retryAt, undefined);

// Additional failures after giving up never schedule more retries.
const afterFailed = onHostLost(c, "still unreachable", false, false, 9999);
t("stays failed on extra failure", afterFailed.conn.state, "failed");
t("no timer scheduled when already failed", afterFailed.delayMs, null);
t("updates error message while staying failed", afterFailed.conn.error, "still unreachable");

// Sibling tab failing while a timer is already pending does not increment count.
const first = onHostLost(undefined, "err1", false, false, 100);
const sibling = onHostLost(first.conn, "err2", false, true, 120);
t("sibling failure keeps failure count", sibling.conn.failures, 1);
t("sibling failure does not reschedule", sibling.delayMs, null);
t("sibling failure keeps retryAt", sibling.conn.retryAt, 1100);

// Wake / online events only fire a pending retry, never revive failed hosts or reset count.
t("wake fires when retrying with pending timer", shouldWakeRetry(first.conn, true), true);
t("wake ignored while attempt is already in flight", shouldWakeRetry(first.conn, false), false);
t("wake never revives failed host", shouldWakeRetry(c, false), false);
t("wake never revives failed host even with stray timer", shouldWakeRetry(c, true), false);
t("wake ignored for unknown host", shouldWakeRetry(undefined, false), false);

// Waking a pending retry preserves failure count, so repeated wakes still hit the limit.
const afterWakeFail = onHostLost(first.conn, "still down", false, false, 500);
t("failure after woken retry advances to retry 2", afterWakeFail.conn.failures, 2);
t("retry 2 uses second backoff delay", afterWakeFail.delayMs, HOST_RETRY_DELAYS[1] * 1000);

// Healthy connection dropping starts counting from 1 again.
const dropped = onHostLost(afterWakeFail.conn, "broken pipe", true, false, 2000);
t("healthy drop resets to failure 1", dropped.conn.failures, 1);
t("healthy drop uses first delay", dropped.delayMs, HOST_RETRY_DELAYS[0] * 1000);

// Manual reconnect resets failed host so the user gets a fresh round.
const manual = onManualReconnect(c);
t("manual reconnect sets state retrying", manual?.state, "retrying");
t("manual reconnect resets failures to 0", manual?.failures, 0);
t("manual reconnect preserves last error", manual?.error, "Could not resolve hostname");
t("manual reconnect on unknown host returns undefined", onManualReconnect(undefined), undefined);

console.log(fail ? `${fail} failed` : "all passed");
process.exit(fail ? 1 : 0);
