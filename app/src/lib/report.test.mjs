import { test } from "node:test";
import assert from "node:assert/strict";
import { checkpoints, intervals, plot, trace, weeks } from "./report.ts";

test("weekly groups start Monday across a year boundary and use recorded work", () => {
  const ride = (date, seconds) => ({ start_unix: new Date(date + "T12:00:00").getTime() / 1000,
    seconds, distance_m: 12, avg_power_w: 200 });
  const result = weeks([ride("2026-12-31", 10), ride("2027-01-03", 15), ride("2027-01-04", 5)]);
  assert.equal(result.length, 2);
  assert.equal(result[1].seconds, 25);
  assert.equal(result[1].metres, 24);
  assert.equal(result[1].work, 5);
  assert.equal(new Date(result[1].monday).getDate(), 28);
});

test("distance checkpoints share an early finish and ignore pauses", () => {
  const a = [[0, 5], [1, 10], [2, 10], [10, 15], [11, 20]];
  const b = [[0, 10], [1, 12.5]];
  const result = checkpoints(a, b);
  assert.deepEqual(result[3], {metres:10,current:2,other:1});
  assert.deepEqual(result.at(-1), {metres:12.5,current:3.5,other:2});
  assert.deepEqual(checkpoints(a, []), []);
});

test("peak survives downsampling and gaps interrupt a trace", () => {
  const points = Array.from({length: 36000}, (_,i) => [i, i, i === 99 ? 1000 : 20, null]);
  const result = plot(points, 2);
  assert.ok(result.path.includes(",5.00"));
  assert.ok(result.path.length < 20000);
  assert.equal(result.target, "");
  const path = trace([[0,1],[1,null],[2,2],[5,4]], 1, 0, 4);
  assert.equal(path.match(/M/g).length, 3);
});

test("compare workout identity and block, even with skips, short recordings and duplicate names", () => {
  const attempt = {workout_id:2, first_lap:3, durations:[5,5,5,5], name:"Ride"};
  const previous = {workouts:[{...attempt,first_lap:1},{...attempt,workout_id:3}],
    laps:[{lap:1,seconds:5,power:200},{lap:3,seconds:5,power:110}]};
  const rows = intervals(attempt,[{lap:3,seconds:5},{lap:5,seconds:2}],previous);
  assert.deepEqual(rows.map((r) => r.status), ["Complete","Skipped","Short","Not ridden"]);
  assert.equal(rows[0].previous.power,200);
  assert.equal(rows[2].previous.power,110);
  assert.equal(intervals({...attempt,workout_id:4},[],previous)[0].previous,undefined);
});
