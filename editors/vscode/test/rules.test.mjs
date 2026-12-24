// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

import assert from "node:assert/strict";
import { test } from "node:test";
import rules from "../rules.js";

test("reads versions", () => {
  for (const good of ["freecg 2.0.0", "freecg 2.0.1", "freecg 2.1.0", "freecg 10.0.0-beta.1"]) {
    assert.ok(rules.atLeast(good, "2.0.0"), good);
  }
  for (const bad of ["freecg 1.2.2", "freecg 1.9.9", "", "freecg"]) {
    assert.ok(!rules.atLeast(bad, "2.0.0"), bad);
  }
});

test("leaves languages to their own servers", () => {
  const pylance = (id) => id === "ms-python.vscode-pylance";
  const found = rules.skipped(null, pylance);
  assert.deepEqual(
    ["python", "typescript", "csharp", "rust"].map((l) => found.has(l)),
    [true, true, false, false],
  );
  assert.deepEqual([...rules.skipped([], pylance)], []);
  assert.deepEqual([...rules.skipped(["go"], pylance)], ["go"]);
});
