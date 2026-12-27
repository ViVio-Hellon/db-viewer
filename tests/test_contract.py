"""連携契約 v1(ランチャー ⇔ 業務ツール)の試験 ── Rust 版(`rs/` の dbviewer。DBViewer.exe と同じ本体)

ブラウザ版を `--launcher-protocol 1` で起こして、契約の約束を 1 つずつ確かめる:
    ready の形(1 行の JSON・url は入口だけ・合言葉を付けない)/ url と /api/health の一致 / ポート 0(設定の番号を使わない)/
    --status(JSON・--text・終了コード)/ 2 つ目の起動(reused)/ 処理中の --stop が 3・--force で止まる /
    保存していない変更(表・裏)/ 標準出力を閉じても生きている / Python 版と同時に動かない / 止めたら残らない

デスクトップ版(窓)は Windows の CI で contract/contract_check.ps1 が確かめる。
作業用のフォルダ(設定・ログ・ローカル領域)は一時フォルダに作る。本番の領域は触らない。
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))
from tests.test_rust_parity import rust_bin  # noqa: E402

_LOCAL = urllib.request.build_opener(urllib.request.ProxyHandler({}))   # プロキシを通さない(契約 §4)


def _get(url: str, timeout: float = 5.0) -> tuple[int, dict]:
    try:
        with _LOCAL.open(urllib.request.Request(url), timeout=timeout) as r:
            return r.status, json.loads(r.read().decode("utf-8"))
    except urllib.error.HTTPError as e:                     # type: ignore[attr-defined]
        return e.code, {}


def _post(url: str, body: dict, token: str = "") -> int:
    h = {"Content-Type": "application/json"}
    if token:
        h["X-Tool-Token"] = token
    req = urllib.request.Request(url, data=json.dumps(body).encode("utf-8"), method="POST", headers=h)
    try:
        with _LOCAL.open(req, timeout=5) as r:
            r.read()
            return r.status
    except urllib.error.HTTPError as e:                     # type: ignore[attr-defined]
        return e.code


def _alive(pid: int) -> bool:
    if os.name == "nt":
        out = subprocess.run(["tasklist", "/FI", f"PID eq {pid}", "/NH"], capture_output=True, text=True).stdout
        return str(pid) in out
    try:
        stat = Path(f"/proc/{pid}/stat").read_text()
        return stat.rsplit(")", 1)[1].split()[0] != "Z"
    except OSError:
        return False


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class ContractTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="dbviewer_contract_"))
        cfg = self.tmp / "user_config.json"
        cfg.write_text("{}", encoding="utf-8")
        app_json = self.tmp / "app.json"
        conf = json.loads((ROOT / "config" / "app.json").read_text(encoding="utf-8"))
        app_json.write_text(json.dumps(conf, ensure_ascii=False), encoding="utf-8")
        self.config_port = conf["server"]["roles"]["main"]["port"]
        self.env = {k: v for k, v in os.environ.items() if not k.startswith(("DBVIEWER_", "LAUNCHER_CONTRACT"))}
        self.env.update(DBVIEWER_CONFIG_PATH=str(cfg), DBVIEWER_LOG_DIR=str(self.tmp / "logs"),
                        DBVIEWER_LOCAL_DIR=str(self.tmp / "local"), DBVIEWER_DISTRIBUTION_DIR=str(self.tmp / "dist"),
                        DBVIEWER_APP_CONFIG=str(app_json), DBVIEWER_APP_ROOT=str(ROOT), DBVIEWER_QUIET="1",
                        PYTHONIOENCODING="utf-8", PYTHONUNBUFFERED="1")
        self.procs: list[subprocess.Popen] = []

    def tearDown(self) -> None:
        for p in self.procs:
            if p.poll() is None:
                self.run_exe("--stop", "--force")
                try:
                    p.wait(timeout=20)
                except subprocess.TimeoutExpired:
                    p.kill()
        import shutil
        shutil.rmtree(self.tmp, ignore_errors=True)

    # --- 起こし方 ---------------------------------------------------------------
    def launch(self, *args: str, env: dict | None = None) -> tuple[subprocess.Popen, list[str]]:
        p = subprocess.Popen([str(rust_bin()), *args], env=env or self.env, cwd=str(ROOT), stdout=subprocess.PIPE,
                             stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL)
        self.procs.append(p)
        lines: list[str] = []
        got = threading.Event()

        def read() -> None:
            for raw in p.stdout:                            # type: ignore[union-attr]
                lines.append(raw.decode("utf-8").rstrip("\r\n"))
                got.set()
            got.set()
        threading.Thread(target=read, daemon=True).start()
        got.wait(60)
        return p, lines

    def run_exe(self, *args: str, env: dict | None = None) -> tuple[int, str]:
        done = subprocess.run([str(rust_bin()), *args], env=env or self.env, cwd=str(ROOT), capture_output=True, timeout=60)
        return done.returncode, done.stdout.decode("utf-8").strip()

    def ready(self, *extra: str, env: dict | None = None) -> tuple[subprocess.Popen, dict]:
        p, lines = self.launch("--browser", "--launcher-protocol", "1", *extra, env=env)
        self.assertTrue(lines, "通知が来ませんでした")
        return p, json.loads(lines[0])

    # --- 試験 -------------------------------------------------------------------
    def test_ready_url_health_status_and_stop(self) -> None:
        p, ev = self.ready()
        self.assertEqual(ev["protocol"], 1)
        self.assertEqual(ev["event"], "ready")
        self.assertEqual(ev["app_id"], "nlm.db-viewer")
        self.assertEqual(ev["mode"], "browser")
        self.assertEqual(ev["pid"], p.pid)
        self.assertEqual(ev["reused"], False)
        self.assertTrue(ev["version"])
        url = ev["url"]
        # 入口だけ(道・合言葉を付けない)。127.0.0.1 だけ
        self.assertRegex(url, r"^http://127\.0\.0\.1:\d+/$")
        port = int(url.rsplit(":", 1)[1].rstrip("/"))
        self.assertNotEqual(port, self.config_port, "設定のポート番号を使っている")
        st, health = _get(url + "api/health")
        self.assertEqual(st, 200)
        self.assertEqual((health["app_id"], health["pid"], health["ready"]), ("nlm.db-viewer", p.pid, True))
        # --status
        code, out = self.run_exe("--status")
        self.assertEqual(code, 0)
        s = json.loads(out)
        self.assertEqual((s["protocol"], s["app_id"], s["state"], s["mode"], s["pid"], s["url"]), (1, "nlm.db-viewer", "ready", "browser", p.pid, url))
        self.assertTrue(s["message"])
        code, out = self.run_exe("--status", "--text")
        self.assertEqual((code, out), (0, f"ブラウザ版が使えます({url})"))
        # --stop
        code, out = self.run_exe("--stop")
        self.assertEqual(code, 0, out)
        self.assertEqual(out, "ブラウザ版を終了しました。")
        p.wait(timeout=20)
        self.assertFalse((self.tmp / "local" / "runtime" / "state.json").exists())
        self.assertFalse((self.tmp / "local" / "runtime" / "main.lock").exists())
        self.assertEqual(self.run_exe("--status"), (1, json.dumps({"protocol": 1, "app_id": "nlm.db-viewer", "state": "stopped", "mode": None,
                                                                   "pid": None, "message": "動いていません"}, ensure_ascii=False, separators=(",", ":"))))
        self.assertEqual(self.run_exe("--stop"), (0, "動いていません(止める必要はありません)。"))

    def test_second_launch_is_reused_and_stdout_can_close(self) -> None:
        p = subprocess.Popen([str(rust_bin()), "--browser", "--launcher-protocol", "1"], env=self.env, cwd=str(ROOT),
                             stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL)
        self.procs.append(p)
        ev = json.loads(p.stdout.readline().decode("utf-8"))   # type: ignore[union-attr]
        # ランチャーが先に終わる(標準出力のパイプが切れる)。ツールは止まらない
        p.stdout.close()                                    # type: ignore[union-attr]
        time.sleep(1.0)
        self.assertIsNone(p.poll(), "標準出力を閉じたら止まった")
        self.assertEqual(_get(ev["url"] + "api/health")[0], 200)
        p2, ev2 = self.ready()
        self.assertEqual(p2.wait(timeout=30), 0)
        self.assertEqual((ev2["event"], ev2["reused"], ev2["pid"], ev2["url"], ev2["mode"]), ("ready", True, p.pid, ev["url"], "browser"))
        self.assertEqual(self.run_exe("--stop")[0], 0)
        p.wait(timeout=20)

    def test_busy_refuses_stop_until_force(self) -> None:
        env = dict(self.env, LAUNCHER_CONTRACT_TEST_BUSY="1")
        p, ev = self.ready(env=env)
        code, out = self.run_exe("--status")
        self.assertEqual((code, json.loads(out)["state"]), (0, "busy"))
        code, out = self.run_exe("--stop")
        self.assertEqual(code, 3)
        self.assertIn("処理中", out)
        self.assertNotIn("{", out, "停止の答えは JSON ではなく文")
        self.assertIsNone(p.poll())
        code, out = self.run_exe("--stop", "--force")
        self.assertEqual(code, 0, out)
        p.wait(timeout=20)
        self.assertFalse(_alive(p.pid))

    def test_busy_only_with_launcher_protocol(self) -> None:
        env = dict(self.env, LAUNCHER_CONTRACT_TEST_BUSY="1")
        p, lines = self.launch("--browser", "--no-browser", env=env)
        self.assertTrue(any(l.startswith("起動しました: http://127.0.0.1:") for l in lines), lines)
        self.assertEqual(json.loads(self.run_exe("--status")[1])["state"], "ready")
        self.assertEqual(self.run_exe("--stop")[0], 0)
        p.wait(timeout=20)

    def test_unsaved_changes_front_and_back(self) -> None:
        p, ev = self.ready()
        url = ev["url"] + "api/alive"
        # 開いただけの画面は未保存にしない
        self.assertEqual(_post(url, {"screen_id": "s1", "visible": True, "dirty": False}), 200)
        self.assertEqual(json.loads(self.run_exe("--status")[1])["state"], "ready")
        # 表で未保存
        _post(url, {"screen_id": "s1", "visible": True, "dirty": True})
        code, out = self.run_exe("--stop")
        self.assertEqual(code, 3)
        self.assertIn("保存していない変更", out)
        self.assertEqual(json.loads(self.run_exe("--status")[1])["state"], "busy")
        # 裏に回っても未保存のまま(終わらない)
        _post(url, {"screen_id": "s1", "visible": False, "dirty": True})
        self.assertEqual(self.run_exe("--stop")[0], 3)
        # 保存した
        _post(url, {"screen_id": "s1", "visible": True, "dirty": False})
        code, out = self.run_exe("--stop")
        self.assertEqual(code, 0, out)
        p.wait(timeout=20)

    def test_closed_screen_with_unsaved_does_not_keep_running(self) -> None:
        """閉じた知らせ(sendBeacon)は今のまま: 閉じた画面の未保存は数えない(猶予のあと終わる)。"""
        p, ev = self.ready()
        url = ev["url"] + "api/alive"
        _post(url, {"screen_id": "s1", "visible": True, "dirty": True})
        self.assertEqual(self.run_exe("--stop")[0], 3)
        _post(url, {"screen_id": "s1", "leaving": True, "dirty": True})
        self.assertEqual(p.wait(timeout=40), 0, "閉じた知らせのあと、猶予(8 秒)で終わらなかった")

    def test_preview_window_keeps_running_after_main_closes(self) -> None:
        """一覧の画面を閉じても、印刷・プレビューの窓が合図を送っているあいだは終わらない。"""
        p, ev = self.ready()
        url = ev["url"] + "api/alive"
        _post(url, {"screen_id": "main", "visible": True})
        _post(url, {"screen_id": "pv-1", "visible": True})
        _post(url, {"screen_id": "main", "leaving": True})
        deadline = time.monotonic() + 14                    # 猶予 8 秒 + 見張りの間 2 秒より長く
        while time.monotonic() < deadline:
            _post(url, {"screen_id": "pv-1", "visible": True})
            time.sleep(1)
        self.assertIsNone(p.poll(), "プレビューの窓が開いているのに終わった")
        _post(url, {"screen_id": "pv-1", "leaving": True})
        self.assertEqual(p.wait(timeout=40), 0)

    def test_python_version_and_exe_never_run_together(self) -> None:
        """同じ PC で Python 版と EXE 版(Rust)は同時に動かない(同じ DB へ 2 つから書かない)。"""
        env = dict(self.env)
        child = ("import sys; sys.path.insert(0, %r)\nimport start_app\nstart_app._watch_for_idle = lambda srv: None\n"
                 "sys.exit(start_app.main(['--no-browser']))") % str(ROOT)
        py = subprocess.Popen([sys.executable, "-c", child], env=env, cwd=str(ROOT), stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, text=True, encoding="utf-8", errors="replace")
        self.procs.append(py)
        try:
            deadline = time.monotonic() + 90
            started = False
            for line in py.stdout:                          # type: ignore[union-attr]
                if "起動しました" in line or "待ち受け開始" in line:
                    started = True
                    break
                if time.monotonic() > deadline:
                    break
            self.assertTrue(started, "Python 版が起動しませんでした")
            threading.Thread(target=lambda: [None for _ in py.stdout], daemon=True).start()   # type: ignore[union-attr]
            # EXE 版(ブラウザ版・ランチャー管理下)は理由を出して止まる
            p, lines = self.launch("--browser", "--launcher-protocol", "1")
            self.assertEqual(p.wait(timeout=60), 2)
            ev = json.loads(lines[0])
            self.assertEqual((ev["event"], ev["code"]), ("error", "already_running_other_mode"))
            self.assertIn("Python 版", ev["message"])
            # --status は Python 版が動いていると答え、--stop は止めない(Python 版の stop.bat で止める)
            code, out = self.run_exe("--status", "--text")
            self.assertEqual(code, 0)
            self.assertIn("Python 版", out)
            code, out = self.run_exe("--stop")
            self.assertEqual(code, 1)
            self.assertIn("stop.bat", out)
            self.assertIsNone(py.poll(), "Python 版を止めてしまった")
        finally:
            py.terminate()
            py.wait(timeout=30)
        # 逆向き: EXE 版が動いているとき、Python 版は起動しない
        p, ev = self.ready()
        py2 = subprocess.run([sys.executable, "-c", child], env=env, cwd=str(ROOT), capture_output=True, text=True,
                             encoding="utf-8", errors="replace", timeout=120)
        # Python 版は自分で待ち受けずに終わる(動いている EXE 版の画面に合流する、か、理由を出して止まる)
        joined = py2.returncode == 0 and "すでに起動しています" in py2.stdout and ev["url"].rstrip("/") in py2.stdout
        self.assertTrue(joined or py2.returncode != 0, py2.stdout[-500:])
        self.assertEqual(_get(ev["url"] + "api/health")[0], 200, "EXE 版が止まった")
        self.assertEqual(self.run_exe("--stop")[0], 0)
        p.wait(timeout=20)

    def test_port_option_is_for_tests_only_and_never_falls_back(self) -> None:
        """--port N は試験用。使われていれば次の番号へ逃げずに bind_failed で止まる。"""
        import socket
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            s.listen(1)
            taken = s.getsockname()[1]
            p, lines = self.launch("--browser", "--launcher-protocol", "1", "--port", str(taken))
            self.assertEqual(p.wait(timeout=60), 1)
            ev = json.loads(lines[0])
            self.assertEqual((ev["event"], ev["code"]), ("error", "bind_failed"))


if __name__ == "__main__":
    unittest.main()
