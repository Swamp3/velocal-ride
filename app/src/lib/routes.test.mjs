import assert from "node:assert/strict";
import { test } from "node:test";
import { filterRoutes, ridden, split } from "./routes.ts";

const at = (text) => new Date(text).getTime() / 1000;

test("a route says how often and when it was last ridden", () => {
  const now = new Date("2026-12-16T12:00:00");
  assert.equal(ridden({ rides: 0, last_ridden_unix: null }, now), "Not ridden yet");
  assert.equal(ridden({ rides: 3, last_ridden_unix: at("2026-12-12T18:00:00") }, now), "Ridden 3× · last 12 Dec");
  assert.equal(ridden({ rides: 1, last_ridden_unix: at("2025-11-02T09:00:00") }, now), "Ridden 1× · last 2 Nov 2025");
});

test("your routes come last ridden first, then newest import; free rides newest first", () => {
  const route = (id, kind, last = null) => ({ id, kind, last_ridden_unix: last });
  const { yours, free } = split([
    route(1, "gpx", 100),
    route(2, "free_ride", 500),
    route(3, "gpx"),
    route(4, "saved", 300),
    route(5, "gpx"),
    route(6, "free_ride"),
  ]);
  assert.deepEqual(yours.map((r) => r.id), [4, 1, 5, 3]);
  assert.deepEqual(free.map((r) => r.id), [6, 2]);
});

test("route filters compose with sorting and leave recent order intact", () => {
  const hill = { name: "Hill loop", length_m: 900, ascent_m: 120 };
  const river = { name: "River loop", length_m: 1200, ascent_m: 0 };
  const bay = { name: "Bay", length_m: 500, ascent_m: 60 };
  const routes = [river, bay, hill];
  assert.deepEqual(filterRoutes(routes, " LOOP ", "length"), [hill, river]);
  assert.deepEqual(filterRoutes(routes, "", "ascent"), [river, bay, hill]);
  assert.deepEqual(filterRoutes(routes, "", "name"), [bay, hill, river]);
  assert.deepEqual(filterRoutes(routes, " ", "recent"), [river, bay, hill]);
  assert.deepEqual(filterRoutes(routes, "missing", "recent"), []);
});
