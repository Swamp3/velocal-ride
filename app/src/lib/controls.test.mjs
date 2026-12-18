import { test } from "node:test";
import assert from "node:assert/strict";
import { defaults, mapLayout, readLayout, buttonReader } from "./controls.ts";

test("defaults keep steering and zoom, with left tops off", () => {
  const presses = Object.keys(defaults).map((action, seq) => ({ action, seq: seq + 1 }));
  const read = buttonReader(0, defaults);
  assert.deepEqual(read(presses, true, true), ["prevOption", "zoomIn", "zoomOut", "nextOption"]);
  assert.deepEqual(read(presses, true, true), []);
  assert.deepEqual(buttonReader(0, mapLayout)(presses, true, false), ["orientation", "reset", "zoomIn", "zoomOut"]);
});

test("old, paused and non-free turns never replay", () => {
  const read = buttonReader(1, { ...defaults, nextOption: "reset", rightBack: "nextOption" });
  const presses = [{seq: 1, action: "rightFront"}, {seq: 2, action: "nextOption"}];
  assert.deepEqual(read(presses, false, true), []);
  presses.push({seq: 3, action: "rightBack"});
  assert.deepEqual(read(presses, true, false), []);
  presses.push({seq: 4, action: "nextOption"});
  assert.deepEqual(read(presses, true, true), ["reset"]);
});

test("saved assignments are validated per button", (t) => {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  t.after(() => previous ? Object.defineProperty(globalThis, "localStorage", previous) : delete globalThis.localStorage);
  let raw = "{";
  Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem: () => raw } });
  assert.deepEqual(readLayout(), defaults);
  raw = JSON.stringify({ rightFront: "reset", leftBack: "stop", leftFront: "constructor", brake: "zoomIn" });
  assert.deepEqual(readLayout(), { ...defaults, rightFront: "reset" });
});
