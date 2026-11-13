// node --test ui/test   (Node ≥ 22.18 runs TypeScript directly)
import { test } from "node:test";
import assert from "node:assert/strict";
import { FocusWatch, activeNote, goneNote, hostIsMac } from "../src/focusgone.ts";

test("drops the selection only after the grace and two confirming snapshots", () => {
  const w = new FocusWatch(2000, 2);
  assert.equal(w.observe("10:5:application", false, 0, 1000), undefined);
  assert.equal(w.observe("10:5:application", true, 250, 1250), undefined, "first gone snapshot");
  assert.equal(w.observe("10:5:application", true, 1500, 2500), undefined, "within the grace");
  assert.equal(w.observe("10:5:application", true, 2250, 3250), 1250, "2 s after the first: drop, ended at first sighting");
});

test("a process seen again before the grace keeps the focus (unreadable or a gap is not an end)", () => {
  const w = new FocusWatch(2000, 2);
  w.observe("a", true, 0, 0);
  w.observe("a", false, 1000, 1000); // listed again (or only unreadable: not confirmed gone)
  assert.equal(w.observe("a", true, 2500, 2500), undefined, "the grace starts over");
  assert.equal(w.observe("a", true, 4500, 4500), 2500);
});

test("one late snapshot after a long pause is not enough", () => {
  const w = new FocusWatch(2000, 2);
  assert.equal(w.observe("a", true, 0, 0), undefined);
  assert.equal(w.observe("a", true, 5000, 5000), 5000 - 5000 + 0, "two snapshots and 5 s: drop");
  const v = new FocusWatch(2000, 2);
  assert.equal(v.observe("b", true, 10_000, 0), undefined, "a single snapshot never drops");
});

test("a new selection or the whole machine resets the watch", () => {
  const w = new FocusWatch(2000, 2);
  w.observe("a", true, 0, 0);
  assert.equal(w.observe("b", true, 2500, 2500), undefined, "other process: starts over");
  assert.equal(w.observe(undefined, true, 5000, 5000), undefined);
});

test("note texts, CZ/EN, PC/Mac", () => {
  const t = new Date(2026, 10, 12, 9, 5).getTime();
  assert.equal(goneNote("game.exe", 1234, t, false, false), "Proces game.exe (PID 1234) skončil v 09:05 — zobrazuji celý počítač.");
  assert.equal(goneNote("game.exe", 1234, t, false, true), "Process game.exe (PID 1234) ended at 09:05 — showing the whole PC.");
  assert.equal(goneNote("Safari", 77, t, true, false), "Proces Safari (PID 77) skončil v 09:05 — zobrazuji celý Mac.");
  assert.equal(goneNote("Safari", 77, t, true, true), "Process Safari (PID 77) ended at 09:05 — showing the whole Mac.");
  assert.ok(hostIsMac("Version 27.2 (Build 26B123)"));
  assert.ok(!hostIsMac("Windows 11 Pro 25H2 (OS build 26200.9974)"));
  assert.equal(activeNote({ text: "x", until: 10_000 }, 9_999), "x");
  assert.equal(activeNote({ text: "x", until: 10_000 }, 10_000), undefined);
});
