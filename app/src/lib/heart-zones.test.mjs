import test from "node:test";
import assert from "node:assert/strict";
import { suggestHeartZones } from "./heart-zones.ts";

test("estimates zone starts at 60, 70, 80 and 90 percent of heart-rate reserve", () => {
  assert.deepEqual(suggestHeartZones("60", "190"), [138, 151, 164, 177]);
  assert.deepEqual(suggestHeartZones(" 42 ", "181"), [125, 139, 153, 167]);
  assert.deepEqual(suggestHeartZones("40", "240"), [160, 180, 200, 220]);
});

test("rejects incomplete or invalid inputs and unusable zone starts", () => {
  for (const [resting, maximum] of [
    ["", "190"], ["60", ""], ["60.5", "190"], ["60", "1e2"], ["-50", "190"],
    ["0", "180"], ["141", "180"], ["45", "251"], ["90", "80"],
    ["139", "140"], ["25", "80"], ["140", "250"],
  ]) assert.equal(suggestHeartZones(resting, maximum), null, `${resting}, ${maximum}`);
});
