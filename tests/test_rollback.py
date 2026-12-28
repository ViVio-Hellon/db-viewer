"""前の版(Python 版)と EXE 版(Rust)を行き来しても、同じ設定・DB・ログで動くか(0.48.0)

現場で EXE 版に替えたあと、困って前の版のフォルダに戻すことがある。そのとき:
    - EXE 版が書いた設定(user_config.json・DBビューア設定.sqlite3)と DB を、Python 版がそのまま読める
    - EXE 版が足した設定の項目(list_detail)があっても、Python 版は困らない
    - Python 版が書いたものを、EXE 版がそのまま読める
    - 記録(jsonl)は同じファイル名・同じ形で続けて書ける
同じフォルダ(ローカル領域・設定・DB)を、順に両方で開いて確かめる。データは試験だけの写し。
"""
from __future__ import annotations

import json
import os
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))
from tests.test_rust_parity import _Server, rust_bin  # noqa: E402
from tests._fixture_db import fresh_db_path  # noqa: E402


@unittest.skipIf(rust_bin() is None, "Rust 版の実行ファイルが無い(cd rs && cargo build)")
class RollbackTest(unittest.TestCase):
    def test_exe_then_python_then_exe(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            db = fresh_db_path(root)
            cfg = root / "user_config.json"
            cfg.write_text(json.dumps({"db_path": str(db), "access_log": False}), encoding="utf-8")
            # 1. EXE 版で書く
            rs = _Server("rust", root, cfg, 0)
            try:
                st, _, ans = rs.get("/api/settings/save", method="POST", body={"relogin_minutes": 41})
                self.assertEqual(st, 200, ans)
                st, _, ans = rs.get("/api/list/detail", method="POST", body={"detail": False})
                self.assertEqual(st, 200, ans)
                st, _, ans = rs.get("/api/list/row-add", method="POST",
                                    body={"table": "作業標準管理", "values": {"作業名": "EXE で足した"}})
                self.assertEqual(st, 200, ans)
            finally:
                rs.stop()
            conf = json.loads(cfg.read_text(encoding="utf-8"))
            self.assertEqual((conf["relogin_minutes"], conf["list_detail"]), (41, False))
            # 2. 同じフォルダを Python 版(前の版)で開く。ローカル領域も同じにする
            py = _Server("python", root, cfg, 0, local_dir=rs.dir / "local", log_dir=rs.dir / "logs")
            try:
                st, _, state = py.get("/api/settings/state")
                self.assertEqual(st, 200)
                self.assertIn("41", json.dumps(state, ensure_ascii=False))
                st, _, data = py.get("/api/list/data", method="POST", body={"table": "作業標準管理"})
                self.assertEqual(st, 200, data)
                self.assertIn("EXE で足した", json.dumps(data, ensure_ascii=False))
                st, _, ans = py.get("/api/settings/save", method="POST", body={"relogin_minutes": 42})
                self.assertEqual(st, 200, ans)
            finally:
                py.stop()
            conf = json.loads(cfg.read_text(encoding="utf-8"))
            self.assertEqual((conf["relogin_minutes"], conf["list_detail"]), (42, False), "Python 版が EXE 版の項目を消した")
            # 3. もう一度 EXE 版で開く
            rs2 = _Server("rust", root, cfg, 0, local_dir=rs.dir / "local", log_dir=rs.dir / "logs", sub="rust2")
            try:
                st, _, state = rs2.get("/api/settings/state")
                self.assertIn("42", json.dumps(state, ensure_ascii=False))
                self.assertEqual(rs2.get("/api/list/detail")[2], {"detail": False})
            finally:
                rs2.stop()
            # 記録は 1 つのファイルに両方の版が続けて書く(同じ名前・同じ形)
            recs = [json.loads(l) for f in (rs.dir / "logs" / "dbviewer").glob("dbviewer_記録_*.jsonl")
                    for l in f.read_text(encoding="utf-8").splitlines() if l.strip()]
            starts = [r.get("data", {}).get("runtime", "python") for r in recs if r.get("ev") == "app.start"]
            self.assertEqual(starts, ["rust", "python", "rust"])
            with sqlite3.connect(db) as c:
                self.assertEqual(c.execute("SELECT COUNT(*) FROM 作業標準管理 WHERE 作業名 = 'EXE で足した'").fetchone()[0], 1)


if __name__ == "__main__":
    unittest.main()
