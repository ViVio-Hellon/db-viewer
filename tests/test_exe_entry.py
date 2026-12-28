"""EXE 版(0.48.0)の入口と配布物の試験

- `exe版\\` の bat / vbs は CP932 + CRLF で、中身は exe の呼び出しだけ(Python を呼ばない。連携契約 v1 §2・§8)
- ランチャー用の bat は exe の終了コードをそのまま返し、止めて待つ行(pause)を置かない
- Python 版の入口(リポジトリの直下)とは別の置き場所。取り違えないよう、中身でも見分けがつく
- `scripts/make_exe_dist.py` は Python のファイル・Python 版の入口・業務の本体を入れない
"""
from __future__ import annotations

import shutil
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ENTRY = ROOT / "exe版"
sys.path.insert(0, str(ROOT / "scripts"))
import make_exe_dist  # noqa: E402


def _text(path: Path) -> str:
    raw = path.read_bytes()
    assert not raw.startswith(b"\xef\xbb\xbf"), f"{path.name} に BOM がある"
    return raw.decode("cp932")


class EntryFilesTest(unittest.TestCase):
    def test_cp932_and_crlf(self) -> None:
        for name in make_exe_dist.ENTRIES:
            raw = (ENTRY / name).read_bytes()
            _text(ENTRY / name)
            self.assertNotIn(b"\n", raw.replace(b"\r\n", b""), f"{name} に LF だけの改行がある")
            self.assertTrue(raw.endswith(b"\r\n"), name)

    def test_only_calls_the_exe(self) -> None:
        for name in ("Start.vbs", "start.bat", "stop.bat", "launcher_check.bat", "launcher_stop.bat"):
            t = _text(ENTRY / name).lower()
            self.assertNotIn("python", t.replace("python 版", ""), f"{name} が Python を呼んでいる")
            self.assertIn("dbビューア.exe", t, name)
            self.assertIn("dbviewer.exe", t, name)
            self.assertIn("python 版", t, f"{name} に Python 版と取り違えない旨が無い")

    def test_launcher_bats_return_exe_code(self) -> None:
        check = _text(ENTRY / "launcher_check.bat")
        stop = _text(ENTRY / "launcher_stop.bat")
        self.assertIn('start "" /b /wait "%EXE%" --status --text', check)
        self.assertIn('start "" /b /wait "%EXE%" --stop %*', stop)
        for t in (check, stop, _text(ENTRY / "stop.bat")):
            self.assertIn("exit /b %errorlevel%", t)
            self.assertNotIn("pause", t.lower())

    def test_start_vbs_opens_browser_version(self) -> None:
        t = _text(ENTRY / "Start.vbs")
        self.assertIn('""" --browser", 0, False', t)

    def test_python_entries_are_separate(self) -> None:
        """リポジトリ直下の Start.vbs / start.bat / stop.bat は Python 版のまま(R10 まで)。"""
        for name in ("Start.vbs", "start.bat", "stop.bat"):
            self.assertNotEqual((ROOT / name).read_bytes(), (ENTRY / name).read_bytes(), name)
        self.assertIn("python", (ROOT / "stop.bat").read_bytes().decode("cp932").lower())


class ExeDistTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="exe_dist_"))

    def tearDown(self) -> None:
        shutil.rmtree(self.tmp, ignore_errors=True)

    def test_builds_only_what_the_exe_needs(self) -> None:
        exe = self.tmp / "DBViewer.exe"
        exe.write_bytes(b"MZ fake")
        db = self.tmp / "s.sqlite3"
        import sqlite3
        sqlite3.connect(db).close()
        out, lines = make_exe_dist.build(self.tmp / "out", exe=exe, with_settings=False, sample_db=db, make_zip=True)
        self.assertTrue((self.tmp / "out.zip").is_file())
        conf = __import__("json").loads((out / "試し用データ" / "user_config.json").read_text(encoding="utf-8"))
        self.assertEqual(conf["db_path"], "試し用データ\\作業\\作業標準管理システム.sqlite3")
        self.assertEqual((out / "DBビューア.exe").read_bytes(), b"MZ fake")
        for name in make_exe_dist.ENTRIES:
            self.assertEqual((out / name).read_bytes(), (ENTRY / name).read_bytes(), name)
        for rel in make_exe_dist.RUNTIME_FILES:
            self.assertTrue((out / rel).is_file(), rel)
        self.assertFalse(list(out.rglob("*.py")))
        self.assertFalse((out / "app").exists())
        self.assertTrue(lines)

    def test_refuses_without_exe_and_inside_repo(self) -> None:
        with self.assertRaises(SystemExit):
            make_exe_dist.build(self.tmp / "out", exe=self.tmp / "none.exe")
        exe = self.tmp / "DBViewer.exe"
        exe.write_bytes(b"MZ")
        with self.assertRaises(SystemExit):
            make_exe_dist.build(ROOT / "dist_試験", exe=exe)

    def test_check_stops_forbidden_and_missing(self) -> None:
        exe = self.tmp / "DBViewer.exe"
        exe.write_bytes(b"MZ")
        db = self.tmp / "s.sqlite3"
        import sqlite3
        sqlite3.connect(db).close()
        out, _ = make_exe_dist.build(self.tmp / "ok", exe=exe, with_settings=False, sample_db=db)
        (out / "x.py").write_text("print()", encoding="utf-8")
        with self.assertRaises(SystemExit):
            make_exe_dist.check(out)
        (out / "x.py").unlink()
        make_exe_dist.check(out)
        (out / "試しに起動.bat").unlink()                   # 欠けたら失敗
        with self.assertRaises(SystemExit):
            make_exe_dist.check(out)

    def test_trial_bat_points_everything_to_the_copy(self) -> None:
        t = _text(ENTRY / "試しに起動.bat")
        for key in ("DBVIEWER_CONFIG_PATH", "DBVIEWER_LOCAL_DIR", "DBVIEWER_LOG_DIR", "DBVIEWER_DISTRIBUTION_DIR"):
            self.assertIn(f'set "{key}=%WORK%', t)
        self.assertIn('copy /y "%HERE%試し用データ\\作業標準管理システム.sqlite3"', t)


if __name__ == "__main__":
    unittest.main()
