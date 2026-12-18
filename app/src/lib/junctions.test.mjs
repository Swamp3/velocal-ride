import assert from "node:assert/strict";
import { test } from "node:test";
import { collapse, compass, moveCursor, nextWay, wayColumns, wayLabel } from "./junctions.ts";

const row = (node, locked, chosen = 1) => ({
  node,
  locked,
  chosen,
  queued: false,
  distance_m: 0,
  ways: [{}, {}, {}],
});

test("the cursor moves between rows that are not final", () => {
  const rows = [row(1, true), row(2, false), row(3, false), row(4, false)];
  assert.equal(moveCursor(rows, null, 0), 2);
  assert.equal(moveCursor(rows, 1, 1), 2);
  assert.equal(moveCursor(rows, 2, 1), 3);
  assert.equal(moveCursor(rows, 4, 1), 4);
  assert.equal(moveCursor(rows, 2, -1), 2);
  assert.equal(moveCursor([row(1, true)], 1, 1), null);
});

test("the cursor skips final rows and stays null with nothing open", () => {
  const rows = [row(1, true), row(2, true), row(3, false)];
  // On a row that went final, or was passed: the next open row, never a hidden one.
  assert.equal(moveCursor(rows, 1, 0), 3);
  assert.equal(moveCursor(rows, 99, -1), 3);
  assert.equal(moveCursor([], null, 1), null);
  assert.equal(moveCursor([row(1, true), row(2, true)], 2, -1), null);
});

const way = (angle_deg, turn_round = false, name = `${angle_deg}`) => ({ name, angle_deg, turn_round });
const layout = (ways) => wayColumns(ways).map((column) => column.map((s) => s.i));

test("ways sit in the same column by direction", () => {
  // sharp left, left, ahead, right, sharp right, turn round
  assert.deepEqual(layout([way(-90), way(5), way(90)]), [[], [0], [1], [2], [], []]);
  assert.deepEqual(layout([way(-150), way(-90), way(0), way(90), way(150)]), [[0], [1], [2], [3], [4], []]);
  assert.deepEqual(layout([way(-90), way(90), way(180, true)]), [[], [0], [], [1], [], [2]]);
  // Turn round is its own column, whatever its angle.
  assert.deepEqual(layout([way(180, true)]), [[], [], [], [], [], [0]]);
  assert.deepEqual(layout([way(0, true), way(150)]), [[], [], [], [], [1], [0]]);
  // The edges: 30 is still ahead, 110 still a plain turn.
  assert.deepEqual(layout([way(-30), way(30)]), [[], [], [0, 1], [], [], []]);
  assert.deepEqual(layout([way(-110), way(110)]), [[], [0], [], [1], [], []]);
  assert.deepEqual(layout([way(-111), way(111)]), [[0], [], [], [], [1], []]);
  // No ways: six empty columns.
  assert.deepEqual(layout([]), [[], [], [], [], [], []]);
});

test("two ways in one column run by angle, with their own index", () => {
  assert.deepEqual(layout([way(-45), way(-70), way(10), way(150)]), [[], [1, 0], [2], [], [3], []]);
  assert.deepEqual(layout([way(20), way(-10)]), [[], [], [1, 0], [], [], []]);
});

test("a way reads as its direction and street", () => {
  assert.equal(wayLabel(way(80, false, "Bernd-Hüttemann-Straße")), "Right, Bernd-Hüttemann-Straße");
  assert.equal(wayLabel(way(-150, false, "Ring")), "Sharp left, Ring");
  assert.equal(wayLabel(way(2, false, "")), "Ahead");
  assert.equal(wayLabel(way(180, true, "Back road")), "Turn round");
});

test("rows before the cursor fold into a count, until expanded", () => {
  const rows = [row(1, false), row(2, false), row(3, false)];
  const nodes = (c, e) => collapse(rows, c, e).shown.map((r) => r.node);
  assert.deepEqual(collapse(rows, 3, false).hidden, 2);
  assert.deepEqual(nodes(3, false), [3]);
  assert.deepEqual(nodes(2, false), [2, 3]);
  // The nearest open row selected, or expanded: nothing folds.
  assert.deepEqual([collapse(rows, 1, false).hidden, nodes(1, false)], [0, [1, 2, 3]]);
  assert.deepEqual([collapse(rows, 3, true).hidden, nodes(3, true)], [0, [1, 2, 3]]);
  // No cursor or an unknown one, and no rows: all shown, no crash.
  assert.deepEqual([collapse(rows, null, false).hidden, collapse(rows, 99, false).hidden], [0, 0]);
  assert.deepEqual(collapse([], null, false), { hidden: 0, shown: [] });
});

test("left and right stay within the ways", () => {
  assert.equal(nextWay(row(1, false, 0), -1), 0);
  assert.equal(nextWay(row(1, false, 0), 1), 1);
  assert.equal(nextWay(row(1, false, 2), 1), 2);
});

test("bearings read as compass points", () => {
  assert.deepEqual([0, 44, 90, 180, 270, 337.6, -90].map(compass), [
    "north",
    "north-east",
    "east",
    "south",
    "west",
    "north",
    "west",
  ]);
});
