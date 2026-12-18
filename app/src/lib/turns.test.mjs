import assert from "node:assert/strict";
import { test } from "node:test";
import { roadName, turnLabel, turns } from "./turns.ts";

// Metres east and north of a point, as longitude and latitude.
const at = ([east, north]) => [east / (111_195 * Math.cos((51.5 * Math.PI) / 180)), 51.5 + north / 111_195];
// Points every 10 m: `path(d)` gives metres.
const line = (length, path) => Array.from({ length: length / 10 + 1 }, (_, i) => at(path(i * 10)));

test("a corner is one turn, and straight, gentle or jittery roads have none", () => {
  assert.deepEqual(turns(line(500, (d) => [0, d]), 500), []);

  const [corner, ...more] = turns(line(500, (d) => (d <= 200 ? [0, d] : [d - 200, 200])), 500);
  assert.equal(more.length, 0);
  assert.ok(Math.abs(corner.at - 200) <= 10, `${corner.at}`);
  assert.equal(turnLabel(corner.delta), "Turn right");
  assert.equal(turnLabel(-170), "Sharp left");
  assert.equal(turnLabel(45), "Bear right");

  // A 200 m radius curve, then 2 m of jitter.
  assert.deepEqual(turns(line(500, (d) => [200 * (1 - Math.cos(d / 200)), 200 * Math.sin(d / 200)]), 500), []);
  assert.deepEqual(turns(line(500, (d) => [d % 20 ? 2 : -2, d]), 500), []);
});

test("the road name comes from the road along the way, not one crossing it", () => {
  const along = { name: "Whitehall", ref: "A3212", coords: [at([3, -50]), at([3, 50])] };
  const across = { name: "Bridge Street", coords: [at([-50, 0]), at([50, 0])] };
  assert.equal(roadName([across, along], at([0, 0]), 0), "Whitehall (A3212)");
  assert.equal(roadName([along], at([0, 0]), 180), "Whitehall (A3212)");
  assert.equal(roadName([across], at([0, 0]), 0), "");
  assert.equal(roadName([along], at([30, 0]), 0), "");
});
