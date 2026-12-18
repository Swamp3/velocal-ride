import { test } from "node:test";
import assert from "node:assert/strict";
import { shouldCheckAtLaunch } from "./update-policy.ts";

test("automatic checks are opt-in and require a confirmed idle state", () => {
  assert.equal(shouldCheckAtLaunch(false, false, "idle", false), false);
  assert.equal(shouldCheckAtLaunch(true, false, undefined, false), false);
  for (const phase of ["working", "connecting", "riding", "paused", "reconnecting", "releasing", "finished"]) {
    assert.equal(shouldCheckAtLaunch(true, false, phase, false), false, phase);
  }
  assert.equal(shouldCheckAtLaunch(true, false, "idle", true), false);
  assert.equal(shouldCheckAtLaunch(true, false, "idle", false), true);
  assert.equal(shouldCheckAtLaunch(true, true, "idle", false), false);
});
