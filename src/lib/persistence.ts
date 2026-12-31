import type { api } from "./api";

type Store = Pick<typeof api, "storeRead" | "storeWrite" | "storeRemove">;
type ReportError = (message: string, error: unknown) => void;

/** Layout and history share a store, but unrelated keys can save in parallel. */
export class SessionStore {
  private unreadable = new Set<string>();
  private pending = new Map<string, Promise<void>>();
  private readonly api: Store;
  private readonly report: ReportError;

  constructor(store: Store, report: ReportError) {
    this.api = store;
    this.report = report;
  }

  async read<T>(key: string, parse: (raw: string) => T): Promise<T | null> {
    try {
      const raw = await this.api.storeRead(key);
      return raw === null ? null : parse(raw);
    } catch (e) {
      // Never replace an unreadable session with a fresh, empty one.
      this.unreadable.add(key);
      this.report(`Cannot restore ${key}`, e);
      return null;
    }
  }

  // Atomic rename prevents torn files, not stale writes. Queue removal behind
  // any in-flight history save when closing a pane, even if that save fails.
  save(key: string, text: string | null, retry?: () => void) {
    if (this.unreadable.has(key)) return Promise.resolve();
    const previous = this.pending.get(key) ?? Promise.resolve();
    const job = previous
      .then(() => text === null ? this.api.storeRemove(key) : this.api.storeWrite(key, text))
      .catch((e) => {
        retry?.();
        this.report(`Cannot save ${key}`, e);
      })
      .finally(() => {
        if (this.pending.get(key) === job) this.pending.delete(key);
      });
    this.pending.set(key, job);
    return job;
  }

  async flush() {
    await Promise.all(this.pending.values());
  }
}
