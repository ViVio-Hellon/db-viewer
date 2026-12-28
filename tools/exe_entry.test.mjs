// EXE 版の入口と配布物の試験(tests/test_exe_entry.py を Node に移したもの。R10)
// - exe版\ の bat / vbs は CP932 + CRLF で、中身は exe の呼び出しだけ(連携契約 v1 §2・§8)
// - ランチャー用の bat は exe の終了コードをそのまま返し、pause を置かない
// - 配布物づくりは要るものが欠けたら・入れてはいけないものが入ったら失敗する。zip も作れる
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";
import { tempDir } from "./lib.mjs";
import * as dist from "./make_exe_dist.mjs";

const sjis = new TextDecoder("shift_jis", { fatal: true });
const text = (n) => {
  const raw = fs.readFileSync(path.join(dist.ENTRY_DIR, n));
  assert.ok(!(raw[0] === 0xef && raw[1] === 0xbb && raw[2] === 0xbf), `${n} に BOM がある`);
  return sjis.decode(raw);
};

test("CP932 と CRLF", () => {
  for (const n of dist.ENTRIES) {
    const raw = fs.readFileSync(path.join(dist.ENTRY_DIR, n));
    text(n);
    const lf = raw.toString("latin1").replace(/\r\n/g, "");
    assert.ok(!lf.includes("\n"), `${n} に LF だけの改行がある`);
    assert.ok(raw.subarray(-2).toString("latin1") === "\r\n", n);
  }
});

test("中身は exe の呼び出しだけ(Python を呼ばない)", () => {
  for (const n of ["Start.vbs", "start.bat", "stop.bat", "launcher_check.bat", "launcher_stop.bat", "試しに起動.bat"]) {
    const t = text(n).toLowerCase();
    assert.ok(!t.replaceAll("python 版", "").includes("python"), `${n} が Python を呼んでいる`);
    assert.ok(t.includes("dbビューア.exe") && t.includes("dbviewer.exe"), n);
  }
});

test("ランチャー用の bat は exe の終了コードを返し、pause を置かない", () => {
  const check = text("launcher_check.bat"), stop = text("launcher_stop.bat");
  assert.ok(check.includes('start "" /b /wait "%EXE%" --status --text'));
  assert.ok(stop.includes('start "" /b /wait "%EXE%" --stop %*'));
  for (const t of [check, stop, text("stop.bat")]) {
    assert.ok(t.includes("exit /b %errorlevel%"));
    assert.ok(!t.toLowerCase().includes("pause"));
  }
  assert.ok(text("Start.vbs").includes('""" --browser", 0, False'));
});

test("試しに起動.bat は設定・ローカル領域・ログ・配布設定を写しへ向ける", () => {
  const t = text("試しに起動.bat");
  for (const k of ["DBVIEWER_CONFIG_PATH", "DBVIEWER_LOCAL_DIR", "DBVIEWER_LOG_DIR", "DBVIEWER_DISTRIBUTION_DIR"]) {
    assert.ok(t.includes(`set "${k}=%WORK%`), k);
  }
  assert.ok(t.includes('copy /y "%HERE%試し用データ\\作業標準管理システム.sqlite3"'));
});

function fake(dir) {
  const exe = path.join(dir, "DBViewer.exe");
  fs.writeFileSync(exe, "MZ fake");
  const db = path.join(dir, "s.sqlite3");
  fs.writeFileSync(db, "");
  return { exe, db };
}

test("配布物: 要るものだけが入り、zip も作れる", () => {
  const d = tempDir("exe_dist_");
  const { exe, db } = fake(d);
  const { out } = dist.build(path.join(d, "out"), { exe, withSettings: false, sampleDb: db, makeZip: true });
  assert.equal(fs.readFileSync(path.join(out, dist.EXE_NAME), "utf8"), "MZ fake");
  for (const n of dist.ENTRIES) assert.deepEqual(fs.readFileSync(path.join(out, n)), fs.readFileSync(path.join(dist.ENTRY_DIR, n)), n);
  for (const r of dist.RUNTIME_FILES) assert.ok(fs.existsSync(path.join(out, r)), r);
  const conf = JSON.parse(fs.readFileSync(path.join(out, "試し用データ", "user_config.json"), "utf8"));
  assert.equal(conf.db_path, "試し用データ\\作業\\作業標準管理システム.sqlite3");
  // zip: 中の名前(UTF-8)と中身
  const z = fs.readFileSync(out + ".zip");
  const names = [];
  for (let i = 0; i + 4 <= z.length; ) {
    if (z.readUInt32LE(i) !== 0x04034b50) break;
    const csize = z.readUInt32LE(i + 18), nlen = z.readUInt16LE(i + 26), xlen = z.readUInt16LE(i + 28);
    const name = z.subarray(i + 30, i + 30 + nlen).toString("utf8");
    const data = zlib.inflateRawSync(z.subarray(i + 30 + nlen + xlen, i + 30 + nlen + xlen + csize));
    if (name.endsWith("/試しに起動.bat")) assert.deepEqual(data, fs.readFileSync(path.join(dist.ENTRY_DIR, "試しに起動.bat")));
    names.push(name);
    i += 30 + nlen + xlen + csize;
  }
  assert.ok(names.includes("out/DBビューア.exe") && names.includes("out/試し用データ/user_config.json"), names.join(", "));
});

test("配布物: 欠けたら・入れてはいけないものが入ったら失敗する", () => {
  const d = tempDir("exe_dist_");
  const { exe, db } = fake(d);
  const { out } = dist.build(path.join(d, "ok"), { exe, withSettings: false, sampleDb: db });
  fs.writeFileSync(path.join(out, "x.py"), "print()");
  assert.throws(() => dist.check(out));
  fs.unlinkSync(path.join(out, "x.py"));
  dist.check(out);
  fs.unlinkSync(path.join(out, "試しに起動.bat"));
  assert.throws(() => dist.check(out));
  assert.throws(() => dist.build(path.join(d, "none"), { exe: path.join(d, "none.exe"), sampleDb: db }));
});
