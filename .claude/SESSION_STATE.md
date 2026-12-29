# 作業状態(SESSION_STATE)

> 圧縮のあとに読み直すためのメモ。**完了済みは短く 1 行に**まとめ、同じことを何度も足さない。
> 進めたら更新する(作業目的・未完了・次にすることを最新に)。

## 作業目的
**いま: Python → Rust 全面移行**(依頼 12/25)。設計は docs/Rust移行設計.md と https://claude.ai/artifact/8x8m8eTsx9ni7fC13M4UXq 。R0〜R10 の 11 段。4 点とも推奨どおりで決定(1 exe で窓/ブラウザ切替・試験は Rust+Node へ・Parquet は後・cscript 残す)。**R0〜R8 済**(rs/ に Rust 版、差分試験 tests/test_rust_parity.py 48 件)。**R0〜R10 済(0.49.0。Python を取り除いた。戻す先はブランチ before-r10 = f142a8b(GitHub にある)。手順は docs/戻し方_R10前.md)**。見本は all-lines-graph-analysis c8ac1b9(/home/user/vivio-hellon/ に複製)、確認スクリプトは python-business-tools-launcher/contract/contract_check.ps1。
以前から: DBビューア(VBA の汎用システムを Python Web に移植したもの)の改修と不具合修正。
ブランチ `claude/practical-faraday-uaqid6` に push(PR は頼まれたときだけ)。最新は 0.47.0。

## 未完了の作業
- 圧縮前後でこの仕組みが引き継げるかの確認(セッション開始時の受け渡しは 11/19 に動いた。/compact はまだ)
- 「足して開くが永遠にロード」(launcher_ツール管理マスタ.sqlite3・PC は帯 VER0.37.0): 0.46.3 で設定が消える不具合と同じフォルダの DB を重く調べるのを直した。実機での確認待ち
- 0.44.0〜0.46.2 のライン PC での確認(利用者の PC はまだ DBビューア_VER0.37.0 を使っている時がある)
- 構造点検の改善案 7(プロセスの確かめを 1 つに)・8(ファイル探しを 1 つの部品に): 次にその場所で不具合が出たら、試験を固めてから
- `/api/list/value` が無い行で空を返す件: 保留(利用者の判断待ち)

## 次にすること
- R10 を push して CI を確かめ、自動で確かめた項目・実機待ち・使う人から見て変わることを報告して止まる。R4b の PDF 化(go=1)は Office の入った実機で確かめる/api/list/cell・value は R7。FORMAT・VBADATE は使う所を移すときに
- 0.46.3 を入れてもらい、足して開く・状態を再確認が終わるか確かめてもらう。消えた設定は配布設定の読み込み直しか、選び直しで戻す

## 重要な決まり・決定
- **12/27 指示2(R9)**: 矛盾 1〜7 は推奨どおり。8 は「ブラウザ版は引き継がない(最初は既定)・デスクトップ版は localStorage を引き継ぐ」。EXE 版の bat/vbs は `exe版\`(Python 版の入口は直下のまま)。Python 版と EXE 版は app.lock で同時に動かない。自動終了は表 3 分・裏 12 時間・閉じた知らせ 8 秒・スリープを数えない・処理中/未保存なら終わらない。Python 版は R10 まで消さない。DB の形・user_config の今ある項目・cscript は変えない
- **12/26 の指示**: R7・R8 は計画どおり進める(全機能を Rust へ移す方針は変わらない)。**R8 が終わっても R9 に自動で入らない**(R9 の前にランチャー連携の追加指示が来る)。固定ポート 8790〜8793 と「引数なし＝ブラウザ版・--desktop＝窓」は**これ以上作り込まない**(R9 で「引数なし＝窓・--browser＝ブラウザ版・ポートは OS が割り当て」に変わる)。ログに合言葉付き URL を書かない(済: main.rs の url_for_log)
- Windows 向けの確かめ: apt-get install -y gcc-mingw-w64-x86-64 のあと cd rs && cargo check --target x86_64-pc-windows-gnu
- 差分試験(Python 版と並べる)は R10 で無くなった。最後に全部通したのは f142a8b
- 試験: cd rs && cargo test -- --test-threads=1 / node --test --test-concurrency=1 "tools/*.test.mjs"(Playwright は require('playwright')) / xvfb-run node tools/desktop_smoke.mjs --exe src-tauri/target/debug/DBViewer。Python は使わない(R10)
- 返事は日本語。ライン PC には標準ライブラリ + Flask + waitress だけ(Playwright は試験と CI だけ)
- Access は cscript→VBScript→ADODB→ACE。.accdb・アップロードされた sqlite はコミットしない。パスワードは記録しない
- コミットは `git -c user.name="Claude" -c user.email="noreply@anthropic.com" commit`、明示したパスだけ add(-A は使わない)
- 入口の bat / vbs は exe版/ にあり CP932 + CRLF(リポジトリ直下の Python 版の Start.vbs などは R10 で取り除いた)
- 版を上げるときは config/app.json・src-tauri/tauri.conf.json・Cargo.toml 7 行目・Cargo.lock 663 行目・CHANGELOG
- **試験が落ちたら push しない**(終了コードで止める)。push のあと Windows の CI を確かめる
- 確かめていない推測は推測と書く
- VBA 版の処理は残す / `/api/record/open-file` の制限はそのまま(利用者の判断)

## 不具合と状況
- 0.46.1: 接続先の行を直すと見る DB がフォルダになる → 直した
- 0.46.2: 見る DB の共有に届かない(WinError 59)と起動できない → 直した
- 0.46.3: user_config.json を書く途中に読むと空 → 全設定が消えた → 隣に書いて差し替え+.bak。同じフォルダの DB 調べが重い → 軽くした
- Start.vbs で開かない → 11:19 のデスクトップ版が残っていた。理由の HTML が Store 版 Python の振り替えで見えない → 0.46.6 で窓で出す
- Store 版 Python: %LOCALAPPDATA% は %LOCALAPPDATA%\\Packages\\PythonSoftwareFoundation.Python.3.12_qbz5n2kfra8p0\\LocalCache\\Local へ振り替わる(ログ・控えの既定の場所が見えない)。未対応: 既定の場所を見える所にする
- CI run 56 の画面の試験(かんたん設定)が Windows で落ちた → 起動 URL から入るようにして run 57 は通った(原因は確定していない)

## 完了(短く)
- Rust R0 土台 / R1 DB 接続・一覧・権限 / R2 書く道・頭書き・記録(jsonl)・書く要求の 1 つずつ・自動終了(R0 の取りこぼし) / R3a ログイン・権限の画面・管理者パスワード・かんたん設定・見えない文字 / R3b 設定画面・接続先・配布設定(Windows のパスは paths::py_resolve で揃える) / R4a ファイルを探す・開く・プレビュー・try-place(difflib を移した。警告の間引きは logging::warn_fmt で文の型) / R4b Excel・Word のプレビュー・cscript の PDF 化・片付け(型紙は rs/assets/office_*。include_str の改行は LF に揃える) / R5a 出力・印刷(CP932 は Python から作った表。型紙は rs/assets/gen_r5.py で作る) / R5b 帳票・一覧 SQL(sql_builder.rs)・FORMAT/VBADATE(db::register_functions) / R6a 表を持ってくる・取り込み元を読む部品(source_db.rs)・Access の変換部品(accdb.rs) / R6b 長時間処理(jobs.rs)・Access 取り込み・処理中は落とさない / R7 レコード画面・一覧のマス直し(record.rs)/ R8 記録を読む側(log_api.rs・why_sheet.rs の書く側)/ ログに合言葉付き URL を書かない / R9 連携契約 v1(control.rs・app_main.rs・desktop.rs・src-tauri・dirty.js・exe版・contract/) / 自動確認(画面・窓・行き来・zip の試し起動) / R10 Python を取り除く(試験は rs/tests と tools/)
- 0.46.3〜0.46.6 設定が消える・重い調べ・起動失敗の見せ方 / 0.47.0 「＋ 絞り込みを足す」
- 0.38〜0.43 かんたん設定・見えない文字 / 0.44 PID の使い回し / 0.45 表を削除・接続先 / 0.46 構造点検の改善 1〜6 / 全体像のページ更新

## このごろ変えたファイル
- app/routes/settings.py, dbviewer/shared_db.py, dbviewer/presenters/settings.py, dbviewer/db_files.py, tests/test_api_rest.py, tests/test_ui_flow.py
- .claude/(この仕組み)
