"""Python 版と Rust 版を並べて、同じ答えを返すかを比べる(Rust 移行の R0〜。docs/Rust移行設計.md)

同じ設定で 2 つを立て、同じ要求を送って比べる。Rust 版の実行ファイルが無ければ飛ばす
(`rs/target/{release,debug}/dbviewer[.exe]` か、環境変数 DBVIEWER_RS_BIN)。
移行が終わったら(R10)、この試験は Rust 側の試験に移して取り除く。
"""
from __future__ import annotations

import json
import os
import re
import socket
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
EXE = ".exe" if os.name == "nt" else ""
_LOCAL = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def rust_bin() -> Path | None:
    env = os.environ.get("DBVIEWER_RS_BIN")
    if env and Path(env).is_file():
        return Path(env)
    for kind in ("release", "debug"):
        p = ROOT / "rs" / "target" / kind / f"dbviewer{EXE}"
        if p.is_file():
            return p
    return None


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class _Server:
    """1 つの版を立てる。それぞれ自分だけのローカル領域・ログ・ポートを使う(設定と DB は同じ)。"""

    def __init__(self, kind: str, root: Path, cfg: Path, port: int):
        self.kind = kind
        self.dir = root / kind
        app_json = self.dir / "app.json"
        self.dir.mkdir()
        conf = json.loads((ROOT / "config" / "app.json").read_text(encoding="utf-8"))
        conf["server"]["roles"]["main"]["port"] = port
        conf["server"]["port_retry"] = 0
        app_json.write_text(json.dumps(conf, ensure_ascii=False), encoding="utf-8")
        env = {k: v for k, v in os.environ.items() if not k.startswith(("DBVIEWER_", "FAKE_OFFICE"))}
        env.update(DBVIEWER_CONFIG_PATH=str(cfg), DBVIEWER_LOG_DIR=str(self.dir / "logs"),
                   DBVIEWER_LOCAL_DIR=str(self.dir / "local"), DBVIEWER_DISTRIBUTION_DIR=str(self.dir / "dist"),
                   DBVIEWER_APP_CONFIG=str(app_json), DBVIEWER_APP_ROOT=str(ROOT),
                   PYTHONIOENCODING="utf-8", PYTHONUNBUFFERED="1",
                   USERNAME="Xfa-Ngyinazawa", COMPUTERNAME="NLM-NGY-240638")
        if kind == "python":
            child = ("import sys; sys.path.insert(0, %r)\nimport start_app\n"
                     "start_app._watch_for_idle = lambda srv: None\n"
                     "sys.exit(start_app.main(['--no-browser']))") % str(ROOT)
            cmd = [sys.executable, "-c", child]
        else:
            cmd = [str(rust_bin()), "--no-browser"]
        self.proc = subprocess.Popen(cmd, env=env, cwd=str(ROOT), stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                     text=True, encoding="utf-8", errors="replace")
        self.output: list[str] = []
        found: list[str] = []
        ready = threading.Event()

        def read():
            for line in self.proc.stdout:
                self.output.append(line.rstrip())
                del self.output[:-300]
                for mark in ("起動しました:", "待ち受け開始:"):
                    if mark in line and not found:
                        found.append(line.split(mark)[1].split()[0].strip())
                        ready.set()
            ready.set()
        threading.Thread(target=read, daemon=True).start()
        if not ready.wait(90) or not found:
            self.stop()
            raise RuntimeError(f"{kind} が起動しませんでした:\n" + "\n".join(self.output[-40:]))
        self.url = found[0]
        self.base = self.url.split("/?")[0].rstrip("/")
        self.token = self.url.split("t=", 1)[1]
        self.lock = self.dir / "local" / "runtime" / "main.lock"
        self._wait_ready()

    def _wait_ready(self):
        import time
        for _ in range(200):
            try:
                if self.get("/api/health")[2].get("ready"):
                    return
            except Exception:                              # noqa: BLE001
                pass
            time.sleep(0.1)

    def request(self, path, *, method="GET", headers=None, body=None, token=True):
        h = dict(headers or {})
        if token:
            h.setdefault("X-Tool-Token", self.token)
        data = None if body is None else json.dumps(body).encode("utf-8")
        if data is not None:
            h["Content-Type"] = "application/json"
        req = urllib.request.Request(self.base + path, data=data, method=method, headers=h)
        try:
            with _LOCAL.open(req, timeout=20) as res:
                return res.status, {k.lower(): v for k, v in res.headers.items()}, res.read()
        except urllib.error.HTTPError as exc:
            return exc.code, {k.lower(): v for k, v in exc.headers.items()}, exc.read()

    def get(self, path, **kw):
        status, headers, raw = self.request(path, **kw)
        try:
            body = json.loads(raw.decode("utf-8"))
        except ValueError:
            body = raw
        return status, headers, body

    def stop(self):
        try:
            self.proc.kill()
            self.proc.wait(timeout=10)
        except Exception:                                  # noqa: BLE001
            pass


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR0Test(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls._tmp = tempfile.TemporaryDirectory()
        root = Path(cls._tmp.name)
        db = root / "伝送用ファイル.sqlite3"
        import sqlite3
        with sqlite3.connect(db) as c:
            c.execute("CREATE TABLE t (a TEXT)")
        cfg = root / "user_config.json"
        cfg.write_text(json.dumps({"db_path": str(db), "access_log": False}, ensure_ascii=False, indent=2), encoding="utf-8")
        cls.servers = {}
        try:
            for kind in ("python", "rust"):
                cls.servers[kind] = _Server(kind, root, cfg, free_port())
        except Exception:
            for s in cls.servers.values():
                s.stop()
            cls._tmp.cleanup()
            raise
        cls.py, cls.rs = cls.servers["python"], cls.servers["rust"]

    @classmethod
    def tearDownClass(cls):
        for s in cls.servers.values():
            s.stop()
        cls._tmp.cleanup()

    def both(self, path, **kw):
        return self.py.get(path, **kw), self.rs.get(path, **kw)

    # -- health ---------------------------------------------------------
    def test_health_same_keys_and_values(self):
        (ps, _, pb), (rs, _, rb) = self.both("/api/health", token=False)
        self.assertEqual((ps, rs), (200, 200))
        self.assertEqual(sorted(pb), sorted(rb))
        for k in ("app_id", "display_name", "version", "mode", "ready", "stage", "stage_key", "startup_error",
                  "job", "db_mtime"):
            self.assertEqual(pb[k], rb[k], k)
        self.assertEqual(Path(pb["app_root"]).resolve(), Path(rb["app_root"]).resolve())

    # -- 守り -----------------------------------------------------------
    def test_token_required(self):
        (ps, _, pb), (rs, _, rb) = self.both("/api/shutdown", method="POST", body={}, token=False)
        self.assertEqual((ps, pb), (rs, rb))
        self.assertEqual(ps, 401)

    def test_bad_host_refused(self):
        (ps, _, pb), (rs, _, rb) = self.both("/api/health", headers={"Host": "evil.example"}, token=False)
        self.assertEqual((ps, pb), (rs, rb))
        self.assertEqual(ps, 400)

    def test_cross_origin_refused(self):
        h = {"Sec-Fetch-Site": "cross-site"}
        (ps, _, pb), (rs, _, rb) = self.both("/api/shutdown", method="POST", body={}, headers=h)
        self.assertEqual((ps, pb), (rs, rb))
        self.assertEqual(ps, 403)
        (ps, _, pb), (rs, _, rb) = self.both("/list", headers=h, token=False)
        self.assertEqual((ps, pb), (rs, rb))
        self.assertEqual(ps, 403)
        (ps, _, pb), (rs, _, rb) = self.both("/boot.js", headers=h, token=False)
        self.assertEqual((ps, rs), (404, 404))
        self.assertEqual((pb, rb), (b"", b""))

    def test_unknown_api_is_json_404(self):
        (ps, _, pb), (rs, _, rb) = self.both("/api/no-such-thing")
        self.assertEqual((ps, pb), (rs, rb))
        self.assertEqual(ps, 404)

    def test_favicon_204(self):
        (ps, _, _), (rs, _, _) = self.both("/favicon.ico", token=False)
        self.assertEqual((ps, rs), (204, 204))

    # -- 静的ファイル -----------------------------------------------------
    def test_static_files_same_bytes(self):
        files = sorted(p.relative_to(ROOT / "app" / "static").as_posix()
                       for p in (ROOT / "app" / "static").rglob("*") if p.is_file())
        self.assertGreater(len(files), 20)
        for f in files:
            ps, ph, pb = self.py.request(f"/static/{f}", token=False)
            rs, rh, rb = self.rs.request(f"/static/{f}", token=False)
            self.assertEqual((ps, rs), (200, 200), f)
            self.assertEqual(pb, rb, f)
            # .js は Windows の Python だと application/javascript(OS の登録による)、Linux と Rust は text/javascript。
            # ブラウザはどちらも同じに扱うので、同じものとして比べる
            same = lambda t: t.split(";")[0].replace("application/javascript", "text/javascript")
            self.assertEqual(same(ph.get("content-type", "")), same(rh.get("content-type", "")), f)

    # -- 画面 -----------------------------------------------------------
    @staticmethod
    def _mask(html: str, token: str) -> str:
        html = html.replace(token, "<TOKEN>")
        html = re.sub(r'(const SCREEN_ID = |screen_id[^\n]*?)"[0-9a-f]{32}"', r'\1"<SCREEN>"', html)
        html = re.sub(r'"[0-9a-f]{32}"', '"<SCREEN>"', html)
        return html

    def test_list_page_same_html(self):
        ps, _, pb = self.py.request("/list", token=False)
        rs, _, rb = self.rs.request("/list", token=False)
        self.assertEqual((ps, rs), (200, 200))
        p = self._mask(pb.decode("utf-8"), self.py.token)
        r = self._mask(rb.decode("utf-8"), self.rs.token)
        if p != r and p.splitlines() == r.splitlines():
            self.fail(f"一覧の画面の改行が違います(python {p.count(chr(13))} 個の CR / rust {r.count(chr(13))} 個)")
        if p != r:
            import difflib
            diff = "\n".join(list(difflib.unified_diff(p.splitlines(), r.splitlines(), "python", "rust", lineterm=""))[:60])
            self.fail("一覧の画面の HTML が違います:\n" + diff)

    def test_boot_template_is_current(self):
        """Rust に埋め込んだ待機画面の型紙が、いまの Python の待機画面から作ったものと同じ。"""
        sys.path.insert(0, str(ROOT))
        from dbviewer import boot_screen
        html = boot_screen.render(display_name="@@DISPLAY_NAME@@", version_label="@@VERSION_LABEL@@",
                                  token="@@TOKEN@@", app_id="@@APP_ID@@", poll_ms=987654321,
                                  home_url="@@HOME_URL@@").replace("987654321", "@@POLL_MS@@")
        self.assertEqual(html, (ROOT / "rs" / "assets" / "boot.html").read_text(encoding="utf-8"),
                         "rs/assets/boot.html を作り直してください(Python の待機画面が変わった)")

    # -- ロックファイル ---------------------------------------------------
    def test_lock_file_same_shape(self):
        p = json.loads(self.py.lock.read_text(encoding="utf-8"))
        r = json.loads(self.rs.lock.read_text(encoding="utf-8"))
        self.assertEqual(list(p), list(r))
        self.assertEqual(r["port"], int(self.rs.base.rsplit(":", 1)[1]))
        self.assertEqual(r["token"], self.rs.token)
        self.assertGreater(r["proc_started"], 0)

    def test_log_line_format(self):
        logs = list((self.rs.dir / "logs" / "dbviewer").glob("dbviewer_*.log"))
        self.assertEqual(len(logs), 1, logs)
        self.assertIn("_NLM-NGY-240638_", logs[0].name)
        line = next(l for l in logs[0].read_text(encoding="utf-8").splitlines() if "待ち受け開始" in l)
        self.assertRegex(line, r"^\d{4}/\d{2}/\d{2} \d{2}:\d{2}:\d{2} \| dbviewer\.server \| INFO \| 待ち受け開始: http://127\.0\.0\.1:\d+/\?t=")



# ----------------------------------------------------------------------
# R1: DB 接続・一覧(POST /api/list/data)
# ----------------------------------------------------------------------
def _make_settings_file(path: Path, easy: dict, rights: list[tuple]) -> None:
    """設定ファイルを先に作っておく(Python と同じ表。かんたん設定と権限の行を入れる)。"""
    import sqlite3
    sys.path.insert(0, str(ROOT))
    from dbviewer import settings_file
    from contextlib import closing
    with closing(sqlite3.connect(path)) as c, c:
        settings_file.create_tables(c)
        for (db, table), cols in easy.items():
            c.execute('INSERT INTO "かんたん設定" VALUES (?, ?, ?, ?, ?)',
                      (os.path.normcase(os.path.normpath(str(db))), table, json.dumps({"columns": cols}, ensure_ascii=False), "t", "x"))
        for r in rights:
            c.execute('INSERT INTO "アクセス権限" ("ログインID", "PC名", "権限", "有効", "備考") VALUES (?, ?, ?, ?, ?)', r)


def _make_db(root: Path) -> Path:
    import sqlite3
    sys.path.insert(0, str(ROOT))
    from tests._fixture_db import fresh_db_path
    from contextlib import closing
    db = fresh_db_path(root)
    with closing(sqlite3.connect(db)) as c, c:
        c.execute("CREATE TABLE 値いろいろ (番号 INTEGER, 名前 TEXT, 数 REAL, 日付 TEXT, 区分 TEXT, 済 INTEGER, 塊 BLOB, 隠す TEXT)")
        c.executemany("INSERT INTO 値いろいろ VALUES (?,?,?,?,?,?,?,?)", [
            (1, "ﾊﾝﾏｰ", 0.1, "2026/10/15", "A", -1, b"a'b\x00", "x"),
            (2, "全角１２３", 1e-05, "2026-1-2 3:04", "B", 0, None, None),
            (3, None, 3.0, "", "A", 1, None, "y"),
            (4, "007", 1.5e16, "2026/13/40", None, None, b"\xff", ""),
            (5, " 前後 ", -2.5, None, "C", 0, None, None),
            (6, "1,234", 1234567890123456.7, "2026/10/15 08:00:00", "B", -1, None, None)])
        c.execute("CREATE TABLE 中の設定 (a TEXT, b INTEGER)")
        c.execute("INSERT INTO 中の設定 VALUES ('z', 9)")
        c.execute("CREATE TABLE ツールの設定 (表 TEXT, 設定 TEXT)")
        c.execute("INSERT INTO ツールの設定 VALUES ('中の設定', ?)",
                  (json.dumps({"columns": {"b": {"show": False}, "a": {"input": "combo"}}}),))
        c.execute("CREATE TABLE ツールで足した表 (表 TEXT)")
        c.execute("INSERT INTO ツールで足した表 VALUES ('中の設定')")
        c.execute("CREATE TABLE 空の表 (x TEXT)")
    return db


EASY = {
    "番号": {"show": True, "input": "spin", "step": 0.5},
    "名前": {"click": "open", "place": "C:/x/{値}", "match": "text"},
    "区分": {"input": "combo", "options": ["A", "B", " ", 3]},
    "済": {"input": "check", "print": False},
    "日付": {"input": "calendar", "click": "url", "url": "http://x/{値}"},
    "数": {"input": "auto_new_user"},
    "隠す": {"show": False},
    "塊": {"input": "file"},
}


class _ParityBase(unittest.TestCase):
    RIGHTS: list[tuple] = []

    @classmethod
    def setUpClass(cls):
        cls._tmp = tempfile.TemporaryDirectory()
        root = Path(cls._tmp.name)
        cls.db = _make_db(root)
        sf = root / "DBビューア設定.sqlite3"
        _make_settings_file(sf, {(cls.db, "値いろいろ"): EASY}, cls.RIGHTS)
        cfg = root / "user_config.json"
        cfg.write_text(json.dumps({"db_path": str(cls.db), "settings_file": str(sf), "access_log": True,
                                   "grid_view::list::4::値いろいろ": {"order": ["名前", "番号"], "hidden": ["区分"],
                                                                     "widths": {"名前": 12, "数": "300.9"}}},
                                  ensure_ascii=False, indent=2), encoding="utf-8")
        cls.servers = {}
        try:
            for kind in ("python", "rust"):
                cls.servers[kind] = _Server(kind, root, cfg, free_port())
        except Exception:
            for s in cls.servers.values():
                s.stop()
            cls._tmp.cleanup()
            raise
        cls.py, cls.rs = cls.servers["python"], cls.servers["rust"]

    @classmethod
    def tearDownClass(cls):
        for s in cls.servers.values():
            s.stop()
        cls._tmp.cleanup()

    def same_data(self, body):
        ps, _, pb = self.py.get("/api/list/data", method="POST", body=body)
        rs, _, rb = self.rs.get("/api/list/data", method="POST", body=body)
        self.assertEqual(ps, rs, (body, pb, rb))
        if pb != rb:
            diffs = [k for k in sorted(set(pb) | set(rb)) if pb.get(k) != rb.get(k)]
            detail = {k: (pb.get(k), rb.get(k)) for k in diffs}
            self.fail(f"/api/list/data {body} が違います: {json.dumps(detail, ensure_ascii=False)[:3000]}")
        return pb


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR1Test(_ParityBase):
    def test_list_data_every_table(self):
        first = self.same_data({})                     # 全般設定のメインテーブル
        self.assertEqual(first["table"], "作業標準管理")
        names = [t["name"] for t in first["tables"]]
        self.assertIn("値いろいろ", names)
        for t in names:
            d = self.same_data({"table": t})
            self.assertEqual(d["table"], t)

    def test_values_and_easy_settings(self):
        d = self.same_data({"table": "値いろいろ"})
        self.assertEqual(d["edit"]["columns"]["区分"].get("fixed"), True)
        self.assertNotIn("隠す", [c["name"] for c in d["columns"]])
        d = self.same_data({"table": "中の設定"})       # DB の中の「ツールの設定」(0.20.0 まで)
        self.assertEqual([c["name"] for c in d["columns"]], ["a"])

    def test_list_page_after_login(self):
        self.same_data({})
        ps, _, pb = self.py.request("/list", token=False)
        rs, _, rb = self.rs.request("/list", token=False)
        p = RustParityR0Test._mask(pb.decode("utf-8"), self.py.token)
        r = RustParityR0Test._mask(rb.decode("utf-8"), self.rs.token)
        self.assertEqual(p, r)
        self.assertIn('id="rb-level">編集可<', r)

    def test_access_log_written(self):
        self.same_data({})
        text = (self.db.parent / "Access.log").read_bytes().decode("cp932")
        lines = [l for l in text.split("\r\n") if l]
        self.assertGreaterEqual(len(lines), 2)                # Python と Rust が 1 行ずつ
        a, b = lines[-2].split("\t"), lines[-1].split("\t")
        self.assertEqual(len(a), len(b))
        self.assertEqual(a[3:], b[3:])                         # ユーザー・文・版が同じ

    def test_no_db_refused_same(self):
        cfg = self.py.dir.parent / "user_config.json"
        before = cfg.read_text(encoding="utf-8")
        data = json.loads(before)
        try:
            data["db_path"] = str(self.db.parent / "無い.sqlite3")
            cfg.write_text(json.dumps(data, ensure_ascii=False), encoding="utf-8")
            (ps, _, pb), (rs, _, rb) = (self.py.get("/api/list/data", method="POST", body={}),
                                        self.rs.get("/api/list/data", method="POST", body={}))
            self.assertEqual((ps, pb), (rs, rb))
            self.assertEqual(ps, 409)
        finally:
            cfg.write_text(before, encoding="utf-8")


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR1ViewOnlyTest(_ParityBase):
    """権限の行があって、この PC が当てはまらない → 閲覧のみ(直す・足す・消すが出ない)。"""
    RIGHTS = [("だれか", "", "編集可", 1, ""), ("Xfa-Ngyinazawa", "", "閲覧のみ", 1, ""),
              ("", "NLM-NGY-240638", "dbviewer:edit", "無効", "")]

    def test_view_only(self):
        d = self.same_data({"table": "値いろいろ"})
        self.assertFalse(d["edit"]["allowed"])
        self.assertFalse(d["setup"]["can_add_column"])

if __name__ == "__main__":
    unittest.main()
