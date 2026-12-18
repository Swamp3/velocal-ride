import { test } from "node:test";
import assert from "node:assert/strict";
import { targetMetres, previewLabel, previewBounds } from "./planning.ts";

test("round trip distance is optional until valid and sent in whole metres", () => {
  for (const value of [undefined, NaN, 0, 0.499, 100.1, Infinity]) assert.equal(targetMetres(value), null);
  assert.deepEqual([0.5, 12.345, 100].map(targetMetres), [500, 12345, 100000]);
});

test("suggestions clearly identify a fallback and distance error", () => {
  const route = { length_m: 24510, out_and_back: true };
  assert.equal(previewLabel(route, 25000), "Out and back · 0.49 km shorter");
  assert.equal(previewLabel({ ...route, out_and_back: false }, 24000), "Round trip · 0.51 km longer");
  assert.equal(previewLabel(route, null), "Point to point");
});

test("preview includes the far side of the loop, not just its start and finish", () => {
  assert.deepEqual(previewBounds([[8,53],[8.2,52.9],[7.8,53.1],[8,53]]), [7.8,52.9,8.2,53.1]);
});
