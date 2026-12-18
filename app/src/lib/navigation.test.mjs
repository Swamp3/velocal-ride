import { test } from "node:test";
import assert from "node:assert/strict";
import { findPages, groups, panels } from "./navigation.ts";

test("every page and every Profile panel is reachable through Find", () => {
  const all = findPages("");
  assert.deepEqual(new Set(all.map(d => d.page)), new Set(groups.flatMap(g => g.pages)));
  assert.deepEqual(new Set(all.map(d => d.panel).filter(Boolean)), new Set(panels));
});

test("Find matches common tasks, including multiple terms in any order", () => {
  assert.equal(findPages("  bike   BUTTONS ")[0].page, "Controls");
  assert.equal(findPages("sensor pair")[0].page, "Devices");
  assert.equal(findPages("FTP")[0].panel, "Rider & bike");
  assert.equal(findPages("home")[0].panel, "Places");
  assert.equal(findPages("iCal")[0].panel, "Training calendar");
  assert.equal(findPages("debug logs")[0].panel, "Diagnostics");
  assert.equal(findPages("version update")[0].panel, "About");
  assert.deepEqual(findPages("xyzzy"), []);
});
