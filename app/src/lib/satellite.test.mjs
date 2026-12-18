import assert from "node:assert/strict";
import { test } from "node:test";
import { satelliteSource } from "./satellite.ts";

test("without a key there is no satellite source and no Esri address", () => {
  for (const key of [null, "", "   "]) assert.equal(satelliteSource(key), null);
});

test("a key gives Esri imagery with its credit", () => {
  const source = satelliteSource(" AAPT x&y ");
  assert.match(source.tiles[0], /^https:\/\/ibasemaps-api\.arcgis\.com\/.*World_Imagery.*token=AAPT%20x%26y$/);
  assert.match(source.attribution, /Powered by .*Esri/);
});
