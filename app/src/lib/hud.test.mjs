import assert from "node:assert/strict";
import { test } from "node:test";
import { screen, readings, status } from "./hud.ts";

test("reconnecting and connecting clear telemetry; zero is a reading", () => {
  const ride = { phase: "riding", cadence_rpm: 0, power_3s_w: 1248, hr_bpm: null, grade_pct: -12.4, speed_kmh: 104.8 };
  assert.deepEqual(readings(ride), { power: 1248, heart: null, cadence: "0", grade: "-12.4", speed: "104.8" });
  for (const phase of ["reconnecting", "connecting"]) {
    assert.deepEqual(Object.values(readings({ ...ride, phase, hr_bpm: 208 })), Array(5).fill(null));
  }
  assert.equal(readings({ ...ride, cadence_rpm: null }).cadence, null);
  assert.equal(readings({ ...ride, grade_pct: 1.4 }).grade, "+1.4");
});

test("errors and saving take priority over milestones, banners replace Riding", () => {
  const ride = { phase: "riding", route_done: true, workout_done: true, warning: "disk full" };
  assert.equal(status(ride, "error"), "error");
  assert.equal(status(ride), "Not being saved");
  ride.warning = null;
  assert.equal(status(ride), "Workout done");
  ride.workout_done = false;
  assert.equal(status(ride), "Route finished");
  ride.route_done = false;
  assert.equal(status(ride), "Riding");
  assert.equal(status({ ...ride, waiting: true }), "");
  assert.equal(screen({ ...ride, waiting: true }), "waiting");
  assert.equal(screen({ ...ride, waiting: true, phase: "paused" }), "paused");
});

const idle = { phase: "idle", message: null, release_ok: null };

test("the HUD closes only after leaving the result, never on a failed or uncertain release", () => {
  assert.equal(screen(idle), "close");
  assert.equal(screen({ ...idle, phase: "working", message: "scanning" }), "close");
  assert.equal(screen({ ...idle, phase: "working", release_ok: false }), "failed");
  assert.equal(screen({ ...idle, message: "cancelled" }), "not started");
  for (const phase of ["idle", "finished"]) {
    const result = { phase, message: "result" };
    assert.equal(screen({ ...result, release_ok: true }), "over");
    assert.equal(screen({ ...result, release_ok: false }), "failed");
  }
  assert.equal(screen({ ...idle, phase: "finished" }), "failed");
  // Rust carries the pending result through Done and unrelated jobs, not a local latch.
  assert.equal(screen({ ...idle, release_ok: false }), "failed");
  assert.equal(screen({ ...idle, phase: "releasing" }), "releasing");
  assert.equal(screen({ ...idle, phase: "finished", release_ok: true, warning: "disk full" }), "over");
  assert.equal(screen({ ...idle, phase: "finished", release_ok: false, warning: "disk full" }), "failed");
  assert.equal(screen({ ...idle, phase: "releasing", release_ok: false }), "failed");
});
