import { test } from "node:test";
import assert from "node:assert/strict";
import { formatLog } from "./diagnostics.ts";

test("diagnostics copy and display use the same readable UTC times", () => {
  assert.equal(formatLog("Unix seconds (newest first)\n60  TrainerGradeAndErg\n0  AppStarted\n"),
    "UTC (newest first)\n1970-01-01 00:01:00  Trainer Grade And ERG\n1970-01-01 00:00:00  App Started\n");
  assert.equal(formatLog(""), "");
  assert.equal(formatLog("99999999999999999  LinkLost"), "Unknown time  Link Lost");
});
