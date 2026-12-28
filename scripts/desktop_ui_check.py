#!/usr/bin/env python3
"""デスクトップ版(DBViewer.exe の窓)のボタンを本当に押して確かめる(Windows の GitHub Actions で流す)

環境変数 DBVIEWER_WEBVIEW_DEBUG_PORT を付けて起こすと、exe が窓(WebView2)に --remote-debugging-port を付け、
外から Playwright でつなげる(試験のときだけ。付けなければ何も変わらない)。窓の中で:

    1. 一覧が開き、表を選ぶと行が出る
    2. 行を足す → DB に書かれる
    3. ファイルに保存(CSV)→ 決めた出力先に書かれる(ダウンロードしない)
    4. 設定の欄を変える → --status が busy・--stop が 3(止めない)→ 保存する → --stop で止まる
    5. 2 つ目の exe は窓を出さずに終わる。止めたあと --status は「動いていません」

データ・設定は一時フォルダの写し。本番の設定や共有 DB には書かない。

    python scripts/desktop_ui_check.py --exe <DBビューア.exe>
"""
from __future__ import annotations

import argparse
import json
import os
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--exe", required=True)
    a = ap.parse_args()
    from playwright.sync_api import sync_playwright

    work = Path(tempfile.mkdtemp(prefix="desktop_ui_"))
    db = work / "伝送用ファイル.sqlite3"
    with sqlite3.connect(db) as c:
        c.execute("CREATE TABLE 作業 (管理番号 INTEGER, 作業名 TEXT, 作業NO TEXT)")
        c.executemany("INSERT INTO 作業 VALUES (?,?,?)", [(1, "ﾊﾝﾏｰの取り扱い", "0-1-1"), (2, "台車", "0-3-1")])
        # 表が 1 つだけだと「表を選ぶ」欄は隠れる。選ぶ操作も確かめるため 2 つにする
        c.execute("CREATE TABLE 別の表 (名前 TEXT)")
        c.execute("INSERT INTO 別の表 VALUES ('x')")
    out_dir = work / "出力先"
    cfg = work / "user_config.json"
    cfg.write_text(json.dumps({"db_path": str(db), "access_log": False, "export_dir": str(out_dir)}), encoding="utf-8")
    port = free_port()
    env = {k: v for k, v in os.environ.items() if not k.startswith(("DBVIEWER_", "LAUNCHER_CONTRACT"))}
    env.update(DBVIEWER_CONFIG_PATH=str(cfg), DBVIEWER_LOCAL_DIR=str(work / "local"), DBVIEWER_LOG_DIR=str(work / "logs"),
               DBVIEWER_DISTRIBUTION_DIR=str(work / "配布設定"), DBVIEWER_QUIET="1",
               DBVIEWER_WEBVIEW_DEBUG_PORT=str(port))

    def exe(*args: str) -> tuple[int, str]:
        d = subprocess.run([a.exe, *args], env=env, capture_output=True, timeout=60)
        return d.returncode, d.stdout.decode("utf-8", "replace").strip()

    ok = True

    def check(cond: bool, good: str, bad: str) -> None:
        nonlocal ok
        print(f"[OK] {good}" if cond else f"[NG] {bad}", flush=True)
        ok = ok and cond

    app = subprocess.Popen([a.exe], env=env)
    try:
        with sync_playwright() as pw:
            browser = None
            for _ in range(120):
                try:
                    browser = pw.chromium.connect_over_cdp(f"http://127.0.0.1:{port}")
                    break
                except Exception:                                # noqa: BLE001 - 窓がまだ
                    time.sleep(0.5)
            if browser is None:
                print("[NG] 窓(WebView2)につなげませんでした")
                return 1
            page = None
            for _ in range(120):
                pages = [p for ctx in browser.contexts for p in ctx.pages if "app.localhost" in p.url]
                if pages:
                    page = pages[0]
                    break
                time.sleep(0.5)
            check(page is not None, "窓の画面につながりました", "窓の画面が見つかりません")
            if page is None:
                return 1
            errors: list[str] = []
            page.on("pageerror", lambda e: errors.append(str(e)))
            # 1. 一覧
            page.wait_for_selector("#listTable option", state="attached", timeout=60000)
            page.wait_for_selector("#listTable:not([hidden])", timeout=60000)
            page.select_option("#listTable", "作業")
            page.wait_for_function("() => document.querySelector('#listTable').value === '作業'")
            page.wait_for_selector(".grid__table tbody tr", timeout=30000)
            page.wait_for_timeout(500)
            rows = page.eval_on_selector_all(".grid__table tbody tr", "t => t.length")
            check(rows == 2, "一覧が開き、行が出ました(2 行)", f"一覧の行が {rows}")
            # 2. 行を足す
            page.click("#actNew")
            page.wait_for_selector("dialog[open] #rfFields")
            page.fill('dialog[open] #rfFields label:has-text("作業名") input', "窓で足した行")
            page.click("dialog[open] #rfSave")
            page.wait_for_function("() => /窓で足した行/.test(document.querySelector('.grid__table').innerText)", timeout=15000)
            n = sqlite3.connect(db).execute("SELECT COUNT(*) FROM 作業 WHERE 作業名 = '窓で足した行'").fetchone()[0]
            check(n == 1, "窓から行を足すと DB に書かれました", f"DB の行が {n}")
            # 3. ファイルに保存
            page.click("#actOut")
            page.click("#outSave")
            page.wait_for_selector("dialog[open] #expName")
            page.fill("dialog[open] #expName", "窓の出力")
            page.click('dialog[open] [data-x="save"]')
            page.wait_for_selector('dialog[open] [data-x="done"]:not([hidden])', timeout=15000)
            files = list(out_dir.glob("窓の出力*.csv"))
            check(len(files) == 1, f"CSV を出力先に書きました: {files[0].name if files else ''}", "CSV が出力先にありません")
            page.keyboard.press("Escape")
            # 4. 未保存のあいだは止めない
            page.goto("http://app.localhost/settings?tab=behavior")
            page.wait_for_selector("#reloginMinutes")
            time.sleep(2)
            code, out = exe("--status")
            check(code == 0 and json.loads(out)["state"] == "ready", "開いただけでは「使えます」(未保存にしない)", f"--status: {out}")
            page.fill("#reloginMinutes", "31")
            state = ""
            for _ in range(30):
                state = json.loads(exe("--status")[1])["state"]
                if state == "busy":
                    break
                time.sleep(0.5)
            check(state == "busy", "欄を変えると「保存していない変更」(busy)", f"--status の state が {state}")
            code, out = exe("--stop")
            check(code == 3 and app.poll() is None, f"未保存のあいだ --stop は 3 で止めません(「{out}」)", f"--stop: {code} {out}")
            page.click("#saveBehavior")
            page.wait_for_function("() => /保存しました/.test(document.body.innerText)", timeout=15000)
            for _ in range(30):
                if json.loads(exe("--status")[1])["state"] == "ready":
                    break
                time.sleep(0.5)
            # 5. 二重起動
            second = subprocess.run([a.exe], env=env, timeout=60)
            check(second.returncode == 0 and app.poll() is None, "2 つ目の exe は窓を出さずに終わりました", f"2 つ目の戻り値 {second.returncode}")
            check(errors == [], "画面でエラーは出ていません", f"画面のエラー: {errors}")
            try:
                browser.close()
            except Exception:                                    # noqa: BLE001
                pass
        code, out = exe("--stop")
        check(code == 0, f"保存したあと --stop で止まりました(「{out}」)", f"--stop: {code} {out}")
        try:
            app.wait(timeout=30)
        except subprocess.TimeoutExpired:
            check(False, "", "exe が終わりません")
        conf = json.loads(cfg.read_text(encoding="utf-8"))
        check(str(conf.get("relogin_minutes")) == "31", "窓で保存した設定が設定ファイルに残りました", f"設定ファイル: {conf}")
        code, out = exe("--status", "--text")
        check(code == 1, "止めたあと --status は「動いていません」", f"--status: {code} {out}")
    finally:
        if app.poll() is None:
            exe("--stop", "--force")
            try:
                app.wait(timeout=20)
            except subprocess.TimeoutExpired:
                app.kill()
    print("結果:", "OK" if ok else "NG")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
