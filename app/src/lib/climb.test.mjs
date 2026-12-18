import assert from "node:assert/strict";
import { test } from "node:test";
import { between, stretches } from "./climb.ts";

test("bands follow the grade, and noise does not stripe them", () => {
  // 500 m flat with 1 m of jitter, then 500 m at 10 %.
  const points = Array.from({ length: 101 }, (_, i) => [i * 10, i <= 50 ? i % 2 : i - 50]);
  assert.deepEqual(stretches(points, 100), [
    { from: 0, to: 50, band: 0 },
    { from: 50, to: 100, band: 3 },
  ]);
  assert.deepEqual(stretches([[0, 0]], 100), []);
});

test("a window of the profile has interpolated ends and stays within the route", () => {
  const points = [[0, 0], [100, 10], [200, 30]];
  assert.deepEqual(between(points, 50, 150), [[50, 5], [100, 10], [150, 20]]);
  assert.deepEqual(between(points, -100, 400), points);
});
