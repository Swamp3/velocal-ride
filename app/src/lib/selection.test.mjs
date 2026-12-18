import assert from "node:assert/strict";
import { test } from "node:test";
import {
  confirm,
  expand,
  highlights,
  initial,
  nextJunction,
  nextOption,
  pad,
  preview,
  prevJunction,
  prevOption,
  reconcile,
  unpreview,
} from "./selection.ts";

const way = (n) => ({ first_lat: n, first_lng: n + 0.5 });
const row = (node, locked = false, chosen = 1) => ({
  node,
  locked,
  chosen,
  queued: false,
  distance_m: 0,
  lat: 53 + node,
  lng: 8 + node,
  ways: [way(node * 10), way(node * 10 + 1), way(node * 10 + 2)],
});
const rows = [row(1, true), row(2), row(3), row(4)];
const on = (cursor, extra = {}) => ({ ...initial, cursor, ...extra });

test("reconcile starts at the first open row and drops what is gone", () => {
  assert.equal(reconcile(rows, initial).cursor, 2);
  assert.equal(reconcile(rows, on(1)).cursor, 2);
  const s = on(3);
  assert.equal(reconcile(rows, s), s);
  assert.deepEqual(reconcile(rows, on(3, { preview: { node: 1, way: 0 } })).preview, null);
  assert.equal(reconcile([row(1, true)], on(3)).cursor, null);
});

test("junction actions move the cursor, fold and unfold, and choose nothing", () => {
  const down = nextJunction(rows, on(2, { expanded: true, preview: { node: 3, way: 0 } }));
  assert.deepEqual(down, { selection: { cursor: 3, expanded: false, preview: null } });
  const up = prevJunction(rows, on(3));
  assert.deepEqual(up, { selection: { cursor: 2, expanded: true, preview: null } });
  assert.equal(nextJunction(rows, on(4)).selection.cursor, 4);
  assert.equal(prevJunction(rows, on(2)).selection.cursor, 2);
  assert.equal(expand(on(3)).selection.expanded, true);
});

test("option actions choose a neighbouring way on the cursor row, at the ends too", () => {
  assert.deepEqual(nextOption(rows, on(3)).choose, { node: 3, way: 2 });
  assert.deepEqual(prevOption(rows, on(3)).choose, { node: 3, way: 0 });
  assert.deepEqual(nextOption([row(3, false, 2)], on(3)).choose, { node: 3, way: 2 });
  assert.equal(nextOption(rows, on(3)).selection.cursor, 3);
  assert.equal(nextOption(rows, on(null)).choose, undefined);
  assert.equal(nextOption(rows, on(1)).choose, undefined);
});

test("confirm chooses the given or the current way and goes on to the next junction", () => {
  assert.deepEqual(confirm(rows, on(2), 3, 0), {
    selection: { cursor: 4, expanded: false, preview: null },
    choose: { node: 3, way: 0 },
  });
  assert.deepEqual(confirm(rows, on(2)).choose, { node: 2, way: 1 });
  const last = confirm(rows, on(4), 4, 2);
  assert.equal(last.selection.cursor, 4);
  assert.deepEqual(last.choose, { node: 4, way: 2 });
  // A row that is final or gone is not chosen at.
  assert.equal(confirm(rows, on(2), 1, 0).choose, undefined);
});

test("a preview never chooses, and the next action clears it", () => {
  const p = preview(on(2), 3, 0);
  assert.deepEqual(p, { selection: on(2, { preview: { node: 3, way: 0 } }) });
  assert.equal(preview(p.selection, null).selection.preview, null);
  assert.equal(nextOption(rows, p.selection).selection.preview, null);
});

test("the map follows the selection however it was made", () => {
  const marks = (s) => highlights(rows, s).features.map((f) => [f.properties.kind, f.geometry.coordinates]);
  // Cursor row 3, its chosen way 1: ring there, a line along way 1, dots on the other open rows;
  // the final row 1 has no mark. Longitude first.
  assert.deepEqual(marks(on(3)), [
    ["dot", [10, 55]],
    ["ring", [11, 56]],
    ["dot", [12, 57]],
    ["way", [[11, 56], [31.5, 31]]],
  ]);
  // Another way chosen by a key or a bike button: the line follows.
  const chosen = [row(2), row(3, false, 2), row(4)];
  assert.deepEqual(highlights(chosen, on(3)).features.at(-1).geometry.coordinates, [[11, 56], [32.5, 32]]);
  // Pointing at way 0 of row 4: the ring and line move there, the cursor row is a dot.
  const p = preview(on(3), 4, 0).selection;
  const m = marks(p);
  assert.deepEqual(m[1], ["dot", [11, 56]]);
  assert.deepEqual(m[2], ["ring", [12, 57]]);
  assert.deepEqual(m[3], ["way", [[12, 57], [40.5, 40]]]);
  // Pointing at a row that is gone: the cursor row. Nothing open: no ring.
  assert.deepEqual(marks(on(3, { preview: { node: 9, way: 0 } })), marks(on(3)));
  assert.deepEqual(highlights([row(1, true)], on(null)).features, []);
  assert.equal(highlights(rows, on(null)).features.filter((f) => f.properties.kind === "ring").length, 1);
});

test("the ring is on the cursor row, or the first open row when the cursor is not on one", () => {
  const ringAt = (r, s) => highlights(r, s).features.find((f) => f.properties.kind === "ring")?.geometry.coordinates;
  // Before the cursor is set, after its row went final or away: the next selection still shows.
  assert.deepEqual(ringAt(rows, initial), [10, 55]);
  assert.deepEqual(ringAt(rows, on(1)), [10, 55]);
  assert.deepEqual(ringAt(rows, on(99)), [10, 55]);
  assert.deepEqual(highlights(rows, initial).features.at(-1).geometry.coordinates, [[10, 55], [21.5, 21]]);
});

test("a row or way without coordinates leaves the other marks alone", () => {
  // A NaN from Rust arrives as null; one bad coordinate must not spoil the whole source.
  const bad = { ...row(3), lat: null, ways: [way(30), { first_lat: null, first_lng: null }, way(32)] };
  const m = highlights([row(2), bad, row(4)], on(3)).features;
  assert.deepEqual(m.map((f) => f.properties.kind), ["dot", "dot"]);
  const m2 = highlights([row(2), { ...row(3), ways: [way(30), { first_lat: null, first_lng: null }, way(32)] }], on(3)).features;
  assert.deepEqual(m2.map((f) => f.properties.kind), ["dot", "ring"]);
});

test("leaving a way clears the preview only if it is still on that way", () => {
  const s = on(2, { preview: { node: 3, way: 1 } });
  assert.equal(unpreview(s, 3, 1).selection.preview, null);
  // Focus left button A after the pointer came to B: B stays shown.
  assert.equal(unpreview(s, 3, 0).selection, s);
  assert.equal(unpreview(s, 2, 1).selection, s);
});

test("a handlebar press changes only the next open junction, wherever the cursor is", () => {
  assert.deepEqual(pad(rows, on(4, { expanded: true }), "nextOption"), {
    selection: { cursor: 2, expanded: false, preview: null },
    choose: { node: 2, way: 2 },
  });
  assert.deepEqual(pad(rows, on(3), "prevOption").choose, { node: 2, way: 0 });
  assert.equal(pad([row(1, true)], initial, "nextOption").choose, undefined);
});
