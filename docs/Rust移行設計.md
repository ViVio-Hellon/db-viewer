# Python → Rust 全面移行 設計(案)

作成: 2026-12-25 / 対象: DBビューア 0.47.0(ブランチ claude/practical-faraday-uaqid6)

## 1. 目的と完了条件(依頼どおり)
- Python ランタイム・Flask への依存をなくし、Rust でコンパイルした Windows の EXE 1 つで動かす。
- EXE からブラウザ画面を起動できる。既存機能はすべて動く。既存の SQLite はそのまま使える。オフラインで動く。
- 禁止: 機能の簡略化・テストの省略・起動確認だけで完了とすること・既存データの初期化・Python と Rust の混在を最終成果物に残すこと。

## 2. いまの構成(調査結果)
| 区分 | 規模 | 中身 |
|---|---|---|
| Python 本体 | 約 21,700 行・約 75 ファイル | Flask(画面と API 82 本)、waitress、業務ロジック(dbviewer/) |
| 画面(残す資産) | HTML 6・JS 約 6,100 行・CSS 4 | Jinja2 テンプレート(if/for/block/extends/macro/set だけの単純な使い方) |
| Rust(既存) | 約 1,060 行 | デスクトップ版の外枠(Tauri)。いまは Python を子プロセスで起こしている |
| VBScript | 2 本 + 起動用 | Access 取り込み(ADODB→ACE)・Excel/Word の PDF 化(COM)。**Python ではない**(Windows 標準の cscript) |
| 起動 | Start.vbs / start.bat / stop.bat | python を起こす |
| 依存 | Flask・waitress だけ | ほかは Python 標準ライブラリ |
| 試験 | Python unittest 364 件 + Playwright(画面) | Windows CI(GitHub Actions)で exe の起動確認まで |

### 機能の一覧(移行の単位)
| # | 機能 | 主な Python 部品 | API |
|---|---|---|---|
| F1 | 起動・多重起動・停止・自動終了・待機画面 | start_app, launch_guard, process_manager, server, boot_server, boot_screen, idle_exit | /api/health, /api/alive, /api/shutdown |
| F2 | 設定の保存(この PC) | app_config, config, user_settings(隣に書いて差し替え) | — |
| F3 | 記録(ログ・なぜなぜ・エラー一覧) | logging_utils, trace, why_sheet, presenters/log_view | /api/log/* |
| F4 | DB 接続・表の決まり | shared_db(FORMAT・VBADATE 関数), settings_tables, session_setup | — |
| F5 | 一覧(表示・並べ替え・絞り込み・列の設定) | simple_table, grid_data, list routes | /api/list/* |
| F6 | 行の新規・修正・削除・マスの直接編集・履歴 | simple_table, cell_edit, history, numbering, input_types | /api/list/row-*, cell |
| F7 | かんたん設定・見えない文字の点検/取り除き | easy_setup, char_check | /api/easy/* |
| F8 | 権限・ログイン・管理者パスワード | auth, access_rights, admin_password, access_log | /api/login, /api/easy/access/* |
| F9 | 設定ファイル・接続先の登録・配布設定 | settings_file, distribution, db_files, dbswitch | /api/settings/*, /api/dist/* |
| F10 | ファイルを探す・開く・プレビュー | simple_table.resolve, local_paths, ref_base, files routes, office_preview, office_bridge(cscript) | /api/file/* |
| F11 | 出力(CSV cp932/UTF-8・xlsx)・印刷 | table_browse, export, printing, vendor/xlsx_writer | /api/export/* |
| F12 | 帳票(REPORT。VBA 実出力と 0 差で照合済み) | reports/* | /api/report/* |
| F13 | 表を持ってくる・入れ替える・Access 取り込み・長時間処理 | table_bring, source_db, accdb_bridge(cscript), jobs, sqlite_toolkit | /api/settings/bring*, accdb-import, /api/jobs |
| F14 | VBA 版の道(レコード画面・帳票の SQL) | records, sql_builder, editing, filters, choices, vba_compat, record routes | /api/record/* |
| F15 | 列の追加・表の削除 | master_admin | /api/list/add-column, drop-table |
| F16 | デスクトップ版(窓) | src-tauri(Rust)+ bridge.py | — |
| F17 | 配布物づくり | scripts/make_dist.py, make_shortcuts.vbs | — |

## 3. 移行後の構成
```
DBViewer.exe(Rust、1 つ。配るときの名前は DBビューア.exe)
 ├─ Web サーバ: Axum(ブラウザ版だけ。127.0.0.1 のポート 0 = OS が割り当てる。連携契約 v1 §4。固定ポートには戻らない)
 ├─ 画面: minijinja(Jinja2 と同じ書き方)で既存テンプレートをそのまま描く。JS/CSS は exe に埋め込み
 ├─ SQLite: rusqlite(bundled = SQLite を exe に内蔵。DLL 不要)。FORMAT・VBADATE を同じ動きで登録
 ├─ 起動の形(連携契約 v1 §2): 引数なし → デスクトップ版(窓。Tauri + WebView2。ポートを開かない) /
 │    --browser → ブラウザ版 / --launcher-protocol 1 → ランチャー管理下(標準出力に JSON Lines) / --status / --stop
 ├─ 外部連携: cscript.exe + 既存の VBScript(Access 取り込み・PDF 化)を Rust から起こす(いまと同じ)
 └─ 設定・ログ・控え: いまと同じ場所・同じ書式(user_config.json・jsonl・控えのファイル名)
EXE 版の Start.vbs / start.bat / stop.bat / launcher_check.bat / launcher_stop.bat は `exe版\` に置く(中身は exe の
呼び出しだけ。CP932+CRLF)。リポジトリ直下の Start.vbs / start.bat / stop.bat は Python 版の入口のまま(R10 まで)。
(2026-12-27 指示2 で「8790〜8793」「引数なし＝ブラウザ版・--desktop＝窓」を連携契約 §2・§4 に読み替えた)
```

### Python の部品 → Rust の置き換え
| Python | Rust |
|---|---|
| Flask / waitress | axum + tokio |
| Jinja2 | minijinja(テンプレートは原則そのまま) |
| sqlite3 | rusqlite(bundled)。backup API・URI(file:////サーバ/…)・create_function も同じに |
| json / csv | serde_json / csv |
| cp932(Shift_JIS) | encoding_rs |
| unicodedata NFKC・casefold | unicode-normalization + 小文字化(同じ結果になるか試験で確かめる) |
| re(後読み 2 か所) | regex + fancy-regex(後読みの所だけ) |
| xlsx を書く(vendor) | rust_xlsxwriter |
| xlsx を読む(プレビュー) | calamine |
| subprocess(cscript・tasklist) | std::process::Command |
| ctypes(プロセス・起動時刻・窓) | windows-sys |
| threading / 長時間処理 | tokio + spawn_blocking |
| Parquet(依頼にある「必要に応じて」) | arrow / parquet(使い道が決まってから) |

## 4. 動きを変えないための確かめ方
1. **並べて比べる(差分試験)**: 移行の途中は、同じ試験用 DB に対して Python 版と Rust 版の両方へ同じ要求を送り、
   返す JSON・作るファイル・DB の中身が同じかを比べる。既存の試験 364 件の要求をそのまま再生する。
2. **画面の試験**: いまの Playwright の試験を Rust 版に向けて流す(画面の動きが同じこと)。
3. **帳票のゴールデン**: VBA の実出力(319 件)との 0 差の照合を Rust 版でも行う。
4. **Windows CI**: Python を入れない手順で exe を作り、Python が無い状態で起動・操作まで確かめる。
5. 最後に試験を Rust(cargo test)と JS(Playwright を Node で)に移し、Python の試験を取り除く。

## 5. 工程(機能単位で置き換える)
| 段 | 中身 | 完了の印 |
|---|---|---|
| R0 | 土台: Rust のワークスペース、設定(F2)、ログの書式(F3 の書く側)、起動・多重起動・ポート(F1)、Axum、テンプレート、静的ファイル、合言葉(トークン)の確かめ | 待機画面と一覧の画面の骨組みが Rust で出る |
| R1 | 読む: DB 接続(F4)、一覧(F5)、health | 一覧の差分試験が全部同じ |
| R2 | 書く: 行・マス・履歴・採番・入力の確かめ(F6)、列の追加・表の削除(F15) | 書く系の差分試験が同じ、DB の中身も同じ |
| R3 | 設定: かんたん設定・見えない文字(F7)、権限(F8)、設定ファイル・接続先・配布(F9) | 設定画面の試験が同じ |
| R4 | ファイル: 探す・開く・プレビュー(F10)、cscript 連携 | ファイル系の試験が同じ(Windows の CI でも) |
| R5 | 出力・印刷・帳票(F11・F12) | 帳票の 0 差、CSV/xlsx がバイト単位で同じか同じ中身 |
| R6 | 表を持ってくる・Access 取り込み・長時間処理(F13) | 取り込みの試験が同じ |
| R7 | VBA 版の道(F14) | レコード画面の試験が同じ |
| R8 | 記録を読む側(なぜなぜ・エラー一覧・前の場所のログ)(F3) | ログの画面の試験が同じ |
| R9 | デスクトップ版を Rust の中だけで(F16)、停止・起動用ファイル、配布物づくり(F17) | exe 1 つで窓もブラウザ版も動く |
| R10 | 試験を Rust/JS に移す、Python を取り除く、Python 無しの PC 相当で確認 | 完了条件をすべて満たす |

**12/26 の指示**: R8 が終わっても R9 には自動で入らない(R9 の前にランチャー連携の追加指示がある)。固定ポート(8790〜8793)と「引数なし＝ブラウザ版・--desktop＝窓」は作り込まない。R9 で「引数なし＝窓・--browser＝ブラウザ版・ポートは OS が割り当て」に変わる。ログには合言葉付きの URL(`/?t=…`)を書かない(「?」以降を落とす)。

段ごとに push し、Windows の CI を通してから次へ進む。途中の段でも、利用者の PC では今の Python 版を使い続けられる
(Rust 版が全部そろうまで、配布物は切り替えない)。

## 6. 気をつける所(いまの不具合の積み上げを落とさない)
- 共有フォルダ: URI は file:////サーバ/…(取り込みで現場で踏んだ)。届かないときは「無い」扱い(0.46.2)。
- 設定ファイル: 隣に書いて差し替え・.bak(0.46.3)。
- 起動・停止: PID と起動時刻の照合(0.44.0)、スリープ復帰の時計(0.35.0)、同時起動の錠、デスクトップ版の印。
- ファイル探し: 全角半角・PC 名の補い・文字列で探す・8 階層・見えない文字(0.23〜0.43)。
- 数を丸めない(0.5.1)。Python の数の文字にし方(repr)と Rust で違いが出やすい → 差分試験で確かめる。
- 文字: cp932 の出力、NFKC、日本語の並び(コードポイント順)。
- Store 版 Python の振り替えは Rust の exe では起きない(良くなる点)。

## 7. 決めてほしいこと
1. デスクトップ版(窓)とブラウザ版を、1 つの exe の起動の仕方で切り替える形でよいか。
2. 最終的な試験を Rust(cargo test)と Node の Playwright に移し、Python の試験は取り除いてよいか。
3. Parquet の使い道(例: 出力の形式に Parquet を足す)。決まらなければ今回は入れず、入れられる作りにだけしておく。
4. Access 取り込みと PDF 化は、いまと同じく Windows 標準の cscript + VBScript を Rust から起こす形でよいか
   (Python ではない。Rust だけで Access を読む手段は実用的でない)。

## 8. 見込み
置き換える Python は約 21,700 行。段ごとに数回のやり取りで進め、全部で R0〜R10 の 11 段。
途中で見つけた「いまの動き」の疑問は、勝手に変えずに書き出して確認する。

## 9. 進み具合
| 段 | 状態 | 中身・確かめたこと |
|---|---|---|
| R10 | 済(2026-12-28) | Python を取り除いた(0.49.0)。取り除く前のコミット f142a8b(印 before-r10。この環境からは印を GitHub へ送れなかった)で、差分試験 48 件・画面の試験(両方の版)・前の版との行き来・窓のボタン・zip の試し起動・連携契約 23 項目がすべて合格。試験は Rust(rs/tests/contract.rs)と Node(tools/: 画面の試験 12・入口と配布物 6・JS 1・desktop_smoke・desktop_ui_check)へ移した。配布物は tools/make_exe_dist.mjs の zip(試しに起動.bat・試し用データ・make_shortcuts.vbs 入り)。使う人の操作・データの形・保存先は変えていない |
| R9 | 済(2026-12-27) | 連携契約 v1 の対応とデスクトップ版の Rust 化(0.48.0)。rs/ をライブラリにして DBViewer.exe 1 つに(デスクトップ版は Python を使わず、窓の要求を本体の振り分けへ直に渡す。ポートを開かない)。ブラウザ版はポート 0・URL は入口だけ(合言葉を URL に付けない)。`--launcher-protocol 1`・ready/error の通知・`--status`・`--stop`(処理中・未保存なら 3、`--force` で止める)・別モードは already_running_other_mode・2 つ目は reused。Python 版とは同時起動の錠(app.lock)で同時に動かない。保存していない変更を画面から心拍で知らせる(dirty.js)。自動終了は表の画面 3 分・裏の画面 12 時間・閉じた知らせは今のまま 8 秒・スリープ中は数えない・処理中と未保存なら終わらない。印刷・プレビューの窓も心拍を送る。一覧の詳細欄は user_config の `list_detail` へ(ブラウザ版は既定から・デスクトップ版は前の値を引き継ぐ)。EXE 版の入口は `exe版\`、配布物は scripts/make_exe_dist.py。確認: tests/test_contract.py・test_ui_unsaved.py・test_exe_entry.py、Windows の CI で contract/contract_check.ps1 -Strict。**R10 には入らない(実機での確認待ち)** |
| R8 | 済(2026-12-26) | 記録を読む側: `/api/log/client`・`events`・`chain`・`open`・`sheet`(GET/POST)・`export`・`summary`。出来事の呼び名・画面の名前・なぜなぜの下書き(事実だけ)・なぜなぜシートの保存(PC ごとの jsonl、いちばん新しい保存が効く)・エラー一覧の CSV(Shift_JIS、ログの置き場所の 書き出し へ。ダウンロードしない)・前の置き場所とほかの PC の記録も読む。思わぬエラーの記録に「かかった時間」を足した(Python に合わせた)。例外の場所(トレースバック)は Python にしか無いので比べない。差分試験 +2 件。**R9 には入らない(ランチャー連携の指示待ち)** |
| R7 | 済(2026-12-26) | VBA 版の道: レコードの編集画面(`/record`・`/api/record/form`・`execute`・`choices`・`new-code`・`open-file`・`icon`)と一覧の 1 マスの直し(`/api/list/cell`・`value`)、`/master`・`/browse` は一覧へ。入力形式の解釈(自由・専用フォーム・表示だけ・自動・カレンダー・数値・数値変換・マスタ・フィールド・フォルダ・ルール適用外)、adoSQL(質問 → はい/いいえ → 書く。VBA の癖のまま)、履歴(H_)・採番(GetNewNo・GetNewCode)・マスタ連動・ICON・ファイル参照、画面が読んだときの行と違えば書かない。差分試験 +2 件(画面の HTML・40 余りの要求の答え・本体と履歴の DB の中身・記録・閲覧のみ) |
| R6b | 済(2026-12-26) | 長時間処理(`/api/jobs`): 走っているものと最近の 20 件・段(文言が変わったら次の段)・`cache/jobs.json` に残す・前の起動で実行中だった記録は「中断」に倒す・同時に 2 つ走らせない。停止(`/api/shutdown`)は処理中なら止めずに理由を返す(force で中断)、自動終了も処理中は落とさない、health の `job`。Access 取り込み(`/api/settings/accdb-import`): 元・保存先の決め方(フォルダだけなら同じ名前・拡張子の付け替え)と、変換を長時間処理で走らせる。記録の例外の欄を例外そのものの文で書けるようにした(`log.exception` と同じ)。差分試験 +1 件(中断への倒し方・断り・取り込みの失敗まで・記録)と Rust の試験(1 つずつ) |
| R6a | 済(2026-12-26) | 表を持ってくる・入れ替える(`/api/settings/table-bring/plan`・`upload`・`table-bring`・`table-refresh`): 無い表だけ作る・もうある表は入れ替える(Access で足した列は足す)か作り直す(今の表は `表_作り直す前_日時` で残す)・Web 版が書く表(メインテーブル・H_)・ID・控えの表は入れ替えない・書く前の控え・取り込み診断(`dbviewer_取り込み診断_PC名_日付.log`)。取り込み元を読む部品(手元へ写してから読む・読む鍵を取って写す・開けるまで手を変える・ファイルごとに UTF-8 か CP932 かを決める。CP932 は Python から作った表 `cp932_decode.bin`)。Access の変換部品(cscript → `bridge.vbs` → TSV → .sqlite3。型・`管理番号` の索引・`.tmp` に書いてから差し替え)と保守用の入口 `dbviewer import-accdb 元 先`。差分試験 +4 件(答え・本体の DB の中身・取り込み診断・記録・CP932 の表・アップロード・閲覧のみ・TSV から作るファイルが同じ) |
| R5b | 済(2026-12-26) | 帳票(`/api/report/run`): REPORT(作業標準管理。13 列・作業NO の頭で空行・小計・Total・GrandTotal・罫線)・SUITOUREPORT・DAITYOREPORT・GIKAKUREPORT、画面で絞った行(管理番号・rowid)だけで作る、印刷用 HTML(A4 縦・列の幅・縮小)。一覧 SQL(VBA の CODESQL: マスタ結合・金額・追加表示・ソート・初期フィルタ・別名の補い。R7 でも使えるよう絞り込みも移した)と DB の関数 FORMAT(`#,##0`。0.5 は 0 から遠い側へ)・VBADATE。VBA の CDate・Val・CStr(有効 15 桁)。SQL の書き間違いの文は Python(sqlite3)と同じく SQLite の文だけにした。差分試験 +2 件(実データの写しの帳票が 1 字も違わない・結合と金額と日付の比較・4 種の帳票・設定の誤り・記録) |
| R5a | 済(2026-12-26) | 出力(`/api/export/settings`・`/api/export`・`/api/export/open`): CSV・TSV(Python の csv と同じ囲み方)・xlsx(シート 1 枚。先頭 0・16 桁以上の数字は文字のまま)、CP932(書けない字は「?」)か UTF-8(BOM 付き)、同じ名前は `_2`。CP932 は Python の cp932 から作った対応表(`rs/assets/cp932_encode.bin`)で書く(WHATWG の Shift_JIS とは `¥`・`−`・`ⅰ` などで違うため)。印刷(`/api/print`・`/report/preview`): A4 横・列の幅の見積もり・縮小・見出しの繰り返し。型紙は `rs/assets/print_*`(作り方は `rs/assets/gen_r5.py`)。差分試験 +3 件(CSV はバイト単位・xlsx は zip の各部品の中身が同じ・印刷の HTML が 1 字も違わない・型紙) |
| R4b | 済(2026-12-26) | Excel・Word のプレビュー: .xlsx・.xlsm をシートのタブで 1 枚ずつ表に(日付の書式・共有文字・隠しシートの数・2,000 行 × 100 列まで)、.docx を段落・見出し・太字・表に。古い .xls・.doc と標準で読めないものは、その PC の Excel・Word に PDF にしてもらう(cscript と Python 版と同じ `office_pdf.vbs`。待つ画面・シートごとの PDF・6 つまで覚える・90 秒で止める)。起こした Excel・Word の PID と作成時刻を覚え、その PID だけを止める(`runtime/office_processes.json`。起動時と終わるときに残りを片付ける)。zip と XML は Rust の部品(zip・roxmltree)で読む。見た目の型紙は Python から作った `rs/assets/office_page.html`・`office_tabs.js`(差分試験が古さを見張る)。差分試験 +2 件(8 種のファイルのプレビューが 1 字も違わない・型紙) |
| R4a | 済(2026-12-26) | ファイルの列: 押す前に探す(`/api/file/check`)・現物を開く(`/api/file/open`。Windows は ShellExecute)・プレビュー(`/api/file/preview`。PDF・画像・テキスト(UTF-8 か Shift_JIS)・URL の枠・同じ名前がいくつもあるときに選ばせる窓)、場所の決まりを試す(`/api/easy/try-place`)。探し方(サブフォルダの目録 5 分・全角半角を問わない名前・`*`・文字列で探す・似た名前)、届かない `\\PC名\…` の読み替え(PC 名の頭の抜け・この PC の同じフォルダ・デスクトップ)、どこまで辿れたかの説明。似た名前の順を揃えるため Python の `difflib` を移した。記録の警告の間引きを Python と同じく「文の型」で見る道も足した。差分試験 +2 件(60 余りの要求の答え・プレビューの中身と頭書き・記録・try-place 14 通り) |
| R3b | 済(2026-12-26) | 設定画面(`/settings`。点検の欄・タブの印・状態)、`/api/settings/state`・`save`(接続先・記録の置き場所・出力先・参照先など。壊れた DB は断る)・`db-files`・`db-choices`・`db-forget`・`db-clear`・`open-db`・`dbs`(接続先の一覧を足す・直す・消す。ほかの PC が先に変えていたら書かない)、フォルダを選ぶ(`/api/fs/list`。デスクトップ・ドライブ)、配布設定(`/api/dist/state`・`export`・`reapply`・`remove`。中身の指紋・はじめに読む.txt・管理者の鍵)と起動時の読み込み、エラーの数の印(なぜなぜシートの未解決)。起動時に「いまいるフォルダ」をローカル領域の work へ移す(Python と同じ)。取り込み元の開き方(写し → 読み取り専用 → 素のパス)の知らせを揃えた。差分試験 +5 件(状態・画面の HTML が 1 字も違わない・保存と接続先・配布設定のファイルの中身・記録の置き場所・閲覧のみ) |
| R3a | 済(2026-12-26) | ログイン・権限の画面(`/login`・`/api/session`・`/api/login`・`/api/logout`・`/api/easy/rights`)、設定ファイルを決める(`/api/easy/settings-file`)、管理者パスワード(PBKDF2-SHA256・20 万回。鍵は 30 分・5 回まちがえたら 30 秒)とアクセス権限の行を足す・直す・消す(`/api/easy/access/*`。書く前に控え・ほかの PC が先に変えていたら書かない)、かんたん設定(`/api/easy/state`・`columns`・`values`・`retire`)、見えない文字の点検・取り除き(`char-check`・`char-clean`)。記録にパスワードを残さない(送った値を伏せ字にする)。差分試験 +4 件 |
| R2 | 済(2026-12-26) | 一覧で書く道: 行の入力欄・直す・足す・消す(`/api/list/form`・`row-save`・`row-add`・`row-delete`。値の変え方: チェックの書き方・日付・数・選択肢・自動の人)、列の見せ方の保存・戻す(`view`)、列の追加・表の削除(書く前の控えは SQLite の backup)。R0 の取りこぼしも揃えた: 応答の守りの頭書き(nosniff・SAMEORIGIN・no-referrer)と控えの決まり(no-store / 版つきは immutable)、記録番号(X-Request-Id)、書く要求を 1 つずつ通す、操作の記録(jsonl: 画面・要求・断り・思わぬエラー・警告・起動・終了。古い記録の掃除)、静的ファイルの ETag と 304、自動終了の見張り(心拍・閉じた合図・裏に回った画面・スリープ明け)。差分試験 +4 件(頭書き・40 余りの書く操作の答え・DB の中身(値の型まで)・記録の行が全部同じ・権限が無いとき・自動終了) |
| R1 | 済(2026-12-25) | rusqlite(同梱)。見る DB の決め方(古い 5 つの設定からの移し替え・接続先のいちばん上)、設定ファイル(無ければ作り、この PC の接続先と梱包資材マスタの権限を写す)、全般設定・<表>_設定 の読み込みと列名の点検、かんたん設定の読み方(設定ファイル → 0.21.0 の置き場 → DB の中)、一覧の行・列の種類・列の見せ方・編集の仕様・選択肢・クリック、`POST /api/list/data`。権限(アクセス権限の表・前回の結果・開発者・Access.log)も一覧の答えに要るのでここで移した。差分試験 +6 件(全部の表で一覧の答えが同じ・値の書き方(小数・指数・BLOB・NULL)・かんたん設定・DB の中の設定・閲覧のみ・DB が無いときの断り・Access.log の行) |
| R0 | 済(2026-12-25) | `rs/`(Rust 版)。設定(app.json・user_config.json を隣に書いて差し替え)、ログ(同じ書式・場所・名前)、多重起動(同じ main.lock・app.lock、PID と起動時刻)、Axum、テンプレート(minijinja。文字の逃がし方を Jinja2 に揃えた)、静的ファイルの埋め込み、合言葉・Host・別のサイトの守り、待機画面(Python から作った型紙)、/api/health・alive・shutdown。Rust の試験 17 件、差分試験 11 件(health の答え・守り・静的ファイル全部のバイト・一覧の画面の HTML が 1 字も違わない・ロックの形・ログの行) |

R0 で見つけて揃えた違い: テンプレートが `/` を `&#x2f;` にしていた、帯の利用者が空だった、準備の段の名前(done)。
帯の「権限」は R1 で揃えた(伏せるのをやめた)。R3 には権限の画面(行を足す・直す・消す)と管理者の鍵が残る。
R2 で決めたこと: `/api/list/cell`・`/api/list/value`(VBA 形式の登録の決まり `editing.execute`: 履歴・採番を通る)は、レコード画面と同じ部品なので **R7 で一緒に移す**(いまの画面はどの表も simple の道なので呼ばれない)。
R2 の違い(記録の中だけ): 思わぬエラーの記録の `exc.tb`(Python のトレースバック)は Rust では空。警告を記録に拾うときの `where`(Python はファイル名:行)は Rust ではモジュール名。同じ警告を 1 分に 1 度に間引くとき、Python は文の型で、Rust は文そのもので見る。起動の記録の `python`(版)は `runtime: rust` にした。
R6a の違い: アップロードのファイル名の `\\x` は Python(werkzeug)と同じく `x` に戻す(ふつうのブラウザはファイル名だけを送る)。Windows では頭のドライブ(`C:`)も外す(Python の `Path.name` と同じ。最初の版は外さず、置き場所の外を指していたのを CI で見つけて直した)。Access を選んだときの変換(cscript)は、ACE の入った Windows でしか試せない。
R4b の確かめの限り: 本物の Excel・Word に PDF にしてもらう道(go=1)は、Office の入った Windows でしか試せない(CI の Windows には Office が無い)。実機で確かめる。配る形(R10)には `dbviewer/office_bridge/office_pdf.vbs` を必ず入れる。
R4a の違い: テキストの Shift_JIS は Rust では WHATWG の Shift_JIS で読む(Python の cp932 と、外字の範囲などで読める字が少し違うことがある。推測)。
R3b で後の段に回したもの: `/api/settings/table-bring`・`table-refresh`・`accdb-import`(長い処理)は R6、記録の画面となぜなぜシートを書く側は R8。取り込み元の「手元への写し」は R6 で移す(いまは中身が sqlite3 かを確かめて読み取り専用で開く)。
R3b の違い: OS の理由の文は Rust の文(Windows は `[WinError n] 文: '場所'` の形に揃えたが、文の言い回しが少し違うことがある)。
R3a で後の段に回したもの: `/api/easy/try-place`(場所の決まりを本当に探して試す)は、ファイルを探す部品(F10)と一緒に R4 で移す。
R2 で後の段に回したもの: 起動時の配布設定の読み込み(R3)、残った Excel・Word の片付け(R4)、停止・自動終了の「処理中は落とさない」(長時間処理を移す R6)。
R1 の推測: Access.log の OS の欄は Windows では `Windows 11 (10.0.ビルド)` の形にしたが、Python の `platform.version()` と 1 字も同じかは Windows の CI でしか確かめられない(差分試験はこの欄を比べていない)。
