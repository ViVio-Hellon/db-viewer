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
        let p = self.path();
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
        for sql in DDL {
            conn.execute(sql, [])?;
        }
        let has_ref: bool = conn.prepare(&format!("PRAGMA table_info(\"{T_DBS}\")"))?.query_map([], |r| r.get::<_, String>(1))?.flatten().any(|c| c == C_REF);
        if !has_ref {
            conn.execute(&format!("ALTER TABLE \"{T_DBS}\" ADD COLUMN \"{C_REF}\" TEXT"), [])?;
            crate::logging::info("settings_file", &format!("接続先の表に「{C_REF}」の列を足しました"));
        }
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

pub fn value_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn json_to_sql(v: &Value) -> rusqlite::types::Value {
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
    let rows = st.query_map([], |r| {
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
    })?;
    rows.collect()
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
