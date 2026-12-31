import assert from "node:assert/strict";
import { test } from "node:test";
import { SessionStore } from "../src/lib/persistence.ts";

test("history writes and removal stay ordered across failure without delaying layout", async () => {
  const gate = Promise.withResolvers<void>();
  const events: string[] = [];
  const store = new SessionStore({
    storeRead: async () => null,
    async storeWrite(key, text) {
      events.push(text);
      if (text === "first") await gate.promise;
    },
    async storeRemove(key) { events.push(`remove ${key}`); },
  }, (msg) => events.push(msg));
  void store.save("history", "first", () => events.push("dirty"));
  void store.save("history", "second");
  void store.save("history", null);
  await store.save("layout", "independent");
  assert.deepEqual(events, ["first", "independent"]);
  gate.reject(new Error("write failed"));
  await store.flush();
  assert.deepEqual(events, ["first", "independent", "dirty", "Cannot save history", "second", "remove history"]);
});

test("missing keys are writable but unreadable or malformed data is preserved", async () => {
  const events: string[] = [];
  const store = new SessionStore({
    async storeRead(key) {
      if (key === "unreadable") throw new Error("permission denied");
      return key === "malformed" ? "{" : null;
    },
    async storeWrite(key) { events.push(`write ${key}`); },
    async storeRemove(key) { events.push(`remove ${key}`); },
  }, (msg) => events.push(msg));
  for (const key of ["unreadable", "malformed", "missing"]) {
    assert.equal(await store.read(key, JSON.parse), null);
    await store.save(key, "new");
    await store.save(key, null);
  }
  assert.deepEqual(events, ["Cannot restore unreadable", "Cannot restore malformed", "write missing", "remove missing"]);
});
