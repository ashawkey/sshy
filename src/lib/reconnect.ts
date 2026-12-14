/** Per-host reconnect state, shared by all of the host's tabs. */
export interface HostConn {
  /** retrying: waiting for / running the next attempt. failed: gave up, waits for the user. */
  state: "retrying" | "failed";
  failures: number;
  /** When the next attempt fires (ms epoch); unset while an attempt runs. */
  retryAt?: number;
  /** ssh's last error message. */
  error?: string;
}

/** Delay before reconnect attempt n (seconds); after the last one we stop. */
export const HOST_RETRY_DELAYS = [1, 5, 10];
export const MAX_HOST_FAILURES = HOST_RETRY_DELAYS.length;

/**
 * Advance a host's reconnect state after an ssh exit 255.
 * Returns the new state and the backoff delay (ms) to schedule, or `null`
 * when a retry is already scheduled or the host has given up.
 */
export function onHostLost(
  prev: HostConn | undefined,
  error: string,
  healthy: boolean,
  hasPendingTimer: boolean,
  now = Date.now(),
): { conn: HostConn; delayMs: number | null } {
  const c: HostConn = prev ? { ...prev } : { state: "retrying", failures: 0 };
  if (error) c.error = error;
  if (hasPendingTimer || c.state === "failed") {
    return { conn: c, delayMs: null };
  }
  // A connection that had been working dropped: start counting afresh.
  if (healthy) c.failures = 0;
  c.failures++;
  if (c.failures > MAX_HOST_FAILURES) {
    c.state = "failed";
    c.retryAt = undefined;
    return { conn: c, delayMs: null };
  }
  const delayMs = HOST_RETRY_DELAYS[c.failures - 1] * 1000;
  c.state = "retrying";
  c.retryAt = now + delayMs;
  return { conn: c, delayMs };
}

/** User explicitly requested a reconnect: reset the failure count and try again. */
export function onManualReconnect(prev: HostConn | undefined): HostConn | undefined {
  return prev ? { state: "retrying", failures: 0, error: prev.error } : undefined;
}

/**
 * Whether a wake-up or `online` event should fire a host's pending retry now.
 * Never revives hosts that already gave up, and never resets `failures`.
 */
export function shouldWakeRetry(conn: HostConn | undefined, hasPendingTimer: boolean): boolean {
  return conn?.state === "retrying" && hasPendingTimer;
}
