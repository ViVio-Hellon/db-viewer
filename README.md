# db-viewer

Excel VBA + Access（.accdb）で動いている「汎用システム」（現在は progNo=4 作業標準管理システム）を、
既存の python-web-tools（梱包資材総合ツール）の基盤に載せて Web システムとして移植するためのリポジトリです。

現在の状態: **Phase 0〜8 の実装・検証・文書まで完了。0.2.0 で一覧を Web の表に作り直し、参照・出力・帳票を Excel 前提から外した。0.3.0 で脱 Excel・脱 .accdb に絞り、0.4.0 で操作の記録(記録番号・なぜなぜ分析)を足し、0.5.0 でマスタ管理から列と行を足せるようにし、0.6.0 で**デスクトップ版(Tauri/Rust の窓。ポートを使わない)**を足した(ブラウザ版も予備として残す)。0.7.0 で設定の表が無い・合わない DB でも開くようにし、0.8.0 で**設定を「見る DB」と「列ごとの 表示・入力・印刷」だけ**にし(どの表も一覧・マスタ管理で見て直す)、0.9.0 で作業標準管理_設定 も使わずに統一し、0.11.0 で**ログ**(なぜなぜシート・CSV・出力先の指定)を仕立て直し、0.12.0〜0.14.0 で列ごとの**クリックで実行**(値をコピー・現物を開く・プレビュー。Excel・Word・PDF・URL。古い .xls/.doc は Excel・Word で PDF にして見せる)を足した。0.16.0 で権限を梱包資材マスタの「アクセス権限」による**編集可 / 閲覧のみ**にした(Level・パスワードはやめた)。0.17.0 でアクセス権限を管理者パスワードで直せるようにし、0.18.0 で表を見て直す画面を**一覧だけ**にした(マスタ管理・閲覧・出力はなくした)。0.19.0 で接続先を **DB ファイルのパス 1 つ**にした(システムの選択・オンライン/オフライン・フォルダ 2 つはやめた)。0.20.0 で上の帯の DB の名前から、最近開いた DB・同じフォルダの .sqlite3 に 1 回で切り替えられるようにした。0.21.0 でかんたん設定の保存先を DB の外のフォルダにもできるようにし、0.22.0 で **権限・かんたん設定・接続先 を 1 つの設定ファイル**(ファイル名を決める。無ければ作る)にまとめ、接続先をコンボボックスで選ぶようにした。0.23.0 でクリックの場所に `{作業NO}_{作業名}` のような同じ行のほかの列を書けるようにし、全角・半角を問わずファイルを探すようにした(0.24.0 でサブフォルダも。同じ名前が何か所にもあれば選ばせる)。0.26.0 で場所に `*` を書けるようにし、案内(列名ボタン・例・試す)を付けた。** 起動と使い方は [docs/05_起動と使い方.md](docs/05_起動と使い方.md)、VBA との照合結果と意図した差異は [docs/06_検証結果と意図した差異.md](docs/06_検証結果と意図した差異.md)。

## ドキュメント

| ファイル | 内容 |
|---|---|
| [docs/01_VBA解析.md](docs/01_VBA解析.md) | VBA の全体像（モジュール構成・業務フロー・設定テーブル仕様・判定/計算ロジック・依存/出力/エラー処理/ハードコード） |
| [docs/02_python-web-tools調査.md](docs/02_python-web-tools調査.md) | 既存 python-web-tools の部品ごとの流用判定 |
| [docs/03_移植計画.md](docs/03_移植計画.md) | VBA → Python Web 機能対応表、追加確認事項（Access→SQLite・共有・競合・長時間放置・多重タブ・設定タブ・印刷）への設計方針、提案ディレクトリ、工程、検証計画 |
| [docs/04_不明点・判断事項.md](docs/04_不明点・判断事項.md) | 不明点 20 件と判断事項 D1〜D10（全部推奨案で確定）、受領資料から分かったこと、帳票で確定したこと |
| [docs/05_起動と使い方.md](docs/05_起動と使い方.md) | 配布先 PC に必要なもの、起動、Access 取り込み、画面ごとの使い方（VBA との対応）、記録の場所、困ったとき |
| [docs/06_検証結果と意図した差異.md](docs/06_検証結果と意図した差異.md) | 実データで VBA と突き合わせた結果、意図した差異、VBA の癖を残したもの、未検証の範囲 |
| [docs/07_ログとなぜなぜ分析.md](docs/07_ログとなぜなぜ分析.md) | ログ(何が残るか・出力先・記録番号)、なぜなぜシート・CSV への書き出し・未対策のエラー数、エラーをなぜなぜ分析でたどる手順 |
| [docs/08_デスクトップ版.md](docs/08_デスクトップ版.md) | デスクトップ版(Rust/Tauri の窓 + Python)の作り、移行前の機能維持の確認、ブラウザ版と同時に動かない仕組み、作り方と配り方(make_dist / make_shortcuts) |
| [docs/09_かんたん設定.md](docs/09_かんたん設定.md) | 設定は 見る DB と 列ごとの 表示・入力(文字・コンボボックス・スピンボタン・カレンダー)・印刷 だけ。どの表も一覧で見て直す。DB を替えたときの設定の動き |
| [CHANGELOG.md](CHANGELOG.md) | 変更履歴 |
| [FOUNDATION_ORIGIN.md](FOUNDATION_ORIGIN.md) | python-web-tools から複製・移植したもの（表を持ってくる を含む） |

全体像を 1 ページにまとめたアーティファクト（解析・計画・実装結果）: https://claude.ai/artifact/Y9HQ4CCojyStfStYYxH2yj

## 前提（配布先 PC の制約）

- 0.49.0 から **Python を使わない**(DBViewer.exe 1 つ。本体は Rust の `rs/`、窓は `src-tauri/`)。現場の PC に
  Python・Rust・Node などを入れる必要は無い。Python 版はブランチ `before-r10`(コミット f142a8b)まで。戻し方は [docs/戻し方_R10前.md](docs/戻し方_R10前.md)
- Access の読み取りは `cscript.exe → VBScript → ADODB.Connection → Microsoft ACE OLE DB → .accdb` の経路のまま
- 業務データは共有フォルダ上の SQLite（.sqlite3）。設定・ログの置き場所と形は前の版と同じ

## 起動とテスト

```
DBビューア.exe                     # デスクトップ版(窓。ポートを開かない)
Start.vbs                          # ブラウザ版(DBビューア.exe --browser)
試しに起動.bat                     # 試し用データの写しで起こす(本番の設定・共有 DB に書かない)
DBビューア.exe --status / --stop   # 状態・停止(連携契約 v1。docs/連携契約_v1.md)
cd rs && cargo test -- --test-threads=1        # 本体の試験(連携契約の結合試験を含む)
cd tools && npm install && npm test             # 画面の試験(Playwright)・入口と配布物の試験
cd src-tauri && cargo test --release           # 外枠の試験
```

配り方: GitHub Actions の成果物の `DBViewer_EXE.zip` を配る(`node tools/make_exe_dist.mjs --zip` で作れる)。
展開したフォルダの `試しに起動.bat` で試せる。配った先で `scripts\make_shortcuts.vbs` を押すとショートカットができる。
同じ設定で始めさせたいときは、先に 設定 →「配布設定」で書き出す(配った先が起動時に読み込む)。

初回は 設定 → Access 取り込み で `.accdb` を `.sqlite3` にします（Windows の cscript + ACE）。
その後に Access で足した表は「表を持ってくる…」で表ごとに足せます（本体を丸ごと差し替えない）。

## 構成

```
rs/                 本体(Rust): 画面の振り分け・業務の処理・連携契約(control.rs)・ブラウザ版の待ち受け
src-tauri/          DBViewer.exe(窓。rs を組み込む)
app/static・templates  画面(exe に埋め込む)
dbviewer/*.vbs      Access を読む・Excel/Word を PDF にする VBScript(実行時に exe の隣から読む)
config/app.json     app_id・表示名・版
exe版/              配布物の入口(Start.vbs・start.bat・stop.bat・launcher_check.bat・launcher_stop.bat・試しに起動.bat)
scripts/make_shortcuts.vbs  配った先でショートカットを作る
tools/              試験と配布物づくり(Node。CI と開発の PC だけ)
contract/           連携契約の確認スクリプト(ランチャーの原本の写し)
tests/fixtures/     基準データ(実データ由来。試し用データの元)
docs/               解析 / 調査 / 計画 / 移行設計 / 連携契約
```
