// 試験と配布物づくりの共通の部品(Node。CI と開発の PC だけで使う。現場の PC には要らない)
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";

export const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
export const WINDOWS = process.platform === "win32";
const require = createRequire(import.meta.url);

/** Rust 版の exe(開発・試験用のブラウザ版だけの入口)。DBVIEWER_RUST_BIN で指定もできる */
export function rustBin() {
  const env = process.env.DBVIEWER_RUST_BIN;
  if (env && fs.existsSync(env)) return env;
  for (const kind of ["release", "debug"]) {
    const p = path.join(ROOT, "rs", "target", kind, WINDOWS ? "dbviewer.exe" : "dbviewer");
    if (fs.existsSync(p)) return p;
  }
  return null;
}

export function sqlite() {
  // node:sqlite は実験中の印の警告を出すだけ
  const warn = process.emitWarning;
  process.emitWarning = () => {};
  try { return require("node:sqlite"); } finally { process.emitWarning = warn; }
}

export function tempDir(prefix) {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

/** 試験だけの置き場所(設定・ローカル領域・ログ・配布設定)。本番の場所は触らない */
export function isolatedEnv(dir, extra = {}) {
  const env = {};
  for (const [k, v] of Object.entries(process.env)) {
    if (!k.startsWith("DBVIEWER_") && !k.startsWith("LAUNCHER_CONTRACT")) env[k] = v;
  }
  return {
    ...env,
    DBVIEWER_CONFIG_PATH: path.join(dir, "user_config.json"),
    DBVIEWER_LOCAL_DIR: path.join(dir, "local"),
    DBVIEWER_LOG_DIR: path.join(dir, "logs"),
    DBVIEWER_DISTRIBUTION_DIR: path.join(dir, "配布設定"),
    DBVIEWER_APP_ROOT: ROOT,
    DBVIEWER_QUIET: "1",
    ...extra,
  };
}

/** 起こして、標準出力の 1 行目を待つ */
export function launch(exe, args, env) {
  const child = spawn(exe, args, { env, cwd: ROOT, stdio: ["ignore", "pipe", "ignore"] });
  const first = new Promise((resolve, reject) => {
    let buf = "";
    const t = setTimeout(() => reject(new Error("起動の知らせが来ません")), 90000);
    child.stdout.on("data", (d) => {
      buf += d.toString("utf8");
      const i = buf.indexOf("\n");
      if (i >= 0) { clearTimeout(t); resolve(buf.slice(0, i).trim()); }
    });
    child.on("exit", (code) => { clearTimeout(t); reject(new Error(`先に終わりました(${code})`)); });
  });
  return { child, first };
}

export function run(exe, args, env) {
  const r = spawnSync(exe, args, { env, cwd: ROOT, encoding: "utf8", timeout: 60000 });
  return { code: r.status, out: (r.stdout || "").trim() };
}

export async function launchBrowser(playwright) {
  try {
    return await playwright.chromium.launch({ args: ["--no-proxy-server"] });
  } catch {
    // 開発の環境: 入っている Chromium を探す
    const base = "/opt/pw-browsers";
    if (fs.existsSync(base)) {
      for (const d of fs.readdirSync(base).filter((n) => n.startsWith("chromium-")).sort()) {
        const exe = path.join(base, d, "chrome-linux64", "chrome");
        if (fs.existsSync(exe)) {
          try { return await playwright.chromium.launch({ executablePath: exe, args: ["--no-proxy-server"] }); } catch { /* 次 */ }
        }
      }
    }
    return null;
  }
}

export function loadPlaywright() {
  try { return require("playwright"); } catch { return null; }
}

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
