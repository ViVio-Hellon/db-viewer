// 画面の JS が文法として読めるか(tests/test_js_syntax.py を Node に移したもの。R10)
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { ROOT } from "./lib.mjs";

function walk(d) {
  return fs.readdirSync(d, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(path.join(d, e.name)) : [path.join(d, e.name)]));
}

test("app/static/js の JS はどれも文法として読める", () => {
  const files = walk(path.join(ROOT, "app", "static", "js")).filter((f) => f.endsWith(".js"));
  assert.ok(files.length > 10);
  for (const f of files) {
    const r = spawnSync(process.execPath, ["--check", "--input-type=module"], { input: fs.readFileSync(f), encoding: "utf8" });
    assert.equal(r.status, 0, `${path.relative(ROOT, f)}: ${r.stderr}`);
  }
});
