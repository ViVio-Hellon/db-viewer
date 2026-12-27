"""画面の「保存していない変更」が --status・--stop に届くか(連携契約 v1。0.48.0)── Rust 版を本物のブラウザで

- 開いただけの画面は未保存にしない(--status は ready)
- 利用者が欄を変えると未保存(busy)。--stop は 3 で止めない
- その区切りの保存が通ると戻る(ready)。--stop で止まる
Playwright が無い環境では飛ばす(ライン PC には入れない)。
"""
from __future__ import annotations

import json
import os
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

from tests.test_rust_parity import rust_bin
from tests.test_ui_flow import _launch

ROOT = Path(__file__).resolve().parent.parent

try:
    from playwright.sync_api import sync_playwright
except ImportError:                                         # pragma: no cover
    sync_playwright = None


@unittest.skipIf(rust_bin() is None or sync_playwright is None, "Rust 版か Playwright が無い")
class UnsavedTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="dbviewer_unsaved_"))
        (self.tmp / "user_config.json").write_text("{}", encoding="utf-8")
        self.env = {k: v for k, v in os.environ.items() if not k.startswith(("DBVIEWER_", "LAUNCHER_CONTRACT"))}
        self.env.update(DBVIEWER_CONFIG_PATH=str(self.tmp / "user_config.json"), DBVIEWER_LOG_DIR=str(self.tmp / "logs"),
                        DBVIEWER_LOCAL_DIR=str(self.tmp / "local"), DBVIEWER_DISTRIBUTION_DIR=str(self.tmp / "dist"),
                        DBVIEWER_APP_ROOT=str(ROOT), DBVIEWER_QUIET="1")
        self.proc = subprocess.Popen([str(rust_bin()), "--browser", "--launcher-protocol", "1"], env=self.env, cwd=str(ROOT),
                                     stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self.url = json.loads(self.proc.stdout.readline().decode("utf-8"))["url"]   # type: ignore[union-attr]

    def tearDown(self) -> None:
        self.exe("--stop", "--force")
        try:
            self.proc.wait(timeout=20)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        import shutil
        shutil.rmtree(self.tmp, ignore_errors=True)

    def exe(self, *args: str) -> tuple[int, str]:
        d = subprocess.run([str(rust_bin()), *args], env=self.env, capture_output=True, timeout=60)
        return d.returncode, d.stdout.decode("utf-8").strip()

    def state(self) -> str:
        return json.loads(self.exe("--status")[1])["state"]

    def wait_state(self, want: str, limit: float = 10.0) -> str:
        end = time.monotonic() + limit
        got = self.state()
        while got != want and time.monotonic() < end:
            time.sleep(0.3)
            got = self.state()
        return got

    def test_settings_edit_is_unsaved_until_saved(self) -> None:
        with sync_playwright() as pw:
            browser = _launch(pw)
            if browser is None:
                self.skipTest("ブラウザを起こせない")
            try:
                page = browser.new_page()
                errors: list[str] = []
                page.on("pageerror", lambda e: errors.append(str(e)))
                page.goto(self.url + "settings")
                page.wait_for_selector("#tab-behavior")
                time.sleep(1.5)                              # 心拍が 1 度届くまで
                self.assertEqual(self.wait_state("ready"), "ready", "開いただけで未保存になった")
                page.click("#tab-behavior")
                page.fill("#reloginMinutes", "17")
                self.assertEqual(self.wait_state("busy"), "busy", "欄を変えたのに未保存にならない")
                code, out = self.exe("--stop")
                self.assertEqual(code, 3)
                self.assertIn("保存していない変更", out)
                page.click("#saveBehavior")
                self.assertEqual(self.wait_state("ready"), "ready", "保存したのに未保存のまま")
                # 絞り込み・検索の欄は数えない
                page.click("#tab-log")
                page.fill("#logQ", "abc")
                time.sleep(2.5)
                self.assertEqual(self.state(), "ready", "検索の欄で未保存になった")
                self.assertEqual(errors, [])
            finally:
                browser.close()
        self.assertEqual(self.exe("--stop")[0], 0)
        self.proc.wait(timeout=30)


if __name__ == "__main__":
    unittest.main()
