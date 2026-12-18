import assert from "node:assert/strict";
import { test } from "node:test";
import { cellFit, dayLabel, durationLabel, isMissed, localDay, monthGrid, nextPlanned, readSummary } from "./plan.ts";

test("the local day comes from the local parts, not UTC", () => {
  // 00:30 local on 16 Dec is 15 Dec in UTC east of Greenwich.
  assert.equal(localDay(new Date(2026, 11, 16, 0, 30)), "2026-12-16");
  assert.equal(localDay(new Date(2027, 0, 1, 23, 59)), "2027-01-01");
});

test("the next workout is the first planned one from today, by day then name", () => {
  const entries = [
    { day: "2026-12-14", name: "Missed", status: "planned" },
    { day: "2026-12-15", name: "Done", status: "done" },
    { day: "2026-12-17", name: "B", status: "planned" },
    { day: "2026-12-16", name: "Skipped", status: "skipped" },
    { day: "2026-12-17", name: "A", status: "planned" },
  ];
  assert.equal(nextPlanned(entries, "2026-12-15")?.name, "A");
  assert.equal(nextPlanned(entries, "2026-12-17")?.name, "A");
  assert.equal(nextPlanned(entries, "2026-12-18"), null);
  assert.equal(nextPlanned([], "2026-12-18"), null);
});

test("missed is planned before today only", () => {
  assert.equal(isMissed({ day: "2026-12-14", name: "", status: "planned" }, "2026-12-15"), true);
  assert.equal(isMissed({ day: "2026-12-15", name: "", status: "planned" }, "2026-12-15"), false);
  assert.equal(isMissed({ day: "2026-12-14", name: "", status: "done" }, "2026-12-15"), false);
  assert.equal(isMissed({ day: "2026-12-14", name: "", status: "skipped" }, "2026-12-15"), false);
});

test("December 2026 starts on a Tuesday and takes five weeks", () => {
  const weeks = monthGrid(2026, 12);
  assert.equal(weeks.length, 5);
  assert.deepEqual(weeks[0], ["2026-11-30", "2026-12-01", "2026-12-02", "2026-12-03", "2026-12-04", "2026-12-05", "2026-12-06"]);
  assert.deepEqual(weeks[4], ["2026-12-28", "2026-12-29", "2026-12-30", "2026-12-31", "2027-01-01", "2027-01-02", "2027-01-03"]);
});

test("February 2027 starts on a Monday and fills exactly four weeks", () => {
  const weeks = monthGrid(2027, 2);
  assert.equal(weeks.length, 4);
  assert.equal(weeks[0][0], "2027-02-01");
  assert.equal(weeks[3][6], "2027-02-28");
});

test("a month can need six weeks, and every row has seven days", () => {
  // March 2026 starts on a Sunday and has 31 days.
  const weeks = monthGrid(2026, 3);
  assert.equal(weeks.length, 6);
  assert.equal(weeks[0][6], "2026-03-01");
  assert.ok(weeks.every((w) => w.length === 7));
});

test("days read as Today, Tomorrow, or weekday and date", () => {
  assert.equal(dayLabel("2026-12-15", "2026-12-15"), "Today");
  assert.equal(dayLabel("2026-12-16", "2026-12-15"), "Tomorrow");
  assert.equal(dayLabel("2027-01-01", "2026-12-31"), "Tomorrow");
  assert.equal(dayLabel("2026-12-17", "2026-12-15"), "Thu 17 Dec");
  assert.equal(dayLabel("2026-12-14", "2026-12-15"), "Mon 14 Dec");
});

test("the read summary is one short line", () => {
  assert.equal(readSummary(5, 0), "Calendar read: 5 workouts");
  assert.equal(readSummary(1, 4), "Calendar read: 1 workout, 4 skipped (see Calendar)");
  assert.equal(readSummary(0, 1), "Calendar read: 0 workouts, 1 skipped (see Calendar)");
});

test("durations read in minutes, then hours", () => {
  assert.equal(durationLabel(45 * 60), "45 min");
  assert.equal(durationLabel(29), "1 min");
  assert.equal(durationLabel(59 * 60 + 40), "1 h");
  assert.equal(durationLabel(68 * 60), "1 h 08");
  assert.equal(durationLabel(150 * 60), "2 h 30");
});

test("a full cell keeps a line for +N more", () => {
  assert.deepEqual(cellFit(0, 3), { shown: 0, more: 0 });
  assert.deepEqual(cellFit(3, 3), { shown: 3, more: 0 });
  assert.deepEqual(cellFit(4, 3), { shown: 2, more: 2 });
  assert.deepEqual(cellFit(9, 3), { shown: 2, more: 7 });
});
