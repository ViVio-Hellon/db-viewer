#!/usr/bin/env node
// デスクトップ版(DBViewer.exe の窓)のボタンを本当に押して確かめる(scripts/desktop_ui_check.py を Node に移したもの。R10)
// 環境変数 DBVIEWER_WEBVIEW_DEBUG_PORT を付けて起こすと、exe が窓(WebView2)に --remote-debugging-port を付け、
// 外から Playwright でつなげる(試験のときだけ)。窓の中で: 一覧を開く → 行を足す → CSV を出力先に書く →
// 欄を変えると --stop は 3 → 保存すると止まる。2 つ目の exe は窓を出さずに終わる。データは一時フォルダの写し。
//   node tools/desktop_ui_check.mjs --exe <DBビューア.exe>     (Windows)
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { ROOT, sqlite, tempDir, isolatedEnv, run, loadPlaywright, sleep } from "./lib.mjs";

const a = process.argv.slice(2);
const exe = a[a.indexOf("--exe") + 1];
const pw = loadPlaywright();

const freePort = () => new Promise((res) => { const s = net.createServer(); s.listen(0, "127.0.0.1", () => { const p = s.address().port; s.close(() => res(p)); }); });

const work = tempDir("desktop_ui_");
const db = path.join(work, "伝送用ファイル.sqlite3");
{
  const { DatabaseSync } = sqlite();
  const c = new DatabaseSync(db);
  c.exec("CREATE TABLE 作業 (管理番号 INTEGER, 作業名 TEXT, 作業NO TEXT)");
  c.exec("INSERT INTO 作業 VALUES (1, 'ﾊﾝﾏｰの取り扱い', '0-1-1'), (2, '台車', '0-3-1')");
  // 表が 1 つだけだと「表を選ぶ」欄は隠れる。選ぶ操作も確かめるため 2 つにする
  c.exec("CREATE TABLE 別の表 (名前 TEXT); INSERT INTO 別の表 VALUES ('x');");
  c.close();
}
const outDir = path.join(work, "出力先");
const cfg = path.join(work, "user_config.json");
fs.writeFileSync(cfg, JSON.stringify({ db_path: db, access_log: false, export_dir: outDir }));
const port = await freePort();
const env = isolatedEnv(work, { DBVIEWER_WEBVIEW_DEBUG_PORT: String(port) });
delete env.DBVIEWER_APP_ROOT;   // 配布物の exe は自分の隣の config\app.json を使う
const x = (...args) => run(exe, args, env);
const state = () => { try { return JSON.parse(x("--status").out).state; } catch { return ""; } };

let ok = true;
const say = (cond, good, bad) => { console.log(cond ? `[OK] ${good}` : `[NG] ${bad}`); ok &&= cond; };

const app = spawn(exe, [], { env, stdio: "ignore" });
let exited = null;
app.on("exit", (c) => { exited = c ?? -1; });
try {
  let browser = null;
  for (let i = 0; i < 120 && !browser; i++) {
    try { browser = await pw.chromium.connectOverCDP(`http://127.0.0.1:${port}`); } catch { await sleep(500); }
  }
  if (!browser) { console.log("[NG] 窓(WebView2)につなげませんでした"); process.exit(1); }
  let page = null;
  for (let i = 0; i < 120 && !page; i++) {
    page = browser.contexts().flatMap((c) => c.pages()).find((p) => p.url().includes("app.localhost")) || null;
    if (!page) await sleep(500);
  }
  say(!!page, "窓の画面につながりました", "窓の画面が見つかりません");
  if (!page) process.exit(1);
  const errors = [];
  page.on("pageerror", (e) => errors.push(String(e)));
  // 1. 一覧
  await page.waitForSelector("#listTable:not([hidden])", { timeout: 60000 });
  await page.selectOption("#listTable", "作業");
  await page.waitForFunction(() => document.querySelector("#listTable").value === "作業");
  await page.waitForSelector(".grid__table tbody tr", { timeout: 30000 });
  await page.waitForTimeout(500);
  const rows = await page.$$eval(".grid__table tbody tr", (t) => t.length);
  say(rows === 2, "一覧が開き、行が出ました(2 行)", `一覧の行が ${rows}`);
  // 2. 行を足す
  await page.click("#actNew");
  await page.waitForSelector("dialog[open] #rfFields");
  await page.fill('dialog[open] #rfFields label:has-text("作業名") input', "窓で足した行");
  await page.click("dialog[open] #rfSave");
  await page.waitForFunction(() => /窓で足した行/.test(document.querySelector(".grid__table").innerText), null, { timeout: 15000 });
  const { DatabaseSync } = sqlite();
  const c = new DatabaseSync(db);
  const n = c.prepare("SELECT COUNT(*) AS n FROM 作業 WHERE 作業名 = '窓で足した行'").get().n;
  c.close();
  say(n === 1, "窓から行を足すと DB に書かれました", `DB の行が ${n}`);
  // 3. ファイルに保存
  await page.click("#actOut");
  await page.click("#outSave");
  await page.waitForSelector("dialog[open] #expName");
  await page.fill("dialog[open] #expName", "窓の出力");
  await page.click('dialog[open] [data-x="save"]');
  await page.waitForSelector('dialog[open] [data-x="done"]:not([hidden])', { timeout: 15000 });
  const files = fs.existsSync(outDir) ? fs.readdirSync(outDir).filter((f) => f.startsWith("窓の出力") && f.endsWith(".csv")) : [];
  say(files.length === 1, `CSV を出力先に書きました: ${files[0] || ""}`, "CSV が出力先にありません");
  await page.keyboard.press("Escape");
  // 4. 未保存のあいだは止めない
  await page.goto("http://app.localhost/settings?tab=behavior");
  await page.waitForSelector("#reloginMinutes");
  await sleep(2000);
  say(state() === "ready", "開いただけでは「使えます」(未保存にしない)", `--status: ${state()}`);
  await page.fill("#reloginMinutes", "31");
  let st = "";
  for (let i = 0; i < 30 && (st = state()) !== "busy"; i++) await sleep(500);
  say(st === "busy", "欄を変えると「保存していない変更」(busy)", `--status の state が ${st}`);
  const r = x("--stop");
  say(r.code === 3 && exited === null, `未保存のあいだ --stop は 3 で止めません(「${r.out}」)`, `--stop: ${r.code} ${r.out}`);
  await page.click("#saveBehavior");
  await page.waitForFunction(() => /保存しました/.test(document.body.innerText), null, { timeout: 15000 });
  for (let i = 0; i < 30 && state() !== "ready"; i++) await sleep(500);
  // 5. 二重起動
  const second = spawnSync(exe, [], { env, timeout: 60000 });
  say(second.status === 0 && exited === null, "2 つ目の exe は窓を出さずに終わりました", `2 つ目の戻り値 ${second.status}`);
  say(errors.length === 0, "画面でエラーは出ていません", `画面のエラー: ${errors}`);
  try { await browser.close(); } catch { /* */ }
  const s = x("--stop");
  say(s.code === 0, `保存したあと --stop で止まりました(「${s.out}」)`, `--stop: ${s.code} ${s.out}`);
  for (let i = 0; i < 60 && exited === null; i++) await sleep(500);
  say(exited !== null, "exe は終わりました", "exe が終わりません");
  const conf = JSON.parse(fs.readFileSync(cfg, "utf8"));
  say(String(conf.relogin_minutes) === "31", "窓で保存した設定が設定ファイルに残りました", `設定ファイル: ${JSON.stringify(conf)}`);
  say(x("--status", "--text").code === 1, "止めたあと --status は「動いていません」", "止めたあとも動いています");
} finally {
  if (exited === null) { x("--stop", "--force"); await sleep(3000); if (exited === null) app.kill(); }
}
console.log("結果:", ok ? "OK" : "NG");
process.exit(ok ? 0 : 1);
