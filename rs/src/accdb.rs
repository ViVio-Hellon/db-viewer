//! Access のダンプ(TSV)を読んで sqlite3 を作る(Python 版 `dbviewer/accdb_bridge/importer.py`)。
//!
//! - `import_accdb(accdb, target)` … cscript で `bridge.vbs` を動かして TSV を作り、sqlite3 にする
//!   (VBScript は Python 版と同じものをそのまま使う。cscript → ADODB → ACE OLE DB)
//! - `import_tsv_dir(directory, target)` … できあがった TSV フォルダから sqlite3 にする(Windows 以外でも通る)
//!
//! 型: 整数・Yes/No → INTEGER、浮動小数・通貨 → REAL、日付・文字・その他 → TEXT、バイナリ/OLE は取り込まない。
//! `管理番号` は値が一意なら UNIQUE 索引、重複があれば普通の索引と警告。
//! `<target>.tmp` に書き切ってから、いまの本体を `<target>.bak` に退けて差し替える。

use rusqlite::types::Value;
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SCHEMA_FILE: &str = "_schema.tsv";
const NULL_MARK: &str = "\\N";
const LOGGER: &str = "accdb_bridge";

pub type Progress<'a> = &'a dyn Fn(i64, &str);

#[derive(Debug)]
pub struct BridgeError(pub String);

/// 取り込みの失敗(Python の例外の型の名前と文)。cscript・TSV の失敗は BridgeError。
#[derive(Debug)]
pub struct ImportFail {
    pub kind: String,
    pub message: String,
}

impl From<BridgeError> for ImportFail {
    fn from(e: BridgeError) -> Self {
        ImportFail { kind: "BridgeError".into(), message: e.0 }
    }
}

fn sql_fail(e: &rusqlite::Error) -> ImportFail {
    let constraint = matches!(e, rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::ConstraintViolation);
    ImportFail { kind: if constraint { "IntegrityError" } else { "OperationalError" }.into(), message: crate::simple::sql_err(e) }
}

fn io_fail(e: &std::io::Error, p: &Path) -> ImportFail {
    let kind = match e.kind() {
        std::io::ErrorKind::NotFound => "FileNotFoundError",
        std::io::ErrorKind::PermissionDenied => "PermissionError",
        std::io::ErrorKind::AlreadyExists => "FileExistsError",
        _ => "OSError",
    };
    ImportFail { kind: kind.into(), message: crate::logging::os_error_text(e, p) }
}

#[derive(Clone)]
pub struct Column {
    pub name: String,
    pub ado_type: i64,
}

impl Column {
    fn sqlite_type(&self) -> &'static str {
        match self.ado_type {
            2 | 3 | 16 | 17 | 20 | 11 => "INTEGER",
            4 | 5 | 6 | 14 | 131 => "REAL",
            _ => "TEXT",
        }
    }

    fn is_binary(&self) -> bool {
        matches!(self.ado_type, 128 | 204 | 205)
    }
}

pub struct Table {
    pub name: String,
    pub columns: Vec<Column>,
    pub rows: Vec<Vec<Option<String>>>,
}

#[derive(Default)]
pub struct ImportResult {
    pub target: PathBuf,
    pub tables: Vec<(String, usize)>,
    pub warnings: Vec<String>,
    pub elapsed_sec: f64,
    pub backup: Option<PathBuf>,
}

impl ImportResult {
    pub fn summary(&self) -> String {
        let total: usize = self.tables.iter().map(|t| t.1).sum();
        let mut parts = vec![format!("{} 表 / {} 行", self.tables.len(), crate::db_files::comma(total as i64))];
        if !self.warnings.is_empty() {
            parts.push(format!("警告 {} 件", self.warnings.len()));
        }
        parts.join(" / ")
    }
}

pub fn bridge_vbs() -> PathBuf {
    crate::app_config::app_root().join("dbviewer").join("accdb_bridge").join("bridge.vbs")
}

/// `cscript.exe` の場所。Windows 以外では見つからない。
pub fn cscript_path() -> Result<String, BridgeError> {
    for n in ["cscript", "cscript.exe"] {
        if let Some(p) = crate::files::which(n) {
            return Ok(p.display().to_string());
        }
    }
    if let Some(w) = std::env::var("SystemRoot").ok().filter(|s| !s.is_empty()).or_else(|| std::env::var("WINDIR").ok().filter(|s| !s.is_empty())) {
        let c = PathBuf::from(w).join("System32").join("cscript.exe");
        if c.is_file() {
            return Ok(c.display().to_string());
        }
    }
    Err(BridgeError("cscript.exe が見つかりません。Access の取り込みは Windows でだけ動きます。".into()))
}

/// cscript の出力(CP932 か UTF-8)。
fn decode_out(data: &[u8]) -> String {
    if let Some(s) = crate::source_db::decode_cp932(data) {
        return s.trim().to_string();
    }
    if let Ok(s) = std::str::from_utf8(data) {
        return s.trim().to_string();
    }
    String::from_utf8_lossy(data).trim().to_string()
}

/// bridge.vbs を動かして TSV を作る。戻り値は TSV のフォルダ。
pub fn dump_accdb(accdb: &Path, out_dir: &Path, timeout: Duration) -> Result<PathBuf, BridgeError> {
    if !accdb.is_file() {
        return Err(BridgeError(format!("アクセス許可がないか、ファイルが存在しないため参照できません。\n{}", accdb.display())));
    }
    crate::paths::make_dirs(out_dir).map_err(|(e, p)| BridgeError(crate::logging::os_error_text(&e, &p)))?;
    let cs = cscript_path()?;
    let args = vec!["//nologo".to_string(), bridge_vbs().display().to_string(), "dump".into(), accdb.display().to_string(), out_dir.display().to_string()];
    crate::logging::info(LOGGER, &format!("Access をダンプします: {cs} {}", args.join(" ")));
    let mut cmd = std::process::Command::new(&cs);
    cmd.args(&args).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| BridgeError(crate::logging::os_error_text(&e, Path::new(&cs))))?;
    // 出力は別のスレッドで読み切る(詰まって止まらないように)
    let mut so = child.stdout.take().unwrap();
    let mut se = child.stderr.take().unwrap();
    let to = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = std::io::Read::read_to_end(&mut so, &mut b);
        b
    });
    let te = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = std::io::Read::read_to_end(&mut se, &mut b);
        b
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(BridgeError(format!("Access の読み取りが {:.0} 秒で終わりませんでした。", timeout.as_secs_f64())));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(BridgeError(e.to_string())),
        }
    };
    let out = to.join().unwrap_or_default();
    let err = te.join().unwrap_or_default();
    if !status.success() {
        let e = decode_out(&err);
        let e = if e.is_empty() { decode_out(&out) } else { e };
        return Err(BridgeError(format!(
            "Access を読めませんでした(cscript の終了コード {})。\n{e}\nMicrosoft ACE OLE DB 12.0(Access Database Engine)が入っているか、ファイルが開ける場所にあるかを確かめてください。",
            status.code().unwrap_or(-1)
        )));
    }
    Ok(out_dir.to_path_buf())
}

/// bridge.vbs の書き方(\t \n \r \\ \N)を戻す。
fn unescape(cell: &str) -> Option<String> {
    if cell == NULL_MARK {
        return None;
    }
    if !cell.contains('\\') {
        return Some(cell.to_string());
    }
    let c: Vec<char> = cell.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        if c[i] == '\\' && i + 1 < c.len() && matches!(c[i + 1], 't' | 'n' | 'r' | '\\') {
            out.push(match c[i + 1] {
                't' => '\t',
                'n' => '\n',
                'r' => '\r',
                _ => '\\',
            });
            i += 2;
        } else {
            out.push(c[i]);
            i += 1;
        }
    }
    Some(out)
}

fn read_text(path: &Path) -> std::io::Result<String> {
    let raw = std::fs::read(path)?;
    if raw.starts_with(b"\xff\xfe") || raw.starts_with(b"\xfe\xff") {
        let le = raw.starts_with(b"\xff\xfe");
        let units: Vec<u16> = raw[2..].chunks(2).map(|c| if c.len() == 2 { if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) } } else { 0xFFFD }).collect();
        return Ok(String::from_utf16_lossy(&units));
    }
    if let Some(r) = raw.strip_prefix(b"\xef\xbb\xbf") {
        return Ok(String::from_utf8_lossy(r).into_owned());
    }
    match String::from_utf8(raw) {
        Ok(s) => Ok(s),
        Err(e) => Ok(crate::source_db::decode_cp932(e.as_bytes()).unwrap_or_else(|| String::from_utf8_lossy(e.as_bytes()).into_owned())),
    }
}

/// 行に切る(区切りは CRLF / LF だけ)。
fn lines(path: &Path) -> std::io::Result<Vec<String>> {
    let mut text = read_text(path)?.replace("\r\n", "\n");
    if text.ends_with('\n') {
        text.pop();
    }
    Ok(if text.is_empty() { vec![] } else { text.split('\n').map(String::from).collect() })
}

fn read_schema(dir: &Path) -> Vec<(String, Vec<Column>)> {
    let p = dir.join(SCHEMA_FILE);
    let mut out: Vec<(String, Vec<Column>)> = Vec::new();
    if !p.is_file() {
        return out;
    }
    for line in lines(&p).unwrap_or_default() {
        if line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 3 {
            continue;
        }
        let ado = crate::pyval::parse_int(parts[2]).and_then(|n| i64::try_from(n).ok()).unwrap_or(202);
        let col = Column { name: parts[1].to_string(), ado_type: ado };
        match out.iter_mut().find(|(t, _)| t == parts[0]) {
            Some((_, v)) => v.push(col),
            None => out.push((parts[0].to_string(), vec![col])),
        }
    }
    out
}

/// フォルダの TSV を全部読む(`_schema.tsv` がある = bridge.vbs の出力ならエスケープを戻す)。
pub fn read_tsv_dir(dir: &Path) -> Vec<Table> {
    let schema = read_schema(dir);
    let escaped = !schema.is_empty();
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().map_or(false, |x| x == "tsv")).collect()).unwrap_or_default();
    files.sort();
    let mut tables = Vec::new();
    for path in files {
        let name = crate::local_paths::name(&path);
        if name == SCHEMA_FILE {
            continue;
        }
        let stem = name[..name.len() - 4].to_string();
        let ls = lines(&path).unwrap_or_default();
        if ls.is_empty() {
            continue;
        }
        let split = |l: &str| -> Vec<String> { if l.is_empty() && !escaped { vec![] } else { l.split('\t').map(String::from).collect() } };
        let (header, rows): (Vec<String>, Vec<Vec<Option<String>>>) = if escaped {
            (ls[0].split('\t').map(|h| unescape(h).unwrap_or_default()).collect(), ls[1..].iter().map(|l| l.split('\t').map(unescape).collect()).collect())
        } else {
            (split(&ls[0]), ls[1..].iter().map(|l| split(l).into_iter().map(Some).collect()).collect())
        };
        let typed = schema.iter().find(|(t, _)| *t == stem).map(|x| x.1.clone()).unwrap_or_default();
        let columns: Vec<Column> = header.iter().map(|h| typed.iter().find(|c| &c.name == h).cloned().unwrap_or(Column { name: h.clone(), ado_type: 202 })).collect();
        let width = columns.len();
        let rows = rows.into_iter().map(|mut r| {
            r.resize(width, None);
            r
        }).collect();
        tables.push(Table { name: stem, columns, rows });
    }
    tables
}

fn convert(v: &Option<String>, c: &Column) -> Value {
    let Some(v) = v else { return Value::Null };
    match c.sqlite_type() {
        "INTEGER" => {
            let s = crate::pyval::strip(v);
            if s.is_empty() {
                return Value::Null;
            }
            if let Some(n) = crate::pyval::parse_int(s) {
                return i64::try_from(n).map(Value::Integer).unwrap_or(Value::Real(n as f64));
            }
            match crate::pyval::parse_float(s) {
                // 切り捨てない。整数の列に小数が来たら小数のまま入れる
                Some(f) if f.is_finite() && f == f.trunc() && f.abs() < 9.2e18 => Value::Integer(f as i64),
                Some(f) => Value::Real(f),
                None => Value::Text(v.clone()),
            }
        }
        "REAL" => {
            let s = crate::pyval::strip(v);
            if s.is_empty() {
                return Value::Null;
            }
            crate::pyval::parse_float(s).map(Value::Real).unwrap_or_else(|| Value::Text(v.clone()))
        }
        _ => Value::Text(v.clone()),
    }
}

fn q(n: &str) -> String {
    crate::source_db::qi(n)
}

fn swap_in(tmp: &Path, target: &Path) -> std::io::Result<Option<PathBuf>> {
    let mut backup = None;
    if target.exists() {
        let b = PathBuf::from(format!("{}.bak", target.display()));
        if b.exists() {
            std::fs::remove_file(&b)?;
        }
        std::fs::rename(target, &b)?;
        backup = Some(b);
    }
    std::fs::rename(tmp, target)?;
    Ok(backup)
}

/// 表を sqlite3 に書く(Python `write_sqlite`)。
pub fn write_sqlite(tables: &[Table], target: &Path, progress: Option<Progress>) -> Result<ImportResult, ImportFail> {
    let started = Instant::now();
    let mut result = ImportResult { target: target.to_path_buf(), ..Default::default() };
    if let Some(p) = target.parent() {
        crate::paths::make_dirs(p).map_err(|(e, p)| io_fail(&e, &p))?;
    }
    let tmp = PathBuf::from(format!("{}.tmp", target.display()));
    if tmp.exists() {
        std::fs::remove_file(&tmp).map_err(|e| io_fail(&e, &tmp))?;
    }
    let total = tables.len().max(1);
    let key_item = "管理番号";
    {
        let conn = Connection::open(&tmp).map_err(|e| sql_fail(&e))?;
        let r = (|| -> rusqlite::Result<()> {
            conn.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL; BEGIN")?;
            for (i, t) in tables.iter().enumerate() {
                if let Some(p) = progress {
                    p((i * 90 / total) as i64, &format!("{} を書き込み中", t.name));
                }
                let cols: Vec<(usize, &Column)> = t.columns.iter().enumerate().filter(|(_, c)| !c.is_binary()).collect();
                for c in t.columns.iter().filter(|c| c.is_binary()) {
                    result.warnings.push(format!("{}.{}: バイナリ/OLE 列は取り込みません", t.name, c.name));
                }
                let names: Vec<&str> = cols.iter().map(|(_, c)| c.name.as_str()).collect();
                let mut dupes: Vec<&str> = names.iter().copied().filter(|n| names.iter().filter(|m| *m == n).count() > 1).collect();
                dupes.sort();
                dupes.dedup();
                if !dupes.is_empty() {
                    result.warnings.push(format!("{}: 同名の列があります [{}]", t.name, dupes.iter().map(|d| crate::pyval::repr(&serde_json::Value::String(d.to_string()))).collect::<Vec<_>>().join(", ")));
                }
                let decl = cols.iter().map(|(_, c)| format!("{} {}", q(&c.name), c.sqlite_type())).collect::<Vec<_>>().join(", ");
                conn.execute_batch(&format!("DROP TABLE IF EXISTS {}; CREATE TABLE {} ({decl})", q(&t.name), q(&t.name)))?;
                let marks = cols.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
                let sql = format!("INSERT INTO {} ({}) VALUES ({marks})", q(&t.name), names.iter().map(|n| q(n)).collect::<Vec<_>>().join(", "));
                let mut st = conn.prepare(&sql)?;
                for row in &t.rows {
                    let vals: Vec<Value> = cols.iter().map(|(j, c)| convert(&row[*j], c)).collect();
                    st.execute(rusqlite::params_from_iter(vals.iter()))?;
                }
                result.tables.push((t.name.clone(), t.rows.len()));
                if names.contains(&key_item) {
                    let mut dst = conn.prepare(&format!("SELECT {k}, COUNT(*) FROM {t} GROUP BY {k} HAVING COUNT(*) > 1", k = q(key_item), t = q(&t.name)))?;
                    let dup: Vec<String> = dst.query_map([], |r| Ok(match r.get_ref(0)? {
                        rusqlite::types::ValueRef::Null => "None".to_string(),
                        v => crate::pyval::sql_str(v),
                    }))?.collect::<rusqlite::Result<_>>()?;
                    let idx = q(&format!("ix_{}_{key_item}", t.name));
                    if !dup.is_empty() {
                        conn.execute_batch(&format!("CREATE INDEX {idx} ON {} ({})", q(&t.name), q(key_item)))?;
                        let sample: Vec<String> = dup.iter().take(5).cloned().collect();
                        result.warnings.push(format!("{}: {key_item} が重複しています({} 種: {})。VBA と同じく、この行の修正・削除は同じ番号の行すべてに効きます", t.name, dup.len(), sample.join(", ")));
                    } else {
                        conn.execute_batch(&format!("CREATE UNIQUE INDEX {idx} ON {} ({})", q(&t.name), q(key_item)))?;
                    }
                }
            }
            conn.execute_batch("COMMIT")
        })();
        if let Err(e) = r {
            return Err(sql_fail(&e));
        }
    }
    if let Some(p) = progress {
        p(95, "本体ファイルを差し替え中");
    }
    result.backup = swap_in(&tmp, target).map_err(|e| io_fail(&e, target))?;
    result.elapsed_sec = started.elapsed().as_secs_f64();
    crate::logging::info(LOGGER, &format!("sqlite3 を作りました: {} ({}, {:.1}秒)", target.display(), result.summary(), result.elapsed_sec));
    for w in &result.warnings {
        crate::logging::warn_fmt(LOGGER, "取り込みの警告: %s", &format!("取り込みの警告: {w}"));
    }
    Ok(result)
}

pub fn import_tsv_dir(dir: &Path, target: &Path, progress: Option<Progress>) -> Result<ImportResult, ImportFail> {
    if let Some(p) = progress {
        p(5, "TSV を読み込み中");
    }
    let tables = read_tsv_dir(dir);
    if tables.is_empty() {
        return Err(BridgeError(format!("TSV が見つかりません: {}", dir.display())).into());
    }
    write_sqlite(&tables, target, progress)
}

/// Access → sqlite3(一時フォルダに TSV を作って消す)。
pub fn import_accdb(accdb: &Path, target: &Path, progress: Option<Progress>) -> Result<ImportResult, ImportFail> {
    if let Some(p) = progress {
        p(2, "Access を読み取り中(cscript)");
    }
    let tmp = std::env::temp_dir().join(format!("dbviewer_accdb_{}", uuid::Uuid::new_v4().simple()));
    let r = dump_accdb(accdb, &tmp.join("dump"), Duration::from_secs(600)).map_err(ImportFail::from).and_then(|out| import_tsv_dir(&out, target, progress));
    let _ = std::fs::remove_dir_all(&tmp);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescape_like_python() {
        assert_eq!(unescape("\\N"), None);
        assert_eq!(unescape("a\\tb\\nc\\\\d\\x").as_deref(), Some("a\tb\nc\\d\\x"));
    }
}

// ------------------------------------------------------------------
// 取り込みを始める(Python `presenters/settings.start_accdb_import` と `/api/settings/accdb-import`)
// ------------------------------------------------------------------
use crate::web::AppState;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::sync::Arc;

const REFUSE_NO_SOURCE: &str = "no_source";
const REFUSE_BUSY: &str = "busy";
const REFUSE_BAD_INPUT: &str = "bad_input";

struct Started {
    ok: bool,
    message: String,
    reason: &'static str,
    field: &'static str,
    job: Option<crate::jobs::Job>,
}

fn no(message: String, reason: &'static str, field: &'static str) -> Started {
    Started { ok: false, message, reason, field, job: None }
}

/// `.accdb` を `.sqlite3` に変換して、指定の場所に保存する(長時間処理)。
fn start_import(st: &AppState, source: &str, target: &str) -> Started {
    let saved = st.settings.get_str("accdb_source");
    let text = crate::pyval::strip(if source.is_empty() { &saved } else { source }).to_string();
    if text.is_empty() {
        return no("元の .accdb を指定してください。".into(), REFUSE_NO_SOURCE, "accdb_source");
    }
    if !source.is_empty() {
        st.settings.save("accdb_source", json!(text));
    }
    let root = crate::app_config::app_root();
    let src = crate::paths::resolve_dir(&text, &root);
    if !src.is_file() {
        return no(format!("アクセス許可がないか、ファイルが存在しないため参照できません。\n{}", crate::local_paths::norm(&src).display()), REFUSE_BAD_INPUT, "accdb_source");
    }
    let name = crate::local_paths::name(&src);
    let suf = crate::files::py_suffix(&name).to_lowercase();
    if suf != ".accdb" && suf != ".mdb" {
        return no("元は Access のファイル(.accdb / .mdb)を指定してください。".into(), REFUSE_BAD_INPUT, "accdb_source");
    }
    let stem = name[..name.len() - crate::files::py_suffix(&name).len()].to_string();
    let out_text = crate::pyval::strip(target).to_string();
    let mut dest = if out_text.is_empty() {
        crate::shared::Shared::new(&st.settings, &st.conf).server_dir().join(format!("{stem}.sqlite3"))
    } else {
        crate::paths::resolve_dir(&out_text, &root)
    };
    if dest.is_dir() {
        dest = dest.join(format!("{stem}.sqlite3"));
    }
    let dname = crate::local_paths::name(&dest);
    let dsuf = crate::files::py_suffix(&dname).to_lowercase();
    if dsuf != ".sqlite3" && dsuf != ".db" {
        // Python `with_suffix(".sqlite3")`(いちばん後ろの拡張子を替える。無ければ足す)
        let base = &dname[..dname.len() - crate::files::py_suffix(&dname).len()];
        dest = crate::local_paths::parent(&dest).join(format!("{base}.sqlite3"));
    }
    let dest = crate::local_paths::norm(&dest);
    let parent = crate::local_paths::parent(&dest);
    if !parent.is_dir() {
        return no(format!("保存先のフォルダがありません: {}", parent.display()), REFUSE_BAD_INPUT, "accdb_target");
    }
    st.settings.save("accdb_target", json!(dest.display().to_string()));
    let (s2, d2) = (src.clone(), dest.clone());
    let work: crate::jobs::Work = Box::new(move |progress| {
        let p = |pct: i64, m: &str| progress(pct, m, true);
        match import_accdb(&s2, &d2, Some(&p)) {
            Ok(r) => Ok(crate::jobs::Outcome { summary: r.summary(), ok: true }),
            Err(f) => Err(crate::jobs::Failure { kind: f.kind, message: f.message }),
        }
    });
    match crate::jobs::start("accdb_import", "Access → .sqlite3 変換", work) {
        Ok(job) => Started { ok: true, message: format!("変換を始めました: {name} → {}", dest.display()), reason: "", field: "", job: Some(job) },
        Err(running) => no(format!("{}を実行中です。終わってからもう一度押してください。", running.label), REFUSE_BUSY, ""),
    }
}

fn import_inner(st: &AppState, hd: &HeaderMap, raw: &[u8]) -> Response {
    let b = match crate::list::body_obj(hd, raw) {
        Ok(b) => b,
        Err(e) => return crate::web::server_error(&e),
    };
    let s = |k: &str| b.get(k).map(crate::pyval::str_of).unwrap_or_default();
    let r = start_import(st, &s("accdb_source"), &s("accdb_target"));
    crate::trace::event("accdb.convert", &r.message, if r.ok { "INFO" } else { "WARN" },
        Some(json!({"source": b.get("accdb_source"), "target": b.get("accdb_target"), "reason": r.reason})), &[]);
    if !r.ok {
        let status = if r.reason == REFUSE_BUSY { StatusCode::CONFLICT } else { StatusCode::BAD_REQUEST };
        return (status, Json(json!({"error": {"code": r.reason, "message": r.message, "field": r.field}}))).into_response();
    }
    Json(json!({"ok": true, "message": r.message, "job": r.job.as_ref().map(crate::jobs::job_dict)})).into_response()
}

pub async fn api_import(State(st): State<Arc<AppState>>, headers: HeaderMap, b: Bytes) -> Response {
    crate::trace::blocking(move || import_inner(&st, &headers, &b)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}
