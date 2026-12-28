#!/usr/bin/env python3
r"""EXE 版(Rust。Python を使わない)の配布用フォルダを作る(0.48.0)

    python scripts\make_exe_dist.py                      # ツールの隣に「DBビューア_EXE_VERx.y.z」
    python scripts\make_exe_dist.py --out D:\配布\今回    # 置き場所を指定
    python scripts\make_exe_dist.py --exe path\DBViewer.exe
    python scripts\make_exe_dist.py --zip               # zip も作る(展開して「試しに起動.bat」で試せる)

【入るもの】
    DBビューア.exe                    デスクトップ版(引数なし。窓。ポートを開かない)・ブラウザ版(--browser)・--status・--stop
    Start.vbs / start.bat / stop.bat  人が使う入口(中身は exe の呼び出しだけ。`exe版\` から写す)
    launcher_check.bat / launcher_stop.bat   ランチャー用(連携契約 v1 §8)
    試しに起動.bat                    試しに使う(下の「試し用データ」の写しで動く。本番の設定・共有 DB に書かない)
    試し用データ\                      試験用の基準データ(tests\fixtures\realdata。パスワードは伏せ字)から作った DB と設定
    config\app.json                   app_id・表示名・版・ローカル領域の名前
    dbviewer\accdb_bridge\*.vbs       Access(.accdb)を読む(cscript → VBScript → ADODB → ACE)
    dbviewer\office_bridge\*.vbs      Excel・Word のプレビュー(PDF 化)
    配布設定\                          書き出してあれば(--no-settings で入れない)

【入れないもの】Python のファイル(*.py)・リポジトリ直下の Python 版の Start.vbs / start.bat / stop.bat・
    data\ / logs\ / tests\ / 業務の本体(*.sqlite3 / *.accdb)

Python 版の配布物(`scripts\make_dist.py`)とは**別のフォルダ**に作る。同じ PC で両方を置いても、
同時には動かない(後から開いた方が理由を出して止まる)。
"""
from __future__ import annotations

import argparse
import fnmatch
import json
import shutil
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

EXE_NAME = "DBビューア.exe"
DIST_FOLDER_NAME = "DBビューア_EXE"
EXE_CANDIDATES: tuple[str, ...] = ("src-tauri/target/release/DBViewer.exe",)
# EXE 版の入口(Python 版の入口はリポジトリの直下。取り違えないよう、置き場所を分けてある)
ENTRY_DIR = ROOT / "exe版"
ENTRIES: tuple[str, ...] = ("Start.vbs", "start.bat", "stop.bat", "launcher_check.bat", "launcher_stop.bat", "試しに起動.bat",
                             "README.txt")
# 試しに起動.bat が使う写しのデータ(ここの中だけは *.sqlite3・user_config.json を入れてよい)
TRIAL = "試し用データ"
TRIAL_DB = "作業標準管理システム.sqlite3"
FIXTURES = ROOT / "tests" / "fixtures" / "realdata"
# exe が実行時に読むもの(app_root からの道)
RUNTIME_FILES: tuple[str, ...] = (
    "config/app.json",
    "dbviewer/accdb_bridge/bridge.vbs",
    "dbviewer/office_bridge/office_pdf.vbs",
)
SETTINGS = Path("配布設定")
# できたフォルダに入っていてはいけないもの
FORBIDDEN_PATTERNS: tuple[str, ...] = ("*.py", "*.pyc", "*.sqlite3", "*.accdb", "*.db", "user_config.json")
FORBIDDEN_DIRS: tuple[str, ...] = ("data", "logs", "tests", ".git", "src-tauri", "app", "rs")


def _version() -> str:
    try:
        return json.loads((ROOT / "config" / "app.json").read_text(encoding="utf-8"))["version"]
    except (OSError, ValueError, KeyError):
        return "unknown"


def _inside(path: Path, parent: Path) -> bool:
    try:
        path.resolve().relative_to(parent.resolve())
    except ValueError:
        return False
    return True


def find_exe() -> Path | None:
    for name in EXE_CANDIDATES:
        p = ROOT / name
        if p.is_file():
            return p
    return None


def required(out: Path) -> list[Path]:
    """配布物に必ず要るもの。1 つでも欠けたら失敗にする(CI で欠けに気づく)。"""
    return ([out / EXE_NAME] + [out / n for n in ENTRIES] + [out / r for r in RUNTIME_FILES]
            + [out / TRIAL / TRIAL_DB, out / TRIAL / "user_config.json"])


def make_trial(out: Path, exe: Path, sample_db: Path | None = None) -> None:
    """試し用データ: 基準データから DB を作り(exe の import-accdb。Python は使わない)、写しを指す設定を置く。"""
    d = out / TRIAL
    d.mkdir(parents=True, exist_ok=True)
    if sample_db is not None:
        shutil.copy2(sample_db, d / TRIAL_DB)
    else:
        import subprocess
        done = subprocess.run([str(exe), "import-accdb", str(FIXTURES), str(d / TRIAL_DB)], capture_output=True, timeout=300)
        if done.returncode != 0 or not (d / TRIAL_DB).is_file():
            raise SystemExit("試し用データの DB を作れませんでした: " + done.stderr.decode("utf-8", "replace")[-500:])
    # db_path はアプリのフォルダからの道(試しに起動.bat が DB を作業フォルダへ写してから起こす)
    conf = {"db_path": f"{TRIAL}\\作業\\{TRIAL_DB}", "access_log": False}
    (d / "user_config.json").write_text(json.dumps(conf, ensure_ascii=False, indent=2), encoding="utf-8")


def build(out: Path, *, exe: Path | None = None, force: bool = False, with_settings: bool = True,
          sample_db: Path | None = None, make_zip: bool = False) -> tuple[Path, list[str]]:
    out = out.resolve()
    if _inside(out, ROOT) and not force:
        raise SystemExit(f"ツールのフォルダの中には作れません: {out}")
    if out.exists() and any(out.iterdir()):
        if not force:
            raise SystemExit(f"もう中身があります: {out}(消してから作り直すか、--force)")
        shutil.rmtree(out)
    exe = exe or find_exe()
    if exe is None or not exe.is_file():
        raise SystemExit("DBViewer.exe が見つかりません。GitHub Actions の「デスクトップ版(Windows)」で作ったものを --exe で渡してください。")
    out.mkdir(parents=True, exist_ok=True)
    lines = [f"EXE 版の配布物を作りました: {out}"]
    shutil.copy2(exe, out / EXE_NAME)
    lines.append(f"  {EXE_NAME}(元: {exe})")
    for name in ENTRIES:
        shutil.copy2(ENTRY_DIR / name, out / name)          # CP932 + CRLF のまま(中身を読み替えない)
    lines.append("  入口: " + "・".join(ENTRIES))
    for rel in RUNTIME_FILES:
        dst = out / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / rel, dst)
    lines.append("  実行時に読むもの: " + "・".join(RUNTIME_FILES))
    make_trial(out, exe, sample_db)
    lines.append(f"  試し用データ: {TRIAL}\\{TRIAL_DB}(試しに起動.bat が写しで使う)")
    src = ROOT / SETTINGS
    if with_settings and src.is_dir() and any(src.iterdir()):
        shutil.copytree(src, out / SETTINGS)
        lines.append("  配布設定を入れました")
    check(out)
    if make_zip:
        z = shutil.make_archive(str(out), "zip", root_dir=out.parent, base_dir=out.name)
        lines.append(f"zip: {z}(展開して「試しに起動.bat」をダブルクリック)")
    return out, lines


def check(out: Path) -> None:
    """要るものが揃い、入っていてはいけないものが無いか(どちらも外れれば止める)。"""
    missing = [p for p in required(out) if not p.is_file()]
    if missing:
        raise SystemExit("要るものが欠けています: " + ", ".join(str(m) for m in missing))
    trial = out / TRIAL
    bad = [p for p in out.rglob("*") if p.is_file() and not _inside(p, trial)
           and any(fnmatch.fnmatch(p.name, pat) for pat in FORBIDDEN_PATTERNS)]
    bad += [out / d for d in FORBIDDEN_DIRS if (out / d).exists()]
    if bad:
        raise SystemExit("入れてはいけないものが入りました: " + ", ".join(str(b) for b in bad))


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", type=Path, default=None)
    ap.add_argument("--exe", type=Path, default=None)
    ap.add_argument("--force", action="store_true", help="中身があっても作り直す(試験・CI 用)")
    ap.add_argument("--no-settings", action="store_true")
    ap.add_argument("--zip", action="store_true", help="zip も作る")
    a = ap.parse_args(argv)
    out = a.out or ROOT.parent / f"{DIST_FOLDER_NAME}_VER{_version()}"
    _, lines = build(out, exe=a.exe, force=a.force, with_settings=not a.no_settings, make_zip=a.zip)
    print("\n".join(lines))
    return 0


if __name__ == "__main__":
    sys.exit(main())
