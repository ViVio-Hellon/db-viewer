//! 接続先フォルダの中のファイルを見て、DBビューアで開けるかを分ける(Python 版 `db_files.py`)。
//!
//!     open     … 開ける .sqlite3
//!     convert  … Access(.accdb / .mdb)。「Access 取り込み」で .sqlite3 にすると開ける
//!     other    … 表が 1 つも無い・読めない
//!
//! 読むのはファイルの中の表の名前と件数だけ。書かない。

use crate::db::{is_system_table, q, BROUGHT_REGISTRY, ID_TABLE, ITEM_NAME, PRESET, SET_TABLE};
use crate::settings_file::{same_file, value_text, SettingsFile};
use crate::web::AppState;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

pub const KIND_OPEN: &str = "open";
pub const KIND_CONVERT: &str = "convert";
pub const KIND_OTHER: &str = "other";
pub const SQLITE_SUFFIXES: [&str; 2] = [".sqlite3", ".db"];
pub const ACCESS_SUFFIXES: [&str; 2] = [".accdb", ".mdb"];
const MAX_FILES: usize = 200;
const MAX_SAME_FOLDER: usize = 40;
const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\x00";

pub fn suffix_of(p: &Path) -> String {
    p.extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default()
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

/// Python の `f"{n:,}"`。
pub fn comma(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    if n < 0 { format!("-{out}") } else { out }
}

fn open_ro(path: &Path) -> rusqlite::Result<Connection> {
    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    c.busy_timeout(Duration::from_secs(2))?;
    Ok(c)
}

const WAY_URI: &str = "URI(読み取り専用)";
const WAY_PLAIN: &str = "素のパス";
const WAY_COPY: &str = "手元への写し";

fn proof(c: Connection) -> rusqlite::Result<Connection> {
    c.busy_timeout(Duration::from_secs(10))?;
    c.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))?;
    Ok(c)
}

/// 取り込み元を開く(Python `source_db._open` の手順と知らせ)。手 1 は手元への写し(写す部分は R6 で移す。
/// いまは中身が sqlite3 かを確かめてから読み取り専用で開く)、手 2 は URI(読み取り専用)、手 3 は素のパス。
pub fn source_open(path: &Path) -> Result<Connection, String> {
    if !path.exists() {
        return Err(format!("ファイルが見つかりません: {}", path.display()));
    }
    let name = name_of(path);
    let mut tried: Vec<(&str, String)> = Vec::new();
    let ways: [(&str, Box<dyn Fn() -> rusqlite::Result<Connection>>); 3] = [
        (WAY_COPY, Box::new(|| {
            if !looks_sqlite(path) {
                return Err(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(26), Some("sqlite3 のファイルではありません".into())));
            }
            proof(Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?)
        })),
        (WAY_URI, Box::new(|| proof(Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?))),
        (WAY_PLAIN, Box::new(|| {
            let c = Connection::open(path)?;
            c.execute_batch("PRAGMA query_only = 1")?;
            proof(c)
        })),
    ];
    for (way, attempt) in ways.iter() {
        match attempt() {
            Ok(c) => {
                let failed: Vec<String> = tried.iter().filter(|(_, w)| !w.is_empty()).map(|(n, w)| format!("{n}: {w}")).collect();
                if !failed.is_empty() {
                    crate::logging::warn("source_db", &format!("{name} は {way} で開きました({})", failed.join(" / ")));
                }
                return Ok(c);
            }
            Err(e) => tried.push((way, crate::simple::sql_err(&e))),
        }
    }
    let reasons: Vec<String> = tried.iter().filter(|(_, w)| !w.is_empty()).map(|(n, w)| format!("{n}: {w}")).collect();
    Err(format!("{name} を開けませんでした: {}", reasons.join(" / ")))
}

/// このファイルにあるテーブルの一覧(Python `source_db.list_tables`。開けなければ空と警告)。
fn list_tables(path: &Path) -> Vec<String> {
    match source_open(path).and_then(|c| table_list(&c).map_err(|e| crate::simple::sql_err(&e))) {
        Ok(t) => t,
        Err(e) => {
            crate::logging::warn("source_db", &format!("テーブル一覧を引けません ({}): {e}", path.display()));
            vec![]
        }
    }
}

fn table_list(c: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut st = c.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")?;
    let rows = st.query_map([], |r| r.get::<_, String>(0))?;
    rows.collect()
}

fn note_without_main(path: &Path, tables: &[String]) -> Map<String, Value> {
    let listed = list_tables(path);
    let user: Vec<&String> = listed.iter().filter(|t| !is_system_table(t) && t.as_str() != BROUGHT_REGISTRY).collect();
    if user.is_empty() {
        return obj(json!({"kind": KIND_OTHER, "note": "表がありません"}));
    }
    let missing: Vec<&str> = [SET_TABLE, ID_TABLE].into_iter().filter(|t| !tables.iter().any(|x| x == t)).collect();
    let why = if missing.is_empty() { "メインテーブル名の決まりが無い".to_string() } else { format!("{} が無い", missing.join("・")) };
    obj(json!({"kind": KIND_OPEN, "note": format!("表 {} 個({why}。一覧で表を選んで見て直せます)", user.len()), "main_table": "", "simple": true}))
}

/// DBビューアで開けるか(Python `inspect_sqlite`)。
pub fn inspect_sqlite(path: &Path) -> Map<String, Value> {
    if name_of(path).to_lowercase() == "thumbs.db" {
        return obj(json!({"kind": KIND_OTHER, "note": "Windows の縮小画像のファイルです"}));
    }
    let tables = list_tables(path);
    let mut main = String::new();
    if tables.iter().any(|t| t == SET_TABLE) {
        if let Ok(c) = source_open(path) {
            let got: Option<Value> = c
                .query_row(&format!("SELECT {} AS v FROM {} WHERE {} = ?", q(PRESET), q(SET_TABLE), q(ITEM_NAME)), ["メインテーブル名"], |r| {
                    Ok(match r.get_ref(0)? {
                        rusqlite::types::ValueRef::Null => Value::Null,
                        v => Value::String(crate::pyval::sql_str(v)),
                    })
                })
                .ok();
            main = got.map(|v| crate::pyval::str_or_empty(&v)).unwrap_or_default();
        }
    }
    if main.is_empty() || !tables.contains(&main) {
        return note_without_main(path, &tables);
    }
    let rows: i64 = source_open(path).ok().and_then(|c| c.query_row(&format!("SELECT COUNT(*) FROM {}", q(&main)), [], |r| r.get(0)).ok()).unwrap_or(0);
    let note = format!("{main}({} 件)", comma(rows.max(0))) + if tables.iter().any(|t| t == ID_TABLE) { "" } else { "・ID が無いので誰でも直せる" };
    obj(json!({"kind": KIND_OPEN, "note": note, "main_table": main}))
}

/// 写さずに、読むだけで 1 回開いて調べる(Python `_quick`)。だめなら None。
fn quick(path: &Path) -> Option<Map<String, Value>> {
    let c = open_ro(path).ok()?;
    let r = (|| -> rusqlite::Result<Map<String, Value>> {
        let tables = table_list(&c)?;
        let mut main = String::new();
        if tables.iter().any(|t| t == SET_TABLE) {
            let got: Option<Value> = match c.query_row(&format!("SELECT {} FROM {} WHERE {} = ?", q(PRESET), q(SET_TABLE), q(ITEM_NAME)), ["メインテーブル名"], |r| {
                Ok(match r.get_ref(0)? {
                    rusqlite::types::ValueRef::Null => Value::Null,
                    v => Value::String(crate::pyval::sql_str(v)),
                })
            }) {
                Ok(v) => Some(v),
                Err(rusqlite::Error::QueryReturnedNoRows) => None,
                Err(e) => return Err(e),
            };
            main = got.map(|v| crate::pyval::str_or_empty(&v)).unwrap_or_default();
        }
        if main.is_empty() || !tables.contains(&main) {
            let user: Vec<&String> = tables.iter().filter(|t| !is_system_table(t) && t.as_str() != BROUGHT_REGISTRY).collect();
            if user.is_empty() {
                return Ok(obj(json!({"kind": KIND_OTHER, "note": "表がありません"})));
            }
            let missing: Vec<&str> = [SET_TABLE, ID_TABLE].into_iter().filter(|t| !tables.iter().any(|x| x == t)).collect();
            let why = if missing.is_empty() { "メインテーブル名の決まりが無い".to_string() } else { format!("{} が無い", missing.join("・")) };
            return Ok(obj(json!({"kind": KIND_OPEN, "note": format!("表 {} 個({why}。一覧で表を選んで見て直せます)", user.len()), "main_table": "", "simple": true})));
        }
        let rows: i64 = c.query_row(&format!("SELECT COUNT(*) FROM {}", q(&main)), [], |r| r.get(0))?;
        let note = format!("{main}({} 件)", comma(rows)) + if tables.iter().any(|t| t == ID_TABLE) { "" } else { "・ID が無いので誰でも直せる" };
        Ok(obj(json!({"kind": KIND_OPEN, "note": note, "main_table": main})))
    })();
    r.ok()
}

static CACHE: Mutex<Option<HashMap<(String, u64, u128), Map<String, Value>>>> = Mutex::new(None);

fn looks_sqlite(path: &Path) -> bool {
    use std::io::Read;
    let mut b = [0u8; 16];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut b)).is_ok() && &b == SQLITE_HEADER
}

/// 同じファイル(大きさ・更新時刻が同じ)は 2 回目から調べない。
pub fn inspect_cached(path: &Path, meta: &std::fs::Metadata) -> Map<String, Value> {
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
    let key = (path.display().to_string(), meta.len(), mtime);
    if let Some(got) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(&key)) {
        return got.clone();
    }
    let got = if meta.len() == 0 {
        obj(json!({"kind": KIND_OTHER, "note": "表がありません"}))
    } else if name_of(path).to_lowercase() == "thumbs.db" || !looks_sqlite(path) {
        obj(json!({"kind": KIND_OTHER, "note": "SQLite のファイルではありません"}))
    } else {
        quick(path).unwrap_or_else(|| inspect_sqlite(path))
    };
    let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(HashMap::new);
    if m.len() > 500 {
        m.clear();
    }
    m.insert(key, got.clone());
    got
}

pub fn mtime_text(meta: &std::fs::Metadata) -> String {
    meta.modified()
        .ok()
        .map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%Y/%m/%d %H:%M").to_string())
        .unwrap_or_default()
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// フォルダの中の .sqlite3 / .db / .accdb / .mdb を並べる(Python `scan`)。
pub fn scan(folder: &Path, current: Option<&Path>) -> Value {
    let exists = folder.is_dir();
    let mut out = json!({"folder": folder.display().to_string(), "exists": exists, "files": [], "message": ""});
    if !exists {
        out["message"] = json!("フォルダが見つかりません(共有フォルダならつながっているか確かめてください)。");
        return out;
    }
    let rd = match std::fs::read_dir(folder) {
        Ok(r) => r,
        Err(e) => {
            out["message"] = json!(format!("フォルダを読めません({e})。"));
            return out;
        }
    };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
    entries.sort_by_key(|p| name_of(p).to_lowercase());
    let sqlite_stems: Vec<String> = entries
        .iter()
        .filter(|p| SQLITE_SUFFIXES.contains(&suffix_of(p).as_str()))
        .map(|p| p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default())
        .collect();
    let mut files: Vec<Map<String, Value>> = Vec::new();
    for p in entries.iter().take(MAX_FILES * 5) {
        let suffix = suffix_of(p);
        let is_sqlite = SQLITE_SUFFIXES.contains(&suffix.as_str());
        let is_access = ACCESS_SUFFIXES.contains(&suffix.as_str());
        if !is_sqlite && !is_access {
            continue;
        }
        let Ok(meta) = std::fs::metadata(p) else { continue };
        let mut info = obj(json!({"name": name_of(p), "path": p.display().to_string(), "size": meta.len(), "mtime": mtime_text(&meta),
                                  "current": current.map_or(false, |c| same_path(p, c))}));
        if is_access {
            let stem = p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
            let done = sqlite_stems.contains(&stem);
            info.insert("kind".into(), json!(KIND_CONVERT));
            info.insert("note".into(), json!(if done {
                "同じ名前の .sqlite3 があります(変換済み)。Access のほうが新しければ取り込み直してください"
            } else {
                "「Access 取り込み」で .sqlite3 にすると開けます"
            }));
            info.insert("target".into(), json!(p.with_extension("sqlite3").display().to_string()));
        } else {
            for (k, v) in inspect_cached(p, &meta) {
                info.insert(k, v);
            }
        }
        files.push(info);
        if files.len() >= MAX_FILES {
            break;
        }
    }
    let order = |k: &str| match k {
        KIND_OPEN => 0,
        KIND_CONVERT => 1,
        _ => 2,
    };
    files.sort_by(|a, b| {
        let ka = (order(a["kind"].as_str().unwrap_or("")), a["name"].as_str().unwrap_or("").to_lowercase());
        let kb = (order(b["kind"].as_str().unwrap_or("")), b["name"].as_str().unwrap_or("").to_lowercase());
        ka.cmp(&kb)
    });
    if files.is_empty() {
        out["message"] = json!("このフォルダに .sqlite3 も Access のファイルもありません。");
    }
    out["files"] = Value::Array(files.into_iter().map(Value::Object).collect());
    out
}

fn entry(path: &Path, text: &str, current: bool, name: &str, no: Value) -> Value {
    let (exists, mtime) = match std::fs::metadata(path) {
        Ok(m) => (m.is_file(), mtime_text(&m)),
        Err(_) => (false, String::new()),
    };
    json!({"no": no, "name": if name.is_empty() { name_of(path) } else { name.to_string() }, "file": name_of(path),
           "path": if text.is_empty() { path.display().to_string() } else { text.to_string() },
           "folder": path.parent().map(|p| p.display().to_string()).unwrap_or_default(), "exists": exists, "mtime": mtime, "current": current})
}

/// 接続先(設定ファイルの一覧)と、いまの DB と同じフォルダの .sqlite3(Python `choices`)。
pub fn choices(st: &AppState, can_add: bool) -> Value {
    let root = crate::app_config::app_root();
    let sf = SettingsFile::new(&st.settings, &st.conf);
    let now = crate::shared::Shared::new(&st.settings, &st.conf).configured();
    let mut out = json!({"current": now, "dbs": [], "folder": "", "same_folder": [], "message": "", "can_add": can_add,
                         "settings_file": sf.path().display().to_string()});
    let registered = match sf.dbs() {
        Ok(r) => r,
        Err(e) => {
            out["message"] = json!(format!("設定ファイルを開けません({})。", crate::simple::sql_err(&e)));
            vec![]
        }
    };
    let texts: Vec<String> = registered.iter().map(|d| d.get("パス").map(value_text).unwrap_or_default()).collect();
    out["dbs"] = Value::Array(
        registered
            .iter()
            .map(|d| {
                let text = d.get("パス").map(value_text).unwrap_or_default();
                let name = crate::pyval::str_or_empty(d.get("名前").unwrap_or(&Value::Null));
                let cur = !now.is_empty() && same_file(&text, &now, &root);
                entry(&crate::paths::resolve_dir(&text, &root), &text, cur, &name, d.get("管理番号").cloned().unwrap_or(Value::Null))
            })
            .collect(),
    );
    if now.is_empty() || !can_add {
        return out;
    }
    let folder = crate::paths::resolve_dir(&now, &root).parent().map(|p| p.to_path_buf()).unwrap_or_default();
    out["folder"] = json!(folder.display().to_string());
    let rd = match std::fs::read_dir(&folder) {
        Ok(r) => r,
        Err(e) => {
            out["message"] = json!(format!("フォルダを読めません({e})。"));
            return out;
        }
    };
    let mut found: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| SQLITE_SUFFIXES.contains(&suffix_of(p).as_str()) && p.is_file()).collect();
    found.sort_by_key(|p| name_of(p).to_lowercase());
    let own = sf.path().display().to_string();
    let mut all = texts.clone();
    all.push(own);
    out["same_folder"] = Value::Array(
        found
            .iter()
            .filter(|p| !all.iter().any(|t| same_file(&p.display().to_string(), t, &root)))
            .take(MAX_SAME_FOLDER)
            .map(|p| entry(p, "", false, "", json!(0)))
            .collect(),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comma_like_python() {
        assert_eq!(comma(0), "0");
        assert_eq!(comma(999), "999");
        assert_eq!(comma(1000), "1,000");
        assert_eq!(comma(1234567), "1,234,567");
    }
}
