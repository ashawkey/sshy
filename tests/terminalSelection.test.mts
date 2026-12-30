import assert from "node:assert/strict";
import test from "node:test";
import { TerminalSelection } from "../src/lib/terminalSelection.ts";

const cmd = { type: "keydown", key: "c", metaKey: true, ctrlKey: false, altKey: false, shiftKey: false };
const ctrl = { ...cmd, metaKey: false, ctrlKey: true };
const set = (text: string) => "selection;set;" + Buffer.from(text).toString("base64");

test("only a recognized begin in the alternate buffer can start a profile", () => {
  const s = new TerminalSelection();
  assert.equal(s.report("selection;begin", false), false);
  for (const data of ["notify;message", "selection;begin;unknown", "selection;copy-key", "selection;app-menu", set("old")]) {
    assert.equal(s.report(data, true), false);
  }
  assert.equal(s.shortcut(cmd), null);
  assert.equal(s.canCopy, false);
  s.report("selection;begin;edit-keys", true);
  s.report("selection;app-menu", true);
  s.report("selection;copy-key", true);
  assert.equal(s.profile?.appMenu, true);
  assert.equal(s.canCopy, true);
  s.report("selection;begin", true);
  assert.equal(s.profile?.appMenu, false);
  assert.equal(s.canCopy, false);
  assert.equal(s.shortcut({ ...cmd, key: "f" }), null);
  s.report("selection;end", true);
  assert.equal(s.shortcut(cmd), null);
  s.report("selection;begin", true);
  s.reset();
  assert.equal(s.report(set("orphan"), true), false);
});

test("copy-key always asks the application, except for a native selection", () => {
  const s = new TerminalSelection();
  s.report("selection;begin", true);
  s.report(set("old"), true);
  s.report("selection;copy-key", true);
  for (const message of [set("late"), "selection;large", "selection;clear"]) {
    s.report(message, true);
    assert.deepEqual(s.copy(""), { input: "\x1b[99;6u" });
    assert.deepEqual(s.copy("screen"), { text: "screen" });
  }
});

test("snapshot-only clients retain exact UTF-8, never a stale or truncated selection", () => {
  const s = new TerminalSelection();
  s.report("selection;begin", true);
  const text = "\ufeff中文\t🍵\r\n  ";
  for (const message of ["selection;clear", "selection;set;%%%", "selection;set;/w=="]) {
    s.report(set(text), true);
    assert.deepEqual(s.copy(""), { text });
    s.report(message, true);
    assert.equal(s.canCopy, false);
  }
  const limit = "x".repeat(1024 * 1024);
  s.report(set(limit), true);
  assert.deepEqual(s.copy(""), { text: limit });
  for (const message of ["selection;large", set(limit + "x"), set(limit + "xxx")]) {
    s.report(message, true);
    assert.deepEqual(s.copy(""), { error: "Selection exceeds 1 MiB" });
    s.invalidate();
    assert.equal(s.canCopy, false);
  }
});

test("copy/paste are separate from the fixed editor mappings; Ctrl+C stays interrupt", () => {
  const s = new TerminalSelection();
  s.report("selection;begin", true);
  for (const mod of [cmd, { ...ctrl, shiftKey: true }]) {
    assert.equal(s.shortcut(mod), "copy");
    assert.equal(s.shortcut({ ...mod, key: "V" }), "paste");
  }
  assert.equal(s.shortcut({ ...cmd, key: "k", code: "KeyV" }), null);
  assert.equal(s.shortcut({ ...cmd, key: "k", code: "KeyC" }), null);
  assert.equal(s.shortcut({ ...cmd, key: "Unidentified", code: "KeyC" }), "copy");
  assert.equal(s.shortcut(ctrl), null);
  assert.equal(s.shortcut({ ...cmd, key: "s" }), null);
  s.report("selection;begin;edit-keys", true);
  for (const mod of [cmd, ctrl]) {
    for (const [key, seq] of Object.entries({ a: "\x01", f: "\x06", s: "\x13", y: "\x19", z: "\x1a" })) {
      assert.equal(s.shortcut({ ...mod, key }), seq);
    }
    assert.equal(s.shortcut({ ...mod, key: "Z", shiftKey: true }), "\x19");
  }
  assert.equal(s.shortcut(ctrl), "\x03");
  assert.equal(s.shortcut({ ...ctrl, repeat: true }), "");
  assert.equal(s.shortcut({ ...ctrl, key: "q", repeat: true }), "");
  assert.equal(s.shortcut({ ...cmd, key: "q" }), null);
  assert.equal(s.shortcut({ ...cmd, isComposing: true }), null);
  assert.equal(s.shortcut({ ...cmd, altKey: true }), null);
  assert.equal(s.shortcut({ ...cmd, ctrlKey: true }), null);
  assert.equal(s.shortcut({ ...ctrl, key: "f", shiftKey: true }), null);
});
