import assert from "node:assert/strict";
import { test } from "node:test";
import { percent } from "./status.ts";

test("a fraction becomes a whole percent, kept between 0 and 100", () => {
  assert.equal(percent(0), 0);
  assert.equal(percent(0.456), 46);
  assert.equal(percent(1), 100);
  assert.equal(percent(1.7), 100);
  assert.equal(percent(-0.2), 0);
});

test("no fraction, or a broken one, means an indeterminate bar", () => {
  assert.equal(percent(null), null);
  assert.equal(percent(undefined), null);
  assert.equal(percent(Number.NaN), null);
});
