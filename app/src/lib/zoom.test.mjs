import assert from "node:assert/strict";
import { test } from "node:test";
import { buttonZoom } from "./zoom.ts";

test("each new step zooms once and a repeated total does nothing", () => {
  assert.equal(buttonZoom(17, 2, 0), 19);
  assert.equal(buttonZoom(17, 3, 3), 17);
  assert.equal(buttonZoom(17, -1, 1), 15);
});

test("the zoom stays within the map limits", () => {
  assert.equal(buttonZoom(18, 5, 0), 19);
  assert.equal(buttonZoom(12, -5, 0), 11);
});
