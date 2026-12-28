#!/usr/bin/env node
// デスクトップ版(exe の窓)を本当に起こして確かめる(scripts/desktop_smoke.py を Node に移したもの。R10)
//   1. 窓の画面が本体から届く(記録に「画面を開いた」が出る)
//   2. どのプロセスもポートで待ち受けていない(exe・WebView の子)
//   3. 2 回目に起こした exe は窓を出さずに終わり(0)、1 つ目は動いたまま
//   4. デスクトップ版が動いているとき、ブラウザ版は理由を出して止まる(already_running_other_mode)
//   5. Windows: 窓に「閉じて」(WM_CLOSE)と頼むと、×と同じ確かめを通って自分で終わる
//   6. 止めたら子プロセス(WebView)も残らない
//   node tools/desktop_smoke.mjs --exe <DBViewer.exe>   (Linux では DISPLAY が要る: xvfb-run)
import fs from "node:fs";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { ROOT, WINDOWS, tempDir, isolatedEnv, run, sleep } from "./lib.mjs";

const a = process.argv.slice(2);
const exe = a[a.indexOf("--exe") + 1];
const timeout = Number(a.includes("--timeout") ? a[a.indexOf("--timeout") + 1] : 120) * 1000;

function ps(script) {
  return spawnSync("powershell", ["-NoProfile", "-Command", script], { encoding: "utf8" }).stdout || "";
}

function pairs() {
  if (WINDOWS) {
    return ps('Get-CimInstance Win32_Process | ForEach-Object { "$($_.ProcessId) $($_.ParentProcessId)" }')
      .split(/\r?\n/).filter((l) => l.trim()).map((l) => l.trim().split(/\s+/).map(Number));
  }
  const out = [];
  for (const n of fs.readdirSync("/proc").filter((x) => /^\d+$/.test(x))) {
    try { out.push([Number(n), Number(fs.readFileSync(`/proc/${n}/stat`, "utf8").split(")").pop().trim().split(/\s+/)[1])]); } catch { /* 消えた */ }
  }
  return out;
}

function children(pid) {
  const all = pairs(), found = [], frontier = [pid];
  while (frontier.length) {
    const p = frontier.pop();
    for (const [c, pp] of all) if (pp === p && !found.includes(c)) { found.push(c); frontier.push(c); }
  }
  return found;
}

function listening(pids) {
  const set = new Set(pids), hit = {};
  if (WINDOWS) {
    const out = spawnSync("netstat", ["-ano", "-p", "TCP"], { encoding: "utf8" }).stdout + spawnSync("netstat", ["-ano", "-p", "TCPv6"], { encoding: "utf8" }).stdout;
    for (const line of out.split(/\r?\n/)) {
      const c = line.trim().split(/\s+/);
      if (c.length >= 5 && c[3].toUpperCase() === "LISTENING" && set.has(Number(c[4]))) (hit[c[4]] ??= []).push(c[1]);
    }
    return hit;
  }
  const inodes = {};
  for (const f of ["/proc/net/tcp", "/proc/net/tcp6"]) {
    if (!fs.existsSync(f)) continue;
    for (const l of fs.readFileSync(f, "utf8").split("\n").slice(1)) {
      const c = l.trim().split(/\s+/);
      if (c[3] === "0A") inodes[c[9]] = parseInt(c[1].split(":")[1], 16);
    }
  }
  for (const pid of pids) {
    let fds = [];
    try { fds = fs.readdirSync(`/proc/${pid}/fd`); } catch { continue; }
    for (const fd of fds) {
      try {
        const t = fs.readlinkSync(`/proc/${pid}/fd/${fd}`);
        const m = /^socket:\[(\d+)\]$/.exec(t);
        if (m && inodes[m[1]] !== undefined) (hit[pid] ??= []).push(inodes[m[1]]);
      } catch { /* */ }
    }
  }
  return hit;
}

function alive(pid) {
  if (WINDOWS) return spawnSync("tasklist", ["/FI", `PID eq ${pid}`, "/NH"], { encoding: "utf8" }).stdout.includes(String(pid));
  try { return fs.readFileSync(`/proc/${pid}/stat`, "utf8").split(")").pop().trim()[0] !== "Z"; } catch { return false; }
}

/** 窓に WM_CLOSE を送る(× と同じ)。送った窓の数 */
function askToClose(pids) {
  const list = pids.join(",");
  const script = `
Add-Type @"
using System; using System.Runtime.InteropServices; using System.Collections.Generic;
public class W {
  public delegate bool P(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(P f, IntPtr l);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr GetWindow(IntPtr h, uint c);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint p);
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
  public static int Close(int[] pids) {
    var set = new HashSet<int>(pids); int n = 0;
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p);
      if (IsWindowVisible(h) && GetWindow(h, 4) == IntPtr.Zero && set.Contains((int)p) && PostMessageW(h, 0x10, IntPtr.Zero, IntPtr.Zero)) n++;
      return true; }, IntPtr.Zero);
    return n;
  }
}
"@
[W]::Close(@(${list}))`;
  return Number(ps(script).trim().split(/\r?\n/).pop()) || 0;
}

function logFiles(work, re) {
  const out = [];
  for (const d of [path.join(work, "logs", "dbviewer"), path.join(work, "logs")]) {
    if (fs.existsSync(d)) for (const n of fs.readdirSync(d)) if (re.test(n)) out.push(path.join(d, n));
  }
  return out.sort();
}

function screens(work) {
  const out = [];
  for (const f of logFiles(work, /記録_.*\.jsonl$/)) {
    for (const l of fs.readFileSync(f, "utf8").split("\n")) {
      try { const r = JSON.parse(l); if (r.ev === "screen") out.push(r.path); } catch { /* */ }
    }
  }
  return out;
}

const work = tempDir("desktop_smoke_");
fs.writeFileSync(path.join(work, "user_config.json"), JSON.stringify({ access_log: false }));
const env = isolatedEnv(work);
let ok = true;
const say = (cond, good, bad) => { console.log(cond ? `[OK] ${good}` : `[NG] ${bad}`); ok &&= cond; };

const started = Date.now();
const app = spawn(exe, [], { env, cwd: ROOT, stdio: "ignore" });
let exited = null;
app.on("exit", (c) => { exited = c ?? -1; });
console.log(`起動しました: pid=${app.pid} 作業=${work}`);
let seen = "";
while (Date.now() - started < timeout && exited === null) {
  const s = screens(work);
  if (s.length) { seen = s[0]; break; }
  await sleep(500);
}
say(!!seen, `画面が本体から届きました(${((Date.now() - started) / 1000).toFixed(1)}秒): 画面を開いた ${seen}`,
    exited !== null ? `exe が先に終わりました(${exited})` : "時間内に画面が届きませんでした");

if (exited === null) {
  const tree = [app.pid, ...children(app.pid)];
  const ports = listening(tree);
  say(Object.keys(ports).length === 0, `待ち受けはありません(調べたプロセス ${tree.length} 個)`, `待ち受けているプロセスがあります: ${JSON.stringify(ports)}`);
  const kids = tree.filter((p) => p !== app.pid);
  const second = spawnSync(exe, [], { env, cwd: ROOT, timeout: 30000 });
  say(second.status === 0 && exited === null, "2回目に起動した exe はすぐ終わり(戻り値 0)、1つ目は動いたままです", `2回目の戻り値 ${second.status}`);
  const b = run(exe, ["--browser", "--launcher-protocol", "1"], env);
  let ev = {};
  try { ev = JSON.parse(b.out.split("\n")[0]); } catch { /* */ }
  say(b.code === 2 && ev.code === "already_running_other_mode", "デスクトップ版が動いているとき、ブラウザ版は理由を出して止まりました",
      `ブラウザ版が止まりませんでした(${b.code}): ${b.out}`);
  let closed = false;
  if (WINDOWS) {
    const sent = askToClose([app.pid, ...children(app.pid)]);
    for (let i = 0; i < 60 && exited === null; i++) await sleep(500);
    const log = logFiles(work, /^dbviewer_.*\.log$/).map((f) => fs.readFileSync(f, "utf8")).join("\n");
    closed = exited === 0 && log.includes("停止要求を受け付けました");
    say(closed, `窓に「閉じて」と頼むと、終了の確かめを通って自分で終わりました(窓 ${sent} 枚)`, `窓に「閉じて」と頼んでも終わりませんでした(窓 ${sent} 枚・戻り値 ${exited})`);
  }
  if (!closed && exited === null) run(exe, ["--stop", "--force"], env);
  for (let i = 0; i < 60 && exited === null; i++) await sleep(500);
  const end = Date.now() + 45000;   // WebView2 の子は親が終わってから順に片付く
  while (Date.now() < end && kids.some(alive)) await sleep(500);
  const left = kids.filter(alive);
  say(left.length === 0, "exe を止めたら子プロセス(WebView)も終わりました", `exe を止めても残ったプロセスがあります: ${left}`);
}
console.log("結果:", ok ? "OK" : "NG");
process.exit(ok ? 0 : 1);
