//! 設定ファイル(権限・かんたん設定・接続先を 1 つの .sqlite3 に)。Python 版 `settings_file.py` の R1 ぶん:
//! どのファイルか・無ければ作る(表をそろえ、この PC の接続先と梱包資材マスタの権限を写す)・かんたん設定を読む・接続先を読む。

use crate::app_config::AppConfig;
use crate::user_settings::UserSettings;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

pub const DEFAULT_NAME: &str = "DBビューア設定.sqlite3";
pub const T_DBS: &str = "接続先";
pub const T_EASY: &str = "かんたん設定";
pub const T_RIGHTS: &str = "アクセス権限";
pub const C_REF: &str = "参照フォルダ";
pub const OLD_MASTER_NAME: &str = "梱包資材マスタ.sqlite3";
const TIMEOUT: Duration = Duration::from_secs(10);

const DDL: [&str; 3] = [
    "CREATE TABLE IF NOT EXISTS \"接続先\" (\"管理番号\" INTEGER PRIMARY KEY AUTOINCREMENT, \"名前\" TEXT, \"パス\" TEXT NOT NULL, \"備考\" TEXT, \"参照フォルダ\" TEXT)",
    "CREATE TABLE IF NOT EXISTS \"かんたん設定\" (\"DB\" TEXT NOT NULL, \"表\" TEXT NOT NULL, \"設定\" TEXT, \"更新者\" TEXT, \"更新日時\" TEXT, PRIMARY KEY (\"DB\", \"表\"))",
    "CREATE TABLE IF NOT EXISTS \"アクセス権限\" (\"管理番号\" INTEGER PRIMARY KEY AUTOINCREMENT, \"ログインID\" TEXT, \"PC名\" TEXT, \"権限\" TEXT, \"有効\" INTEGER DEFAULT 1, \"備考\" TEXT)",
];

static READY: Mutex<Option<HashSet<String>>> = Mutex::new(None);

pub struct SettingsFile<'a> {
    pub us: &'a UserSettings,
    pub conf: &'a AppConfig,
}

/// Python `os.path.normcase(os.path.normpath(p))`(同じファイルかを比べる鍵)。
pub fn path_key(p: &str) -> String {
    let win = cfg!(windows);
    let s = if win { p.replace('/', "\\") } else { p.to_string() };
    let sep = if win { '\\' } else { '/' };
    let (prefix, rest) = if win && s.starts_with("\\\\") {
        ("\\\\".to_string(), &s[2..])
    } else if s.starts_with(sep) {
        (sep.to_string(), &s[1..])
    } else {
        (String::new(), &s[..])
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split(sep) {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().map_or(false, |l| *l != "..") {
                    parts.pop();
                } else if prefix.is_empty() {
                    parts.push("..");
                }
            }
            x => parts.push(x),
        }
    }
    let joined = format!("{prefix}{}", parts.join(&sep.to_string()));
    let joined = if joined.is_empty() { ".".into() } else { joined };
    if win { joined.to_lowercase() } else { joined }
}

pub fn same_file(a: &str, b: &str, root: &Path) -> bool {
    let ra = crate::paths::resolve_dir(a, root).display().to_string();
    let rb = crate::paths::resolve_dir(b, root).display().to_string();
    path_key(&ra) == path_key(&rb)
}

fn file_name_of(t: &str) -> String {
    t.replace('\\', "/").rsplit('/').next().unwrap_or("").to_string()
}

impl<'a> SettingsFile<'a> {
    pub fn new(us: &'a UserSettings, conf: &'a AppConfig) -> Self {
        SettingsFile { us, conf }
    }

    pub fn default_path(&self) -> PathBuf {
        self.us.path().parent().map(|p| p.join(DEFAULT_NAME)).unwrap_or_else(|| PathBuf::from(DEFAULT_NAME))
    }

    /// 設定に入れた文字。0.21.0 の「保存先フォルダ」(easy_dir)は、そのフォルダの既定の名前に移す。
    pub fn configured(&self) -> String {
        let mut text = self.us.get_str("settings_file").trim().to_string();
        if text.is_empty() {
            let folder = self.us.get_str("easy_dir").trim().to_string();
            if !folder.is_empty() {
                text = crate::paths::resolve_dir(&folder, &crate::app_config::app_root()).join(DEFAULT_NAME).display().to_string();
                self.us.save("settings_file", Value::String(text.clone()));
                self.us.delete("easy_dir");
            }
        }
        text
    }

    pub fn path(&self) -> PathBuf {
        let t = self.configured();
        if t.is_empty() { self.default_path() } else { crate::paths::resolve_dir(&t, &crate::app_config::app_root()) }
    }

    /// ファイルと 3 つの表をそろえる。作ったときは、この PC の今までの接続先・梱包資材マスタの権限を入れる。
    pub fn ensure(&self) -> rusqlite::Result<PathBuf> {
        self.ensure_at(&self.path())
    }

    /// 入れた文字 → ファイル。フォルダだけなら既定の名前を付ける。拡張子が無ければ .sqlite3(Python `target_of`)。
    pub fn target_of(&self, text: &str) -> PathBuf {
        let p = crate::paths::resolve_dir(text.trim().trim_matches('"'), &crate::app_config::app_root());
        if p.is_dir() {
            return p.join(DEFAULT_NAME);
        }
        let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default();
        if ext == ".sqlite3" || ext == ".db" {
            p
        } else {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            p.with_file_name(format!("{name}.sqlite3"))
        }
    }

    /// 設定に入れる前に確かめる → (ファイル, だめなら理由)。空は既定の場所(Python `check_target`)。
    pub fn check_target(&self, text: &str) -> Result<PathBuf, String> {
        let text = text.trim().trim_matches('"');
        if text.is_empty() {
            return Ok(self.default_path());
        }
        let p = self.target_of(text);
        let parent = p.parent().map(|x| x.to_path_buf()).unwrap_or_default();
        if !parent.is_dir() {
            return Err(format!("フォルダが見つかりません: {}(共有フォルダならつながっているか確かめてください)", parent.display()));
        }
        if p.exists() {
            let r = Connection::open_with_flags(&p, OpenFlags::SQLITE_OPEN_READ_ONLY).and_then(|c| {
                c.busy_timeout(Duration::from_secs(3))?;
                c.prepare("SELECT name FROM sqlite_master LIMIT 1")?.query_map([], |_| Ok(()))?.for_each(drop);
                Ok(())
            });
            if let Err(e) = r {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                return Err(format!("{name} は .sqlite3 として読めません: {}", crate::simple::sql_err(&e)));
            }
        }
        let why = crate::logging::probe_writable(&parent);
        if !why.is_empty() {
            return Err(format!("このフォルダに書き込めません: {}({why})", parent.display()));
        }
        Ok(p)
    }

    /// 画面に出す: どのファイルか・あるか・行の数(Python `info`。無ければ作る)。
    pub fn info(&self) -> Value {
        let p = self.path();
        let mut exists = p.is_file();
        let mut problem = String::new();
        let mut counts = serde_json::Map::new();
        let r = self.ensure_at(&p).and_then(|q| {
            let c = Connection::open(q)?;
            c.busy_timeout(TIMEOUT)?;
            for t in [T_DBS, T_EASY, T_RIGHTS] {
                let n: i64 = c.query_row(&format!("SELECT COUNT(*) FROM \"{t}\""), [], |r| r.get(0))?;
                counts.insert(t.into(), Value::from(n));
            }
            Ok(())
        });
        match r {
            Ok(()) => exists = true,
            Err(e) => problem = crate::simple::sql_err(&e),
        }
        serde_json::json!({"path": p.display().to_string(), "configured": self.configured(), "default": self.default_path().display().to_string(),
                           "exists": exists, "problem": problem, "counts": counts})
    }

    /// かんたん設定を書く(Python `easy_write`。1 つの取引)。
    pub fn easy_write(&self, db: &Path, table: &str, text: &str, user: &str) -> rusqlite::Result<()> {
        let c = self.connect()?;
        c.execute_batch("BEGIN IMMEDIATE")?;
        let r = c.execute(&format!("INSERT OR REPLACE INTO \"{T_EASY}\" VALUES (?, ?, ?, ?, ?)"),
            (path_key(&db.display().to_string()), table, text, user, chrono::Local::now().format("%Y/%m/%d %H:%M:%S").to_string()));
        match r {
            Ok(_) => c.execute_batch("COMMIT"),
            Err(e) => {
                let _ = c.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    pub fn ensure_at(&self, p: &Path) -> rusqlite::Result<PathBuf> {
        let p = p.to_path_buf();
        let key = p.display().to_string();
        {
            let g = READY.lock().unwrap_or_else(|e| e.into_inner());
            if g.as_ref().map_or(false, |s| s.contains(&key)) && p.is_file() {
                return Ok(p);
            }
        }
        let fresh = !p.exists();
        if fresh {
            if let Some(d) = p.parent() {
                let _ = std::fs::create_dir_all(d);
            }
        }
        let conn = Connection::open(&p)?;
        conn.busy_timeout(TIMEOUT)?;
        create_tables(&conn)?;
        if fresh {
            self.seed_dbs(&conn)?;
            self.seed_rights(&conn);
            crate::logging::info("settings_file", &format!("設定ファイルを作りました: {}", p.display()));
        }
        drop(conn);
        READY.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashSet::new).insert(key);
        Ok(p)
    }

    fn seed_dbs(&self, conn: &Connection) -> rusqlite::Result<()> {
        let mut texts: Vec<String> = Vec::new();
        let now = self.us.get_str("db_path").trim().to_string();
        if !now.is_empty() {
            texts.push(now);
        }
        if let Some(Value::Array(a)) = self.us.get("db_recent") {
            for t in a {
                if let Value::String(s) = t {
                    if !s.trim().is_empty() {
                        texts.push(s.trim().to_string());
                    }
                }
            }
        }
        let root = crate::app_config::app_root();
        let mut seen: Vec<String> = Vec::new();
        for t in texts {
            if seen.iter().any(|s| same_file(&t, s, &root)) {
                continue;
            }
            seen.push(t.clone());
            conn.execute(&format!("INSERT INTO \"{T_DBS}\" (\"名前\", \"パス\", \"備考\") VALUES (?, ?, ?)"), (file_name_of(&t), &t, "この PC で開いていた DB"))?;
        }
        Ok(())
    }

    fn old_master(&self) -> Option<PathBuf> {
        let text = self.us.get_str("access_db").trim().trim_matches('"').to_string();
        if !text.is_empty() {
            return Some(PathBuf::from(text));
        }
        let now = self.us.get_str("db_path").trim().to_string();
        if !now.is_empty() {
            let cand = crate::paths::resolve_dir(&now, &crate::app_config::app_root()).parent()?.join(OLD_MASTER_NAME);
            return if cand.is_file() { Some(cand) } else { None };
        }
        None
    }

    fn seed_rights(&self, conn: &Connection) {
        let Some(old) = self.old_master() else { return };
        if !old.is_file() {
            return;
        }
        let rows = (|| -> rusqlite::Result<Vec<serde_json::Map<String, Value>>> {
            let src = Connection::open_with_flags(&old, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            src.busy_timeout(Duration::from_secs(3))?;
            read_rows(&src, T_RIGHTS)
        })();
        let rows = match rows {
            Ok(r) => r,
            Err(e) => {
                crate::logging::info("settings_file", &format!("梱包資材マスタのアクセス権限を写せません(読めない): {e}"));
                return;
            }
        };
        let mut took = 0;
        for r in rows {
            let perm = r.get("権限").map(value_text).unwrap_or_default();
            if crate::vba::casefold(perm.trim()) != "dbviewer:edit" {
                continue;
            }
            let get = |k: &str| r.get(k).map(value_text).filter(|s| !s.is_empty()).unwrap_or_default();
            let enabled = r.get("有効").cloned().unwrap_or(Value::from(1));
            let _ = conn.execute(
                &format!("INSERT INTO \"{T_RIGHTS}\" (\"ログインID\", \"PC名\", \"権限\", \"有効\", \"備考\") VALUES (?, ?, ?, ?, ?)"),
                (get("ログインID"), get("PC名"), "編集可", json_to_sql(&enabled), format!("梱包資材マスタから(元の管理番号 {})", get("管理番号"))),
            );
            took += 1;
        }
        if took > 0 {
            crate::logging::info("settings_file", &format!("梱包資材マスタの dbviewer:edit の行を {took} 行写しました: {}", old.display()));
        }
    }

    pub fn connect(&self) -> rusqlite::Result<Connection> {
        let p = self.ensure()?;
        let c = Connection::open(p)?;
        c.busy_timeout(TIMEOUT)?;
        Ok(c)
    }

    /// 接続先(管理番号の順。パスが空の行は除く)。
    pub fn dbs(&self) -> rusqlite::Result<Vec<serde_json::Map<String, Value>>> {
        let c = self.connect()?;
        let rows = read_rows(&c, T_DBS)?;
        let mut rows: Vec<_> = rows.into_iter().filter(|r| r.get("パス").map(value_text).map_or(false, |s| !s.trim().is_empty())).collect();
        rows.sort_by_key(|r| r.get("管理番号").and_then(Value::as_i64).unwrap_or(0));
        Ok(rows)
    }

    /// 保存してあるかんたん設定(JSON の文字)。
    pub fn easy_read(&self, db: &Path, table: &str) -> rusqlite::Result<Option<String>> {
        let c = self.connect()?;
        let key = path_key(&db.display().to_string());
        match c.query_row(&format!("SELECT \"設定\" FROM \"{T_EASY}\" WHERE \"DB\" = ? AND \"表\" = ?"), (key, table), |r| r.get::<_, Option<String>>(0)) {
            Ok(v) => Ok(v),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// 0.21.0 の保存先(設定ファイルと同じフォルダの <DB 名>_かんたん設定.sqlite3)。
    pub fn legacy_easy_file(&self, db: &Path) -> PathBuf {
        let stem = db.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        self.path().parent().map(|p| p.to_path_buf()).unwrap_or_default().join(format!("{stem}_かんたん設定.sqlite3"))
    }
}

pub const DB_COLUMNS: [&str; 5] = ["管理番号", "名前", "パス", "備考", C_REF];
pub const EASY_COLUMNS: [&str; 5] = ["DB", "表", "設定", "更新者", "更新日時"];
pub const RIGHTS_COLUMNS: [&str; 6] = ["管理番号", "ログインID", "PC名", "権限", "有効", "備考"];
pub const DB_SUFFIXES: [&str; 5] = [".sqlite3", ".sqlite", ".db", ".accdb", ".mdb"];
pub const MSG_DB_CHANGED: &str = "ほかの PC がこの行を直しました。読み直してからもう一度してください。";

/// 3 つの表と、その列(配布設定もこの決まりを使う)。
pub fn tables() -> [(&'static str, &'static [&'static str]); 3] {
    [(T_DBS, &DB_COLUMNS), (T_EASY, &EASY_COLUMNS), (T_RIGHTS, &RIGHTS_COLUMNS)]
}

/// 3 つの表をそろえる(Python `create_tables`)。
pub fn create_tables(conn: &Connection) -> rusqlite::Result<()> {
    for sql in DDL {
        conn.execute(sql, [])?;
    }
    let has_ref: bool = conn.prepare(&format!("PRAGMA table_info(\"{T_DBS}\")"))?.query_map([], |r| r.get::<_, String>(1))?.flatten().any(|c| c == C_REF);
    if !has_ref {
        conn.execute(&format!("ALTER TABLE \"{T_DBS}\" ADD COLUMN \"{C_REF}\" TEXT"), [])?;
        crate::logging::info("settings_file", &format!("接続先の表に「{C_REF}」の列を足しました"));
    }
    Ok(())
}

/// このプロセスで表をそろえたことを忘れる(ファイルを作り直したとき)。
pub fn forget_ready(p: &Path) {
    if let Some(s) = READY.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        s.remove(&p.display().to_string());
    }
}

fn split_path(full: &str) -> (String, String) {
    match full.rfind(['\\', '/']) {
        Some(i) => (full[..i].to_string(), full[i + 1..].to_string()),
        None => (String::new(), full.to_string()),
    }
}

fn lower_ends_with_db(name: &str) -> bool {
    let l = name.to_lowercase();
    DB_SUFFIXES.iter().any(|s| l.ends_with(s))
}

/// DB ファイルまで入っているか(拡張子で見る)。
pub fn is_file_path(text: &str) -> bool {
    lower_ends_with_db(&split_path(text.trim_end_matches(['\\', '/'])).1)
}

pub fn file_name_for(name: &str) -> String {
    let name = crate::pyval::strip(name);
    if lower_ends_with_db(name) { name.to_string() } else { format!("{name}.sqlite3") }
}

pub fn join_path(folder: &str, name: &str) -> String {
    let folder = folder.trim_end_matches(['\\', '/']);
    let sep = if folder.contains('/') && !folder.contains('\\') { "/" } else { "\\" };
    format!("{folder}{sep}{}", file_name_for(name))
}

/// 画面の「パス」欄に出すもの: ファイル名が名前と同じならフォルダだけ。
pub fn folder_of(name: &Value, full: &Value) -> String {
    let full = crate::pyval::str_or_empty(full);
    let (folder, file) = split_path(&full);
    let name = crate::pyval::str_or_empty(name);
    if !folder.is_empty() && !name.is_empty() && crate::vba::casefold(&file_name_for(&name)) == crate::vba::casefold(&file) {
        return folder;
    }
    full
}

fn bad_chars(v: &str) -> bool {
    v.chars().any(|c| (c as u32) < 32)
}

/// 画面の行 → 設定ファイルに書く値(Python `_db_clean`)。
fn db_clean(row: &serde_json::Map<String, Value>) -> Result<[String; 4], String> {
    let get = |k: &str| crate::pyval::str_or_empty(row.get(k).unwrap_or(&Value::Null));
    let mut name = crate::pyval::strip(&get("名前")).to_string();
    let mut text = crate::pyval::strip(&get("パス")).trim_matches('"').to_string();
    let note = crate::pyval::strip(&get("備考")).to_string();
    let r = get(C_REF);
    let refd = crate::pyval::strip(&r).trim_matches('"').to_string();
    if text.is_empty() {
        return Err("パスを入れてください(DB ファイルのあるフォルダ)。".into());
    }
    for (label, v, limit) in [("名前", &name, 200), ("パス", &text, 1000), ("備考", &note, 500), (C_REF, &refd, 1000)] {
        if v.chars().count() > limit || bad_chars(v) {
            return Err(format!("「{label}」が長すぎるか、使えない文字があります。"));
        }
    }
    if !is_file_path(&text) {
        if name.is_empty() {
            return Err("パスがフォルダだけのときは、「名前」に DB のファイル名を入れてください(例: 伝送用ファイル.sqlite3)。".into());
        }
        if name.chars().any(|c| "\\/:*?\"<>|".contains(c)) {
            return Err("「名前」にはファイル名だけを入れてください(\\ / : * ? \" < > | は使えません)。".into());
        }
        name = file_name_for(&name);
        text = join_path(&text, &name);
    }
    if name.is_empty() {
        name = split_path(&text).1;
    }
    Ok([name, text, note, refd])
}

fn same_seen(now: &serde_json::Map<String, Value>, seen: Option<&serde_json::Map<String, Value>>) -> bool {
    let Some(seen) = seen else { return true };
    let norm = |v: Option<&Value>| match v {
        None | Some(Value::Null) => String::new(),
        Some(v) => crate::pyval::str_of(v),
    };
    DB_COLUMNS.iter().filter(|k| seen.contains_key(**k)).all(|k| norm(now.get(*k)) == norm(seen.get(*k)))
}

fn row_by_no(c: &Connection, no: i64) -> rusqlite::Result<Option<serde_json::Map<String, Value>>> {
    let rows = read_rows_where(c, T_DBS, "\"管理番号\" = ?", &[&no])?;
    Ok(rows.into_iter().next())
}

fn read_rows_where(c: &Connection, table: &str, cond: &str, args: &[&dyn rusqlite::ToSql]) -> rusqlite::Result<Vec<serde_json::Map<String, Value>>> {
    let mut st = c.prepare(&format!("SELECT * FROM \"{table}\" WHERE {cond}"))?;
    let cols: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
    let rows = st.query_map(args, |r| row_map(r, &cols))?;
    rows.collect()
}

impl<'a> SettingsFile<'a> {
    pub fn find_db(&self, text: &str) -> rusqlite::Result<Option<serde_json::Map<String, Value>>> {
        let root = crate::app_config::app_root();
        Ok(self.dbs()?.into_iter().find(|d| same_file(&d.get("パス").map(value_text).unwrap_or_default(), text, &root)))
    }

    /// 接続先に足す(もうあればそれを返す)。
    pub fn add_db(&self, text: &str) -> rusqlite::Result<()> {
        let text = text.trim();
        if self.find_db(text)?.is_some() {
            return Ok(());
        }
        let name = file_name_of(text);
        let c = self.connect()?;
        c.execute(&format!("INSERT INTO \"{T_DBS}\" (\"名前\", \"パス\", \"備考\") VALUES (?, ?, ?)"), (&name, text, ""))?;
        crate::logging::info("settings_file", &format!("接続先を足しました: {text}"));
        Ok(())
    }

    /// 接続先から外す(ファイルは消さない)。
    pub fn remove_db(&self, text: &str) -> rusqlite::Result<bool> {
        let Some(have) = self.find_db(text)? else { return Ok(false) };
        let c = self.connect()?;
        c.execute(&format!("DELETE FROM \"{T_DBS}\" WHERE \"管理番号\" = ?"), [have.get("管理番号").and_then(Value::as_i64).unwrap_or(0)])?;
        crate::logging::info("settings_file", &format!("接続先から外しました: {text}"));
        Ok(true)
    }

    /// その DB の接続先に書いた「参照フォルダ」と管理番号。
    pub fn ref_dir_of(&self, db_text: &str) -> rusqlite::Result<(String, Option<i64>)> {
        if db_text.trim().is_empty() {
            return Ok((String::new(), None));
        }
        let Some(row) = self.find_db(db_text)? else { return Ok((String::new(), None)) };
        let r = crate::pyval::str_or_empty(row.get(C_REF).unwrap_or(&Value::Null));
        Ok((crate::pyval::strip(&r).to_string(), row.get("管理番号").and_then(Value::as_i64)))
    }

    /// 接続先の表の全部の行(パスが空の行も)。「フォルダ」を足す。
    pub fn db_rows(&self) -> rusqlite::Result<Vec<serde_json::Map<String, Value>>> {
        let c = self.connect()?;
        let mut st = c.prepare(&format!("SELECT \"管理番号\", \"名前\", \"パス\", \"備考\", \"{C_REF}\" FROM \"{T_DBS}\" ORDER BY \"管理番号\""))?;
        let cols: Vec<String> = DB_COLUMNS.iter().map(|s| s.to_string()).collect();
        let rows: Vec<_> = st.query_map([], |r| row_map(r, &cols))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows
            .into_iter()
            .map(|mut r| {
                let f = folder_of(r.get("名前").unwrap_or(&Value::Null), r.get("パス").unwrap_or(&Value::Null));
                r.insert("フォルダ".into(), Value::String(f));
                r
            })
            .collect())
    }

    /// 管理番号が無ければ足す、あれば直す → (できたか, 知らせ, 管理番号)。
    pub fn save_db_row(&self, row: &serde_json::Map<String, Value>, seen: Option<&serde_json::Map<String, Value>>) -> rusqlite::Result<(bool, String, i64)> {
        let values = match db_clean(row) {
            Ok(v) => v,
            Err(m) => return Ok((false, m, 0)),
        };
        let raw = crate::pyval::str_or_empty(row.get("管理番号").unwrap_or(&Value::Null));
        let raw_s = crate::pyval::strip(&raw);
        let mut no: i64 = if !raw_s.is_empty() && raw_s.chars().all(|c| c.is_ascii_digit()) { raw_s.parse().unwrap_or(0) } else { 0 };
        let root = crate::app_config::app_root();
        let c = self.connect()?;
        c.execute_batch("BEGIN IMMEDIATE")?;
        let r = (|| -> rusqlite::Result<(bool, String, i64)> {
            for other in read_rows(&c, T_DBS)? {
                let on = other.get("管理番号").and_then(Value::as_i64).unwrap_or(0);
                let op = other.get("パス").map(value_text).unwrap_or_default();
                if on != no && !op.trim().is_empty() && same_file(&op, &values[1], &root) {
                    return Ok((false, format!("同じファイルはもう {on} 番にあります。"), 0));
                }
            }
            let msg;
            if no != 0 {
                let Some(now) = row_by_no(&c, no)? else { return Ok((false, "その行はもうありません(ほかの PC が消しました)。".into(), no)) };
                if !same_seen(&now, seen) {
                    return Ok((false, MSG_DB_CHANGED.into(), no));
                }
                c.execute(&format!("UPDATE \"{T_DBS}\" SET \"名前\" = ?, \"パス\" = ?, \"備考\" = ?, \"{C_REF}\" = ? WHERE \"管理番号\" = ?"),
                    (&values[0], &values[1], &values[2], &values[3], no))?;
                msg = format!("{no} 番を直しました。");
            } else {
                c.execute(&format!("INSERT INTO \"{T_DBS}\" (\"名前\", \"パス\", \"備考\", \"{C_REF}\") VALUES (?, ?, ?, ?)"),
                    (&values[0], &values[1], &values[2], &values[3]))?;
                no = c.last_insert_rowid();
                msg = format!("{no} 番に足しました。");
            }
            Ok((true, msg, no))
        })();
        match r {
            Ok((true, msg, no)) => {
                c.execute_batch("COMMIT")?;
                crate::logging::info("settings_file", &format!("接続先の表: {msg} {}", values[1]));
                Ok((true, msg, no))
            }
            Ok((false, msg, n)) => {
                let _ = c.execute_batch("ROLLBACK");
                Ok((false, msg, n))
            }
            Err(e) => {
                let _ = c.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// 1 行消す(ファイルは消さない)→ (できたか, 知らせ, 消した行)。
    pub fn delete_db_row(&self, no: i64, seen: Option<&serde_json::Map<String, Value>>) -> rusqlite::Result<(bool, String, Option<serde_json::Map<String, Value>>)> {
        let c = self.connect()?;
        c.execute_batch("BEGIN IMMEDIATE")?;
        let now = match row_by_no(&c, no) {
            Ok(v) => v,
            Err(e) => {
                let _ = c.execute_batch("ROLLBACK");
                return Err(e);
            }
        };
        let Some(now) = now else {
            let _ = c.execute_batch("ROLLBACK");
            return Ok((false, "その行はもうありません(ほかの PC が消しました)。".into(), None));
        };
        if !same_seen(&now, seen) {
            let _ = c.execute_batch("ROLLBACK");
            return Ok((false, MSG_DB_CHANGED.into(), None));
        }
        if let Err(e) = c.execute(&format!("DELETE FROM \"{T_DBS}\" WHERE \"管理番号\" = ?"), [no]) {
            let _ = c.execute_batch("ROLLBACK");
            return Err(e);
        }
        c.execute_batch("COMMIT")?;
        crate::logging::info("settings_file", &format!("接続先の表: {no} 番を消しました: {}", now.get("パス").map(value_text).unwrap_or_default()));
        Ok((true, format!("{no} 番を消しました(ファイルは消していません)。"), Some(now)))
    }
}

pub fn value_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

pub fn json_to_sql(v: &Value) -> rusqlite::types::Value {
    use rusqlite::types::Value as S;
    match v {
        Value::Null => S::Null,
        Value::Bool(b) => S::Integer(*b as i64),
        Value::Number(n) => n.as_i64().map(S::Integer).unwrap_or_else(|| S::Real(n.as_f64().unwrap_or(0.0))),
        Value::String(s) => S::Text(s.clone()),
        other => S::Text(other.to_string()),
    }
}

/// 表の全部の行を {列: 値}(数・文字・NULL はそのまま)で。
pub fn read_rows(c: &Connection, table: &str) -> rusqlite::Result<Vec<serde_json::Map<String, Value>>> {
    let mut st = c.prepare(&format!("SELECT * FROM \"{table}\""))?;
    let cols: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
    let rows = st.query_map([], |r| row_map(r, &cols))?;
    rows.collect()
}

fn row_map(r: &rusqlite::Row<'_>, cols: &[String]) -> rusqlite::Result<serde_json::Map<String, Value>> {
    let mut m = serde_json::Map::new();
    for (i, name) in cols.iter().enumerate() {
        use rusqlite::types::ValueRef as V;
        let v = match r.get_ref(i)? {
            V::Null => Value::Null,
            V::Integer(x) => Value::from(x),
            V::Real(x) => serde_json::Number::from_f64(x).map(Value::Number).unwrap_or(Value::Null),
            V::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
            V::Blob(b) => Value::String(String::from_utf8_lossy(b).into_owned()),
        };
        m.insert(name.clone(), v);
    }
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_key_like_python() {
        if cfg!(windows) {
            assert_eq!(path_key(r"\\Server\共有\A.sqlite3"), r"\\server\共有\a.sqlite3");
            assert_eq!(path_key("C:/x/./y/../z.db"), r"c:\x\z.db");
        } else {
            assert_eq!(path_key("/tmp//a/./b/../c.db"), "/tmp/a/c.db");
            assert_eq!(path_key("rel/../x"), "x");
        }
    }
}
