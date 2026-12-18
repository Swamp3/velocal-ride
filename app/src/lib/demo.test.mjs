import { test } from "node:test";
import assert from "node:assert/strict";
import { demoTrack } from "./demo.ts";

test("the synthetic demo circuit closes with elevation on every point", () => {
  const points = demoTrack().match(/<trkpt [^>]+><ele>[\d.]+<\/ele><\/trkpt>/g);
  assert.equal(points.length, 121);
  assert.equal(points[0], points.at(-1));
  assert.equal(new Set(points).size, 120);
});
