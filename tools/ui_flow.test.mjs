// 画面を本当に動かす試験(Playwright。tests/test_ui_flow.py・test_ui_unsaved.py を Node に移したもの。R10)
// Rust 版のブラウザ版を子として起こし、1 つのタブで順に操作する。データ・設定は一時フォルダの写し。
//   node --test tools/
import { test, before, after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { ROOT, rustBin, sqlite, tempDir, isolatedEnv, launch, run, launchBrowser, loadPlaywright, sleep } from "./lib.mjs";

const pw = loadPlaywright();
const exe = rustBin();
const skip = !pw || !exe ? "Playwright か Rust 版が無い" : false;

let dir, db, cfg, exportDir, env, proc, base, browser, page, errors;

function q(sql, ...args) {
  const { DatabaseSync } = sqlite();
  const c = new DatabaseSync(db);
  try { return c.prepare(sql).all(...args); } finally { c.close(); }
}

function tables() {
  return q("SELECT name FROM sqlite_master WHERE type='table'").map((r) => r.name);
}

before(async () => {
  if (skip) return;
  dir = tempDir("dbviewer_ui_");
  db = path.join(dir, "伝送用ファイル.sqlite3");
  const { DatabaseSync } = sqlite();
  const c = new DatabaseSync(db);
  c.exec("CREATE TABLE 作業 (管理番号 INTEGER, 作業名 TEXT, 作業NO TEXT, 廃止 INTEGER)");
  const ins = c.prepare("INSERT INTO 作業 VALUES (?,?,?,?)");
  for (const r of [[1, "ﾊﾝﾏｰの取り扱い", "0-1-1", 0], [2, "返り材切断", "0-2-6", -1], [3, "台車", "0-3-1", 0]]) ins.run(...r);
  c.exec("CREATE TABLE 古い表 (名前 TEXT); INSERT INTO 古い表 VALUES ('x'), ('y');");
  c.close();
  exportDir = path.join(dir, "出力先");
  cfg = path.join(dir, "user_config.json");
  fs.writeFileSync(cfg, JSON.stringify({ db_path: db, access_log: false, export_dir: exportDir }));
  env = isolatedEnv(dir);
  const l = launch(exe, ["--browser", "--no-browser"], env);
  proc = l.child;
  const line = await l.first;
  assert.match(line, /^起動しました: http:\/\/127\.0\.0\.1:\d+\/$/);
  base = line.split(": ")[1].replace(/\/$/, "");
  browser = await launchBrowser(pw);
  assert.ok(browser, "ブラウザ(Chromium)を起こせない");
  page = await browser.newPage({ viewport: { width: 1400, height: 900 } });
  errors = [];
  page.on("pageerror", (e) => errors.push(String(e)));
});

after(async () => {
  if (skip) return;
  try { await browser?.close(); } finally {
    run(exe, ["--stop", "--force"], env);
    proc?.kill();
  }
});

async function openList(table) {
  await page.goto(base + "/");
  await page.waitForSelector("#listTable option", { state: "attached" });
  await page.selectOption("#listTable", table);
  await page.waitForFunction((t) => document.querySelector("#listTable").value === t, table);
  await page.waitForSelector(".grid__table tbody tr");
  await page.waitForTimeout(500);
}

function noErrors() {
  assert.equal(proc.exitCode, null, "DBビューアが途中で終わりました");
  assert.deepEqual(errors, [], "画面でエラーが出ました");
}

test("1 かんたん設定: 触った行に未保存の印が出て、チェックの入力を保存できる", { skip }, async () => {
  await page.goto(base + "/");
  await page.waitForSelector("#listTable option", { state: "attached" });
  await page.goto(base + "/settings?tab=easy");
  await page.waitForSelector("#easyTable option", { state: "attached" });
  await page.selectOption("#easyTable", "作業");
  const row = (n) => `#easyCols tr[data-name="${n}"]`;
  await page.waitForSelector(row("廃止"));
  await page.selectOption(row("廃止") + ' [data-f="input"]', "check");
  await page.waitForTimeout(200);
  const unsaved = await page.$$eval("#easyCols tr .unsaved:not([hidden])", (t) => t.map((x) => x.closest("tr").dataset.name));
  assert.deepEqual(unsaved, ["廃止"]);
  assert.match(await page.innerText(row("廃止") + " .inputhow"), /はい/);
  await page.click("#easyColsSave");
  await page.waitForFunction(() => !document.querySelector("#easyCols tr .unsaved:not([hidden])"));
  noErrors();
});

test("2 一覧: チェックの列をダブルクリックで切り替えて保存する", { skip }, async () => {
  await openList("作業");
  const cells = await page.$$eval(".grid__table tbody td.chk", (t) => t.length);
  assert.equal(cells, 3);
  await page.dblclick(".grid__table tbody tr:nth-child(1) td.chk");
  await page.waitForFunction(() => /保存しました/.test(document.body.innerText), null, { timeout: 10000 });
  assert.ok(["1", "-1"].includes(String(q("SELECT 廃止 FROM 作業 WHERE 管理番号 = 1")[0].廃止)));
  noErrors();
});

test("3 表を削除: 強い案内 → 名前を打つ窓、の 2 回が続けて出る", { skip }, async () => {
  await openList("古い表");
  assert.ok(await page.isVisible("#actDropTable"));
  await page.click("#actDropTable");
  await page.waitForSelector(".askbox[open]");
  assert.match(await page.innerText(".askbox[open] .askbox__text"), /元に戻せません/);
  await page.click('.askbox[open] [data-answer="yes"]');
  await page.waitForSelector(".askbox[open] #askboxInput:not([hidden])");
  await page.waitForTimeout(300);
  assert.ok(await page.isVisible("#askboxInput"));
  await page.fill("#askboxInput", "古い");
  await page.click('.askbox[open] [data-answer="yes"]');
  await page.waitForTimeout(500);
  assert.ok(tables().includes("古い表"));
  await page.click("#actDropTable");
  await page.waitForSelector(".askbox[open]");
  await page.click('.askbox[open] [data-answer="yes"]');
  await page.waitForSelector(".askbox[open] #askboxInput:not([hidden])");
  await page.fill("#askboxInput", "古い表");
  await page.click('.askbox[open] [data-answer="yes"]');
  await page.waitForFunction(() => /削除しました/.test(document.body.innerText), null, { timeout: 10000 });
  assert.ok(!tables().includes("古い表"));
  noErrors();
});

test("4 確かめの窓で「やめる」なら何もしない", { skip }, async () => {
  const { DatabaseSync } = sqlite();
  const c = new DatabaseSync(db);
  c.exec("CREATE TABLE IF NOT EXISTS 残す表 (名前 TEXT); INSERT INTO 残す表 VALUES ('z');");
  c.close();
  await openList("残す表");
  await page.click("#actDropTable");
  await page.waitForSelector(".askbox[open]");
  await page.click('.askbox[open] [data-answer="no"]');
  await page.waitForTimeout(300);
  assert.ok(!(await page.isVisible(".askbox[open]")));
  assert.ok(tables().includes("残す表"));
  noErrors();
});

test("5 接続先の登録: パスはフォルダだけ・名前がファイル名", { skip }, async () => {
  await page.goto(base + "/settings?tab=source");
  await page.waitForSelector("#dbregRows tr");
  const folder = path.dirname(db);
  const values = await page.$$eval("#dbregRows input", (t) => t.map((x) => x.value));
  assert.deepEqual(values.slice(0, 2), [path.basename(db), folder]);
  await page.fill("#dbregNew input >> nth=0", "別の.sqlite3");
  await page.fill("#dbregNew input >> nth=1", folder);
  await page.click("#dbregNew .btn--commit");
  await page.waitForFunction(() => document.querySelectorAll("#dbregRows tr").length >= 2, null, { timeout: 10000 });
  const { DatabaseSync } = sqlite();
  const c = new DatabaseSync(path.join(dir, "DBビューア設定.sqlite3"));
  const paths = c.prepare('SELECT "パス" AS p FROM "接続先" ORDER BY "管理番号"').all().map((r) => r.p);
  c.close();
  const last = paths.at(-1);
  assert.equal(path.basename(last.replaceAll("\\", "/")), "別の.sqlite3");
  assert.ok(last.startsWith(folder));
  noErrors();
});

test("6 一覧の上の「＋ 絞り込みを足す」で 2 つ重ねられる", { skip }, async () => {
  await openList("作業");
  const rows = () => page.$$eval(".grid__table tbody tr", (t) => t.length);
  assert.equal(await rows(), 3);
  async function keep(col, values) {
    await page.selectOption(".gchip__add", col);
    await page.waitForSelector(".gpop__list .gpop__item");
    for (const item of await page.locator(".gpop__list .gpop__item").all()) {
      const box = item.locator("input");
      const v = await item.locator(".gpop__v").innerText();
      if (values.has(v) !== (await box.isChecked())) await box.click();
    }
    await page.click(".gpop__x");
    await page.waitForTimeout(200);
  }
  await keep("作業NO", new Set(["0-1-1", "0-3-1"]));
  assert.equal(await rows(), 2);
  await keep("作業名", new Set(["台車"]));
  assert.equal(await rows(), 1);
  assert.equal((await page.locator(".gchip").all()).length, 2);
  await page.click("text=絞り込みを解除");
  await page.waitForTimeout(200);
  assert.equal(await rows(), 3);
  noErrors();
});

const nameField = 'dialog[open] #rfFields label:has-text("作業名") input, dialog[open] #rfFields label:has-text("作業名") textarea';

test("7 一覧: 行を足す → 直す → 消す", { skip }, async () => {
  await openList("作業");
  const count = () => q("SELECT COUNT(*) AS n FROM 作業")[0].n;
  const before = count();
  await page.click("#actNew");
  await page.waitForSelector("dialog[open] #rfFields");
  await page.fill(nameField, "自動で足した行");
  await page.click("dialog[open] #rfSave");
  await page.waitForFunction(() => /自動で足した行/.test(document.querySelector(".grid__table").innerText), null, { timeout: 10000 });
  assert.equal(count(), before + 1);
  await page.click("#actEdit");
  await page.waitForSelector("dialog[open] #rfFields");
  await page.fill(nameField, "自動で直した行");
  await page.click("dialog[open] #rfSave");
  await page.waitForFunction(() => /自動で直した行/.test(document.querySelector(".grid__table").innerText), null, { timeout: 10000 });
  assert.equal(q("SELECT COUNT(*) AS n FROM 作業 WHERE 作業名 = '自動で直した行'")[0].n, 1);
  await page.click(".grid__table tbody tr:has-text('自動で直した行')");
  await page.click("#actDelete");
  await page.waitForSelector(".askbox[open]");
  await page.click('.askbox[open] [data-answer="yes"]');
  await page.waitForFunction(() => !/自動で直した行/.test(document.querySelector(".grid__table").innerText), null, { timeout: 10000 });
  assert.equal(count(), before);
  noErrors();
});

test("8 出力: 決めた出力先へ直接書く(ダウンロードしない)", { skip }, async () => {
  await openList("作業");
  await page.click("#actOut");
  await page.click("#outSave");
  await page.waitForSelector("dialog[open] #expName");
  await page.fill("dialog[open] #expName", "自動の出力");
  await page.click('dialog[open] [data-x="save"]');
  await page.waitForSelector('dialog[open] [data-x="done"]:not([hidden])', { timeout: 10000 });
  const files = fs.readdirSync(exportDir).filter((n) => n.startsWith("自動の出力") && n.endsWith(".csv"));
  assert.equal(files.length, 1);
  const text = new TextDecoder("shift_jis").decode(fs.readFileSync(path.join(exportDir, files[0])));
  assert.match(text.split(/\r?\n/)[0], /作業名/);
  assert.match(text, /台車/);
  await page.keyboard.press("Escape");
  noErrors();
});

test("9 設定: 動作の設定を保存すると設定ファイルに残り、開き直しても同じ", { skip }, async () => {
  await page.goto(base + "/settings?tab=behavior");
  await page.waitForSelector("#reloginMinutes");
  await page.fill("#reloginMinutes", "23");
  await page.click("#saveBehavior");
  await page.waitForFunction(() => /保存しました/.test(document.body.innerText), null, { timeout: 10000 });
  assert.equal(String(JSON.parse(fs.readFileSync(cfg, "utf8")).relogin_minutes), "23");
  await page.reload();
  await page.waitForSelector("#reloginMinutes");
  assert.equal(await page.inputValue("#reloginMinutes"), "23");
  noErrors();
});

test("10 一覧の「詳細」は設定ファイルに覚え、開き直しても同じ", { skip }, async () => {
  await openList("作業");
  const hidden = () => page.$eval("#lvBody", (e) => e.classList.contains("no-detail"));
  const start = await hidden();
  await page.click("#actDetail");
  await page.waitForTimeout(500);
  assert.equal(await hidden(), !start);
  assert.equal(JSON.parse(fs.readFileSync(cfg, "utf8")).list_detail, start);
  await openList("作業");
  await page.waitForTimeout(500);
  assert.equal(await hidden(), !start);
  await page.click("#actDetail");
  await page.waitForTimeout(500);
  noErrors();
});

test("11 二重起動: 2 つ目は動いている方の URL を答えて終わる", { skip }, async () => {
  const r = run(exe, ["--browser", "--launcher-protocol", "1"], env);
  const ev = JSON.parse(r.out.split("\n")[0]);
  assert.deepEqual([r.code, ev.event, ev.reused, ev.url.replace(/\/$/, "")], [0, "ready", true, base]);
});

test("12 保存していない変更: 欄を変えると止めない・保存すると止められる・検索の欄は数えない", { skip }, async () => {
  const state = () => JSON.parse(run(exe, ["--status"], env).out).state;
  const waitState = async (want) => {
    for (let i = 0; i < 30 && state() !== want; i++) await sleep(300);
    return state();
  };
  await page.goto(base + "/settings");
  await page.waitForSelector("#tab-behavior");
  await sleep(1500);
  assert.equal(await waitState("ready"), "ready", "開いただけで未保存になった");
  await page.click("#tab-behavior");
  await page.fill("#reloginMinutes", "17");
  assert.equal(await waitState("busy"), "busy");
  const stop = run(exe, ["--stop"], env);
  assert.equal(stop.code, 3);
  assert.match(stop.out, /保存していない変更/);
  await page.click("#saveBehavior");
  assert.equal(await waitState("ready"), "ready");
  await page.click("#tab-log");
  await page.fill("#logQ", "abc");
  await sleep(2500);
  assert.equal(state(), "ready", "検索の欄で未保存になった");
  noErrors();
});
