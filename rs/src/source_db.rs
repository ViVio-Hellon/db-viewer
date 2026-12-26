//! 取り込み元の .sqlite3 を開く・読む・書く(Python 版 `dbviewer/source_db.py`)。
//!
//! - 読むときは、まず手元へ写す(共有のファイルを開いたままにすると上流が差し替えられない)。
//!   写すときは読む鍵を取ってから写す(書いている途中の姿を写さない)。だめならファイルのまま写す
//! - 開けるまで手を変える: 手元への写し → URI(読み取り専用)→ 素のパス。開けたかどうかは 1 文引いて決める
//! - 文字はファイルごとに UTF-8 か CP932 かを決めて読む(値ごとに当てずっぽうをすると静かに化けるため)。
//!   CP932 は Python の cp932 から作った表(`assets/cp932_decode.bin`)で読む
//! - 書く(表を持ってくる)ときは `BEGIN IMMEDIATE` でまとめて確定する。途中で落ちたら全部戻す

use regex::Regex;
use rusqlite::types::{ToSql, ToSqlOutput, ValueRef};
use rusqlite::{Connection, OpenFlags};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

pub const SUFFIXES: [&str; 2] = [".sqlite3", ".db"];
const BUSY: Duration = Duration::from_millis(10_000);
pub const WAY_URI: &str = "URI(読み取り専用)";
pub const WAY_PLAIN: &str = "素のパス";
pub const WAY_COPY: &str = "手元への写し";
const PROOF: &str = "SELECT count(*) FROM sqlite_master";
const SNIFF_TABLES: usize = 12;
const SNIFF_ROWS: usize = 200;
const LOGGER: &str = "source_db";

static ACCESS_INTERNAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(MSys|f_[0-9A-Fa-f]{32}_)").unwrap());

pub fn is_access_internal(name: &str) -> bool {
    ACCESS_INTERNAL.is_match(name)
}

/// テーブル名・列名を囲む。
pub fn qi(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

// ------------------------------------------------------------------
// 文字の入れ方
// ------------------------------------------------------------------
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Enc {
    Utf8,
    Cp932,
}

static CP932_SINGLE: LazyLock<HashMap<u8, char>> = LazyLock::new(|| table().0);
static CP932_PAIR: LazyLock<HashMap<u16, char>> = LazyLock::new(|| table().1);

fn table() -> (HashMap<u8, char>, HashMap<u16, char>) {
    let raw: &[u8] = include_bytes!("../assets/cp932_decode.bin");
    let (mut one, mut two) = (HashMap::new(), HashMap::new());
    for c in raw.chunks_exact(4) {
        let k = u16::from_be_bytes([c[0], c[1]]);
        let ch = char::from_u32(u16::from_be_bytes([c[2], c[3]]) as u32).unwrap_or('\u{fffd}');
        if k < 0x100 {
            one.insert(k as u8, ch);
        } else {
            two.insert(k, ch);
        }
    }
    (one, two)
}

/// Python `raw.decode("cp932")`(読めなければ None)。
pub fn decode_cp932(raw: &[u8]) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let b = raw[i];
        if b < 0x80 {
            out.push(b as char);
            i += 1;
        } else if let Some(c) = CP932_SINGLE.get(&b) {
            out.push(*c);
            i += 1;
        } else if let Some(c) = raw.get(i + 1).and_then(|t| CP932_PAIR.get(&((b as u16) << 8 | *t as u16))) {
            out.push(*c);
            i += 2;
        } else {
            return None;
        }
    }
    Some(out)
}

/// Python `raw.decode("cp932", "replace")`(読めないバイトは U+FFFD にして 1 バイト進める。推測)。
fn decode_cp932_lossy(raw: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < raw.len() {
        let b = raw[i];
        if b < 0x80 {
            out.push(b as char);
            i += 1;
        } else if let Some(c) = CP932_SINGLE.get(&b) {
            out.push(*c);
            i += 1;
        } else if let Some(c) = raw.get(i + 1).and_then(|t| CP932_PAIR.get(&((b as u16) << 8 | *t as u16))) {
            out.push(*c);
            i += 2;
        } else {
            out.push('\u{fffd}');
            i += 1;
        }
    }
    out
}

/// 決めた入れ方で TEXT の値を読む(Python `make_text_factory`)。どちらでも読めなければ記録に残して置き換え文字。
pub fn decode(enc: Enc, raw: &[u8]) -> String {
    let first = match enc {
        Enc::Utf8 => std::str::from_utf8(raw).ok().map(String::from),
        Enc::Cp932 => decode_cp932(raw),
    };
    if let Some(s) = first {
        return s;
    }
    let other = match enc {
        Enc::Utf8 => decode_cp932(raw),
        Enc::Cp932 => std::str::from_utf8(raw).ok().map(String::from),
    };
    if let Some(s) = other {
        return s;
    }
    let head: String = raw.iter().take(32).map(|b| format!("{b:02x}")).collect();
    crate::logging::warn_fmt(LOGGER, "どちらの入れ方でも読めないバイト列があります: %s", &format!("どちらの入れ方でも読めないバイト列があります: {head}"));
    match enc {
        Enc::Utf8 => String::from_utf8_lossy(raw).into_owned(),
        Enc::Cp932 => decode_cp932_lossy(raw),
    }
}

fn names_utf8(conn: &Connection, sql: &str, col: usize) -> rusqlite::Result<Vec<String>> {
    let mut st = conn.prepare(sql)?;
    let rows = st.query_map([], |r| Ok(match r.get_ref(col)? {
        ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
        v => crate::pyval::sql_str(v),
    }))?;
    rows.collect()
}

/// このファイルの文字が UTF-8 か CP932 か(Python `sniff_encoding`)。日本語を含む値の半分を超えて
/// UTF-8 として読めなければ CP932。
pub fn sniff(conn: &Connection) -> Enc {
    let Ok(all) = names_utf8(conn, "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'", 0) else { return Enc::Utf8 };
    let names: Vec<String> = all.into_iter().filter(|n| !is_access_internal(n)).take(SNIFF_TABLES).collect();
    let mut plan = Vec::new();
    for t in names {
        if let Ok(cols) = names_utf8(conn, &format!("PRAGMA table_info({})", qi(&t)), 1) {
            if !cols.is_empty() {
                plan.push((t, cols));
            }
        }
    }
    let (mut japanese, mut failed) = (0usize, 0usize);
    for (t, cols) in &plan {
        let picked = cols.iter().map(|c| format!("{c}, typeof({c})", c = qi(c))).collect::<Vec<_>>().join(", ");
        let Ok(mut st) = conn.prepare(&format!("SELECT {picked} FROM {} LIMIT ?", qi(t))) else { continue };
        let Ok(mut rows) = st.query([SNIFF_ROWS as i64]) else { continue };
        while let Ok(Some(r)) = rows.next() {
            for k in 0..cols.len() {
                let kind = r.get_ref(2 * k + 1).ok().map(|v| crate::pyval::sql_str(v)).unwrap_or_default();
                if kind != "text" {
                    continue;
                }
                if let Ok(ValueRef::Text(b)) = r.get_ref(2 * k) {
                    if b.is_ascii() {
                        continue;
                    }
                    japanese += 1;
                    if std::str::from_utf8(b).is_err() {
                        failed += 1;
                    }
                }
            }
        }
    }
    if japanese > 0 && failed as f64 / japanese as f64 > 0.5 {
        crate::logging::info(LOGGER, &format!("取り込み元は CP932 と判断しました(日本語を含む {japanese}件のうち {failed}件がUTF-8として読めません)"));
        return Enc::Cp932;
    }
    Enc::Utf8
}

// ------------------------------------------------------------------
// 値
// ------------------------------------------------------------------
/// 読んだ値(Python の None / int / float / str / bytes)。
#[derive(Clone, Debug, PartialEq)]
pub enum SVal {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl ToSql for SVal {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(match self {
            SVal::Null => ToSqlOutput::Borrowed(ValueRef::Null),
            SVal::Int(i) => ToSqlOutput::Borrowed(ValueRef::Integer(*i)),
            SVal::Real(f) => ToSqlOutput::Borrowed(ValueRef::Real(*f)),
            SVal::Text(s) => ToSqlOutput::Borrowed(ValueRef::Text(s.as_bytes())),
            SVal::Blob(b) => ToSqlOutput::Borrowed(ValueRef::Blob(b)),
        })
    }
}

impl SVal {
    pub fn as_i64(&self) -> i64 {
        match self {
            SVal::Int(i) => *i,
            SVal::Real(f) => *f as i64,
            SVal::Text(s) => s.trim().parse().unwrap_or(0),
            _ => 0,
        }
    }

    /// Python の `str(value or "")`。
    pub fn text_or_empty(&self) -> String {
        match self {
            SVal::Null => String::new(),
            SVal::Int(0) => String::new(),
            SVal::Real(f) if *f == 0.0 => String::new(),
            SVal::Text(s) => s.clone(),
            SVal::Int(i) => i.to_string(),
            SVal::Real(f) => crate::db::py_float(*f),
            SVal::Blob(b) if b.is_empty() => String::new(),
            SVal::Blob(b) => crate::db::text_of(ValueRef::Blob(b)),
        }
    }
}

pub type Row = Vec<(String, SVal)>;

fn val_of(v: ValueRef<'_>, enc: Enc) -> SVal {
    match v {
        ValueRef::Null => SVal::Null,
        ValueRef::Integer(i) => SVal::Int(i),
        ValueRef::Real(f) => SVal::Real(f),
        ValueRef::Text(t) => SVal::Text(decode(enc, t)),
        ValueRef::Blob(b) => SVal::Blob(b.to_vec()),
    }
}

// ------------------------------------------------------------------
// 開く
// ------------------------------------------------------------------
pub struct Src {
    pub conn: Connection,
    pub enc: Enc,
    pub path: PathBuf,
}

impl Src {
    /// 1 文を引く(値は決めた入れ方で読む)。
    pub fn query(&self, sql: &str, params: &[&dyn ToSql]) -> rusqlite::Result<Vec<Row>> {
        let mut st = self.conn.prepare(sql)?;
        let names: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
        let mut rows = st.query(params)?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let mut row = Vec::with_capacity(names.len());
            for (i, n) in names.iter().enumerate() {
                row.push((n.clone(), val_of(r.get_ref(i)?, self.enc)));
            }
            out.push(row);
        }
        Ok(out)
    }

    pub fn names(&self, sql: &str, col: usize) -> rusqlite::Result<Vec<String>> {
        names_utf8(&self.conn, sql, col)
    }
}

fn prepare(conn: Connection, path: &Path, query_only: bool) -> rusqlite::Result<Src> {
    conn.busy_timeout(BUSY)?;
    if query_only {
        conn.execute_batch("PRAGMA query_only = 1")?;
    }
    let enc = sniff(&conn);
    conn.query_row(PROOF, [], |_| Ok(()))?;
    Ok(Src { conn, enc, path: path.to_path_buf() })
}

const MAGIC: &[u8] = b"SQLite format 3\x00";

pub fn looks_like_sqlite(p: &Path) -> bool {
    use std::io::Read;
    let mut buf = [0u8; 16];
    std::fs::File::open(p).and_then(|mut f| f.read_exact(&mut buf)).map(|_| buf == MAGIC).unwrap_or(false)
}

struct Copies {
    dir: Option<PathBuf>,
    known: HashMap<String, ((u64, u128), PathBuf)>,
}

static COPIES: LazyLock<Mutex<Copies>> = LazyLock::new(|| Mutex::new(Copies { dir: None, known: HashMap::new() }));

fn stamp_of(p: &Path) -> std::io::Result<(u64, u128)> {
    let m = std::fs::metadata(p)?;
    let ns = m.modified()?.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    Ok((m.len(), ns))
}

/// 写しの置き場(終わるときに消す。Python は atexit で消す)。
pub fn remove_copies() {
    let mut g = COPIES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(d) = g.dir.take() {
        let _ = std::fs::remove_dir_all(d);
    }
    g.known.clear();
}

/// 手元に写した実体。中身が変わっていなければ写し直さない。
fn copy_of(resolved: &Path) -> Result<PathBuf, String> {
    let io = |e: std::io::Error, p: &Path| crate::logging::os_error_text(&e, p);
    let stamp = stamp_of(resolved).map_err(|e| io(e, resolved))?;
    let key = resolved.display().to_string();
    let mut g = COPIES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((s, p)) = g.known.get(&key) {
        if *s == stamp && p.exists() {
            return Ok(p.clone());
        }
    }
    if g.dir.is_none() {
        let d = std::env::temp_dir().join(format!("pkgsrc_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&d).map_err(|e| io(e, &d))?;
        g.dir = Some(d);
    }
    let n = g.known.len() + 1;
    let copy = g.dir.as_ref().unwrap().join(format!("{n:x}{}", crate::files::py_suffix(&crate::local_paths::name(resolved))));
    for extra in ["-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(format!("{}{extra}", copy.display()));
    }
    let stamp = if snapshot(resolved, &copy) { stamp } else { raw_copy(resolved, &copy, stamp).map_err(|e| io(e, resolved))? };
    g.known.insert(key, (stamp, copy.clone()));
    crate::logging::info(LOGGER, &format!("読むために手元へ写しました: {} → {}", resolved.display(), copy.display()));
    Ok(copy)
}

/// 書いている途中を写さない写し方(読む鍵を取ってから写す)。写せたら true。
fn snapshot(resolved: &Path, copy: &Path) -> bool {
    let Ok(src) = Connection::open_with_flags(resolved, OpenFlags::SQLITE_OPEN_READ_ONLY) else { return false };
    let r = (|| -> Result<(), String> {
        src.busy_timeout(BUSY).map_err(|e| e.to_string())?;
        src.execute_batch("BEGIN").map_err(|e| e.to_string())?;
        src.query_row("SELECT COUNT(*) FROM sqlite_master", [], |_| Ok(())).map_err(|e| e.to_string())?;
        std::fs::copy(resolved, copy).map_err(|e| e.to_string())?;
        src.execute_batch("COMMIT").map_err(|e| e.to_string())
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(copy);
        return false;
    }
    true
}

/// ファイルのまま写す。写しているあいだに書き換わったら写し直す。
fn raw_copy(resolved: &Path, copy: &Path, mut stamp: (u64, u128)) -> std::io::Result<(u64, u128)> {
    for attempt in 0..5u64 {
        for extra in ["-wal", "-shm", "-journal"] {
            let side = PathBuf::from(format!("{}{extra}", resolved.display()));
            if side.exists() {
                std::fs::copy(&side, format!("{}{extra}", copy.display()))?;
            }
        }
        std::fs::copy(resolved, copy)?;
        let now = stamp_of(resolved)?;
        if now == stamp {
            return Ok(stamp);
        }
        stamp = now;
        std::thread::sleep(Duration::from_millis(200 * (attempt + 1)));
    }
    crate::logging::warn_fmt(LOGGER, "%s は写しているあいだも書き換わり続けました", &format!("{} は写しているあいだも書き換わり続けました", crate::local_paths::name(resolved)));
    Ok(stamp)
}

fn sql_text(e: &rusqlite::Error) -> String {
    crate::simple::sql_err(e)
}

/// 取り込み元を開く(Python `_open`)。開けるまで手を変える。だめなら SourceError の文。
pub fn open(path: &Path, read_only: bool) -> Result<(Src, &'static str), String> {
    if !path.exists() {
        return Err(format!("ファイルが見つかりません: {}", path.display()));
    }
    let resolved = crate::local_paths::norm(&std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()));
    let mut tried: Vec<(&str, String)> = Vec::new();
    let mut ways: Vec<&str> = Vec::new();
    if read_only {
        ways.push(WAY_COPY);
    }
    ways.extend([WAY_URI, WAY_PLAIN]);
    for way in ways {
        let got: Result<Src, String> = match way {
            WAY_COPY => {
                if !looks_like_sqlite(&resolved) {
                    Err("sqlite3 のファイルではありません".into())
                } else {
                    copy_of(&resolved).and_then(|copy| {
                        let c = Connection::open(&copy).map_err(|e| sql_text(&e))?;
                        prepare(c, &copy, true).map_err(|e| sql_text(&e))
                    })
                }
            }
            WAY_URI => {
                let flags = if read_only { OpenFlags::SQLITE_OPEN_READ_ONLY } else { OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE };
                Connection::open_with_flags(&resolved, flags).and_then(|c| prepare(c, &resolved, false)).map_err(|e| sql_text(&e))
            }
            _ => Connection::open(&resolved).and_then(|c| prepare(c, &resolved, read_only)).map_err(|e| sql_text(&e)),
        };
        match got {
            Ok(src) => {
                let failed: Vec<String> = tried.iter().filter(|(_, w)| !w.is_empty()).map(|(n, w)| format!("{n}: {w}")).collect();
                if !failed.is_empty() {
                    crate::logging::warn_fmt(LOGGER, "%s は %s で開きました(%s)", &format!("{} は {way} で開きました({})", crate::local_paths::name(path), failed.join(" / ")));
                }
                return Ok((src, way));
            }
            Err(e) => tried.push((way, e)),
        }
    }
    let reasons: Vec<String> = tried.iter().filter(|(_, w)| !w.is_empty()).map(|(n, w)| format!("{n}: {w}")).collect();
    Err(format!("{} を開けませんでした: {}", crate::local_paths::name(path), reasons.join(" / ")))
}

// ------------------------------------------------------------------
// 読む
// ------------------------------------------------------------------
const TABLES_SQL: &str = "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name";

/// このファイルにあるテーブルの一覧(sqlite の内部表は除く)。
pub fn list_tables(path: &Path) -> Vec<String> {
    match open(path, true).and_then(|(s, _)| s.names(TABLES_SQL, 0).map_err(|e| sql_text(&e))) {
        Ok(t) => t,
        Err(e) => {
            crate::logging::warn_fmt(LOGGER, "テーブル一覧を引けません (%s): %s", &format!("テーブル一覧を引けません ({}): {e}", path.display()));
            vec![]
        }
    }
}

/// テーブルの列名。
pub fn columns(path: &Path, table: &str) -> Vec<String> {
    open(path, true).ok().and_then(|(s, _)| s.names(&format!("PRAGMA table_info({})", qi(table)), 1).ok()).unwrap_or_default()
}

/// 列の宣言した型(`PRAGMA table_info` の type)。
pub fn column_types(path: &Path, table: &str) -> HashMap<String, String> {
    let Ok((s, _)) = open(path, true) else { return HashMap::new() };
    let names = s.names(&format!("PRAGMA table_info({})", qi(table)), 1).unwrap_or_default();
    let types = s.names(&format!("PRAGMA table_info({})", qi(table)), 2).unwrap_or_default();
    names.into_iter().zip(types).collect()
}

/// 読み取り専用で開いて 1 文だけ引く。
pub fn read_query(path: &Path, sql: &str, params: &[&dyn ToSql]) -> Result<Vec<Row>, String> {
    let (s, _) = open(path, true)?;
    s.query(sql, params).map_err(|e| format!("{} を読めませんでした: {}", crate::local_paths::name(path), sql_text(&e)))
}

/// テーブルごとの行数(1 回開いて全部数える)。数えられない表は -1。
pub fn table_counts(path: &Path) -> Vec<(String, i64)> {
    let r = open(path, true).and_then(|(s, _)| {
        let names = s.names(TABLES_SQL, 0).map_err(|e| sql_text(&e))?;
        Ok(names.into_iter().map(|n| {
            let c = s.conn.query_row(&format!("SELECT COUNT(*) AS n FROM {}", qi(&n)), [], |r| r.get::<_, i64>(0)).unwrap_or(-1);
            (n, c)
        }).collect())
    });
    match r {
        Ok(v) => v,
        Err(e) => {
            crate::logging::warn_fmt(LOGGER, "行数を数えられません (%s): %s", &format!("行数を数えられません ({}): {e}", path.display()));
            vec![]
        }
    }
}

/// 1 テーブルを丸ごと読む。
pub fn read_table(path: &Path, table: &str) -> Result<Vec<Row>, String> {
    let (s, _) = open(path, true)?;
    s.query(&format!("SELECT * FROM {}", qi(table)), &[]).map_err(|e| format!("{} の {table} を読めませんでした: {}", crate::local_paths::name(path), sql_text(&e)))
}

// ------------------------------------------------------------------
// 書く
// ------------------------------------------------------------------
/// 書くために開いた本体(Python `SourceConnection`)。
pub struct Dest {
    pub src: Src,
}

pub fn connect(path: &Path) -> Result<Dest, String> {
    Ok(Dest { src: open(path, false)?.0 })
}

pub struct Tx<'a> {
    pub src: &'a Src,
}

impl Tx<'_> {
    pub fn query(&self, sql: &str, params: &[&dyn ToSql]) -> Result<Vec<Row>, String> {
        self.src.query(sql, params).map_err(|e| sql_text(&e))
    }

    pub fn execute(&self, sql: &str, params: &[&dyn ToSql]) -> Result<usize, String> {
        self.src.conn.execute(sql, params).map_err(|e| sql_text(&e))
    }

    /// 1 行足す(値はプレースホルダで渡す)。
    pub fn insert(&self, table: &str, values: &[(String, SVal)]) -> Result<(), String> {
        if values.is_empty() {
            return Err("入れる値がありません。".into());
        }
        let cols = values.iter().map(|(k, _)| qi(k)).collect::<Vec<_>>().join(", ");
        let marks = values.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
        let params: Vec<&dyn ToSql> = values.iter().map(|(_, v)| v as &dyn ToSql).collect();
        self.execute(&format!("INSERT INTO {} ({cols}) VALUES ({marks})", qi(table)), &params).map(|_| ())
    }
}

impl Dest {
    /// まとめて確定する。途中で失敗したら全部戻す(書き込みの鍵は最初に取る)。
    pub fn transaction<T>(&self, work: impl FnOnce(&Tx) -> Result<T, String>) -> Result<T, String> {
        self.src.conn.execute_batch("BEGIN IMMEDIATE").map_err(|e| sql_text(&e))?;
        let tx = Tx { src: &self.src };
        match work(&tx) {
            Ok(v) => match self.src.conn.execute_batch("COMMIT") {
                Ok(()) => Ok(v),
                Err(e) => {
                    let _ = self.src.conn.execute_batch("ROLLBACK");
                    Err(sql_text(&e))
                }
            },
            Err(e) => {
                let _ = self.src.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cp932_like_python() {
        assert_eq!(decode_cp932(&[0x81, 0x41, 0xA0, 0x80]).as_deref(), Some("、\u{f8f0}\u{80}"));
        assert_eq!(decode_cp932(&[0x82, 0xA0, 0xB1]).as_deref(), Some("あｱ"));
        assert_eq!(decode_cp932(&[0xED, 0x40]).as_deref(), Some("纊"));
        assert_eq!(decode_cp932(&[0x81]), None);
        assert_eq!(decode(Enc::Utf8, "上蓋".as_bytes()), "上蓋");
        assert_eq!(decode(Enc::Cp932, &[0x8F, 0xE3]), "上");
    }
}
