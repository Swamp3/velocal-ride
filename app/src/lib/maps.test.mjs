import assert from "node:assert/strict";
import { test } from "node:test";
import { coverageBounds, covers, areaOutline, installedAreas, emptyArea, firstView, mapsNotice, mapsView, squareArea, viewArea } from "./maps.ts";

const old = [
  { name: "Bremen", age_days: 31, newer: true },
  { name: "Hamburg", age_days: 40, newer: false },
];

test("the banner names each old region", () => {
  assert.equal(
    mapsNotice(false, old),
    "Map updates: Bremen (31 days old, newer file on Geofabrik), Hamburg (40 days old)",
  );
});

test("no banner during a ride or without old regions", () => {
  assert.equal(mapsNotice(true, old), "");
  assert.equal(mapsNotice(false, []), "");
});

const view = JSON.stringify({ center: [8.2, 53.1], zoom: 9.5 });
const home = { name: "Bremen", lat: 53.08, lng: 8.8 };

test("the saved view wins over home, and home over Europe", () => {
  assert.deepEqual(firstView(view, home), { center: [8.2, 53.1], zoom: 9.5 });
  assert.deepEqual(firstView(null, home), { center: [8.8, 53.08], zoom: 12 });
  assert.deepEqual(firstView(null, null), { center: [10, 50], zoom: 4 });
});

test("an unreadable saved view is ignored", () => {
  for (const bad of ["", "{", "null", "[]", "{}", '{"center":[1],"zoom":3}', '{"center":["a",2],"zoom":3}', '{"center":[1,2],"zoom":null}']) {
    assert.deepEqual(firstView(bad, home), { center: [8.8, 53.08], zoom: 12 }, bad);
    assert.deepEqual(firstView(bad, null), { center: [10, 50], zoom: 4 }, bad);
  }
});

test("the Maps tab opens on home even with a saved view, else as Free ride", () => {
  assert.deepEqual(mapsView(view, home), { center: [8.8, 53.08], zoom: 12 });
  assert.deepEqual(mapsView(null, home), { center: [8.8, 53.08], zoom: 12 });
  assert.deepEqual(mapsView("{", home), { center: [8.8, 53.08], zoom: 12 });
  assert.deepEqual(mapsView(view, null), { center: [8.2, 53.1], zoom: 9.5 });
  assert.deepEqual(mapsView(null, null), { center: [10, 50], zoom: 4 });
});

const metres = (lat1, lng1, lat2, lng2) => {
  const R = 111_194.93;
  return [Math.abs(lat2 - lat1) * R, Math.abs(lng2 - lng1) * R * Math.cos(((lat1 + lat2) / 2 * Math.PI) / 180)];
};

test("a square area has the same real distance from the centre to all four edges", () => {
  for (const lat of [0, 53.14, 70]) {
    const [s, w, n, e] = squareArea(lat, 8.21, 10_000);
    const near = (a, b) => assert.ok(Math.abs(a - b) < 1, `${a} ${b}`);
    near(metres(lat, 8.21, n, 8.21)[0], 10_000);
    near(metres(lat, 8.21, s, 8.21)[0], 10_000);
    near(metres(lat, 8.21, lat, w)[1], 10_000);
    near(metres(lat, 8.21, lat, e)[1], 10_000);
    // The centre is the middle, and the box is wider in degrees the further from the equator.
    near((s + n) / 2, lat);
    near((w + e) / 2, 8.21);
  }
  const wide = squareArea(70, 0, 10_000);
  const equator = squareArea(0, 0, 10_000);
  assert.ok(wide[3] - wide[1] > 2 * (equator[3] - equator[1]));
});

test("a square area stays on the earth", () => {
  assert.deepEqual(squareArea(89.99, 179.9, 50_000).map((x) => Math.abs(x) <= 180), [true, true, true, true]);
  const [s, w, n, e] = squareArea(90, 0, 1000);
  assert.ok(s < n && w < e && n <= 90 && Math.abs(w) <= 180 && Math.abs(e) <= 180);
});

test("a view's cut is a square around its centre that holds the view plus 5 km", () => {
  // A square view of 10 km at 53 N, from a 10 km half-height and the matching longitudes.
  const lat = 53.0;
  const dLat = 5000 / 111_194.93;
  const dLng = dLat / Math.cos((lat * Math.PI) / 180);
  const view = { south: lat - dLat, north: lat + dLat, west: 8 - dLng, east: 8 + dLng };
  const { area, sideKm } = viewArea({ lat, lng: 8 }, view);
  assert.equal(sideKm, 20);
  const [south, west, north, east] = area;
  assert.ok(south < view.south && north > view.north && west < view.west && east > view.east);
  const [h, w] = [metres(lat, 8, north, 8)[0], metres(lat, 8, lat, east)[1]];
  assert.ok(Math.abs(h - 10_000) < 1 && Math.abs(w - 10_000) < 1, `${h} ${w}`);
  // A wide view is made square by its larger side.
  const wideView = { ...view, east: 8 + 3 * dLng, west: 8 - 3 * dLng };
  assert.equal(viewArea({ lat, lng: 8 }, wideView).sideKm, 40);
});

test("the outline closes and an empty cut is told from a bad file", () => {
  const ring = areaOutline([1, 2, 3, 4]).geometry.coordinates;
  assert.deepEqual([ring[0], ring[4], ring.length], [[2, 1], [2, 1], 5]);
  assert.ok(emptyArea("bremen was not imported: the area on the map has no roads in this file. The file is kept"));
  assert.ok(!emptyArea("bremen was not imported. The downloaded file is kept: the file is not a readable .osm.pbf"));
});

test("the overlay distinguishes sections and whole regions, in longitude-first order", () => {
  const box = { south: 51, west: 8, north: 52, east: 9 };
  const { features } = installedAreas([
    { ...box, name: "West", area: false },
    { ...box, name: "Park", area: true },
  ]);
  assert.deepEqual(features.map((f) => f.properties.name), ["West", "Park"]);
  assert.notEqual(features[0].properties.color, features[1].properties.color);
  assert.deepEqual(features[0].geometry.coordinates, [[[8, 51], [9, 51], [9, 52], [8, 52], [8, 51]]]);
  assert.deepEqual(installedAreas([]).features, []);
});

test("coverage fits separate areas but the gap stays outside both", () => {
  const regions = [
    { west: 4, east: 6, south: 51, north: 55 },
    { west: 8, east: 10, south: 50, north: 52 },
  ];
  assert.equal(coverageBounds([]), null);
  assert.deepEqual(coverageBounds(regions), [4, 50, 10, 55]);
  assert.ok(covers(regions[0], { lng: 4, lat: 55 }));
  assert.ok(!regions.some(r => covers(r, { lng: 7, lat: 51 })));
  assert.ok(covers(regions[1], { lng: 9, lat: 51 }));
});
