import assert from "node:assert/strict";
import { test } from "node:test";
import { powerChart, tickLabel, timeTicks, wattsRange } from "./chart.ts";

test("blocks are as wide as their time and as high as their share of FTP; ramps slope", () => {
  const { shapes, ftpY } = powerChart(
    [
      { seconds: 300, from_w: 100, to_w: 200, zone: 2 },
      { seconds: 100, from_w: 200, to_w: 200, zone: 4 },
    ],
    400,
    110,
    200,
    0,
  );
  // Top is 1.1 x 200 W = 220 W, so 200 W is 100 px high and 100 W 50 px.
  assert.equal(ftpY, 10);
  assert.deepEqual(shapes, [
    { zone: 2, points: "0,110 0,60 300,10 300,110" },
    { zone: 4, points: "300,110 300,10 400,10 400,110" },
  ]);
});

test("a gap parts the blocks, less on narrow ones", () => {
  const { shapes } = powerChart(
    [
      { seconds: 90, from_w: 100, to_w: 100, zone: 1 },
      { seconds: 10, from_w: 100, to_w: 100, zone: 1 },
    ],
    100,
    10,
    null,
    4,
  );
  assert.equal(shapes[0].points.split(" ")[0], "2,10");
  assert.equal(shapes[0].points.split(" ")[2].split(",")[0], "88");
  // 10 px wide: a quarter of it, 2.5 px, not 4.
  assert.equal(shapes[1].points.split(" ")[0], "91.3,10");
});

test("free and unknown-zone blocks are zone 0; free ones a low bar; empty ones dropped", () => {
  const { shapes, ftpY } = powerChart(
    [
      { seconds: 60, from_w: null, to_w: null, zone: 3 },
      { seconds: 0, from_w: 100, to_w: 100, zone: 2 },
      { seconds: 60, from_w: 100, to_w: 100, zone: 9 },
    ],
    100,
    100,
    null,
    0,
  );
  assert.equal(ftpY, null);
  assert.deepEqual(
    shapes.map((s) => s.zone),
    [0, 0],
  );
  assert.equal(shapes[0].points, "0,100 0,80 50,80 50,100");
});

test("nothing to draw without time or room", () => {
  assert.deepEqual(powerChart([], 100, 100, 200), { shapes: [], ftpY: null });
  assert.deepEqual(powerChart([{ seconds: 60, from_w: 1, to_w: 1, zone: 1 }], 0, 100, 200).shapes, []);
});

test("time ticks are round and few", () => {
  assert.deepEqual(timeTicks(3600), [0, 900, 1800, 2700, 3600]);
  assert.deepEqual(timeTicks(240), [0, 60, 120, 180, 240]);
  assert.ok(timeTicks(40 * 3600).length <= 7);
  assert.equal(tickLabel(900), "15m");
  assert.equal(tickLabel(3600), "1h");
  assert.equal(tickLabel(5400), "1h30");
});

test("the watts range skips free blocks", () => {
  assert.deepEqual(
    wattsRange([
      { from_w: 100, to_w: 150 },
      { from_w: null, to_w: null },
      { from_w: 200, to_w: 200 },
    ]),
    [100, 200],
  );
  assert.equal(wattsRange([{ from_w: null, to_w: null }]), null);
});
