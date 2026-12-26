//! 表を持ってくる(Access で作った表を、いまの本体 .sqlite3 へ足す・最新にする。Python 版 `dbviewer/table_bring.py`)。
//!
//! - **無い表しか作らない**(「持ってくる」)。同じ名前の表があれば断る
//! - もうある表は「入れ替える」(列が同じか Access で列を足しただけ)か「作り直す」(列が消えた。今の表は
//!   `表_作り直す前_日時` で残す)
//! - Web 版がふだん書き込む表(メインテーブル・H_ 履歴)、ID、控えの表は入れ替えない
//! - 1 つの表は作る + 中身を入れる を 1 回で確定する。書く前に本体を手元の `backup` へ写す
//! - 読むのはいつも .sqlite3。.accdb / .mdb は Access 取り込みと同じ経路(cscript)で作業フォルダに変換してから読む

use crate::source_db::{self, qi, SVal};
use crate::web::AppState;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

pub const REFUSE_NO_FILE: &str = "no_file";
pub const REFUSE_NO_DEST: &str = "no_dest";
pub const REFUSE_SAME_FILE: &str = "same_file";
pub const REFUSE_NOTHING: &str = "nothing";
pub const REFUSE_EXISTS: &str = "exists";
pub const REFUSE_WRITE_FAILED: &str = "write_failed";
pub const REFUSE_CONVERT: &str = "convert_failed";
const ACTION_REFRESH: &str = "refresh";
const ACTION_REBUILD: &str = "rebuild";
const REGISTRY: &str = crate::db::BROUGHT_REGISTRY;
const READ_ENGINE: &str = "cscript → ADODB → ACE OLE DB";
const LOGGER: &str = "table_bring";
pub const UPLOAD_LIMIT: u64 = 1024 * 1024 * 1024;

#[derive(Default, Clone)]
pub struct Candidate {
    pub name: String,
    pub rows: i64,
    pub columns: Vec<String>,
    pub exists: bool,
    pub suspect: i64,
    pub current_rows: i64,
    pub refresh_why: String,
    pub added_columns: Vec<String>,
    pub removed_columns: Vec<String>,
    pub import_loses: Vec<String>,
}

impl Candidate {
    fn action(&self) -> &'static str {
        if !self.exists {
            ""
        } else if !self.removed_columns.is_empty() {
            ACTION_REBUILD
        } else {
            ACTION_REFRESH
        }
    }
    fn can_bring(&self) -> bool {
        !self.exists
    }
    fn can_refresh(&self) -> bool {
        self.exists && self.refresh_why.is_empty()
    }
}

#[derive(Default)]
pub struct Plan {
    pub source: String,
    pub dest: String,
    pub ok: bool,
    pub message: String,
    pub candidates: Vec<Candidate>,
    pub dest_note: String,
    pub converted: String,
    pub converter: String,
}

#[derive(Default)]
pub struct BringResult {
    pub ok: bool,
    pub message: String,
    pub reason: String,
    pub brought: Vec<(String, usize)>,
    pub backup: String,
    pub refreshed: Vec<(String, i64, i64)>,
    pub kept_old: Vec<(String, String)>,
}

fn refuse(message: impl Into<String>, reason: &str) -> BringResult {
    BringResult { ok: false, message: message.into(), reason: reason.into(), ..Default::default() }
}

/// 表の名前の比べ方。sqlite3 と同じく英字の大文字・小文字だけを区別しない。
fn fold(name: &str) -> String {
    name.chars().map(|c| c.to_ascii_lowercase()).collect()
}

fn by_fold(names: &[String]) -> HashMap<String, String> {
    names.iter().map(|n| (fold(n), n.clone())).collect()
}

pub fn is_access(p: &Path) -> bool {
    let s = crate::files::py_suffix(&crate::local_paths::name(p)).to_lowercase();
    s == ".accdb" || s == ".mdb"
}

static CONVERTED: LazyLock<Mutex<HashMap<String, ((u64, u128), PathBuf)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn stamp_of(p: &Path) -> std::io::Result<(u64, u128)> {
    let m = std::fs::metadata(p)?;
    Ok((m.len(), m.modified()?.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)))
}

/// Access を .sqlite3 にする(Access 取り込みと同じ bridge)。同じ Access を何度も変換しない。
fn convert(st: &AppState, src: &Path) -> Result<PathBuf, String> {
    let stamp = stamp_of(src).map_err(|e| crate::logging::os_error_text(&e, src))?;
    let key = src.display().to_string();
    let cached = CONVERTED.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned();
    if let Some((s, p)) = &cached {
        if *s == stamp && p.is_file() {
            return Ok(p.clone());
        }
    }
    let work = st.conf.local_dir("work");
    let _ = std::fs::create_dir_all(&work);
    let stem = crate::local_paths::name(src);
    let stem = &stem[..stem.len() - crate::files::py_suffix(&stem).len()];
    let out = work.join(format!("表を持ってくる_{stem}_{}.sqlite3", chrono::Local::now().format("%Y%m%d_%H%M%S")));
    if let Err(e) = crate::accdb::import_accdb(src, &out, None) {
        let _ = std::fs::remove_file(&out);
        // cscript・TSV の失敗はその文のまま、ほかは「変換できませんでした」を添える(Python と同じ)
        return Err(if e.kind == "BridgeError" { e.message } else { format!("Access を変換できませんでした。{}", e.message) });
    }
    if let Some((_, old)) = cached {
        let _ = std::fs::remove_file(old);
    }
    CONVERTED.lock().unwrap_or_else(|e| e.into_inner()).insert(key, (stamp, out.clone()));
    crate::logging::info(LOGGER, &format!("Access を変換しました: {} → {}", src.display(), out.display()));
    Ok(out)
}

fn readable(st: &AppState, src: &Path) -> Result<(PathBuf, &'static str), String> {
    if is_access(src) {
        return convert(st, src).map(|p| (p, READ_ENGINE));
    }
    Ok((src.to_path_buf(), ""))
}

/// 文字化けの疑いがある行の数(置き換え文字 U+FFFD を含む行)。
fn suspect_rows(path: &Path, table: &str, columns: &[String]) -> i64 {
    if columns.is_empty() {
        return 0;
    }
    let cond = columns.iter().map(|c| format!("instr(CAST({} AS TEXT), char(65533)) > 0", qi(c))).collect::<Vec<_>>().join(" OR ");
    match source_db::read_query(path, &format!("SELECT COUNT(*) AS n FROM {} WHERE {cond}", qi(table)), &[]) {
        Ok(rows) => rows.first().and_then(|r| r.first()).map(|v| v.1.as_i64()).unwrap_or(0),
        Err(_) => 0,
    }
}

/// ドロップされたファイルを手元の作業フォルダへ置く。(置いた場所, 断る理由)。
pub fn save_upload(st: &AppState, filename: &str, data: &[u8]) -> Result<PathBuf, String> {
    // Python `Path(name.replace("\\", "/")).name`: ファイル名の部分だけ(Windows では頭のドライブ「C:」も外れる)。
    // フォルダやドライブを含む名前で、置き場所の外へ書かせない
    let name = crate::local_paths::name(Path::new(&filename.replace('\\', "/")));
    let suf = crate::files::py_suffix(&name).to_lowercase();
    if ![".accdb", ".mdb", ".sqlite3", ".db"].contains(&suf.as_str()) {
        return Err("Access(.accdb / .mdb)か sqlite3(.sqlite3 / .db)のファイルを落としてください。".into());
    }
    let folder = st.conf.local_dir("work").join("表を持ってくる");
    let target = folder.join(&name);
    let r = crate::paths::make_dirs(&folder).map_err(|(e, p)| crate::logging::os_error_text(&e, &p)).and_then(|_| {
        if data.len() as u64 > UPLOAD_LIMIT {
            return Err("大きすぎます".into());
        }
        std::fs::write(&target, data).map_err(|e| crate::logging::os_error_text(&e, &target))
    });
    if let Err(e) = r {
        let _ = std::fs::remove_file(&target);
        return Err(format!("ファイルを受け取れませんでした({e})"));
    }
    CONVERTED.lock().unwrap_or_else(|e| e.into_inner()).remove(&target.display().to_string());
    crate::logging::info(LOGGER, &format!("持ってくるファイルを受け取りました: {} ({} バイト)", target.display(), data.len()));
    Ok(target)
}

/// 書き先 = いまの接続先の本体(.sqlite3)。
fn dest(st: &AppState) -> Option<PathBuf> {
    let p = crate::shared::Shared::new(&st.settings, &st.conf).db_path();
    if p.is_file() { Some(p) } else { None }
}

fn dest_missing_why(st: &AppState) -> String {
    format!("書き先の本体が見つかりません: {}。設定 → 接続先 を確かめるか、先に「Access から取り込む」で本体を作ってください。", crate::shared::Shared::new(&st.settings, &st.conf).db_path().display())
}

fn same(a: &Path, b: &Path) -> bool {
    crate::paths::py_resolve(a) == crate::paths::py_resolve(b)
}

fn main_table(dest: &Path) -> String {
    match source_db::read_query(dest, &format!("SELECT {} AS v FROM {} WHERE {} = ?", qi(crate::db::PRESET), qi(crate::db::SET_TABLE), qi(crate::db::ITEM_NAME)), &[&"メインテーブル名"]) {
        Ok(rows) => rows.first().and_then(|r| r.first()).map(|v| v.1.text_or_empty()).unwrap_or_default(),
        Err(_) => String::new(),
    }
}

/// Web 版がふだん書き込む表。Access から入れ替えない。
fn tool_owned(dest: &Path) -> Vec<(String, String)> {
    let mut owned: Vec<(String, String)> = Vec::new();
    let mut put = |k: String, v: &str| {
        match owned.iter_mut().find(|(n, _)| *n == k) {
            Some(x) => x.1 = v.into(),
            None => owned.push((k, v.into())),
        }
    };
    let main = main_table(dest);
    if !main.is_empty() {
        put(main, "Web 版の一覧で登録・修正する表です(メインテーブル)。Access の中身で入れ替えると Web 版で登録した行が消えます");
    }
    for name in source_db::list_tables(dest) {
        if name.starts_with(crate::db::HISTORY_PREFIX) {
            put(name, "Web 版が書き込む履歴の表です");
        }
    }
    put(crate::db::ID_TABLE.into(), "マスタ管理で直す表です(書き間違えると誰も入れなくなるため)");
    put(REGISTRY.into(), "このツールの控えの表です");
    owned
}

/// 設定で使っている列(`<表>_設定` の項目名・フィルタの列)。
fn used_columns(dest: &Path, table: &str) -> Vec<String> {
    let mut used: Vec<String> = Vec::new();
    let names = source_db::list_tables(dest);
    let conv = format!("{table}{}", crate::db::SETTING_SUFFIX);
    let read = |sql: String| source_db::read_query(dest, &sql, &[]).map(|rows| rows.into_iter().map(|r| r.first().map(|v| v.1.text_or_empty()).unwrap_or_default()).collect::<Vec<_>>());
    if names.contains(&conv) {
        match read(format!("SELECT {} AS v FROM {}", qi(crate::db::ITEM_NAME), qi(&conv))) {
            Ok(v) => used.extend(v),
            Err(_) => return used,
        }
    }
    if table == main_table(dest) && names.iter().any(|n| n == crate::db::FLT_TABLE) {
        match read(format!("SELECT {} AS v FROM {}", qi("フィルタ"), qi(crate::db::FLT_TABLE))) {
            Ok(v) => used.extend(v),
            Err(_) => return used,
        }
    }
    let mut out: Vec<String> = Vec::new();
    for c in used {
        if !c.is_empty() && !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

fn compare_columns(found: &mut Candidate, have: &[String], table: &str, dest: &Path) {
    found.added_columns = found.columns.iter().filter(|c| !have.contains(c)).cloned().collect();
    found.removed_columns = have.iter().filter(|c| !found.columns.contains(c)).cloned().collect();
    let reads = used_columns(dest, table);
    found.import_loses = found.removed_columns.iter().filter(|c| reads.contains(c)).cloned().collect();
    found.refresh_why = refresh_why(table, found, dest);
}

fn refresh_why(table: &str, found: &Candidate, dest: &Path) -> String {
    if let Some((_, why)) = tool_owned(dest).into_iter().find(|(n, _)| n == table) {
        return format!("{why}。Access の中身では入れ替えません");
    }
    if found.suspect > 0 {
        return format!("文字化けの疑いがある行が {}行 あります。Access の中身を確かめてから読み直してください", found.suspect);
    }
    if found.columns.is_empty() {
        return "Access の表に列がありません".into();
    }
    String::new()
}

fn comma(n: i64) -> String {
    crate::db_files::comma(n)
}

/// 持ってくるファイルの中を見る。**書かない。**
pub fn plan(st: &AppState, source_path: &str) -> Plan {
    let mut out = Plan { source: crate::pyval::strip(source_path).to_string(), converter: READ_ENGINE.into(), ..Default::default() };
    if out.source.is_empty() {
        out.message = "持ってくるファイルを選んでください。".into();
        return out;
    }
    let src = PathBuf::from(&out.source);
    if !src.is_file() {
        out.message = format!("ファイルが見つかりません: {}", crate::local_paths::norm(&src).display());
        return out;
    }
    let Some(dst) = dest(st) else {
        out.message = dest_missing_why(st);
        return out;
    };
    out.dest = dst.display().to_string();
    out.dest_note = format!("書き先: {}", dst.display());
    if same(&src, &dst) {
        out.message = "選んだのは、いま使っている本体そのものです。Access(.accdb)か、Access から変換した別のファイルを選んでください。".into();
        return out;
    }
    let (rd, engine) = match readable(st, &src) {
        Ok(x) => x,
        Err(e) => {
            out.message = e;
            return out;
        }
    };
    if is_access(&src) {
        out.converted = format!("Access を .sqlite3 に変換して読みました(読み取り: {engine})");
    }
    let names_all = source_db::list_tables(&rd);
    let existing = by_fold(&source_db::list_tables(&dst));
    let counts: HashMap<String, i64> = source_db::table_counts(&rd).into_iter().collect();
    let internal = names_all.iter().filter(|n| source_db::is_access_internal(n)).count();
    let names: Vec<String> = names_all.into_iter().filter(|n| !source_db::is_access_internal(n) && n != REGISTRY).collect();
    let dest_counts: HashMap<String, i64> = source_db::table_counts(&dst).into_iter().collect();
    for name in &names {
        let columns = source_db::columns(&rd, name);
        let here = existing.get(&fold(name)).cloned();
        let mut found = Candidate { name: name.clone(), rows: counts.get(name).copied().unwrap_or(0).max(0), suspect: suspect_rows(&rd, name, &columns), columns, exists: here.is_some(), ..Default::default() };
        if let Some(h) = here {
            found.current_rows = dest_counts.get(&h).copied().unwrap_or(0).max(0);
            compare_columns(&mut found, &source_db::columns(&dst, &h), &h, &dst);
        }
        out.candidates.push(found);
    }
    out.ok = true;
    let new = out.candidates.iter().filter(|c| c.can_bring()).count();
    let refresh = out.candidates.iter().filter(|c| c.can_refresh() && c.action() == ACTION_REFRESH).count();
    let rebuild = out.candidates.iter().filter(|c| c.can_refresh() && c.action() == ACTION_REBUILD).count();
    out.message = format!("{}表のうち、本体に無い表が {new} 個、中身を Access の最新に入れ替えられる表が {refresh} 個", names.len());
    if rebuild > 0 {
        out.message += &format!("、列が変わったので作り直す表が {rebuild} 個");
    }
    out.message += "あります。";
    if internal > 0 {
        out.message += &format!("(Access の内部の表 {internal} 個は出していません)");
    }
    let suspects: Vec<String> = out.candidates.iter().filter(|c| c.suspect > 0).map(|c| format!("{} {}行", c.name, c.suspect)).collect();
    if !suspects.is_empty() {
        out.message += &format!(" ⚠ 文字化けの疑いがある行があります: {}。持ってくる前に Access の中身と見比べてください。", suspects.join("、"));
    }
    out
}

/// 元の表の `CREATE TABLE` と、その表の索引(名前, `CREATE INDEX`)。
fn create_sql(src: &Path, table: &str) -> Result<(String, Vec<(String, String)>), String> {
    let rows = source_db::read_query(src, "SELECT type, name, sql FROM sqlite_master WHERE tbl_name = ? COLLATE NOCASE AND sql IS NOT NULL", &[&table])?;
    let get = |r: &source_db::Row, k: &str| r.iter().find(|(n, _)| n == k).map(|v| v.1.text_or_empty()).unwrap_or_default();
    let create = rows.iter().find(|r| get(r, "type") == "table").map(|r| get(r, "sql")).unwrap_or_default();
    let indexes = rows.iter().filter(|r| get(r, "type") == "index").map(|r| (get(r, "name"), get(r, "sql"))).collect();
    if create.is_empty() {
        return Err(format!("{table} の定義を読めません"));
    }
    Ok((create, indexes))
}

fn diag(st: &AppState, text: &str) {
    crate::import_diag::write(&st.conf, text);
}

fn count(tx: &source_db::Tx, table: &str) -> Result<i64, String> {
    Ok(tx.query(&format!("SELECT COUNT(*) AS n FROM {}", qi(table)), &[])?.first().and_then(|r| r.first()).map(|v| v.1.as_i64()).unwrap_or(0))
}

/// 選んだ表を本体へ作り、中身を写す。**無い表だけ。**
pub fn bring(st: &AppState, source_path: &str, tables: &[String]) -> BringResult {
    let src0 = PathBuf::from(crate::pyval::strip(source_path));
    if !src0.is_file() {
        return refuse(format!("ファイルが見つかりません: {}", crate::local_paths::norm(&src0).display()), REFUSE_NO_FILE);
    }
    let Some(dst) = dest(st) else { return refuse(dest_missing_why(st), REFUSE_NO_DEST) };
    if same(&src0, &dst) {
        return refuse("選んだのは、いま使っている本体そのものです。", REFUSE_SAME_FILE);
    }
    let mut wanted: Vec<String> = Vec::new();
    for t in tables {
        if !t.is_empty() && !wanted.contains(t) {
            wanted.push(t.clone());
        }
    }
    if wanted.is_empty() {
        return refuse("持ってくる表を選んでください。", REFUSE_NOTHING);
    }
    let original = crate::local_paths::norm(&src0);
    let src = match readable(st, &src0) {
        Ok((p, _)) => crate::local_paths::norm(&p),
        Err(e) => return refuse(e, REFUSE_CONVERT),
    };
    let internal: Vec<&String> = wanted.iter().filter(|t| source_db::is_access_internal(t) || *t == REGISTRY).collect();
    if !internal.is_empty() {
        return refuse(format!("Access の内部の表・控えの表は持ってきません: {}", internal.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")), REFUSE_NOTHING);
    }
    let available = source_db::list_tables(&src);
    let missing: Vec<&String> = wanted.iter().filter(|t| !available.contains(t)).collect();
    if !missing.is_empty() {
        return refuse(format!("選んだファイルに無い表です: {}", missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")), REFUSE_NOTHING);
    }
    let existing = by_fold(&source_db::list_tables(&dst));
    let already: Vec<&String> = wanted.iter().filter(|t| existing.contains_key(&fold(t))).collect();
    if !already.is_empty() {
        return refuse(format!("本体にもうある表は持ってきません: {}", already.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")), REFUSE_EXISTS);
    }
    let backup = match crate::admin::backup_copy(&st.conf, &dst, "表を持ってくる前") {
        Ok(b) => b,
        Err(e) => return refuse(format!("書く前の控えを取れませんでした({})。何も変えていません。", crate::logging::os_error_text(&e, &dst)), REFUSE_WRITE_FAILED),
    };
    diag(st, &"=".repeat(70));
    diag(st, &format!("■ 表を持ってくる  {} → {}", original.display(), dst.display()));
    if original != src {
        diag(st, &format!("  Access を変換して読みました: {}", src.display()));
    }
    diag(st, &format!("  書く前の控え: {}", backup.display()));
    let mut brought: Vec<(String, usize)> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    match source_db::connect(&dst) {
        Err(e) => failed.extend(wanted.iter().map(|t| format!("{t}({e})"))),
        Ok(d) => {
            for table in &wanted {
                let r = (|| -> Result<(usize, usize, Vec<String>), String> {
                    let (create, indexes) = create_sql(&src, table)?;
                    let rows = source_db::read_table(&src, table)?;
                    d.transaction(|tx| {
                        if !tx.query("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ? COLLATE NOCASE", &[table])?.is_empty() {
                            return Err("ほかの端末が先に作りました".into());
                        }
                        tx.execute(&create, &[])?;
                        for row in &rows {
                            tx.insert(table, row)?;
                        }
                        tx.execute(&format!("CREATE TABLE IF NOT EXISTS {} (表 TEXT PRIMARY KEY, 足した日時 TEXT, 元のファイル TEXT)", qi(REGISTRY)), &[])?;
                        let now = chrono::Local::now().format("%Y/%m/%d %H:%M:%S").to_string();
                        let orig = original.display().to_string();
                        tx.execute(&format!("INSERT OR REPLACE INTO {} (表, 足した日時, 元のファイル) VALUES (?, ?, ?)", qi(REGISTRY)), &[table, &now, &orig])?;
                        let mut skipped = Vec::new();
                        for (name, sql) in &indexes {
                            if !tx.query("SELECT 1 FROM sqlite_master WHERE name = ?", &[name])?.is_empty() {
                                skipped.push(name.clone());
                                continue;
                            }
                            tx.execute(sql, &[])?;
                        }
                        Ok((rows.len(), indexes.len() - skipped.len(), skipped))
                    })
                })();
                match r {
                    Ok((n, made, skipped)) => {
                        brought.push((table.clone(), n));
                        diag(st, &format!("  持ってきた: {table} ({}行{})", comma(n as i64), if made > 0 { format!("・索引{made}") } else { String::new() }));
                        if !skipped.is_empty() {
                            diag(st, &format!("    同じ名前があるので作らなかった索引: {}", skipped.join(", ")));
                        }
                        crate::logging::info(LOGGER, &format!("表を持ってきました: {table} {n}行 ({} → {})", src.display(), dst.display()));
                    }
                    Err(e) => {
                        failed.push(format!("{table}({e})"));
                        diag(st, &format!("  ✕ 持ってこられませんでした: {table} ── {e}"));
                        crate::logging::warn_fmt(LOGGER, "表を持ってこられませんでした: %s: %s", &format!("表を持ってこられませんでした: {table}: {e}"));
                    }
                }
            }
        }
    }
    let done = brought.iter().map(|(t, n)| format!("{t}({}行)", comma(*n as i64))).collect::<Vec<_>>().join("、");
    if !failed.is_empty() && brought.is_empty() {
        return BringResult { backup: backup.display().to_string(), ..refuse(format!("持ってこられませんでした: {}。本体は変えていません。", failed.join("、")), REFUSE_WRITE_FAILED) };
    }
    let mut message = format!("本体に {done} を足しました。今ある表には触っていません。一覧の表の選び欄に「足」の印で出ていて、そのまま直せます。(書いたファイル: {})", dst.display());
    if !failed.is_empty() {
        message += &format!(" ただし次は持ってこられませんでした: {}", failed.join("、"));
    }
    BringResult { ok: failed.is_empty(), message, reason: if failed.is_empty() { String::new() } else { REFUSE_WRITE_FAILED.into() }, brought, backup: backup.display().to_string(), ..Default::default() }
}

/// もうある表を Access(変換したもの)の最新にする。表ごとに「入れ替える」か「作り直す」。
pub fn refresh(st: &AppState, source_path: &str, tables: &[String]) -> BringResult {
    let src0 = PathBuf::from(crate::pyval::strip(source_path));
    if !src0.is_file() {
        return refuse(format!("ファイルが見つかりません: {}", crate::local_paths::norm(&src0).display()), REFUSE_NO_FILE);
    }
    let Some(dst) = dest(st) else { return refuse(dest_missing_why(st), REFUSE_NO_DEST) };
    if same(&src0, &dst) {
        return refuse("選んだのは、いま使っている本体そのものです。", REFUSE_SAME_FILE);
    }
    let mut wanted: Vec<String> = Vec::new();
    for t in tables {
        if !t.is_empty() && !wanted.contains(t) {
            wanted.push(t.clone());
        }
    }
    if wanted.is_empty() {
        return refuse("入れ替える表を選んでください。", REFUSE_NOTHING);
    }
    let original = crate::local_paths::norm(&src0);
    let src = match readable(st, &src0) {
        Ok((p, _)) => crate::local_paths::norm(&p),
        Err(e) => return refuse(e, REFUSE_CONVERT),
    };
    let available = by_fold(&source_db::list_tables(&src));
    let existing = by_fold(&source_db::list_tables(&dst));
    let mut refusals = Vec::new();
    let mut actions: HashMap<String, &'static str> = HashMap::new();
    let mut named: Vec<String> = Vec::new();
    for t in &wanted {
        if !available.contains_key(&fold(t)) {
            refusals.push(format!("{t}(選んだファイルに無い)"));
        } else if !existing.contains_key(&fold(t)) {
            refusals.push(format!("{t}(本体に無い。「持ってくる」を使ってください)"));
        } else {
            let table = existing[&fold(t)].clone();
            named.push(table.clone());
            let columns = source_db::columns(&src, &table);
            let mut found = Candidate { name: table.clone(), suspect: suspect_rows(&src, &table, &columns), columns, exists: true, ..Default::default() };
            compare_columns(&mut found, &source_db::columns(&dst, &table), &table, &dst);
            if !found.refresh_why.is_empty() {
                refusals.push(format!("{table}({})", found.refresh_why));
            }
            actions.insert(table, found.action());
        }
    }
    if !refusals.is_empty() {
        return refuse(format!("入れ替えられない表があります: {}。何も変えていません。", refusals.join("、")), REFUSE_NOTHING);
    }
    let mut list: Vec<String> = Vec::new();
    for n in named {
        if !list.contains(&n) {
            list.push(n);
        }
    }
    let backup = match crate::admin::backup_copy(&st.conf, &dst, "中身を入れ替える前") {
        Ok(b) => b,
        Err(e) => return refuse(format!("書く前の控えを取れませんでした({})。何も変えていません。", crate::logging::os_error_text(&e, &dst)), REFUSE_WRITE_FAILED),
    };
    diag(st, &"=".repeat(70));
    diag(st, &format!("■ 表を Access の最新にする  {} → {}", original.display(), dst.display()));
    diag(st, &format!("  書く前の控え: {}", backup.display()));
    let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S").to_string();
    let mut done: Vec<(String, i64, i64)> = Vec::new();
    let mut kept_old: Vec<(String, String)> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    match source_db::connect(&dst) {
        Err(e) => failed.extend(list.iter().map(|t| format!("{t}({e})"))),
        Ok(d) => {
            for table in &list {
                let rebuild = actions.get(table).copied() == Some(ACTION_REBUILD);
                let verb = if rebuild { "作り直した" } else { "入れ替えた" };
                let r = if rebuild { rebuild_one(&d, &src, table, &stamp).map(|(b, a, n, old)| (b, a, n, Some(old))) } else { refresh_one(&d, &dst, &src, table).map(|(b, a, n)| (b, a, n, None)) };
                match r {
                    Ok((before, after, note, old)) => {
                        if let Some(o) = old {
                            kept_old.push((table.clone(), o));
                        }
                        done.push((table.clone(), before, after));
                        if !note.is_empty() {
                            notes.push(format!("{table}: {note}"));
                        }
                        diag(st, &format!("  {verb}: {table} {}行 → {}行{}", comma(before), comma(after), if note.is_empty() { String::new() } else { format!("({note})") }));
                        crate::logging::info(LOGGER, &format!("表を{verb}: {table} {before}→{after}行 ({})", src.display()));
                    }
                    Err(e) => {
                        failed.push(format!("{table}({e})"));
                        diag(st, &format!("  ✕ {}ませんでした: {table} ── {e}", if rebuild { "作り直せ" } else { "入れ替えられ" }));
                        crate::logging::warn_fmt(LOGGER, "表を Access の最新にできませんでした: %s: %s", &format!("表を Access の最新にできませんでした: {table}: {e}"));
                    }
                }
            }
        }
    }
    if !failed.is_empty() && done.is_empty() {
        return BringResult { backup: backup.display().to_string(), ..refuse(format!("Access の最新にできませんでした: {}。本体は変えていません。", failed.join("、")), REFUSE_WRITE_FAILED) };
    }
    let rebuilt: Vec<&String> = kept_old.iter().map(|(t, _)| t).collect();
    let parts: Vec<String> = done.iter().map(|(t, b, a)| format!("{t}({}行 → {}行{})", comma(*b), comma(*a), if rebuilt.contains(&t) { "・作り直し" } else { "" })).collect();
    let mut message = format!("Access の最新にしました: {}。(書いたファイル: {})", parts.join("、"), dst.display());
    if !kept_old.is_empty() {
        message += &format!(" 作り直す前の表は {} という名前で残しています(要らなければ消してください)。", kept_old.iter().map(|(_, o)| o.as_str()).collect::<Vec<_>>().join("、"));
    }
    if !notes.is_empty() {
        message += &format!(" {}。", notes.join("。"));
    }
    if !failed.is_empty() {
        message += &format!(" ただし次はできませんでした: {}", failed.join("、"));
    }
    BringResult { ok: failed.is_empty(), message, reason: if failed.is_empty() { String::new() } else { REFUSE_WRITE_FAILED.into() }, backup: backup.display().to_string(), refreshed: done, kept_old, ..Default::default() }
}

fn pick(row: &source_db::Row, columns: &[String]) -> Vec<(String, SVal)> {
    columns.iter().map(|c| (c.clone(), row.iter().find(|(n, _)| n == c).map(|v| v.1.clone()).unwrap_or(SVal::Null))).collect()
}

/// 1 つの表を入れ替える。(前の行数, 後の行数, 添える一言)。
fn refresh_one(d: &source_db::Dest, dst: &Path, src: &Path, table: &str) -> Result<(i64, i64, String), String> {
    let have = source_db::columns(dst, table);
    let columns = source_db::columns(src, table);
    let added: Vec<String> = columns.iter().filter(|c| !have.contains(c)).cloned().collect();
    let kinds = source_db::column_types(src, table);
    let rows = source_db::read_table(src, table)?;
    d.transaction(|tx| {
        let before = count(tx, table)?;
        for c in &added {
            let kind = kinds.get(c).cloned().unwrap_or_default();
            tx.execute(&format!("ALTER TABLE {} ADD COLUMN {}{}", qi(table), qi(c), if kind.is_empty() { String::new() } else { format!(" {kind}") }), &[])?;
        }
        tx.execute(&format!("DELETE FROM {}", qi(table)), &[])?;
        for row in &rows {
            tx.insert(table, &pick(row, &columns))?;
        }
        let after = count(tx, table)?;
        let note = if added.is_empty() { String::new() } else { format!("列 {} を足しました", added.join("・")) };
        Ok((before, after, note))
    })
}

/// 1 つの表を Access の定義で作り直す。いまの表は `表_作り直す前_日時` に名前を変えて残す。
fn rebuild_one(d: &source_db::Dest, src: &Path, table: &str, stamp: &str) -> Result<(i64, i64, String, String), String> {
    let (create, indexes) = create_sql(src, table)?;
    let columns = source_db::columns(src, table);
    let rows = source_db::read_table(src, table)?;
    let old = format!("{table}_作り直す前_{stamp}");
    d.transaction(|tx| {
        if !tx.query("SELECT 1 FROM sqlite_master WHERE name = ?", &[&old])?.is_empty() {
            return Err(format!("{old} という表がもうあります"));
        }
        let before = count(tx, table)?;
        let old_indexes: Vec<String> = tx.query("SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = ? AND sql IS NOT NULL", &[&table])?.into_iter().map(|r| r[0].1.text_or_empty()).collect();
        tx.execute(&format!("ALTER TABLE {} RENAME TO {}", qi(table), qi(&old)), &[])?;
        for n in &old_indexes {
            tx.execute(&format!("DROP INDEX {}", qi(n)), &[])?;
        }
        tx.execute(&create, &[])?;
        let made = tx.query("SELECT name FROM sqlite_master WHERE type = 'table' AND name = ? COLLATE NOCASE", &[&table])?.first().map(|r| r[0].1.text_or_empty()).unwrap_or_default();
        if made != table {
            // Access では大文字・小文字だけ違う名前だった。本体での名前に戻す
            let tmp = format!("{old}_作りかけ");
            tx.execute(&format!("ALTER TABLE {} RENAME TO {}", qi(&made), qi(&tmp)), &[])?;
            tx.execute(&format!("ALTER TABLE {} RENAME TO {}", qi(&tmp), qi(table)), &[])?;
        }
        for row in &rows {
            tx.insert(table, &pick(row, &columns))?;
        }
        let mut skipped = Vec::new();
        for (name, sql) in &indexes {
            if !tx.query("SELECT 1 FROM sqlite_master WHERE name = ?", &[name])?.is_empty() {
                skipped.push(name.clone());
                continue;
            }
            tx.execute(sql, &[])?;
        }
        let mut notes = Vec::new();
        if !skipped.is_empty() {
            notes.push(format!("同じ名前があるので作らなかった索引: {}", skipped.join("・")));
        }
        let gone: Vec<&String> = old_indexes.iter().filter(|n| !indexes.iter().any(|(m, _)| m == *n)).collect();
        if !gone.is_empty() {
            notes.push(format!("Access に無い索引 {} は付けていません", gone.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("・")));
        }
        let after = count(tx, table)?;
        Ok((before, after, notes.join("、"), old.clone()))
    })
}

pub fn plan_dict(p: &Plan) -> Value {
    json!({
        "source": p.source, "dest": p.dest, "dest_note": p.dest_note, "ok": p.ok, "message": p.message,
        "converted": p.converted, "converter": p.converter,
        "warn": p.candidates.iter().filter(|c| c.can_bring()).any(|c| c.suspect > 0),
        "access": if p.source.is_empty() { false } else { is_access(Path::new(&p.source)) },
        "tables": p.candidates.iter().map(|c| json!({
            "name": c.name, "rows": c.rows, "columns": c.columns, "exists": c.exists, "suspect": c.suspect,
            "current_rows": c.current_rows, "refresh_why": c.refresh_why, "can_refresh": c.can_refresh(), "keeps": "",
            "action": c.action(), "added_columns": c.added_columns, "removed_columns": c.removed_columns,
            "import_loses": c.import_loses})).collect::<Vec<_>>(),
    })
}

// ------------------------------------------------------------------
// 道(Python `app/routes/settings.py` の table-bring・table-refresh)
// ------------------------------------------------------------------
use axum::body::Bytes;
use axum::extract::{Multipart, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use std::sync::Arc;

type St = Arc<AppState>;

fn err(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({"error": {"code": code, "message": message}}))).into_response()
}

/// 本体の表を足す・入れ替えるので、編集可 のときだけ通す。
fn refused(st: &AppState) -> Option<Response> {
    let s = crate::auth::Auth::new(&st.settings, &st.conf).ensure();
    if s.level < crate::auth::EDIT_LEVEL {
        return Some(err(StatusCode::FORBIDDEN, "not_allowed", &format!("表を持ってくる・入れ替えるには 編集可 の権限が要ります(いまは {})。", s.label())));
    }
    None
}

pub async fn api_plan(State(st): State<St>, uri: Uri) -> Response {
    crate::trace::blocking(move || {
        let path = crate::web::query_get(uri.query(), "path").unwrap_or_default();
        Json(plan_dict(&plan(&st, &path))).into_response()
    }).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

pub async fn api_upload(State(st): State<St>, mp: Result<Multipart, axum::extract::multipart::MultipartRejection>) -> Response {
    let Ok(mut mp) = mp else { return upload_not_multipart().await };
    let mut got: Option<(String, Vec<u8>)> = None;
    loop {
        match mp.next_field().await {
            Ok(Some(f)) => {
                if f.name() == Some("file") && got.is_none() {
                    // Python(werkzeug)は引用符の中の \x を x に戻す(引用の決まり)。同じにする
                    let raw = f.file_name().unwrap_or("").to_string();
                    let mut name = String::new();
                    let mut it = raw.chars();
                    while let Some(c) = it.next() {
                        if c == '\\' {
                            if let Some(n) = it.next() {
                                name.push(n);
                            }
                        } else {
                            name.push(c);
                        }
                    }
                    match f.bytes().await {
                        Ok(b) => got = Some((name, b.to_vec())),
                        Err(e) => return err(StatusCode::BAD_REQUEST, "bad_file", &format!("ファイルを受け取れませんでした({e})")),
                    }
                }
            }
            Ok(None) => break,
            Err(_) => break,
        }
    }
    let Some((name, data)) = got.filter(|(n, _)| !n.is_empty()) else { return err(StatusCode::BAD_REQUEST, "no_file", "ファイルが届きませんでした") };
    crate::trace::blocking(move || match save_upload(&st, &name, &data) {
        Ok(p) => Json(json!({"path": p.display().to_string()})).into_response(),
        Err(why) => err(StatusCode::BAD_REQUEST, "bad_file", &why),
    }).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

/// アップロードが multipart でないとき(Python の request.files が空)。
pub async fn upload_not_multipart() -> Response {
    err(StatusCode::BAD_REQUEST, "no_file", "ファイルが届きませんでした")
}

fn body_path(b: &serde_json::Map<String, Value>) -> String {
    b.get("path").map(crate::pyval::str_of).unwrap_or_default()
}

fn run_inner(st: &AppState, hd: &HeaderMap, raw: &[u8], refresh_mode: bool) -> Response {
    if let Some(r) = refused(st) {
        return r;
    }
    let b = match crate::list::body_obj(hd, raw) {
        Ok(b) => b,
        Err(e) => return crate::web::server_error(&e),
    };
    let Some(Value::Array(list)) = b.get("tables") else {
        return err(StatusCode::BAD_REQUEST, "bad_tables", if refresh_mode { "入れ替える表の指定が正しくありません" } else { "持ってくる表の指定が正しくありません" });
    };
    let tables: Vec<String> = list.iter().map(crate::pyval::str_of).collect();
    let path = body_path(&b);
    let result = if refresh_mode { refresh(st, &path, &tables) } else { bring(st, &path, &tables) };
    crate::trace::event(if refresh_mode { "table.refresh" } else { "table.bring" }, &result.message, if result.ok { "INFO" } else { "WARN" },
        Some(json!({"path": b.get("path"), "tables": list, "backup": result.backup, "reason": result.reason})), &[]);
    let mut payload = serde_json::Map::new();
    payload.insert("ok".into(), json!(result.ok));
    payload.insert("message".into(), json!(result.message));
    if refresh_mode {
        payload.insert("refreshed".into(), json!(result.refreshed.iter().map(|(n, b, a)| json!({"name": n, "before": b, "after": a})).collect::<Vec<_>>()));
        payload.insert("kept_old".into(), json!(result.kept_old.iter().map(|(n, o)| json!({"name": n, "old": o})).collect::<Vec<_>>()));
    } else {
        payload.insert("brought".into(), json!(result.brought.iter().map(|(n, r)| json!({"name": n, "rows": r})).collect::<Vec<_>>()));
    }
    payload.insert("backup".into(), json!(result.backup));
    payload.insert("plan".into(), plan_dict(&plan(st, &path)));
    if result.ok {
        return Json(Value::Object(payload)).into_response();
    }
    payload.insert("error".into(), json!({"code": result.reason, "message": result.message}));
    let status = match result.reason.as_str() {
        REFUSE_EXISTS if !refresh_mode => StatusCode::CONFLICT,
        REFUSE_NOTHING => StatusCode::BAD_REQUEST,
        _ => StatusCode::UNPROCESSABLE_ENTITY,
    };
    (status, Json(Value::Object(payload))).into_response()
}

pub async fn api_bring(State(st): State<St>, headers: HeaderMap, b: Bytes) -> Response {
    crate::trace::blocking(move || run_inner(&st, &headers, &b, false)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

pub async fn api_refresh(State(st): State<St>, headers: HeaderMap, b: Bytes) -> Response {
    crate::trace::blocking(move || run_inner(&st, &headers, &b, true)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}
