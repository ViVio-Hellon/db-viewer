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
import urllib.parse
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


_KEEPALIVE = re.compile(rb"<!--dbviewer:keepalive-->.*?<!--/dbviewer:keepalive-->", re.S)


def _no_keepalive(raw: bytes) -> bytes:
    """Rust 版が印刷・プレビューの窓に差し込む心拍(R9。連携契約 v1)を取り除く。それ以外は Python 版と同じはず。"""
    return _KEEPALIVE.sub(b"", raw)


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class _Server:
    """1 つの版を立てる。それぞれ自分だけのローカル領域・ログ・ポートを使う(設定と DB は同じ)。"""

    def __init__(self, kind: str, root: Path, cfg: Path, port: int, *, watch_idle: bool = False,
                 local_dir: Path | None = None, log_dir: Path | None = None, sub: str | None = None):
        self.kind = kind
        self.dir = root / (sub or kind)
        port = port or free_port()
        app_json = self.dir / "app.json"
        self.dir.mkdir(exist_ok=True)                    # 試験によっては、版のフォルダに先に物を置いておく
        conf = json.loads((ROOT / "config" / "app.json").read_text(encoding="utf-8"))
        conf["server"]["roles"]["main"]["port"] = port
        conf["server"]["port_retry"] = 0
        app_json.write_text(json.dumps(conf, ensure_ascii=False), encoding="utf-8")
        env = {k: v for k, v in os.environ.items() if not k.startswith(("DBVIEWER_", "FAKE_OFFICE"))}
        env.update(DBVIEWER_CONFIG_PATH=str(cfg), DBVIEWER_LOG_DIR=str(log_dir or self.dir / "logs"),
                   DBVIEWER_LOCAL_DIR=str(local_dir or self.dir / "local"), DBVIEWER_DISTRIBUTION_DIR=str(self.dir / "dist"),
                   DBVIEWER_APP_CONFIG=str(app_json), DBVIEWER_APP_ROOT=str(ROOT),
                   PYTHONIOENCODING="utf-8", PYTHONUNBUFFERED="1",
                   USERNAME="Xfa-Ngyinazawa", COMPUTERNAME="NLM-NGY-240638")
        if kind == "python":
            child = ("import sys; sys.path.insert(0, %r)\nimport start_app\n"
                     + ("" if watch_idle else "start_app._watch_for_idle = lambda srv: None\n")
                     + "sys.exit(start_app.main(['--no-browser']))") % str(ROOT)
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
                    # Python は URL に合言葉(?t=)を付ける。Rust は付けない(連携契約 v1 §4。画面に埋め込んである)
                    if mark in line and ("t=" in line or kind == "rust") and not found:
                        found.append(line.split(mark)[1].split()[0].strip())
                        ready.set()
            ready.set()
        threading.Thread(target=read, daemon=True).start()
        if not ready.wait(90) or not found:
            self.stop()
            raise RuntimeError(f"{kind} が起動しませんでした:\n" + "\n".join(self.output[-40:]))
        self.url = found[0]
        self.base = self.url.split("/?")[0].rstrip("/")
        self.token = self.url.split("t=", 1)[1] if "t=" in self.url else ""
        self.lock = (local_dir or self.dir / "local") / "runtime" / "main.lock"
        if not self.token:
            self.token = self._token_from_page()
        self.lock = (local_dir or self.dir / "local") / "runtime" / "main.lock"
        self._wait_ready()

    def _token_from_page(self) -> str:
        """合言葉を main.lock から読む(Rust 版も Python 版の多重起動の判定のために書く)。画面を開くと
        記録に「画面を開いた」が増えて Python 版と並ばなくなるので、画面からは読まない。"""
        import time
        for _ in range(200):
            try:
                tok = json.loads(self.lock.read_text(encoding="utf-8")).get("token")
                if tok:
                    return tok
            except (OSError, ValueError):
                pass
            time.sleep(0.05)
        raise RuntimeError("main.lock から合言葉を読めませんでした")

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
                return res.status, {k.lower(): v for k, v in res.headers.items()}, _no_keepalive(res.read())
        except urllib.error.HTTPError as exc:
            return exc.code, {k.lower(): v for k, v in exc.headers.items()}, _no_keepalive(exc.read())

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
        try:
            self.proc.stdout.close()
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
        self.assertRegex(line, r"^\d{4}/\d{2}/\d{2} \d{2}:\d{2}:\d{2} \| dbviewer\.server \| INFO \| 待ち受け開始: http://127\.0\.0\.1:\d+/ \(mode=main\)$")
        self.assertNotIn(self.rs.token, "\n".join(l.read_text(encoding="utf-8") for l in logs))   # 合言葉はログに書かない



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


# ----------------------------------------------------------------------
# R2: 書く(行を直す・足す・消す・列の見せ方・列の追加・表の削除)と、要求の前後(頭書き・記録)
# Python と Rust にそれぞれ同じ中身の DB を渡し、同じ操作を送って、答え・DB の中身・記録を比べる
# ----------------------------------------------------------------------
EASY_W = dict(EASY, 隠す={"show": False, "input": "auto_upd_user"})
_STAMP = re.compile(r"\d{8}_\d{6}")


def _dump_db(path: Path) -> list:
    import sqlite3
    from contextlib import closing
    out = []
    with closing(sqlite3.connect(path)) as c:
        for name, sql in c.execute("SELECT name, sql FROM sqlite_master WHERE type = 'table' ORDER BY rowid").fetchall():
            if sql is None or name.startswith("sqlite_"):
                continue
            cols = [r[1] for r in c.execute(f'PRAGMA table_info("{name}")')]
            sel = ", ".join(f'typeof("{x}"), "{x}"' for x in cols) or "1"
            rows = c.execute(f'SELECT rowid, {sel} FROM "{name}" ORDER BY rowid').fetchall()
            out.append((name, sql, rows))
    return out


def _mask_times(v):
    """記録した時刻(checked_at)は版ごとに違うので伏せる。"""
    if isinstance(v, dict):
        return {k: ("<t>" if k == "checked_at" and isinstance(x, (int, float)) else _mask_times(x)) for k, x in v.items()}
    if isinstance(v, list):
        return [_mask_times(x) for x in v]
    return v


def _mask_dirs(srv, text):
    """版ごとの場所を <dir>・<side> に伏せる。そのままの形・JSON で逃がした形(Windows の \\ は \\\\ になる)・
    本当の場所(Windows の短い名前 RUNNER~1 を長い名前に戻した形)・小文字の形(normcase)のどれでも。"""
    for path, mark in ((srv.dir, "<dir>"), (srv.dir.parent, "<side>")):
        forms = {str(path), str(path.resolve())}
        forms |= {os.path.normcase(f) for f in forms}        # Windows は小文字の形も(かんたん設定の DB の列)
        forms |= {urllib.parse.quote(f, safe=safe) for f in forms for safe in ("", "/")}   # 要求の URL に入った形
        for form in sorted(forms, key=len, reverse=True):
            text = text.replace(json.dumps(form)[1:-1], mark).replace(form, mark)
    return text


def _diff_lines(a, b, p=""):
    """違うところだけを短く(python | rust)。"""
    if type(a) is not type(b):
        return [f"{p}: {a!r:.300} | {b!r:.300}"]
    if isinstance(a, dict):
        out = []
        for k in sorted(set(a) | set(b), key=str):
            if k not in a or k not in b:
                out.append(f"{p}.{k}: {'あり' if k in a else '無し'} | {'あり' if k in b else '無し'}")
            else:
                out += _diff_lines(a[k], b[k], f"{p}.{k}")
        return out
    if isinstance(a, (list, tuple)):
        out = [f"{p}: 長さ {len(a)} | {len(b)}"] if len(a) != len(b) else []
        for i, (x, y) in enumerate(zip(a, b)):
            out += _diff_lines(x, y, f"{p}[{i}]")
        return out
    return [] if a == b else [f"{p}: {a!r:.300} | {b!r:.300}"]


class _TwinBase(unittest.TestCase):
    RIGHTS: list[tuple] = []

    @classmethod
    def setUpClass(cls):
        cls._tmp = tempfile.TemporaryDirectory()
        root = Path(cls._tmp.name)
        cls.servers, cls.dbs = {}, {}
        try:
            for kind in ("python", "rust"):
                side = root / f"{kind}_side"
                side.mkdir()
                db = _make_db(side)
                sf = side / "DBビューア設定.sqlite3"
                _make_settings_file(sf, {(db, "値いろいろ"): EASY_W, **cls._extra(side, db)}, cls.RIGHTS)
                cfg = side / "user_config.json"
                cfg.write_text(json.dumps({"db_path": str(db), "settings_file": str(sf)}, ensure_ascii=False, indent=2),
                               encoding="utf-8")
                cls.dbs[kind] = db
                cls.servers[kind] = _Server(kind, side, cfg, free_port())
        except Exception:
            for s in cls.servers.values():
                s.stop()
            cls._tmp.cleanup()
            raise
        cls.py, cls.rs = cls.servers["python"], cls.servers["rust"]

    @classmethod
    def _extra(cls, side: Path, db: Path) -> dict:
        """版ごとに表・ファイルを足す口(かんたん設定の {(db, 表): 列の設定} を返す)。"""
        return {}

    @classmethod
    def tearDownClass(cls):
        for s in cls.servers.values():
            s.stop()
        cls._tmp.cleanup()

    def _norm(self, srv, value):
        text = _mask_dirs(srv, json.dumps(value, ensure_ascii=False))
        text = _STAMP.sub("<stamp>", text)
        v = _mask_times(json.loads(text))
        if isinstance(v, dict):
            if "db_mtime" in v:
                v["db_mtime"] = "<mtime>" if v["db_mtime"] is not None else None
            if "rid" in v:
                v["rid"] = "<rid>"
            err = v.get("error")
            if isinstance(err, dict) and "記録番号" in str(err.get("message")):
                err["message"] = re.sub(r"記録番号 \w+", "記録番号 <rid>", err["message"])
        return v

    def both(self, path, body, *, raw=None, headers=None, method="POST"):
        """両方へ同じ要求を送り、状態と答えが同じことを確かめる。body は関数でもよい(版ごとの場所を入れる)。"""
        out = []
        for srv in (self.py, self.rs):
            b = body(srv) if callable(body) else body
            path_of = path(srv) if callable(path) else path
            if raw is not None:
                h = {"X-Tool-Token": srv.token, "Content-Type": "application/json", **(headers or {})}
                req = urllib.request.Request(srv.base + path_of, data=raw, method="POST", headers=h)
                try:
                    with _LOCAL.open(req, timeout=20) as res:
                        st, b = res.status, res.read()
                except urllib.error.HTTPError as e:
                    st, b = e.code, e.read()
                out.append((st, self._norm(srv, json.loads(b.decode("utf-8")))))
            else:
                st, _, got = srv.get(path_of, method=method, body=b if method == "POST" else None, headers=headers)
                out.append((st, self._norm(srv, got)))
        if out[0] != out[1]:
            self.fail(f"{path if not callable(path) else '(版ごとの場所)'} {body if raw is None else raw!r}\n"
                      + "\n".join(_diff_lines(out[0], out[1])[:40]))
        return out[0]

    def same_db(self):
        a, b = _dump_db(self.dbs["python"]), _dump_db(self.dbs["rust"])
        for (na, sa, ra), (nb, sb, rb) in zip(a, b):
            self.assertEqual((na, sa), (nb, sb))
            self.assertEqual(ra, rb, f"表 {na} の中身が違います")
        self.assertEqual(len(a), len(b))

    def records(self, srv):
        recs = []
        for f in sorted((srv.dir / "logs" / "dbviewer").glob("dbviewer_記録_*.jsonl")):
            for line in f.read_text(encoding="utf-8").splitlines():
                r = json.loads(line)
                if r.get("ev") == "app.start":
                    continue
                for k in ("t", "rid", "ms"):
                    r.pop(k, None)
                if isinstance(r.get("data"), dict):
                    r["data"].pop("where", None)
                if isinstance(r.get("exc"), dict):
                    r["exc"].pop("tb", None)               # トレースバックは Python にしか無い
                recs.append(self._norm(srv, r))
        return recs


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR2Test(_TwinBase):
    T = "値いろいろ"

    def test_1_headers(self):
        for path, method, body in (("/list", "GET", None), ("/api/list/data", "POST", {}), ("/nothing", "GET", None),
                                   ("/static/js/views/list.js?v=1", "GET", None), ("/static/js/views/list.js", "GET", None),
                                   ("/api/health", "GET", None)):
            got = []
            for srv in (self.py, self.rs):
                st, h, _ = srv.request(path, method=method, body=body)
                self.assertRegex(h.get("x-request-id", ""), r"^[0-9a-f]{8}$", (srv.kind, path))
                got.append((st, {k: h.get(k) for k in ("x-content-type-options", "x-frame-options", "referrer-policy",
                                                        "cache-control", "pragma", "expires")}))
            self.assertEqual(got[0], got[1], path)
        # 静的ファイル: ETag で 2 度目は 304
        for srv in (self.py, self.rs):
            st, h, _ = srv.request("/static/js/views/list.js")
            st2, _, _ = srv.request("/static/js/views/list.js", headers={"If-None-Match": h["etag"]})
            self.assertEqual(st2, 304, srv.kind)

    def test_2_writes_records_and_db(self):
        T = self.T
        self.both("/api/list/data", {"table": T})
        sid = {"X-Screen-Id": "scr-1"}
        steps = [
            ("/api/list/form", {"table": T}), ("/api/list/form", {"table": T, "rowid": 2}),
            ("/api/list/form", {"table": T, "rowid": "3"}), ("/api/list/form", {"table": T, "rowid": 999}),
            ("/api/list/form", {"table": "作業標準管理", "rowid": 1}), ("/api/list/form", {"table": T, "rowid": "x"}),
            ("/api/list/row-save", {"table": T, "rowid": 1, "values": {"名前": "ﾊﾝﾏｰ2"}, "seen": {"名前": "ﾊﾝﾏｰ"}}),
            ("/api/list/row-save", {"table": T, "rowid": 1, "values": {"名前": "x"}, "seen": {"名前": "ちがう"}}),
            ("/api/list/row-save", {"table": T, "rowid": 1, "values": {"名前": "ﾊﾝﾏｰ2"}, "seen": {"名前": "ﾊﾝﾏｰ2"}}),
            ("/api/list/row-save", {"table": T, "rowid": 2, "values": {"番号": "１２", "済": "はい", "日付": "2026年3月4日"}}),
            ("/api/list/row-save", {"table": T, "rowid": 2, "values": {"番号": "abc"}}),
            ("/api/list/row-save", {"table": T, "rowid": 2, "values": {"日付": "2026/2/30"}}),
            ("/api/list/row-save", {"table": T, "rowid": 2, "values": {"日付": "20260105"}}),
            ("/api/list/row-save", {"table": T, "rowid": 2, "values": {"区分": "Z"}}),
            ("/api/list/row-save", {"table": T, "rowid": 2, "values": {"区分": 3, "済": "?"}}),
            ("/api/list/row-save", {"table": T, "rowid": 2, "values": {"無い列": 1}}),
            ("/api/list/row-save", {"table": T, "rowid": 3, "values": {"塊": "1,234", "数": "自動は無視"}, "seen": {"数": "x", "番号": 3}}),
            ("/api/list/row-save", {"table": T, "rowid": 4, "values": {"番号": 1.5, "済": True}, "seen": {"番号": "4"}}),
            ("/api/list/row-save", {"table": T, "rowid": 0, "values": {"名前": "a"}}),
            ("/api/list/row-save", {"table": T, "rowid": 5, "values": {"名前": "  "}}),
            ("/api/list/row-add", {"table": T, "values": {"名前": "足した", "番号": "7", "済": "", "日付": "2026-12-25"}}),
            ("/api/list/row-add", {"table": T, "values": {}}),
            ("/api/list/row-add", {"table": T, "values": {"番号": "だめ"}}),
            ("/api/list/row-delete", {"table": T, "rowid": 6, "seen": {"名前": "ちがう"}}),
            ("/api/list/row-delete", {"table": T, "rowid": 6, "seen": {"名前": "1,234"}}),
            ("/api/list/row-delete", {"table": T, "rowid": 6}),
            ("/api/list/view", {"order": ["名前", "x", 3], "hidden": ["番号"], "widths": {"名前": "12", "済": 900}}),
            ("/api/list/view", {"reset": 1}),
            ("/api/list/add-column", {"name": "新しい列", "kind": "integer", "fill": "1,000"}),
            ("/api/list/add-column", {"name": "新しい列"}), ("/api/list/add-column", {"name": " 空白"}),
            ("/api/list/add-column", {"name": "a[b"}), ("/api/list/add-column", {"name": "x" * 65}),
            ("/api/list/add-column", {"name": "数2", "kind": "number", "fill": "abc"}),
            ("/api/list/add-column", {"name": "数3", "kind": "number", "fill": "2.5"}),
            ("/api/list/add-column", {"name": "種類", "kind": "date"}), ("/api/list/add-column", {}),
            ("/api/list/drop-table", {"confirm": "ちがう"}),
        ]
        for path, body in steps:
            self.both(path, body, headers=sid)
        self.both("/api/list/data", {"table": T})
        self.same_db()
        # 本体の表(全般設定のメインテーブル)は消せない。選んだ表は消せる
        self.both("/api/list/data", {"table": "作業標準管理"})
        self.both("/api/list/drop-table", {"confirm": "作業標準管理"})
        self.both("/api/list/data", {"table": "空の表"})
        self.both("/api/list/drop-table", {"confirm": "空の表"}, headers=sid)
        self.both("/api/list/data", {})
        self.same_db()
        # 辞書でない送り物は Python では思わぬエラー(500)
        self.both("/api/list/row-save", None, raw=b"[1]")
        self.both("/api/list/view", None, raw=b"not json")
        a, b = self.records(self.py), self.records(self.rs)
        for x, y in zip(a, b):
            self.assertEqual(x, y)
        self.assertEqual(len(a), len(b))
        self.assertTrue(any(r.get("ev") == "list.row_save" for r in a))
        self.assertTrue(any(r.get("ev") == "request" and r.get("sid") == "scr-1" for r in a))


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR2ViewOnlyTest(_TwinBase):
    RIGHTS = [("だれか", "", "編集可", 1, "")]

    def test_refused_without_level(self):
        T = "値いろいろ"
        self.both("/api/list/data", {"table": T})
        for path, body in (("/api/list/row-save", {"table": T, "rowid": 1, "values": {"名前": "x"}}),
                           ("/api/list/row-add", {"table": T, "values": {}}),
                           ("/api/list/row-delete", {"table": T, "rowid": 1}),
                           ("/api/list/form", {"table": T, "rowid": 1}),
                           ("/api/list/add-column", {"name": "x"}), ("/api/list/drop-table", {"confirm": T})):
            self.both(path, body)
        self.same_db()


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityIdleTest(unittest.TestCase):
    """画面が閉じたら、猶予(8 秒)のあとで両方とも自分で終わる。ロックも片付ける。"""

    def test_closes_after_screen_leaves(self):
        import time
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            servers = {}
            try:
                for kind in ("python", "rust"):
                    side = root / kind
                    side.mkdir()
                    cfg = side / "user_config.json"
                    cfg.write_text("{}", encoding="utf-8")
                    servers[kind] = _Server(kind, side, cfg, free_port(), watch_idle=True)
                answers = {}
                for kind, srv in servers.items():
                    answers[kind] = [srv.get("/api/alive", method="POST", body=b)[2] for b in
                                     ({"screen_id": "s1", "visible": True}, {"screen_id": "s1", "visible": False},
                                      {"screen_id": "s1", "resumed": True, "gap_ms": "1500"}, {"screen_id": "s1", "leaving": True})]
                self.assertEqual(answers["python"], answers["rust"])
                self.assertEqual(answers["rust"][0], {"ok": True, "watching": True})
                deadline = time.monotonic() + 40
                while time.monotonic() < deadline and any(s.proc.poll() is None for s in servers.values()):
                    time.sleep(0.5)
                for kind, srv in servers.items():
                    self.assertIsNotNone(srv.proc.poll(), f"{kind} が終わりませんでした")
                    self.assertFalse(srv.lock.exists(), f"{kind} の main.lock が残っています")
                    self.assertTrue(any("誰も見ていないので終了します(画面が閉じられました)" in l for l in srv.output), kind)
            finally:
                for s in servers.values():
                    s.stop()


# ----------------------------------------------------------------------
# R3a: ログイン・権限の画面・管理者パスワード・かんたん設定・見えない文字
# ----------------------------------------------------------------------
def _odd_values(db: Path) -> None:
    """見えない文字の入った値を、両方の DB に同じに入れる。"""
    import sqlite3
    from contextlib import closing
    with closing(sqlite3.connect(db)) as c, c:
        for rowid, v in ((1, "\ufeffﾊﾝﾏｰ\u00a0"), (2, " 'abc\nd "), (3, "x\x01y\u200b"), (4, "\u3000全角\u3000"), (5, "\t\r\n"),
                         (6, "'\u2028a\x1f")):
            c.execute("UPDATE 値いろいろ SET 名前 = ? WHERE rowid = ?", (v, rowid))
        c.execute("UPDATE 値いろいろ SET 区分 = ' A' WHERE rowid = 1")


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR3aTest(_TwinBase):
    T = "値いろいろ"

    def _html(self, path):
        got = []
        for srv in (self.py, self.rs):
            st, _, b = srv.request(path, token=False)
            html = RustParityR0Test._mask(b.decode("utf-8"), srv.token)
            got.append((st, _mask_dirs(srv, html)))
        if got[0] != got[1]:
            import difflib
            self.fail(f"{path} の HTML が違います:\n" + "\n".join(list(difflib.unified_diff(
                got[0][1].splitlines(), got[1][1].splitlines(), "python", "rust", lineterm=""))[:60]))

    def test_1_login_session_and_pages(self):
        self._html("/login")
        self._html("/login?next=/settings%3Fa%3D1")
        self.both("/api/session", None, method="GET")
        self.both("/api/login", {"next": "/x"})
        self.both("/api/login", {})
        self.both("/api/logout", {})
        self.both("/api/session", None, method="GET")
        self._html("/login")

    def test_2_easy_columns_and_chars(self):
        T = self.T
        for kind in ("python", "rust"):
            _odd_values(self.dbs[kind])
        steps = [
            ("/api/easy/rights", {}),
            ("/api/easy/state", {}), ("/api/easy/state", {"table": T}), ("/api/easy/state", {"table": "無い"}),
            ("/api/easy/state", {"table": "中の設定"}),
            ("/api/easy/values", {"table": T, "column": "区分"}), ("/api/easy/values", {"table": T, "column": "無い"}),
            ("/api/easy/columns", {"table": T, "rows": [{"name": "番号", "input": "spin", "step": "0"}]}),
            ("/api/easy/columns", {"table": T, "rows": [{"name": "無い"}]}),
            ("/api/easy/columns", {"table": T, "rows": [{"name": "番号", "input": "x"}]}),
            ("/api/easy/columns", {"table": T, "rows": [{"name": "名前", "click": "zz"}]}),
            ("/api/easy/columns", {"table": T, "rows": [{"name": "名前", "click": "open", "place": "javascript:alert(1)"}]}),
            ("/api/easy/columns", {"table": T, "rows": [{"name": "名前", "click": "open", "place": "C:\\a\\*\\{値}"}]}),
            ("/api/easy/columns", {"table": T, "rows": [{"name": "名前", "click": "open", "place": "C:\\a\\*"}]}),
            ("/api/easy/columns", {"table": T, "rows": [{"name": "名前", "click": "preview", "place": "C:\\a\\{無い列}_{値}"}]}),
            ("/api/easy/columns", {"table": T, "rows": [{"name": "区分", "input": "combo", "options": 5}]}),
            ("/api/easy/columns", {"table": T, "rows": [{"name": "区分", "input": "combo", "options": ["x\x01"]}]}),
            ("/api/easy/columns", {"table": T, "rows": [{"name": "名前", "show": False}, {"name": "番号", "show": 0}]}),
            ("/api/easy/columns", {"table": T, "rows": "x"}), ("/api/easy/columns", {"table": T, "rows": [1]}),
            ("/api/easy/columns", {"table": "全般設定", "rows": []}),
            ("/api/easy/columns", {"table": T, "rows": [
                {"name": "番号", "input": "spin", "step": "０.５", "print": False},
                {"name": "名前", "click": "open", "place": " \"\\\\srv\\共有\\{番号}_{値}.pdf\" ", "match": "text"},
                {"name": "区分", "input": "combo", "options": "A\r\nB\n\nA\n 3 "},
                {"name": "日付", "input": "calendar", "click": "copy", "place": "捨てる"},
                {"name": "済", "input": "check", "show": None},
                {"name": "数", "click": "open", "place": "https://x/?q={値}"}]}),
            ("/api/easy/state", {"table": T}),
            ("/api/easy/columns", {"table": T, "rows": []}),
            ("/api/easy/char-check", {"table": T}), ("/api/easy/char-check", {"table": "無い"}),
            ("/api/easy/char-clean", {"table": "無い"}),
            ("/api/easy/char-clean", {"table": T}),
            ("/api/easy/char-check", {"table": T}),
            ("/api/easy/char-clean", {"table": T, "apostrophe": True}),
            ("/api/easy/char-clean", {"table": T, "apostrophe": True}),
            ("/api/easy/char-check", {"table": T}),
            ("/api/easy/state", {"table": "作業標準管理"}),
            ("/api/easy/retire", {}), ("/api/easy/retire", {}),
            ("/api/easy/state", {"table": "作業標準管理"}),
        ]
        for path, body in steps:
            self.both(path, body)
        self.same_db()
        # 保存したかんたん設定(設定ファイル)も同じ
        import sqlite3
        from contextlib import closing
        easy = []
        for kind in ("python", "rust"):
            with closing(sqlite3.connect(self.dbs[kind].parent / "DBビューア設定.sqlite3")) as c:
                easy.append([(r[1], r[2], r[3]) for r in c.execute('SELECT * FROM "かんたん設定" ORDER BY "表"')])
        self.assertEqual(easy[0], easy[1])

    def test_3_access_rows_and_password(self):
        me = "Xfa-Ngyinazawa"
        steps = [
            ("/api/easy/access/rows", {}),
            ("/api/easy/access/save", {"row": {"ログインID": me, "権限": "編集可"}}),
            ("/api/easy/access/unlock", {"password": "ちがう"}),
            ("/api/easy/access/unlock", {"password": "nisk", "extra": 1}),
            ("/api/easy/rights", {}),
            ("/api/easy/access/save", {"row": {"権限": "編集可"}}),
            ("/api/easy/access/save", {"row": {"ログインID": me}}),
            ("/api/easy/access/save", {"row": {"ログインID": "a\x01", "権限": "編集可"}}),
            ("/api/easy/access/save", {"row": {"ログインID": me, "権限": "編集可", "有効": "はい", "備考": " 自分 "}}),
            ("/api/easy/access/save", {"row": {"PC名": "nlm-ngy-240638", "権限": "閲覧のみ", "有効": "無効"}}),
            ("/api/easy/access/save", {"row": {"ログインID": "だれか", "権限": "特別", "有効": 0}}),
            ("/api/easy/access/rows", {}),
            ("/api/easy/access/save", {"row": {"管理番号": 1, "ログインID": me, "権限": "閲覧のみ"}, "seen": {"権限": "ちがう"}}),
            ("/api/easy/access/save", {"row": {"管理番号": "1", "ログインID": me, "権限": "閲覧のみ"}, "seen": {"権限": "編集可", "有効": 1}}),
            ("/api/easy/rights", {}),
            ("/api/easy/access/save", {"row": {"管理番号": 99, "ログインID": me, "権限": "編集可"}}),
            ("/api/easy/access/delete", {"no": "x"}), ("/api/easy/access/delete", {"no": 99}),
            ("/api/easy/access/delete", {"no": 2, "seen": {"有効": 1}}),
            ("/api/easy/access/delete", {"no": "2", "seen": {"有効": 0, "備考": None}}),
            ("/api/easy/access/save", {"row": {"管理番号": 1, "ログインID": me, "権限": "編集可", "有効": True}}),
            ("/api/easy/access/rows", {}),
            ("/api/easy/access/password", {"current": "x", "new": "abcd", "confirm": "abcd"}),
            ("/api/easy/access/password", {"current": "nisk", "new": "abc", "confirm": "abc"}),
            ("/api/easy/access/password", {"current": "nisk", "new": "abcd", "confirm": "abce"}),
            ("/api/easy/access/password", {"current": "nisk", "new": "nisk", "confirm": "nisk"}),
            ("/api/easy/access/password", {"current": "nisk", "new": "新しい鍵", "confirm": "新しい鍵"}),
            ("/api/easy/access/unlock", {"lock": True}),
            ("/api/easy/access/save", {"row": {"ログインID": me, "権限": "編集可"}}),
            ("/api/easy/access/unlock", {"password": "nisk"}),
            ("/api/easy/access/unlock", {"password": "新しい鍵"}),
            ("/api/easy/rights", {}),
            ("/api/easy/settings-file", {"path": "\"" + "無いフォルダ/x" + "\""}),
            ("/api/easy/settings-file", lambda srv: {"path": str(srv.dir / "別の設定")}),
            ("/api/easy/rights", {}),
            ("/api/easy/settings-file", lambda srv: {"path": f' "{srv.dir.parent / "DBビューア設定.sqlite3"}" '}),
            ("/api/easy/access/rows", {}),
            ("/api/easy/settings-file", {"path": ""}),
            ("/api/session", None),
        ]
        for path, body in steps:
            if path == "/api/session":
                self.both(path, None, method="GET")
            else:
                self.both(path, body)
        a, b = self.records(self.py), self.records(self.rs)
        for x, y in zip(a, b):
            self.assertEqual(x, y)
        self.assertEqual(len(a), len(b))
        # パスワードは記録に残さない
        text = json.dumps(b, ensure_ascii=False)
        self.assertNotIn("新しい鍵", text)
        self.assertNotIn("nisk", text)


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR3aViewOnlyTest(_TwinBase):
    RIGHTS = [("だれか", "", "編集可", 1, "")]

    def test_view_only(self):
        T = "値いろいろ"
        for kind in ("python", "rust"):
            _odd_values(self.dbs[kind])
        for path, body in (("/api/easy/rights", {}), ("/api/easy/state", {"table": T}),
                           ("/api/easy/columns", {"table": T, "rows": [{"name": "番号"}]}),
                           ("/api/easy/char-clean", {"table": T}), ("/api/easy/char-check", {"table": T}),
                           ("/api/easy/retire", {}), ("/api/easy/settings-file", {"path": ""}),
                           ("/api/easy/access/rows", {}), ("/api/login", {})):
            self.both(path, body)
        self._html = RustParityR3aTest._html.__get__(self)
        self._html("/login")
        self.same_db()


def _q(text: str) -> str:
    return urllib.parse.quote(text, safe="")


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR3bTest(_TwinBase):
    """設定画面・接続先・フォルダの参照・配布設定。"""

    def get_both(self, path):
        return self.both(path, None, method="GET")

    def test_1_state_page_and_lists(self):
        for kind in ("python", "rust"):
            ref = self.dbs[kind].parent / "参照用"
            (ref / "下のフォルダ").mkdir(parents=True)
            for name in ("a.sqlite3", "B.DB", "c.xlsx", "d.accdb", "e.txt", "f.mdb"):
                (ref / name).write_bytes(b"x")
        self.get_both("/api/settings/state")
        RustParityR3aTest._html(self, "/settings")
        self.get_both("/api/settings/db-files")
        self.get_both(lambda srv: "/api/settings/db-files?path=" + _q(str(srv.dir.parent)))
        self.get_both("/api/settings/db-files?path=" + _q("無いフォルダ"))
        self.get_both("/api/settings/db-choices")
        self.get_both("/api/settings/dbs")
        self.get_both("/api/fs/list")
        self.get_both(lambda srv: "/api/fs/list?path=" + _q(str(srv.dir.parent / "参照用")))
        self.get_both(lambda srv: "/api/fs/list?access=1&path=" + _q(str(srv.dir.parent / "参照用" / "a.sqlite3")))
        self.get_both(lambda srv: "/api/fs/list?path=" + _q(str(srv.dir / "local")))
        self.get_both(lambda srv: "/api/settings/db-files?path=" + _q(str(srv.dir.parent / "参照用")))
        self.get_both("/api/fs/list?path=" + _q("無い/ところ"))
        self.get_both("/api/fs/list?path=config")
        self.get_both("/api/dist/state")

    def test_2_save_and_connections(self):
        import shutil
        for kind in ("python", "rust"):
            side = self.dbs[kind].parent
            shutil.copy(self.dbs[kind], side / "二つめ.sqlite3")
            (side / "壊れ.sqlite3").write_bytes(b"not a database")
            (side / "空.db").write_bytes(b"")
            (side / "古い.accdb").write_bytes(b"x")
            (side / "メモ.txt").write_text("x", encoding="utf-8")
        steps = [
            ("/api/settings/save", {"export_format": "pdf"}),
            ("/api/settings/save", {"export_encoding": "sjis"}),
            ("/api/settings/save", {"log_keep_days": "abc"}), ("/api/settings/save", {"log_keep_days": 4000}),
            ("/api/settings/save", {"relogin_minutes": "x"}),
            ("/api/settings/save", {"export_format": "tsv", "export_encoding": "utf-8-sig", "access_log": 0,
                                    "log_keep_days": " 30 ", "relogin_minutes": "-5", "export_dir": " 出力先 ",
                                    "ref_dir": "参照", "accdb_source": None}),
            ("/api/settings/save", {"db_path": "無い.sqlite3"}),
            ("/api/settings/save", lambda srv: {"db_path": str(srv.dir.parent)}),
            ("/api/settings/save", lambda srv: {"db_path": str(srv.dir.parent / "古い.accdb")}),
            ("/api/settings/save", lambda srv: {"db_path": str(srv.dir.parent / "メモ.txt")}),
            ("/api/settings/save", lambda srv: {"db_path": str(srv.dir.parent / "壊れ.sqlite3")}),
            ("/api/settings/save", lambda srv: {"db_path": str(srv.dir.parent / "空.db")}),
            ("/api/settings/open-db", lambda srv: {"path": f' "{srv.dir.parent / "二つめ.sqlite3"}" '}),
            ("/api/settings/db-choices", None),
            ("/api/settings/db-files", None),
            ("/api/settings/dbs", None),
            ("/api/settings/db-clear", {}), ("/api/settings/db-clear", {}),
            ("/api/settings/state", None),
            ("/api/settings/open-db", lambda srv: {"path": str(self.dbs[srv.kind])}),
            ("/api/settings/db-forget", {"path": "無い"}),
            ("/api/settings/dbs/save", {"row": {"パス": ""}}),
            ("/api/settings/dbs/save", {"row": {"名前": "a/b", "パス": "C:\\どこか"}}),
            ("/api/settings/dbs/save", {"row": {"パス": "C:\\どこか"}}),
            ("/api/settings/dbs/save", {"row": {"名前": "三つめ", "パス": "\\\\srv\\共有", "備考": " メモ ", "参照フォルダ": "参照\x01"}}),
            ("/api/settings/dbs/save", {"row": {"名前": "三つめ", "パス": "\\\\srv\\共有", "備考": " メモ ", "参照フォルダ": "\"参照\""}}),
            ("/api/settings/dbs/save", {"row": {"パス": "\\\\srv\\共有\\三つめ.sqlite3"}}),
            ("/api/settings/dbs", None),
            ("/api/settings/dbs/save", {"row": {"管理番号": 99, "パス": "C:\\x.db"}}),
            ("/api/settings/dbs/save", {"row": {"管理番号": "3", "パス": "C:\\x.db"}, "seen": {"パス": "ちがう"}}),
            ("/api/settings/dbs/save", lambda srv: {"row": {"管理番号": 1, "名前": "本体", "パス": str(srv.dir.parent)},
                                                    "seen": {"パス": str(self.dbs[srv.kind])}}),
            ("/api/settings/dbs", None),
            ("/api/settings/state", None),
            ("/api/settings/dbs/delete", {"no": "x"}), ("/api/settings/dbs/delete", {"no": -1}),
            ("/api/settings/dbs/delete", {"no": 99}),
            ("/api/settings/dbs/delete", {"no": 3, "seen": {"名前": "ちがう"}}),
            ("/api/settings/dbs/delete", {"no": "3"}),
            ("/api/settings/db-forget", lambda srv: {"path": str(srv.dir.parent / "二つめ.sqlite3")}),
            ("/api/settings/db-choices", None),
            ("/api/settings/dbs", None),
            ("/api/settings/state", None),
        ]
        for path, body in steps:
            if body is None:
                self.get_both(path)
            else:
                self.both(path, body)
        RustParityR3aTest._html(self, "/settings")
        a, b = self.records(self.py), self.records(self.rs)
        self.assertGreater(len(a), 40)
        for x, y in zip(a, b):
            self.assertEqual(x, y)
        self.assertEqual(len(a), len(b))

    def test_3_distribution(self):
        steps = [
            ("/api/dist/export", {"items": "x"}), ("/api/dist/export", {"items": [1]}),
            ("/api/dist/export", {"items": ["db_path"]}),
            ("/api/dist/export", {"items": ["db_path"], "password": "ちがう"}),
            ("/api/dist/reapply", {"password": "nisk"}),
            ("/api/dist/export", {"items": ["知らない"], "password": "nisk"}),
            ("/api/dist/export", {"items": []}),
            ("/api/dist/export", {"items": ["accdb_target"]}),
            ("/api/dist/export", {"items": ["db_path", "settings_file", "access_log", "export_dir", "admin_password",
                                            "accdb_target"], "contents": True}),
            ("/api/dist/state", None),
            ("/api/settings/save", {"export_dir": "この PC で変えた"}),
            ("/api/dist/reapply", {}),
            ("/api/dist/state", None),
            ("/api/settings/state", None),
            ("/api/dist/export", {"items": ["db_path"]}),
            ("/api/dist/state", None),
            ("/api/dist/remove", {}),
            ("/api/dist/state", None),
            ("/api/dist/reapply", {}),
        ]
        files = []
        for path, body in steps:
            if body is None:
                self.get_both(path)
            else:
                self.both(path, body)
            if path == "/api/dist/state" and not files:
                for srv in (self.py, self.rs):
                    d = srv.dir / "dist"
                    got = {}
                    for f in sorted(d.iterdir()):
                        text = f.read_bytes().decode("utf-8")
                        text = _mask_dirs(srv, text)
                        text = re.sub(r"\d{4}/\d\d/\d\d \d\d:\d\d:\d\d", "<now>", text)
                        text = re.sub(r'"pbkdf2\$[^"]+"', '"<pw>"', text)
                        got[f.name] = text
                    files.append(got)
                if files[0] != files[1]:
                    import difflib
                    lines = []
                    for name in sorted(set(files[0]) | set(files[1])):
                        lines += difflib.unified_diff(files[0].get(name, "").splitlines(), files[1].get(name, "").splitlines(),
                                                      f"python/{name}", f"rust/{name}", lineterm="")
                    self.fail("配布設定のファイルが違います:\n" + "\n".join(lines[:80]))
                self.assertEqual(sorted(files[0]), ["はじめに読む.txt", "設定.json", "設定ファイル.json"])
                self.assertIn('"接続先": [', files[0]["設定ファイル.json"])
        a, b = self.records(self.py), self.records(self.rs)
        for x, y in zip(a, b):
            self.assertEqual(x, y)
        self.assertEqual(len(a), len(b))
        self.assertGreater(len(a), 20)
        self.assertNotIn("nisk", json.dumps(b, ensure_ascii=False))
        # この PC の設定(配布の記録)も同じ形
        cfgs = []
        for kind in ("python", "rust"):
            c = json.loads((self.dbs[kind].parent / "user_config.json").read_text(encoding="utf-8"))
            ap = c.get("distribution_applied", {})
            cfgs.append((sorted(c), sorted(ap), ap.get("fingerprint") is not None))
        self.assertEqual(cfgs[0], cfgs[1])

    def test_4_log_dir(self):
        self.both("/api/settings/save", {"log_dir": "/proc/書けない"})
        self.both("/api/settings/save", lambda srv: {"log_dir": str(srv.dir / "logs_b")})
        self.get_both("/api/settings/state")
        self.both("/api/settings/save", {"log_dir": ""})
        self.get_both("/api/settings/state")


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR3bViewOnlyTest(_TwinBase):
    RIGHTS = [("だれか", "", "編集可", 1, "")]

    def test_view_only(self):
        for path, body in (("/api/settings/db-choices", None), ("/api/settings/dbs", None),
                           ("/api/settings/dbs/save", {"row": {"パス": "C:\\x.db"}}),
                           ("/api/settings/dbs/delete", {"no": 1}),
                           ("/api/settings/db-forget", {"path": "x"}),
                           ("/api/settings/open-db", lambda srv: {"path": str(srv.dir.parent / "なし.sqlite3")}),
                           ("/api/settings/state", None)):
            if body is None:
                self.both(path, None, method="GET")
            else:
                self.both(path, body)
        RustParityR3aTest._html(self, "/settings")

# ----------------------------------------------------------------------
# R4a: ファイルを探す・開く・プレビュー(Office 以外)・場所の決まりを試す
# ----------------------------------------------------------------------
WORK_EASY = {
    "作業NO": {"click": "preview", "place": "資料/{値}"},
    "作業名": {"click": "open", "place": "資料/{作業NO}_{値}"},
    "資料": {"input": "file"},
    "URL": {"click": "open", "place": "https://example.com/q?x={値}"},
}
WORK_ROWS = [
    ("0-1-1", "ハンマーの取り扱い", "資料/0-1-1_ハンマーの取り扱い.pdf", "a b&c"),
    ("0-1-2", "全角名", "資料/メモ.txt", ""),
    ("0-1-3", "二か所", "資料/sjis.log", None),
    ("0-1-4_x", "似た名前", "資料/絵.gif", None),
    ("\ufeff0-1-5\u00a0", "見えない文字", "資料/readme.zip", None),
    ("9-9-9", "無い", "資料/無い.pdf", None),
    ("0-1-6", "拡張子なし", "資料/名前だけ", None),
]


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR4aTest(_TwinBase):
    @classmethod
    def _extra(cls, side, db):
        import sqlite3
        from contextlib import closing
        with closing(sqlite3.connect(db)) as c, c:
            c.execute("CREATE TABLE 作業 (作業NO TEXT, 作業名 TEXT, 資料 TEXT, URL TEXT)")
            c.executemany("INSERT INTO 作業 VALUES (?,?,?,?)", WORK_ROWS)
        d = side / "資料"
        files = {
            "0-1-1_ハンマーの取り扱い.pdf": b"%PDF-1.4 hammer",
            "０－１－２.pdf": b"%PDF-1.4 zenkaku",
            "メモ.txt": "\ufeffメモです\n二行目".encode("utf-8"),
            "sjis.log": "シフトJISの記録".encode("cp932"),
            "絵.gif": b"GIF89a\x01\x00",
            "readme.zip": b"PK",
            "名前だけ": b"x",
            "上/0-1-3.pdf": b"%PDF-1.4 up",
            "下/深い/0-1-3.pdf": b"%PDF-1.4 down",
            "0-1-3.txt": b"same folder text",
            "0-1-4 ハンマー.pdf": b"%PDF-1.4 near",
            "0-1-4-2.pdf": b"%PDF-1.4 other",
            "0-1-6_拡張子なし.pdf": b"%PDF-1.4 six",
            "~$0-1-6_拡張子なし.pdf": b"lock",
            ".隠し/0-1-1.pdf": b"%PDF-1.4 hidden",
        }
        for i, (name, data) in enumerate(sorted(files.items())):
            f = d / name
            f.parent.mkdir(parents=True, exist_ok=True)
            f.write_bytes(data)
            os.utime(f, (1_760_000_000 + i * 60, 1_760_000_000 + i * 60))
        return {(db, "作業"): WORK_EASY}

    def raw_both(self, path):
        """プレビュー(HTML・PDF・画像・テキスト)の答え: 状態・種類・中身(版ごとの場所は伏せる)。"""
        got = []
        for srv in (self.py, self.rs):
            p = path(srv) if callable(path) else path
            st, hd, b = srv.request(p)
            try:
                text = _mask_dirs(srv, b.decode("utf-8"))
            except UnicodeDecodeError:
                text = b
            got.append((st, hd.get("content-type"), hd.get("content-disposition"), hd.get("x-content-type-options"), text))
        self.assertEqual(got[0], got[1], path if not callable(path) else "(版ごとの場所)")
        return got[0]

    def test_1_check_open_preview(self):
        rowid = {r[0]: i + 1 for i, r in enumerate(WORK_ROWS)}
        T = "作業"
        steps = []
        for col, val in (("作業NO", "0-1-1"), ("作業NO", "0-1-2"), ("作業NO", "0-1-3"), ("作業NO", "0-1-4_x"),
                         ("作業NO", "0-1-5"), ("作業NO", "9-9-9"), ("作業NO", "無い値"), ("作業NO", "0-1-6"),
                         ("資料", "資料/0-1-1_ハンマーの取り扱い.pdf"), ("資料", "資料/readme.zip"), ("資料", "資料/名前だけ"),
                         ("資料", "資料/無い.pdf"), ("URL", "a b&c"), ("作業名", "ハンマーの取り扱い"), ("作業名", "拡張子なし"),
                         ("無い列", "x"), ("作業名", "")):
            rid = rowid.get(next((r[0] for r in WORK_ROWS if col in ("作業NO",) and r[0].strip("\ufeff\u00a0") == val), ""), None)
            steps.append({"table": T, "column": col, "value": val, "rowid": rid})
        for b in steps:
            self.both("/api/file/check", b)
            self.both("/api/file/check", {**b, "need": "open"})
            self.both("/api/file/open", b)
        # {作業NO} を使う列は行が要る
        self.both("/api/file/check", {"table": T, "column": "作業名", "value": "ハンマーの取り扱い", "rowid": 1})
        self.both("/api/file/check", {"table": T, "column": "作業名", "value": "ハンマーの取り扱い", "rowid": 2})
        self.both("/api/file/check", {"table": T, "column": "作業名", "value": "ハンマーの取り扱い", "rowid": 99})
        self.both("/api/file/check", {"table": T, "column": "作業名", "value": "ハンマーの取り扱い", "rowid": "x"})
        self.both("/api/file/check", {"table": T, "column": "作業NO", "value": 7})
        self.both("/api/file/check", {"table": T, "column": "作業NO", "value": "0-1-3", "pick": "上/0-1-3.pdf"})
        self.both("/api/file/check", {"table": T, "column": "作業NO", "value": "0-1-3", "pick": "どこにもない"})
        self.both("/api/file/open", {"table": T, "column": "作業名", "value": "ハンマーの取り扱い", "rowid": 1,
                                     "pick": "0-1-1_ハンマーの取り扱い.pdf"})
        for q in ("table=作業&column=資料&value=資料/0-1-1_ハンマーの取り扱い.pdf",
                  "table=作業&column=資料&value=資料/メモ.txt", "table=作業&column=資料&value=資料/sjis.log",
                  "table=作業&column=資料&value=資料/絵.gif", "table=作業&column=資料&value=資料/readme.zip",
                  "table=作業&column=資料&value=資料/名前だけ", "table=作業&column=資料&value=資料/無い.pdf",
                  "table=作業&column=作業NO&value=0-1-3", "table=作業&column=作業NO&value=0-1-3&pick=下/深い/0-1-3.pdf&go=1",
                  "table=作業&column=作業NO&value=0-1-4_x", "table=作業&column=作業NO&value=0-1-2",
                  "table=作業&column=URL&value=a b%26c", "table=作業&column=作業名&value=ハンマーの取り扱い&rowid=1",
                  "table=作業&column=作業名&value=ハンマーの取り扱い", "table=無い&column=x&value=y", "column=資料"):
            self.raw_both("/api/file/preview?" + "&".join(k + "=" + _q(v) for k, v in
                                                            (pair.split("=", 1) for pair in q.split("&"))))
        a, b = self.records(self.py), self.records(self.rs)
        self.assertGreater(len(a), 30)
        for x, y in zip(a, b):
            self.assertEqual(x, y)
        self.assertEqual(len(a), len(b))

    def test_2_try_place(self):
        T = "作業"
        for body in ({"table": T, "column": "作業NO", "place": "資料/{値}"},
                     {"table": T, "column": "作業NO", "place": "資料/{値}", "match": "text"},
                     {"table": T, "column": "作業NO", "place": " 資料/{値}* "},
                     {"table": T, "column": "作業名", "place": "資料/{作業NO}_{値}"},
                     {"table": T, "column": "作業名", "place": "資料/{作業NO}_*"},
                     {"table": T, "column": "作業名", "place": "資料/*"},
                     {"table": T, "column": "作業名", "place": "資料/*/{値}"},
                     {"table": T, "column": "作業名", "place": "資料/{無い列}"},
                     {"table": T, "column": "URL", "place": "https://example.com/{値}"},
                     {"table": T, "column": "作業名", "place": "/無い/フォルダ/{作業NO}"},
                     {"table": T, "column": "作業名", "place": "資料/無い段/{作業NO}"},
                     {"table": T, "column": "作業NO", "place": "javascript:{値}"},
                     {"table": T, "column": "無い", "place": "x"},
                     {"table": "空の表", "column": "x", "place": "{値}"}):
            self.both("/api/easy/try-place", body)


# ----------------------------------------------------------------------
# R4b: Excel・Word の中身を表と文にして見せる(Office に頼む道は、頼めない PC の断りと待つ画面まで)
# ----------------------------------------------------------------------
def _xlsx(path: Path, *, big: bool = False) -> None:
    import zipfile
    S = 'xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" ' \
        'xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"'
    rows1 = ('<row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c><c r="D1" t="inlineStr"><is><t>直に</t></is></c></row>'
             '<row r="2"><c r="A2"><v>120.5</v></c><c r="B2"><v>0.30000000000000004</v></c><c r="C2" s="1"><v>45000</v></c>'
             '<c r="D2" s="2"><v>45000.75</v></c><c r="E2" s="3"><v>0.5</v></c><c r="F2" t="b"><v>1</v></c></row>'
             '<row r="4"><c r="A4" t="str"><v>式の答え &lt;b&gt;</v></c><c r="B4" t="e"><v>#DIV/0!</v></c><c r="C4" s="4"><v>45001</v></c>'
             '<c r="D4"><v>1E+20</v></c><c t="s"><v>2</v></c><c><v>7</v></c></row><row r="6"/><row r="7"><c r="A7" t="s"><v>99</v></c></row>')
    if big:
        rows1 += "".join(f'<row r="{r}"><c r="A{r}"><v>{r}</v></c><c r="CZ{r}"><v>1</v></c><c r="CW{r}"><v>2</v></c></row>' for r in range(8, 2105))
    files = {
        "[Content_Types].xml": '<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>',
        "xl/workbook.xml": f'<?xml version="1.0" encoding="UTF-8"?><workbook {S}><workbookPr/><sheets>'
                           '<sheet name="一覧&amp;表" sheetId="1" r:id="rId1"/><sheet name="隠し" sheetId="2" state="hidden" r:id="rId2"/>'
                           '<sheet name="空" sheetId="3" r:id="rId3"/><sheet name="無い部品" sheetId="4" r:id="rId9"/></sheets></workbook>',
        "xl/_rels/workbook.xml.rels": '<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
                                      '<Relationship Id="rId1" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Target="/xl/worksheets/sheet2.xml"/>'
                                      '<Relationship Id="rId3" Target="worksheets/sheet3.xml"/></Relationships>',
        "xl/sharedStrings.xml": f'<sst {S}><si><t>番号</t></si><si><r><t>名</t></r><r><rPr><b/></rPr><t>前</t></r>'
                                '<rPh><t>ナマエ</t></rPh></si><si><t xml:space="preserve"> 前後 </t></si></sst>',
        "xl/styles.xml": f'<styleSheet {S}><numFmts><numFmt numFmtId="164" formatCode="yyyy/mm/dd"/>'
                         '<numFmt numFmtId="165" formatCode="&quot;y&quot;#,##0"/></numFmts><cellXfs><xf numFmtId="0"/>'
                         '<xf numFmtId="14"/><xf numFmtId="22"/><xf numFmtId="20"/><xf numFmtId="165"/><xf numFmtId="164"/></cellXfs></styleSheet>',
        "xl/worksheets/sheet1.xml": f'<worksheet {S}><sheetData>{rows1}</sheetData></worksheet>',
        "xl/worksheets/sheet2.xml": f'<worksheet {S}><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>',
        "xl/worksheets/sheet3.xml": f'<worksheet {S}><sheetData><row r="1"><c r="A1" t="s"><v>x</v></c></row></sheetData></worksheet>',
    }
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for k, v in files.items():
            z.writestr(k, v)


def _docx(path: Path) -> None:
    import zipfile
    W = 'xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"'
    body = ('<w:p><w:pPr><w:pStyle w:val="Title"/></w:pPr><w:r><w:t>表題 &amp; &lt;x&gt;</w:t></w:r></w:p>'
            '<w:p><w:pPr><w:pStyle w:val="Heading2"/></w:pPr><w:r><w:t>見出し二</w:t></w:r></w:p>'
            '<w:p><w:pPr><w:pStyle w:val="見出し ７"/></w:pPr><w:r><w:t>全角の見出し</w:t></w:r></w:p>'
            '<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>太字だけ</w:t></w:r><w:r><w:t> </w:t></w:r></w:p>'
            '<w:p><w:r><w:t>一行目</w:t><w:br/><w:t>二行目</w:t><w:tab/><w:t>タブの後</w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>一部太字</w:t></w:r></w:p>'
            '<w:p/><w:p><w:r><w:t>   </w:t></w:r></w:p>'
            '<w:tbl><w:tr><w:tc><w:p><w:r><w:t>左</w:t></w:r></w:p><w:p><w:r><w:t>二段</w:t></w:r></w:p></w:tc>'
            '<w:tc><w:p><w:r><w:t>右 &lt;</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:tc></w:tc></w:tr></w:tbl>'
            '<w:p><w:r><w:drawing/><w:t>図のそば</w:t></w:r></w:p><w:sectPr/>')
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("word/document.xml", f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document {W}><w:body>{body}</w:body></w:document>')


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR4bTest(_TwinBase):
    NAMES = ["表.xlsx", "大きい.xlsm", "文書.docx", "壊れ.xlsx", "空の箱.docx", "古い.xls", "古い.doc", "マクロ.docm"]

    @classmethod
    def _extra(cls, side, db):
        import sqlite3
        import zipfile
        from contextlib import closing
        d = side / "資料"
        d.mkdir()
        _xlsx(d / "表.xlsx")
        _xlsx(d / "大きい.xlsm", big=True)
        _docx(d / "文書.docx")
        (d / "壊れ.xlsx").write_bytes(b"PK\x03\x04 broken")
        with zipfile.ZipFile(d / "空の箱.docx", "w") as z:
            z.writestr("x.txt", "x")
        for n in ("古い.xls", "古い.doc", "マクロ.docm"):
            (d / n).write_bytes(b"\xd0\xcf\x11\xe0 old")
        with closing(sqlite3.connect(db)) as c, c:
            c.execute("CREATE TABLE 資料表 (資料 TEXT)")
            c.executemany("INSERT INTO 資料表 VALUES (?)", [("資料/" + n,) for n in cls.NAMES])
        return {(db, "資料表"): {"資料": {"input": "file"}}}

    def test_assets_match_python(self):
        """Rust に埋め込んだプレビューの型紙が、いまの Python の `_page`・`TAB_SCRIPT` から作ったものと同じ。"""
        sys.path.insert(0, str(ROOT))
        from dbviewer import office_preview as op

        class P:
            name = "@@NAME@@"
            parent = "@@PARENT@@"
        html = op._page(P(), "@@KIND@@", "@@INNER@@", script="@@SCRIPT@@")
        html = html.replace('<body class="">', '<body class="@@BODYCLASS@@">')
        html = html.replace("プレビュー(中身だけ。書式・図は出しません)", "@@MODE@@").replace("<script>@@SCRIPT@@</script>", "@@SCRIPTTAG@@")
        msg = "rs/assets/office_page.html・office_tabs.js を作り直してください(Python のプレビューの型紙が変わった)"
        self.assertEqual(html, (ROOT / "rs" / "assets" / "office_page.html").read_text(encoding="utf-8"), msg)
        self.assertEqual(op.TAB_SCRIPT, (ROOT / "rs" / "assets" / "office_tabs.js").read_text(encoding="utf-8"), msg)

    def test_previews(self):
        for n in self.NAMES:
            for extra in ("", "&go=1&sheet=0") if n.endswith((".xls", ".doc", ".docm")) and os.name != "nt" else ("",):
                q = "table=" + _q("資料表") + "&column=" + _q("資料") + "&value=" + _q("資料/" + n) + extra
                got = RustParityR4aTest.raw_both(self, "/api/file/preview?" + q)
                if n == "表.xlsx":
                    self.assertEqual(got[0], 200)
                    self.assertIn("一覧&amp;表", got[4])
                    self.assertIn("2023/03/15 18:00", got[4])
                    self.assertIn("隠しシート 1 枚は出していません", got[4])
                if n == "文書.docx":
                    self.assertIn("<h2>表題 &amp; &lt;x&gt;</h2>", got[4])
                if n == "大きい.xlsm":
                    self.assertIn("2,000 行 × 100 列まで", got[4])
        a, b = self.records(self.py), self.records(self.rs)
        # 表.xlsx・大きい.xlsm・文書.docx の 3 つはどの PC でも出せる(Windows では残りが待つ画面になり、記録は残さない)
        self.assertGreaterEqual(len([r for r in a if r.get("ev") == "file.preview"]), 3)
        for x, y in zip(a, b):
            self.assertEqual(x, y)
        self.assertEqual(len(a), len(b))


# ----------------------------------------------------------------------
# R5a: 出力(CSV・TSV・xlsx)と印刷
# ----------------------------------------------------------------------
@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR5aTest(_TwinBase):
    COLS = ["番号", "名前", "数", "日付", "メモ"]
    ROWS = [["1", "ﾊﾝﾏｰ", "120.5", "2026/10/15", "a,b"],
            ["007", "全角１２３", "0.1", "", "改\n行"],
            ["2", "¥−～①ⅰ😀髙", "1e3", None, "\"引用\""],
            [3, "  ", "12345678901234567", "x", "\t"],
            [4.5, True, "-0", "inf", "\x01制御"],
            ["", "短い"], []]

    def test_assets_match_python(self):
        """Rust に埋め込んだ cp932 の表と印刷の型紙が、いまの Python から作ったものと同じ。"""
        import runpy
        import shutil
        tmp = Path(self._tmp.name) / "gen"
        (tmp / "rs" / "assets").mkdir(parents=True)
        gen = ROOT / "rs" / "assets" / "gen_r5.py"
        cwd = os.getcwd()
        try:
            os.chdir(tmp)
            sys.path.insert(0, str(ROOT))
            runpy.run_path(str(gen), run_name="__main__")
        finally:
            os.chdir(cwd)
        for name in ("cp932_encode.bin", "cp932_decode.bin", "print_page.html", "print_report.css", "print_view.css"):
            self.assertEqual((tmp / "rs" / "assets" / name).read_bytes(), (ROOT / "rs" / "assets" / name).read_bytes().replace(b"\r\n", b"\n")
                             if not name.endswith(".bin") else (ROOT / "rs" / "assets" / name).read_bytes(),
                             f"rs/assets/{name} を作り直してください(python rs/assets/gen_r5.py)")
        shutil.rmtree(tmp)

    def get_both(self, path):
        return self.both(path, None, method="GET")

    def files_of(self, srv, path):
        import zipfile
        p = Path(path)
        if p.suffix == ".xlsx":
            with zipfile.ZipFile(p) as z:
                return [(i.filename, i.compress_type, z.read(i.filename)) for i in z.infolist()]
        return p.read_bytes()

    def export_both(self, body):
        got = []
        for srv in (self.py, self.rs):
            st, _, b = srv.get("/api/export", method="POST", body=body)
            files = self.files_of(srv, b["path"]) if st == 200 else None
            got.append((st, self._norm(srv, b), files))
        self.assertEqual(got[0][:2], got[1][:2], body)
        self.assertEqual(got[0][2], got[1][2], body)
        return got[0]

    def test_1_export(self):
        self.get_both("/api/export/settings")
        C, R = self.COLS, self.ROWS
        for body in ({}, {"columns": [], "rows": R}, {"columns": "x", "rows": R}, {"columns": C, "rows": []},
                     {"columns": C, "rows": "x"}):
            self.both("/api/export", body)
        for i, (fmt, enc) in enumerate((("csv", "cp932"), ("csv", "utf-8-sig"), ("tsv", "cp932"), ("txt", "utf-8-sig"),
                                         ("xlsx", "cp932"), ("CSV", "知らない"), ("", ""), ("pdf", "cp932"))):
            self.export_both({"columns": C, "rows": R, "name": f"出力{i}", "format": fmt, "encoding": enc})
        self.export_both({"columns": C, "rows": R, "name": "出力0", "format": "csv"})        # 同じ名前 → _2
        self.export_both({"columns": C, "rows": R, "name": " a/b:c*?.. ", "format": "xlsx"})
        self.export_both({"columns": ["só", 1, None], "rows": [["x"], [""]], "name": "列が変", "format": "xlsx"})
        self.export_both({"columns": [""], "rows": [[""], ["a"]], "name": "一列", "format": "csv"})
        got = self.export_both({"columns": C, "rows": R[:1], "format": "csv"})                   # 名前は今の時刻
        self.assertRegex(got[1]["path"], r"<stamp>\.csv$")
        self.both("/api/settings/save", {"export_format": "tsv", "export_encoding": "utf-8-sig", "export_dir": "出力先2"})
        self.get_both("/api/export/settings")
        self.export_both({"columns": C, "rows": R, "name": "設定どおり"})
        if os.name != "nt":
            self.both("/api/export/open", {})
        a, b = self.records(self.py), self.records(self.rs)
        self.assertGreaterEqual(len([r for r in a if r.get("ev") == "export"]), 10)
        for x, y in zip(a, b):
            self.assertEqual(x, y)
        self.assertEqual(len(a), len(b))

    def test_2_print(self):
        C, R = self.COLS, self.ROWS
        wide = ["列" + str(i) * 30 for i in range(12)]
        for body in ({}, {"columns": C, "rows": []}, {"columns": C, "rows": R},
                     {"title": "<題>&", "note": "注 \"x\"", "columns": C, "rows": R, "numeric": [0, 1, "", "a", None]},
                     {"columns": wide, "rows": [["長い値" * 20] * 12] * 3, "numeric": "ab"},
                     {"columns": C, "rows": [["x"]] * 20001}):
            got = []
            for srv in (self.py, self.rs):
                st, _, b = srv.get("/api/print", method="POST", body=body)
                html = None
                if st == 200:
                    pst, phd, praw = srv.request(b["preview"])
                    html = (pst, phd.get("content-type"), praw.decode("utf-8"))
                    b = {**b, "preview": re.sub(r"id=[0-9a-f]{32}$", "id=<id>", b["preview"])}
                got.append((st, b, html))
            self.assertEqual(got[0], got[1], str(body)[:200])
        for srv in (self.py, self.rs):
            st, hd, b = srv.request("/report/preview?id=nai")
            self.assertEqual((st, hd.get("content-type"), b.decode()), (404, "text/plain; charset=utf-8", "この印刷用の画面はもうありません。一覧から作り直してください。"))


# ----------------------------------------------------------------------
# R5b: 帳票(REPORT ほか)と一覧 SQL(CODESQL)・DB の関数(FORMAT・VBADATE)
# ----------------------------------------------------------------------
@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR5bTest(_TwinBase):
    def sql_both(self, *stmts):
        import sqlite3
        from contextlib import closing
        for kind in ("python", "rust"):
            with closing(sqlite3.connect(self.dbs[kind])) as c, c:
                for st in stmts:
                    c.execute(*st) if isinstance(st, tuple) else c.execute(st)

    def report_both(self, body):
        got = []
        for srv in (self.py, self.rs):
            st, _, b = srv.get("/api/report/run", method="POST", body=body)
            html = None
            if st == 200:
                pst, phd, praw = srv.request(b["preview"])
                html = (pst, phd.get("content-type"), praw.decode("utf-8"))
                b = {**b, "preview": re.sub(r"id=[0-9a-f]{32}$", "id=<id>", b["preview"])}
            got.append((st, b, html))
        if got[0] != got[1]:
            import difflib
            a = got[0][2][2].splitlines() if got[0][2] else [repr(got[0][:2])]
            c = got[1][2][2].splitlines() if got[1][2] else [repr(got[1][:2])]
            self.fail(f"{body} の帳票が違います:\n" + "\n".join(list(difflib.unified_diff(a, c, "python", "rust", lineterm=""))[:40]))
        return got[0]

    def set_report(self, text):
        self.sql_both(("UPDATE 全般設定 SET 設定内容 = ? WHERE 項目名 = '帳票'", (text,)))

    def test_1_report(self):
        import sqlite3
        from contextlib import closing
        with closing(sqlite3.connect(self.dbs["python"])) as c:
            keys = [r[0] for r in c.execute("SELECT 管理番号 FROM 作業標準管理 ORDER BY rowid LIMIT 40")]
            rowids = [r[0] for r in c.execute("SELECT rowid FROM 作業標準管理 ORDER BY rowid DESC LIMIT 30")]
        got = self.report_both({})
        self.assertEqual(got[0], 200)
        self.assertIn("GrandTotal", got[2][2])
        self.assertIn("小計", got[2][2])
        self.report_both({"keys": keys})
        self.report_both({"keys": [str(k) for k in keys[:5]] + [True, None, 1.5]})
        self.report_both({"keys": rowids + ["x", None, True, "3"], "by": "rowid"})
        self.report_both({"keys": []})
        self.report_both({"keys": "x"})
        for bad in ("", "REPORT", "a/b/c", "a/b/c/NAI", "/x/y/REPORT/余り"):
            self.set_report(bad)
            self.report_both({})
        # 結合・金額・追加表示・ソート・初期フィルタ(日付の比較は VBADATE)
        self.sql_both("CREATE TABLE 区分マスタ (区分 TEXT, 区分名 TEXT)",
                      "INSERT INTO 区分マスタ SELECT DISTINCT 区分, '名:' || 区分 FROM 作業標準管理",
                      "UPDATE 作業標準管理_設定 SET マスタ結合 = '区分マスタ/区分/区分名' WHERE 項目名 = '区分'",
                      "UPDATE 作業標準管理_設定 SET 表示 = '金額' WHERE 項目名 IN ('A', 'RA')",
                      "UPDATE 作業標準管理_設定 SET 追加表示 = '[作業名]/[Ⅰ]*1000.5/千倍/金額' WHERE 項目名 = '作業名'",
                      "UPDATE 作業標準管理_設定 SET ソート = 'DESC' WHERE 項目名 = '作業NO'",
                      "UPDATE 作業標準管理 SET A = '1234.5' WHERE rowid % 3 = 0",
                      "UPDATE 作業標準管理 SET RA = CASE rowid % 4 WHEN 0 THEN '1234.5' WHEN 1 THEN '-2.5' WHEN 2 THEN 'あ' ELSE 99999.5 END",
                      ("UPDATE 全般設定 SET 設定内容 = ? WHERE 項目名 = '初期フィルタ'", ("[更新日] >= #2020/1/1# OR [更新日] IS NULL",)))
        self.set_report("/出力原紙.xlsx/作業標準/REPORT")
        self.report_both({})                       # 初期フィルタに / がある → 列/演算子/値 として読まれて壊れた SQL(VBA の癖)
        self.sql_both(("UPDATE 全般設定 SET 設定内容 = ? WHERE 項目名 = '初期フィルタ'", ("[更新日] >= #2020-1-1# OR [更新日] < #2000-1-1 0:00#",)))
        got = self.report_both({})
        self.assertEqual(got[0], 200)
        self.assertIn("1,235", got[2][2])
        self.sql_both(("UPDATE 全般設定 SET 設定内容 = ? WHERE 項目名 = '初期フィルタ'", ("区分/<>/ない",)))
        self.report_both({})
        self.sql_both(("UPDATE 全般設定 SET 設定内容 = ? WHERE 項目名 = '初期フィルタ'", ("[無い列] = 1",)))
        self.report_both({})
        self.sql_both(("UPDATE 全般設定 SET 設定内容 = ? WHERE 項目名 = '初期フィルタ'", ("作業NO/=/存在しない",)))
        self.report_both({})
        def mask(recs):                     # 印刷用の画面の番号は乱数なので伏せる
            return [json.loads(re.sub(r"id=[0-9a-f]{32}", "id=<id>", json.dumps(r, ensure_ascii=False))) for r in recs]
        a, b = mask(self.records(self.py)), mask(self.records(self.rs))
        self.assertGreaterEqual(len([r for r in a if r.get("ev") == "report"]), 5)
        for x, y in zip(a, b):
            self.assertEqual(x, y)
        self.assertEqual(len(a), len(b))

    def test_2_other_reports(self):
        self.sql_both(*[f"ALTER TABLE 作業標準管理 ADD COLUMN {c} TEXT" for c in
                        ("日付", "使用内容", "差", "残高", "担当者", "整理番号", "金種増減", "最新版", "規定名称", "使用フラグ",
                         "制定日", "R1", "R2", "R12")],
                      "UPDATE 作業標準管理 SET 日付 = '2024/' || ((rowid % 12) + 1) || '/5', 使用内容 = '内容' || rowid, "
                      "差 = CASE WHEN rowid % 4 = 0 THEN '1,200' ELSE rowid * 10 END, 残高 = 1000 - rowid, 担当者 = 'ﾀﾅｶ', "
                      "整理番号 = rowid, 金種増減 = '0,' || (rowid % 3) || ',1,0,2,0,0,0,1,5', 最新版 = 'R' || (rowid % 4), "
                      "規定名称 = '規定' || rowid, R1 = '初版', R12 = 'x'",
                      "UPDATE 作業標準管理 SET 日付 = 'だめ' WHERE rowid % 7 = 0")
        for text in ("x/y/z/SUITOUREPORT", "x/y/z/DAITYOREPORT", "x/y/z/DAITYOREPORT/3", "x/y/z/DAITYOREPORT/-8",
                     "x/y/z/DAITYOREPORT/abc", "x/y/z/GIKAKUREPORT"):
            self.set_report(text)
            self.report_both({})
            self.report_both({"keys": ["1", "2", "3"]})


# ----------------------------------------------------------------------
# R6a: 表を持ってくる・入れ替える(取り込み元を読む部品・Access の変換部品)
# ----------------------------------------------------------------------
def _bring_source(path: Path, *, cp932: bool = False) -> None:
    """持ってくる元の .sqlite3(新しい表・もうある表・列が消えた表・ID・文字化け・索引・内部の表)。"""
    import sqlite3
    from contextlib import closing
    with closing(sqlite3.connect(path)) as c, c:
        if cp932:
            c.execute("CREATE TABLE 品目 (コード TEXT, 名前 TEXT)")
            for i, name in enumerate(("上蓋", "梱包保護材", "ﾊﾝﾏｰ", "①番", "髙橋")):
                c.execute("INSERT INTO 品目 VALUES (?, CAST(? AS TEXT))", (f"A{i}", name.encode("cp932")))
            c.execute("INSERT INTO 品目 VALUES ('壊れ', CAST(x'82a0ff' AS TEXT))")
            return
        c.execute("CREATE TABLE 新しい表 (番号 INTEGER PRIMARY KEY, 名前 TEXT, 数 REAL, 塊 BLOB, 日付)")
        c.executemany("INSERT INTO 新しい表 VALUES (?,?,?,?,?)",
                      [(1, "上蓋", 1.5, b"\x00\x01", "2024/1/2"), (2, None, None, None, None), (3, "全角１２３", -2.0, b"", 7)])
        c.execute("CREATE INDEX ix_新しい表_名前 ON 新しい表 (名前)")
        c.execute("CREATE TABLE 二つめ (a TEXT, b TEXT)")
        c.execute("INSERT INTO 二つめ VALUES ('x', 'y')")
        c.execute("CREATE TABLE 化けた表 (名前 TEXT)")
        c.execute("INSERT INTO 化けた表 VALUES ('ab\ufffdc'), ('ok')")
        c.execute("CREATE TABLE MSysObjects (x TEXT)")
        c.execute("CREATE TABLE タイプ (タイプ TEXT, 名前 TEXT, 足した列 INTEGER)")
        c.executemany("INSERT INTO タイプ VALUES (?,?,?)", [("新1", "名1", 1), ("新2", "名2", 2)])
        c.execute("CREATE TABLE フィルタ_設定 (項目名 TEXT)")
        c.execute("INSERT INTO フィルタ_設定 VALUES ('作り直す')")
        c.execute("CREATE INDEX ix_設定 ON フィルタ_設定 (項目名)")
        c.execute("CREATE TABLE ID (ID TEXT, PASS TEXT)")
        c.execute("CREATE TABLE 作業標準管理 (管理番号 INTEGER)")
        c.execute("CREATE TABLE ツールで足した表 (表 TEXT)")


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR6aTest(_TwinBase):
    @classmethod
    def _extra(cls, side, db):
        _bring_source(side / "持ってくる元.sqlite3")
        _bring_source(side / "CP932の元.sqlite3", cp932=True)
        (side / "中身が別.db").write_bytes(b"not sqlite at all")
        (side / "偽物.accdb").write_bytes(b"\x00\x01\x00\x00Standard ACE DB")
        import sqlite3
        from contextlib import closing
        with closing(sqlite3.connect(db)) as c, c:          # 試験用の DB の列の足りない記録の表は外す(本物は持ってくるときに作る)
            c.execute("DROP TABLE ツールで足した表")
        return {}

    def diag_of(self, srv):
        out = []
        for f in sorted((srv.dir / "logs" / "dbviewer").glob("*取り込み診断*.log")):
            out.append(re.sub(r"^\d\d:\d\d:\d\d ", "<t> ", f.read_text(encoding="utf-8"), flags=re.M))
        return [_STAMP.sub("<stamp>", _mask_dirs(srv, t)) for t in out]

    def upload_both(self, name, data, field="file"):
        import uuid as _uuid
        got = []
        for srv in (self.py, self.rs):
            b = _uuid.uuid4().hex
            body = (f"--{b}\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"{name}\"\r\n"
                    "Content-Type: application/octet-stream\r\n\r\n").encode("utf-8") + data + f"\r\n--{b}--\r\n".encode()
            req = urllib.request.Request(srv.base + "/api/settings/table-bring/upload", data=body, method="POST",
                                         headers={"X-Tool-Token": srv.token, "Content-Type": f"multipart/form-data; boundary={b}"})
            try:
                with _LOCAL.open(req, timeout=20) as res:
                    st, raw = res.status, res.read()
            except urllib.error.HTTPError as e:
                st, raw = e.code, e.read()
            got.append((st, self._norm(srv, json.loads(raw.decode("utf-8")))))
        self.assertEqual(got[0], got[1], name)
        return got[0]

    def test_1_plan_bring_refresh(self):
        src = lambda name: (lambda srv: "/api/settings/table-bring/plan?path=" + _q(str(srv.dir.parent / name)))
        body = lambda name, tables: (lambda srv: {"path": str(srv.dir.parent / name), "tables": tables})
        self.get_both("/api/settings/table-bring/plan")
        self.get_both("/api/settings/table-bring/plan?path=" + _q("/無い/場所.sqlite3"))
        for name in ("持ってくる元.sqlite3", "CP932の元.sqlite3", "中身が別.db", "作業標準管理システム.sqlite3"):
            self.get_both(src(name))
        if os.name != "nt":
            self.get_both(src("偽物.accdb"))
        S = "持ってくる元.sqlite3"
        for b in ({}, {"tables": "x"}, {"path": None, "tables": []}, body(S, []), body(S, [""]), body(S, ["MSysObjects"]),
                  body(S, ["無い表"]), body(S, ["タイプ"]), body("無い.sqlite3", ["x"]), body("作業標準管理システム.sqlite3", ["x"])):
            self.both("/api/settings/table-bring", b)
        self.both("/api/settings/table-bring", body(S, ["新しい表", "二つめ", "新しい表", "化けた表"]))
        self.both("/api/settings/table-bring", body("CP932の元.sqlite3", ["品目"]))
        self.get_both(src(S))
        for b in ({"tables": None}, body(S, []), body(S, ["無い表", "作業標準管理", "ID", "ツールで足した表", "化けた表"]),
                  body(S, ["新しい表"])):
            self.both("/api/settings/table-refresh", b)
        self.both("/api/settings/table-refresh", body(S, ["タイプ", "フィルタ_設定", "タイプ"]))
        self.both("/api/settings/table-refresh", body(S, ["TAIPU"]))
        self.get_both(src(S))
        def dump(kind):                     # 作り直す前の表の名前・足した日時は版ごとに秒がずれる
            text = json.dumps(_dump_db(self.dbs[kind]), ensure_ascii=False, default=lambda b: b.hex())
            text = re.sub(r"\d{4}/\d\d/\d\d \d\d:\d\d:\d\d", "<now>", _STAMP.sub("<stamp>", text))
            return _mask_dirs(self.py if kind == "python" else self.rs, text)
        self.assertEqual(dump("python"), dump("rust"))
        names = [n for n, _sql, _rows in _dump_db(self.dbs["python"])]
        self.assertIn("新しい表", names)
        self.assertIn("品目", names)
        self.assertTrue(any(n.startswith("フィルタ_設定_作り直す前_") for n in names))
        dp, dr = self.diag_of(self.py), self.diag_of(self.rs)
        self.assertEqual(dp, dr)
        self.assertIn("持ってきた: 新しい表", dp[0])
        a, b = self.records(self.py), self.records(self.rs)
        self.assertGreaterEqual(len([r for r in a if r.get("ev") in ("table.bring", "table.refresh")]), 10)
        for x, y in zip(a, b):
            self.assertEqual(x, y)
        self.assertEqual(len(a), len(b))

    def test_2_upload(self):
        self.upload_both("../../外へ.sqlite3", (Path(self.dbs["python"]).parent / "持ってくる元.sqlite3").read_bytes())
        self.upload_both("C:\\x\\y\\ドロップ.db", b"SQLite format 3\x00 small")
        self.upload_both("だめ.txt", b"x")
        self.upload_both("x.sqlite3", b"x", field="other")
        self.upload_both("", b"x")
        self.both("/api/settings/table-bring/upload", {"x": 1})
        for srv in (self.py, self.rs):
            # 引用符の中の \x は x に戻る(werkzeug と同じ)。Windows では頭のドライブ C: も外れる。
            # ふつうのブラウザはファイル名だけを送る
            name = "xyドロップ.db" if os.name == "nt" else "C:xyドロップ.db"
            self.assertEqual((srv.dir / "local" / "work" / "表を持ってくる" / name).read_bytes(), b"SQLite format 3\x00 small")

    def get_both(self, path):
        return self.both(path, None, method="GET")


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR6aImporterTest(unittest.TestCase):
    """Access の変換部品(TSV → .sqlite3)が Python と同じファイルを作る。"""

    def test_tsv_to_sqlite(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            plain = tmp / "plain"                            # エスケープ無しの TSV(試験用の形)
            plain.mkdir()
            (plain / "表A.tsv").write_text("管理番号\t名前\t数\n1\t上蓋\t1.5\n2\t\t\n1\t重複\tx\n\n", encoding="utf-8")
            (plain / "表B.tsv").write_bytes("コード\t値\nA\tｱｲ\r\nB\t\"q\"\n".encode("cp932"))
            (plain / "空.tsv").write_text("", encoding="utf-8")
            esc = tmp / "esc"                                # bridge.vbs の出力の形(_schema.tsv と \t \n \N)
            esc.mkdir()
            (esc / "_schema.tsv").write_text("型\t管理番号\t3\t4\n型\t金額\t6\n型\t日付\t7\n型\t済\t11\n型\t絵\t205\n型\t文\t202\t50\n型\t壊れ\tx\n",
                                             encoding="utf-8")
            (esc / "型.tsv").write_bytes("\ufeff管理番号\t金額\t日付\t済\t絵\t文\t壊れ\n1\t12.5\t2024/01/02\t-1\t\\N\ta\\tb\\nc\\\\d\t\\N\n"
                                         "2\t2502.5\t\t0\tabc\t\\N\t7\n3\t\t\t\t\t\t\n".encode("utf-8"))
            for src in (plain, esc, ROOT / "tests" / "fixtures" / "realdata"):
                outs = []
                for kind in ("python", "rust"):
                    dst = tmp / f"{src.name}_{kind}.sqlite3"
                    cmd = ([sys.executable, "-m", "dbviewer.accdb_bridge.importer", str(src), str(dst)] if kind == "python"
                           else [str(rust_bin()), "import-accdb", str(src), str(dst)])
                    p = subprocess.run(cmd, cwd=ROOT, capture_output=True, timeout=300)
                    self.assertEqual(p.returncode, 0, p.stderr.decode("utf-8", "replace"))
                    lines = [l for l in p.stdout.decode("utf-8").splitlines() if l.startswith("!") or "表 /" in l]
                    outs.append((lines, _dump_db(dst)))
                    (Path(str(dst) + ".bak")).unlink(missing_ok=True)
                self.assertEqual(outs[0], outs[1], src.name)


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR6aViewOnlyTest(_TwinBase):
    RIGHTS = [("だれか", "", "編集可", 1, "")]

    def test_view_only(self):
        self.both("/api/settings/table-bring", lambda srv: {"path": str(srv.dir.parent / "x.sqlite3"), "tables": ["a"]})
        self.both("/api/settings/table-refresh", {"tables": ["a"]})


# ----------------------------------------------------------------------
# R6b: 長時間処理(/api/jobs・中断に倒す)と Access 取り込みの始め方
# ----------------------------------------------------------------------
@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR6bTest(_TwinBase):
    @classmethod
    def _extra(cls, side, db):
        kind = side.name.split("_")[0]
        cache = side / kind / "local" / "cache"
        cache.mkdir(parents=True)
        step = {"label": "表A を書き込み中", "started_at": 1766000001.5, "finished_at": 0.0, "ok": True}
        done = {"id": "aaaaaaaaaaaa", "kind": "accdb_import", "label": "Access → .sqlite3 変換", "state": "done", "pct": 100,
                "message": "", "started_at": 1766000000.0, "finished_at": 1766000009.25, "ok": True, "summary": "2 表 / 10 行",
                "error": "", "steps": [{**step, "label": "Access を読み取り中(cscript)", "finished_at": 1766000002.0},
                                       {**step, "finished_at": 1766000009.0}, {**step, "label": "本体ファイルを差し替え中",
                                                                                "started_at": 1766000009.0, "finished_at": 1766000009.25}]}
        running = {**done, "id": "bbbbbbbbbbbb", "state": "running", "pct": 40, "message": "表A を書き込み中", "finished_at": 0.0,
                   "ok": False, "summary": "", "steps": [{**step, "label": "x", "finished_at": 1766000001.5, "ok": False}, step]}
        (cache / "jobs.json").write_text(json.dumps({"running": running, "recent": [done, {"id": 1}]}, ensure_ascii=False),
                                         encoding="utf-8")
        (side / "偽物.accdb").write_bytes(b"\x00\x01 not access")
        (side / "ただの.txt").write_text("x", encoding="utf-8")
        (side / "出力先").mkdir()
        return {}

    def jobs_both(self):
        def mask(v):
            text = json.dumps(v, ensure_ascii=False)
            text = re.sub(r'"elapsed_sec": [0-9.]+', '"elapsed_sec": "<s>"', text)
            text = re.sub(r'"id": "[0-9a-f]{12}"', '"id": "<id>"', text)
            text = re.sub(r"id=[0-9a-f]{12}", "id=<id>", text)
            return json.loads(text)
        got = []
        for srv in (self.py, self.rs):
            st, _, b = srv.get("/api/jobs")
            got.append((st, mask(self._norm(srv, b))))
        self.assertEqual(got[0], got[1])
        return got[0][1]

    def test_jobs_and_import(self):
        import time
        j = self.jobs_both()
        self.assertEqual([x["state"] for x in j["recent"]][:2], ["interrupted", "done"])
        self.assertEqual(j["recent"][0]["error"], "アプリが終了したため、途中で止まっています")
        for body in ({}, {"accdb_source": "  "}, {"accdb_source": "無い.accdb"},
                     lambda srv: {"accdb_source": str(srv.dir.parent / "ただの.txt")},
                     lambda srv: {"accdb_source": str(srv.dir.parent / "偽物.accdb"), "accdb_target": str(srv.dir.parent / "無い/x.sqlite3")}):
            self.both("/api/settings/accdb-import", body)
        self.get_both("/api/settings/state")                      # 元の場所は覚えた
        if os.name != "nt":                                       # Windows では cscript が本当に動くので、始めるところは試さない
            for target in ("出力先", "出力先/名前.txt", ""):
                got = []
                for srv in (self.py, self.rs):
                    st, _, b = srv.get("/api/settings/accdb-import", method="POST",
                                       body={"accdb_source": str(srv.dir.parent / "偽物.accdb"),
                                             "accdb_target": str(srv.dir.parent / target) if target else ""})
                    b = json.loads(re.sub(r'"(id|elapsed_sec)": ("?)[0-9a-f.]+\2', '"\\1": "<x>"', json.dumps(b, ensure_ascii=False)))
                    if isinstance(b.get("job"), dict):        # 始めた直後は作業のスレッドがどこまで進んだかが版ごとに違う(順番は決まっていない)
                        for k in ("message", "pct", "steps", "steps_total"):
                            b["job"][k] = "<進み具合>"
                    got.append((st, self._norm(srv, b)))
                self.assertEqual(json.dumps(got[0], ensure_ascii=False, sort_keys=True), json.dumps(got[1], ensure_ascii=False, sort_keys=True), target)
                for _ in range(100):                              # 終わるのを待つ(cscript が無いのですぐ失敗する)
                    if not any(srv.get("/api/jobs")[2]["busy"] for srv in (self.py, self.rs)):
                        break
                    time.sleep(0.1)
                j = self.jobs_both()
                self.assertEqual(j["recent"][0]["state"], "failed")
                self.assertIn("cscript.exe が見つかりません", j["recent"][0]["error"])
        self.get_both("/api/settings/state")
        self.assertEqual([srv.get("/api/health")[2]["job"] for srv in (self.py, self.rs)], [None, None])

        def mask(recs):
            out = []
            for r in recs:
                t = re.sub(r"id=[0-9a-f]{12}", "id=<id>", json.dumps(r, ensure_ascii=False))
                out.append(json.loads(re.sub(r'"job": "[0-9a-f]{12}"', '"job": "<id>"', t)))
            return out
        a, b = mask(self.records(self.py)), mask(self.records(self.rs))
        self.assertGreaterEqual(len([r for r in a if r.get("ev") == "accdb.convert"]), 5)
        # 長い処理の終わり(job.failed など、処理のスレッドが書く)と要求の記録は、どちらが先に書かれるかが毎回揺れる。
        # 中身が同じかを、並びに左右されずに比べる
        key = lambda r: json.dumps(r, ensure_ascii=False, sort_keys=True)
        self.assertEqual(sorted(map(key, a)), sorted(map(key, b)))

    def get_both(self, path):
        return self.both(path, None, method="GET")


# ----------------------------------------------------------------------
# R7: VBA 版の道(レコード画面・一覧の 1 マスの直し)
# ----------------------------------------------------------------------
R7_CONV = [
    ("作業名", "登録条件", "必須"), ("担当", "入力形式", "m担当マスタ"),
    ("区分", "入力形式", "s区分マスタ"), ("区分", "マスタ結合", "区分マスタ/区分/区分名"), ("区分", "参照形式", "連動"),
    ("更新者", "入力形式", "#UPUSER#"), ("登録者", "入力形式", "#NEWUSER#"), ("更新日", "入力形式", "#UPDATE#"),
    ("登録日", "入力形式", "#NEWDATE#"), ("完了日", "入力形式", "calender@過去"), ("RA", "入力形式", "数値1/0/10/1"),
    ("文書番号", "参照形式", "PDF//文書"), ("危険源分析", "参照形式", "ICON//絵"), ("A", "入力形式", "数値変換"),
    ("B", "表示", "金額"), ("課長承認", "入力形式", "$CoinInputFm/a,b"), ("C", "入力形式", "フォルダ"), ("C", "参照形式", "TXT//資料"),
    ("Ⅰ", "履歴", "H_作業"), ("PC化", "入力形式", "#VIEW#"), ("完了", "入力形式", "ぜんぜん違う"), ("危険度分類ランク", "入力形式", "/3"),
]


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR7Test(_TwinBase):
    @classmethod
    def _extra(cls, side, db):
        import sqlite3
        from contextlib import closing
        with closing(sqlite3.connect(db)) as c, c:
            for item, col, val in R7_CONV:
                c.execute(f'UPDATE 作業標準管理_設定 SET "{col}" = ? WHERE 項目名 = ?', (val, item))
            c.execute("CREATE TABLE 担当マスタ (管理番号 INTEGER, 担当マスタ TEXT, 所属 TEXT)")
            c.executemany("INSERT INTO 担当マスタ VALUES (?,?,?)", [(1, "田中", "1課"), (2, "鈴木", "2課")])
            c.execute("CREATE TABLE 区分マスタ (管理番号 INTEGER, 区分 TEXT, 区分名 TEXT)")
            c.execute("INSERT INTO 区分マスタ SELECT DISTINCT rowid, 区分, '名:' || 区分 FROM 作業標準管理 GROUP BY 区分")
            c.execute("CREATE TABLE H_作業 (管理番号 INTEGER, モード TEXT, 元データ TEXT, 変更前 TEXT, 変更後 TEXT, 追加 TEXT, "
                      "削除 TEXT, 修正元 TEXT, 修正者 TEXT, 修正日 TEXT)")
            c.execute("UPDATE 作業標準管理 SET 危険源分析 = 'a,b,無い' WHERE 管理番号 = 1")
            c.execute("UPDATE 作業標準管理 SET B = '1234.5' WHERE 管理番号 IN (1, 2)")
        for sub, names in (("文書", ["x.pdf"]), ("絵", ["a.jpg", "b.jpg", "c.png"]), ("資料", ["メモ.txt", "二つ.名前.txt", "外.csv"])):
            (side / sub).mkdir()
            for n in names:
                (side / sub / n).write_bytes(b"\xff\xd8 fake image" if n.endswith((".jpg", ".png")) else b"x")
        (side.parent / f"{side.name}外の.jpg").write_bytes(b"x")
        return {}

    def get_both(self, path):
        return self.both(path, None, method="GET")

    def both_masked(self, path, body):
        """自動項目の日時(いま)は版ごとに違うので伏せて比べる。"""
        got = []
        for srv in (self.py, self.rs):
            b = body(srv) if callable(body) else body
            st, _, r = srv.get(path, method="POST", body=b)
            t = re.sub(r"\d{4}/\d\d/\d\d \d\d:\d\d:\d\d", "<now>", json.dumps(self._norm(srv, r), ensure_ascii=False))
            got.append((st, json.loads(t)))
        if got[0] != got[1]:
            self.fail(f"{path} {str(body)[:200]}\n" + "\n".join(_diff_lines(got[0], got[1])[:40]))
        return got[0]

    def test_1_record(self):
        for q in ("", "?mode=" + _q("新規"), "?mode=" + _q("修正") + "&key=3&click=DblClick", "?mode=" + _q("<x>") + "&key=" + _q('"') + "&click=a"):
            RustParityR3aTest._html(self, "/record" + q)
        for p in ("/master", "/browse"):
            got = [srv.request(p) for srv in (self.py, self.rs)]          # 転送は自動でたどる → 一覧の画面
            self.assertEqual([g[0] for g in got], [200, 200])
            self.assertIn(b"<title>", got[1][2])
        F, X = "/api/record/form", "/api/record/execute"
        for b in ({}, {"mode": "参照", "key": "1"}, {"mode": "参照", "key": "2"}, {"mode": "新規"}, {"mode": "修正", "key": "3"},
                  {"mode": "削除", "key": "1"}, {"mode": "修正"}, {"mode": "修正", "key": "9999"},
                  {"mode": "参照", "key": "1", "list_keys": [5, "4", 5, 3]},
                  {"mode": "参照", "key": "1", "list_sql": "SELECT * FROM 作業標準管理 WHERE 管理番号 < 5 ORDER BY 管理番号 DESC"},
                  {"mode": "参照", "key": "1", "list_sql": "SELECT だめ"}, {"mode": "知らない", "key": "1"}):
            self.both_masked(F, b)
        form = self.both_masked(F, {"mode": "修正", "key": "3"})[1]
        orig = {f["name"]: f["value"] for f in self.py.get(F, method="POST", body={"mode": "修正", "key": "3"})[2]["fields"]}
        self.rs.get(F, method="POST", body={"mode": "修正", "key": "3"})        # 記録の行を揃える(両方に同じ要求)
        new = self.both_masked(F, {"mode": "新規"})[1]
        for b in ({}, {"mode": "参照", "key": "1"}, {"mode": "新規", "values": {"作業名": ""}},
                  {"mode": "新規", "key": new["key"], "values": {"作業名": "新しい作業", "A": "１２", "完了日": "2099/1/1"}},
                  {"mode": "新規", "key": new["key"], "values": {"作業名": "新しい作業", "A": "１２", "Ⅰ": "3"}},
                  {"mode": "新規", "key": new["key"], "values": {"作業名": "新しい作業", "A": "x", "Ⅰ": "3"}, "confirmed": True, "answer": False},
                  {"mode": "新規", "key": new["key"], "values": {"作業名": "新しい作業", "A": "x", "Ⅰ": "3", "区分": "A"}, "confirmed": True, "answer": True},
                  {"mode": "修正", "key": "3", "values": orig, "originals": orig},
                  {"mode": "修正", "key": "3", "values": {**orig, "Ⅰ": "9", "担当": "田中,鈴木"}, "originals": orig},
                  {"mode": "修正", "key": "3", "values": {**orig, "Ⅰ": "9", "担当": "田中,鈴木"}, "originals": orig, "confirmed": True, "answer": True},
                  {"mode": "修正", "key": "3", "values": {**orig, "Ⅰ": "8"}, "originals": orig, "confirmed": True, "answer": True},
                  {"mode": "削除", "key": "5"}, {"mode": "削除", "key": "5", "confirmed": True, "answer": True},
                  {"mode": "削除", "key": "5", "confirmed": True, "answer": True}, {"mode": "修正", "key": ""}):
            self.both_masked(X, b)
        C = "/api/record/choices"
        for b in ({}, {"kind": "master", "name": "担当マスタ"}, {"kind": "master", "name": "担当マスタ", "parent": "MF2", "multi": 1},
                  {"kind": "master", "name": "無い"}, {"kind": "link", "ms_join": "区分マスタ/区分/区分名"}, {"kind": "link", "ms_join": "区分マスタ"},
                  {"kind": "field"}, {"kind": "field", "list_sql": "SELECT 管理番号, 作業名 AS 名 FROM 作業標準管理"},
                  {"kind": "field", "list_sql": "だめ"}, {"kind": "folder", "dsp_type": "TXT//資料"}, {"kind": "folder", "dsp_type": "PDF"}):
            self.both(C, b)
        for b in ({}, {"date": "だめ"}, {"date": "2024/3/28", "field": "文書番号"}, {"date": "2024-03-28", "field": "文書番号", "current": "20240328001"}):
            self.both("/api/record/new-code", b)
        self.sql_both("UPDATE 作業標準管理 SET 文書番号 = '20240328001' WHERE 管理番号 = 1",
                      "UPDATE 作業標準管理 SET 文書番号 = '20240328003' WHERE 管理番号 = 2")
        for b in ({"date": "2024/3/28", "field": "文書番号"}, {"date": "2024/3/28", "field": "文書番号", "current": "20240328002"}):
            self.both("/api/record/new-code", b)
        self.both("/api/record/open-file", lambda srv: {"dir": str(srv.dir.parent / "文書"), "name": "無い", "kind": "pdf"})
        if os.name != "nt":
            self.both("/api/record/open-file", lambda srv: {"dir": str(srv.dir.parent / "文書"), "name": "x", "kind": "pdf"})
        for path in (lambda srv: "/api/record/icon?path=" + _q(str(srv.dir.parent / "絵" / "a.jpg")),
                     lambda srv: "/api/record/icon?path=" + _q(str(srv.dir.parent / "絵" / "無い.jpg")),
                     lambda srv: "/api/record/icon?path=" + _q(str(srv.dir.parent / "資料" / "メモ.txt")),
                     lambda srv: "/api/record/icon?path=" + _q(str(srv.dir.parent.parent / f"{srv.dir.parent.name}外の.jpg"))):
            got = []
            for srv in (self.py, self.rs):
                st, hd, raw = srv.request(path(srv))
                got.append((st, hd.get("content-type"), raw if st == 200 else json.loads(raw)))
            self.assertEqual(got[0], got[1])

    def sql_both(self, *stmts):
        RustParityR5bTest.sql_both(self, *stmts)

    def test_2_cells_and_db(self):
        L, V = "/api/list/cell", "/api/list/value"
        for b in ({}, {"key": "x", "column": "作業名"}, {"key": "1", "column": "管理番号"}, {"key": "1", "column": "無い列"},
                  {"key": "1", "column": "登録者"}, {"key": "1", "column": "PC化"}, {"key": "1", "column": "課長承認"},
                  {"key": "1", "column": "完了"}, {"key": "9999", "column": "作業名", "seen": ""},
                  {"key": "1", "column": "作業名", "value": "直した", "seen": "ちがう"}):
            self.both_masked(L, b)
        v = self.both(V, {"key": "1", "column": "作業名"})[1]
        for b in ({"key": "1", "column": "作業名", "value": v.get("value"), "seen": v.get("value")},
                  {"key": "1", "column": "作業名", "value": "直した", "seen": v.get("value")},
                  {"key": "1", "column": "作業名", "value": "", "seen": "直した"},
                  {"key": " 1 ", "column": "B", "value": "１,５００", "seen": "1,235"},
                  {"key": "2", "column": "B", "value": "2000", "seen": "1234.5"},
                  {"key": "2", "column": "Ⅰ", "value": "7", "seen": None}, {"key": "-1", "column": "作業名", "value": "a", "seen": ""}):
            self.both_masked(L, b)
        for b in ({}, {"key": "1", "column": "B"}, {"key": "1", "column": "無い"}, {"key": "x", "column": "B"}, {"key": "99999", "column": "B"}):
            self.both(V, b)

        def dump(kind):
            t = json.dumps(_dump_db(self.dbs[kind]), ensure_ascii=False, default=lambda b: b.hex())
            return re.sub(r"\d{4}/\d\d/\d\d \d\d:\d\d:\d\d", "<now>", t)
        self.assertEqual(dump("python"), dump("rust"))
        a, b = self.records(self.py), self.records(self.rs)
        self.assertGreaterEqual(len([r for r in a if r.get("ev") == "cell.save"]), 10)
        for x, y in zip(a, b):
            self.assertEqual(json.loads(re.sub(r"\d{4}/\d\d/\d\d \d\d:\d\d:\d\d", "<now>", json.dumps(x, ensure_ascii=False))),
                             json.loads(re.sub(r"\d{4}/\d\d/\d\d \d\d:\d\d:\d\d", "<now>", json.dumps(y, ensure_ascii=False))))
        self.assertEqual(len(a), len(b))


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR7ViewOnlyTest(_TwinBase):
    RIGHTS = [("だれか", "", "編集可", 1, "")]

    def test_view_only(self):
        for b in ({"mode": "修正", "key": "1"}, {"mode": "修正", "key": "1", "click": "DblClick"}, {"mode": "新規"}, {"mode": "参照", "key": "1"}):
            self.both("/api/record/form", b)
        self.both("/api/record/execute", {"mode": "修正", "key": "1"})
        self.both("/api/list/cell", {"key": "1", "column": "作業名", "value": "x", "seen": ""})


# ----------------------------------------------------------------------
# R8: 記録を読む側(ログの API・なぜなぜシート・エラー一覧の CSV)
# ----------------------------------------------------------------------
@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RustParityR8Test(_TwinBase):
    def raw_records(self, srv):
        out = []
        for f in sorted((srv.dir / "logs" / "dbviewer").glob("dbviewer_記録_*.jsonl")):
            out += [json.loads(x) for x in f.read_text(encoding="utf-8").splitlines() if x.strip()]
        return out

    def rids(self, srv):
        return sorted({r.get("rid") for r in self.raw_records(srv) if r.get("rid")}, key=len, reverse=True)

    def mask(self, srv, v):
        def drop_tb(x):                                   # トレースバックは Python にしか無い
            if isinstance(x, dict):
                if isinstance(x.get("exc"), dict):
                    x["exc"].pop("tb", None)
                if x.get("ev") == "app.start":                # 起動の中身(Python の版・Rust の版)は違って当然
                    x.pop("data", None)
                for y in x.values():
                    drop_tb(y)
            elif isinstance(x, list):
                for y in x:
                    drop_tb(y)
        v = json.loads(json.dumps(v)) if not isinstance(v, str) else v
        drop_tb(v)
        t = json.dumps(self._norm(srv, v), ensure_ascii=False)
        for rid in self.rids(srv):
            t = t.replace(rid, "<rid>")
        t = re.sub(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?", "<t>", t)
        t = re.sub(r"\d\d/\d\d \d\d:\d\d:\d\d", "<time>", t)
        t = re.sub(r'"(ms|sid)": ("[^"]*"|[0-9.]+)', '"\\1": "<x>"', t)
        t = re.sub(r"\(\d+(\.\d+)? ms\)|時間 [0-9.]+ ms", "<ms>", t)
        v = json.loads(t)
        if isinstance(v, dict) and isinstance(v.get("draft"), str):   # トレースバックの場所(Python にしか無い)
            v["draft"] = re.sub(r"\n  場所   : [^\n]*", "", v["draft"])
        return v

    def both_log(self, path, body=None, method="GET"):
        got = []
        for srv in (self.py, self.rs):
            p = path(srv) if callable(path) else path
            b = body(srv) if callable(body) else body
            st, _, r = srv.get(p, method=method, body=b) if method == "POST" else srv.get(p)
            got.append((st, self.mask(srv, r)))
        if got[0] != got[1]:
            self.fail(f"{path if not callable(path) else '(版ごと)'} {str(body)[:100]}\n" + "\n".join(_diff_lines(got[0], got[1])[:40]))
        return got[0]

    def first_rid(self, srv, ev, lv=None):
        return next(r["rid"] for r in reversed(self.raw_records(srv)) if r.get("ev") == ev and r.get("rid") and (lv is None or r.get("lv") == lv))

    def test_logs(self):
        # 記録を作る: 断られた操作・思わぬエラー・画面の中のエラー・ふつうの操作
        for srv in (self.py, self.rs):
            srv.get("/api/record/execute", method="POST", body={"mode": "修正", "key": ""})            # 思わぬエラー(500)
            srv.get("/api/record/form", method="POST", body={"mode": "修正"})                          # 断り(422)
            srv.get("/api/log/client", method="POST", body={"message": "x is undefined", "source": "list.js", "line": 3,
                                                             "page": "/list?t=秘密", "stack": "", "crumbs": ["a", "b"], "extra": 1})
            srv.get("/api/log/client", method="POST", body={})
            srv.get("/api/export", method="POST", body={"columns": ["a"], "rows": [["1"]], "name": "x"})
        self.both_log("/api/log/summary")
        for q in ("", "?only=all", "?only=errors", "?only=" + _q("だめ") + "&days=x&limit=0", "?days=1&limit=5&q=" + _q("undefined"),
                  "?pc=NLM-NGY-240638&only=all", "?pc=" + _q("ほか"), "?q=" + _q("修正 断"), "?only=all&q=" + _q("ＦＯＲＭ")):
            self.both_log("/api/log/events" + q)
        self.both_log("/api/log/chain")
        self.both_log("/api/log/chain?rid=nai")
        for ev, lv in (("error.server", None), ("request", "WARN"), ("error.client", None), ("export", None)):
            self.both_log(lambda srv: "/api/log/chain?rid=" + self.first_rid(srv, ev, lv))
        self.both_log("/api/log/sheet")
        self.both_log("/api/log/sheet?rid=nai")
        for body in ({}, {"rid": "  "}, lambda srv: {"rid": self.first_rid(srv, "error.server"), "status": "doing", "whys": ["一つめ", 2, None, "  "],
                                                     "measure": "直す" * 300, "by": ""},
                     lambda srv: {"rid": self.first_rid(srv, "error.client"), "status": "done", "whys": "x", "by": "田中"},
                     lambda srv: {"rid": self.first_rid(srv, "error.server"), "status": "知らない"}):
            self.both_log("/api/log/sheet", body, method="POST")
        self.both_log(lambda srv: "/api/log/sheet?rid=" + self.first_rid(srv, "error.server"))
        self.both_log("/api/log/events?only=errors")
        self.both_log("/api/log/summary")
        for body in ({}, {"days": "x", "only": "all"}, {"days": 0, "q": "undefined"}):
            got = self.both_log("/api/log/export", body, method="POST")
        csvs = []
        for srv in (self.py, self.rs):
            f = sorted((srv.dir / "logs" / "dbviewer" / "書き出し").glob("*.csv"))
            self.assertEqual(len(f), 3)
            import csv as _csv
            import io as _io
            got = []
            for x in f:
                rows = list(_csv.reader(_io.StringIO(x.read_bytes().decode("cp932"), newline="")))
                for r in rows[1:]:
                    r[10] = ""                                  # 例外の場所(トレースバック。Python にしか無い)
                got.append(self.mask(srv, rows))
            csvs.append(got)
            self.assertTrue(all(x.read_bytes().endswith(b"\r\n") for x in f))
        self.assertEqual(csvs[0], csvs[1])
        self.assertIn("対策済", json.dumps(csvs[0], ensure_ascii=False))     # 後から書き直したなぜなぜが効く
        if os.name != "nt":
            self.both_log("/api/log/open", {}, method="POST")

    def test_old_place_and_other_pc(self):
        """前の置き場所(ツール名のフォルダの 1 つ上)・ほかの PC の記録・ほかのツールの行・前の名前のなぜなぜ。"""
        import datetime as _dt
        day = _dt.date.today().strftime("%Y%m%d")
        # 起動の記録より後の時刻にする(秒が重なると、版ごとの起動の時刻しだいで並びが揺れた)
        now = (_dt.datetime.now() + _dt.timedelta(seconds=5)).isoformat(timespec="seconds")
        for srv in (self.py, self.rs):
            base = srv.dir / "logs"
            lines = [{"t": now, "lv": "ERROR", "ev": "error.server", "rid": "old00001", "pc": "古いPC", "msg": "前の場所"},
                     {"t": now, "lv": "ERROR", "ev": "error.server", "rid": "oth00001", "app": "nippou", "msg": "ほかのツール"},
                     {"t": now, "lv": "WARN", "ev": "request", "rid": "old00002", "pc": "古いPC", "st": 409, "msg": ""}, "こわれた行"]
            (base / f"記録_古いPC_{day}.jsonl").write_text(
                "\n".join(x if isinstance(x, str) else json.dumps(x, ensure_ascii=False) for x in lines) + "\n", encoding="utf-8")
            (base / "dbviewer" / f"dbviewer_記録_ほかPC_{day}.jsonl").write_text(json.dumps(
                {"t": now, "lv": "ERROR", "ev": "error.client", "rid": "pc000001", "pc": "ほかPC", "msg": "ほかの PC", "data": {"reason": "r"}},
                ensure_ascii=False) + "\n", encoding="utf-8")
            (base / "なぜなぜ_古いPC.jsonl").write_text(json.dumps({"t": now, "rid": "old00001", "status": "done", "whys": ["前"]},
                                                              ensure_ascii=False) + "\n", encoding="utf-8")
        for q in ("?only=all", "?only=errors", "?pc=" + _q("古いPC"), "?q=old000"):
            got = self.both_log("/api/log/events" + q)
        ev = self.both_log("/api/log/events?only=all")[1]
        rows = ev["rows"]
        rids = {r["rid"] for r in rows}
        self.assertTrue({"old00001", "old00002"} <= rids, rids)
        self.assertIn("ほかPC", ev["pcs"])
        self.assertIn("ほかの PC", [r["msg"] for r in rows])
        self.assertNotIn("oth00001", rids)                          # ほかのツールの行は読まない
        self.assertEqual(next(r["sheet"] for r in rows if r["rid"] == "old00001"), "対策済")
        for rid in ("old00001", "old00002", "pc000001", "oth00001"):
            self.both_log("/api/log/chain?rid=" + rid)
        self.both_log("/api/log/sheet?rid=old00001")
        self.both_log("/api/log/summary")


if __name__ == "__main__":
    unittest.main()
