//! 列の追加・表の削除(Python 版 `master_admin.py` の add_column / drop_table)と、書く前の控え
//! (`table_bring.backup_copy` + `db_backup.copy_db`: SQLite の backup で書き終わった中身だけを写す。できなければ丸写し)。

use crate::app_config::AppConfig;
use crate::auth::EDIT_LEVEL;
use crate::db::*;
use crate::setup::Setup;
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const COLUMN_KINDS: [(&str, &str, &str); 3] = [("text", "TEXT", "文字"), ("integer", "INTEGER", "整数"), ("number", "REAL", "数値(小数も)")];
pub const MAX_COLUMN_NAME: usize = 64;
pub const REFUSE_LEVEL: &str = "level";
pub const REFUSE_FIXED: &str = "fixed_columns";
pub const REFUSE_NAME: &str = "bad_name";
pub const REFUSE_DUPLICATE: &str = "duplicate";
pub const REFUSE_FILL: &str = "bad_fill";
pub const REFUSE_NO_TABLE: &str = "no_table";
pub const REFUSE_FAILED: &str = "failed";
pub const REFUSE_CONFIRM: &str = "confirm";
pub const REFUSE_MAIN: &str = "main_table";
pub const MSG_COLUMN_LEVEL: &str = "列を足すには 編集可 の権限が要ります(表の形を変えるため)。";
pub const MSG_DROP_LEVEL: &str = "表を削除するには 編集可 の権限が要ります。";
const FIXED_TABLES: [&str; 3] = [SET_TABLE, TYPE_TABLE, FLT_TABLE];

#[derive(Default)]
pub struct ColumnResult {
    pub ok: bool,
    pub message: String,
    pub reason: String,
    pub column: String,
    pub setting_table: String,
    pub setting_key: String,
    pub backup: String,
}

fn col_refuse(message: &str, reason: &str) -> ColumnResult {
    ColumnResult { ok: false, message: message.into(), reason: reason.into(), ..Default::default() }
}

#[derive(Default)]
pub struct DropResult {
    pub ok: bool,
    pub message: String,
    pub reason: String,
    pub rows: i64,
    pub backup: String,
}

fn drop_refuse(message: &str, reason: &str) -> DropResult {
    DropResult { ok: false, message: message.into(), reason: reason.into(), ..Default::default() }
}

// ------------------------------------------------------------------
// 控え
// ------------------------------------------------------------------
/// SQLite の URI(共有フォルダ \\サーバ\… を壊さない。Python `source_db.to_uri`)。
pub fn to_uri(path: &Path) -> String {
    // urllib.parse.quote(safe="/"): 英数字と _.-~ と / だけそのまま
    let enc = |s: &str| -> String {
        let mut out = String::new();
        for b in s.as_bytes() {
            let c = *b as char;
            if c.is_ascii_alphanumeric() || "/_.-~".contains(c) {
                out.push(c);
            } else {
                out.push_str(&format!("%{:02X}", b));
            }
        }
        out
    };
    let text = path.display().to_string();
    if text.starts_with("\\\\") || text.starts_with("//") {
        let rest = text.replace('\\', "/");
        return format!("file:////{}", enc(rest.trim_start_matches('/')));
    }
    // Path.as_uri(): Windows は file:///C:/…(ドライブの : はそのまま)、ほかは file:///…
    let abs = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(path) };
    let s = abs.display().to_string().replace('\\', "/");
    let b = s.as_bytes();
    if b.len() >= 2 && b[1] == b':' {
        return format!("file:///{}{}", &s[..2], enc(&s[2..]));
    }
    format!("file://{}", enc(&s))
}

/// src の控えを target に作る(Python `copy_db`)。使った方法を返す。
pub fn copy_db(src: &Path, target: &Path) -> std::io::Result<&'static str> {
    if let Some(p) = target.parent() {
        std::fs::create_dir_all(p)?;
    }
    let tried = (|| -> rusqlite::Result<()> {
        let source = Connection::open_with_flags(format!("{}?mode=ro", to_uri(src)), OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI)?;
        source.busy_timeout(Duration::from_secs(10))?;
        let mut dest = Connection::open(target)?;
        let b = rusqlite::backup::Backup::new(&source, &mut dest)?;
        b.run_to_completion(i32::MAX, Duration::from_millis(0), None)?;
        Ok(())
    })();
    match tried {
        Ok(()) => Ok("backup"),
        Err(e) => {
            crate::logging::warn("db_backup", &format!("SQLite の backup で控えを取れませんでした({})。ファイルを写します: {}", crate::simple::sql_err(&e), src.display()));
            let _ = std::fs::remove_file(target);
            std::fs::copy(src, target)?;
            Ok("copy")
        }
    }
}

/// 書く前に本体を手元へ写す(Python `backup_copy`)。
pub fn backup_copy(conf: &AppConfig, dest: &Path, why: &str) -> std::io::Result<PathBuf> {
    let folder = conf.local_dir("backup");
    std::fs::create_dir_all(&folder)?;
    let stem = dest.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let suffix = dest.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
    let target = folder.join(format!("{stem}_{why}_{}{suffix}", chrono::Local::now().format("%Y%m%d_%H%M%S")));
    copy_db(dest, &target)?;
    Ok(target)
}

fn backup(conf: &AppConfig, conn: &Connection, why: &str) -> std::io::Result<String> {
    let Some(path) = db_file(conn) else { return Ok(String::new()) };
    if !path.is_file() {
        return Ok(String::new());
    }
    Ok(backup_copy(conf, &path, why)?.display().to_string())
}

pub fn io_text(e: &std::io::Error) -> String {
    // Python の OSError の文([Errno n] 文 / [WinError n] 文)に近い形
    match e.raw_os_error() {
        Some(n) if cfg!(windows) => format!("[WinError {n}] {e}"),
        Some(n) => format!("[Errno {n}] {}", e.to_string().split(" (os error").next().unwrap_or("")),
        None => e.to_string(),
    }
}

// ------------------------------------------------------------------
// 列の追加
// ------------------------------------------------------------------
pub fn fixed_columns_why(setup: &Setup, table: &str) -> String {
    if table.starts_with(HISTORY_PREFIX) {
        return "履歴の表は 10 列で決まっています。".into();
    }
    if table == setup.general.conv_table() {
        return format!(
            "この表の列は決まっています(11 列)。項目を足すときは、本体({})に列を追加するか、この表に行を追加してください。",
            setup.general.main_table
        );
    }
    if table.ends_with(SETTING_SUFFIX) || FIXED_TABLES.contains(&table) {
        return "この表の列は決まっています(システムが読む形)。".into();
    }
    String::new()
}

fn bad_name(name: &str) -> bool {
    name.chars().any(|c| matches!(c, '[' | ']' | '"' | '`') || (c as u32) <= 0x1f || c as u32 == 0x7f)
}

pub fn validate_column_name(conn: &Connection, setup: &Setup, table: &str, name: &str) -> String {
    if name.is_empty() {
        return "列名を入れてください。".into();
    }
    if name != crate::grid::py_strip(name) {
        return "列名の前後に空白は入れられません。".into();
    }
    if name.chars().count() > MAX_COLUMN_NAME {
        return format!("列名は {MAX_COLUMN_NAME} 字までにしてください。");
    }
    if bad_name(name) {
        return "列名に [ ] \" ` や改行は使えません。".into();
    }
    let fold = crate::vba::casefold(name);
    if column_names(conn, table).iter().any(|c| crate::vba::casefold(c) == fold) {
        return format!("「{name}」はもうあります(大文字・小文字の違いは同じ名前とみなします)。");
    }
    if table == setup.general.main_table {
        for r in &setup.conv_rows {
            let joined: Vec<&str> = r.ms_join.split('/').collect();
            if joined.len() >= 3 && crate::vba::casefold(crate::grid::py_strip(joined[2])) == fold {
                return format!("「{name}」は「{}」のマスタ結合で一覧に出している名前です。", r.item);
            }
            let added: Vec<&str> = r.add_ind.split('/').collect();
            if added.len() >= 3 && crate::vba::casefold(crate::grid::py_strip(added[2])) == fold {
                return format!("「{name}」は「{}」の追加表示で一覧に出している名前です。", r.item);
            }
        }
    }
    String::new()
}

fn fill_value(kind: &str, fill: &str) -> (Option<rusqlite::types::Value>, String) {
    use rusqlite::types::Value as S;
    if fill.is_empty() {
        return (None, String::new());
    }
    let plain = fill.replace(',', "");
    match kind {
        "integer" => match crate::pyval::parse_int(&plain).and_then(|i| i64::try_from(i).ok()) {
            Some(i) => (Some(S::Integer(i)), String::new()),
            None => (None, "整数の列なので、入れる値も整数にしてください。".into()),
        },
        "number" => match crate::pyval::parse_float(&plain) {
            Some(f) => (Some(S::Real(f)), String::new()),
            None => (None, "数値の列なので、入れる値も数値にしてください。".into()),
        },
        _ => (Some(S::Text(fill.to_string())), String::new()),
    }
}

pub fn add_column(conf: &AppConfig, conn: &Connection, setup: &Setup, table: &str, name: &str, kind: &str, fill: &str, level: i64) -> ColumnResult {
    if level < EDIT_LEVEL {
        return col_refuse(MSG_COLUMN_LEVEL, REFUSE_LEVEL);
    }
    if table.is_empty() || !table_exists(conn, table) {
        return col_refuse(&format!("表 [{table}] が見つかりません。"), REFUSE_NO_TABLE);
    }
    let why = fixed_columns_why(setup, table);
    if !why.is_empty() {
        return col_refuse(&why, REFUSE_FIXED);
    }
    let problem = validate_column_name(conn, setup, table, name);
    if !problem.is_empty() {
        return col_refuse(&problem, if problem.contains("もうあります") { REFUSE_DUPLICATE } else { REFUSE_NAME });
    }
    let Some(&(_, sql_type, _)) = COLUMN_KINDS.iter().find(|(k, _, _)| *k == kind) else {
        return col_refuse("種類は 文字・整数・数値 のどれかにしてください。", REFUSE_NAME);
    };
    let (value, problem) = fill_value(kind, fill);
    if !problem.is_empty() {
        return col_refuse(&problem, REFUSE_FILL);
    }
    let backup = match backup(conf, conn, "列を追加する前") {
        Ok(b) => b,
        Err(e) => return col_refuse(&format!("書く前の控えを取れなかったので、やめました: {}", io_text(&e)), REFUSE_FAILED),
    };
    let run = || -> rusqlite::Result<()> {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let r = (|| {
            conn.execute(&format!("ALTER TABLE {} ADD COLUMN {} {sql_type}", q(table), q(name)), [])?;
            if let Some(v) = &value {
                conn.execute(&format!("UPDATE {} SET {} = ?", q(table), q(name)), [v])?;
            }
            conn.execute_batch("COMMIT")
        })();
        if r.is_err() {
            let _ = conn.execute_batch("ROLLBACK");
        }
        r
    };
    if let Err(e) = run() {
        crate::logging::error("master_admin", &format!("列の追加に失敗: {table} {name}"));
        return ColumnResult { backup, ..col_refuse(&format!("列を足せませんでした: {}", crate::simple::sql_err(&e)), REFUSE_FAILED) };
    }
    crate::logging::info("master_admin", &format!("列を追加: {table}.{name} ({kind}) 設定=-"));
    ColumnResult { ok: true, message: format!("[{table}] に列「{name}」を足しました。"), column: name.into(), backup, ..Default::default() }
}

// ------------------------------------------------------------------
// 表ごと削除
// ------------------------------------------------------------------
/// Python の f"{n:,}"。
pub fn thousands(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

pub fn drop_table(conf: &AppConfig, conn: &Connection, setup: &Setup, table: &str, confirm: &str, level: i64) -> DropResult {
    if level < EDIT_LEVEL {
        return drop_refuse(MSG_DROP_LEVEL, REFUSE_LEVEL);
    }
    if table.is_empty() || !table_exists(conn, table) {
        return drop_refuse(&format!("表 [{table}] が見つかりません。"), REFUSE_NO_TABLE);
    }
    if !user_tables(conn).iter().any(|t| t == table) {
        return drop_refuse(&format!("[{table}] はシステムが使う表なので消せません。"), REFUSE_FIXED);
    }
    if !setup.general.configured_main.is_empty() && table == setup.general.configured_main {
        return drop_refuse(&format!("[{table}] は全般設定の「メインテーブル名」の表なので消せません。"), REFUSE_MAIN);
    }
    if confirm != table {
        return drop_refuse("確かめの名前が表の名前と違うので、消しませんでした。", REFUSE_CONFIRM);
    }
    let rows: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM {}", q(table)), [], |r| r.get(0)).unwrap_or(0);
    let backup = match backup(conf, conn, "表を削除する前") {
        Ok(b) => b,
        Err(e) => return drop_refuse(&format!("書く前の控えを取れなかったので、消していません: {}", io_text(&e)), REFUSE_FAILED),
    };
    if backup.is_empty() {
        return drop_refuse("書く前の控えを取れなかったので、消していません。", REFUSE_FAILED);
    }
    let run = || -> rusqlite::Result<()> {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let r = conn.execute(&format!("DROP TABLE {}", q(table)), []).map(|_| ()).and_then(|_| conn.execute_batch("COMMIT"));
        if r.is_err() {
            let _ = conn.execute_batch("ROLLBACK");
        }
        r
    };
    if let Err(e) = run() {
        crate::logging::error("master_admin", &format!("表を削除できません: {table}"));
        return DropResult { rows, backup, ..drop_refuse(&format!("消せませんでした(何も変えていません): {}", crate::simple::sql_err(&e)), REFUSE_FAILED) };
    }
    crate::logging::warn("master_admin", &format!("表を削除しました: {table}({rows} 行)控え: {backup}"));
    DropResult { ok: true, message: format!("表 [{table}]({} 行)を削除しました。消す前の控え: {backup}", thousands(rows)), rows, backup, ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thousands_like_python() {
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(thousands(12), "12");
        assert_eq!(thousands(-1000), "-1,000");
    }

    #[test]
    fn uri_keeps_unc() {
        assert_eq!(to_uri(Path::new(r"\\srv\共有\x.sqlite3")), "file:////srv/%E5%85%B1%E6%9C%89/x.sqlite3");
    }
}
