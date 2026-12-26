//! 業務 DB(.sqlite3)を開く・表と列を引く・値を文字にする。
//! Python 版 `shared_db.py` と `settings_tables.py` の小さな道具、`simple_table.text_of` と同じ決まり。

use rusqlite::types::ValueRef;
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const BUSY_TIMEOUT_MS: u64 = 10_000;
pub const MSG_NOT_SET: &str = "見る DB ファイルを決めていません。設定 →「接続先」で DB ファイルを選んでください。";

pub const SET_TABLE: &str = "全般設定";
pub const KEY_ITEM: &str = "管理番号";
pub const FLT_TABLE: &str = "フィルタ";
pub const TYPE_TABLE: &str = "タイプ";
pub const ID_TABLE: &str = "ID";
pub const ITEM_NAME: &str = "項目名";
pub const PRESET: &str = "設定内容";
pub const SETTING_SUFFIX: &str = "_設定";
pub const HISTORY_PREFIX: &str = "H_";
pub const BROUGHT_REGISTRY: &str = "ツールで足した表";
pub const TOOL_SETTINGS_TABLE: &str = "ツールの設定";

#[derive(Debug)]
pub struct DbNotFound(pub String);

/// ファイルがあるか。共有に届かない(WinError 59 など)ときは「無い」(0.46.2)。
pub fn file_ok(path: &Path) -> bool {
    std::fs::metadata(path).map(|m| m.is_file()).unwrap_or(false)
}

pub fn connect(path: &Path) -> Result<Connection, DbNotFound> {
    let s = path.as_os_str().to_string_lossy();
    if s.is_empty() || s == "." {
        return Err(DbNotFound(MSG_NOT_SET.into()));
    }
    if !file_ok(path) {
        return Err(DbNotFound(format!("アクセス許可がないか、ファイルが存在しないため参照できません。\n{}", path.display())));
    }
    let conn = Connection::open(path).map_err(|e| DbNotFound(format!("開けません: {e}\n{}", path.display())))?;
    let _ = conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS));
    register_functions(&conn);
    Ok(conn)
}

/// VBA/Access の SQL をそのまま通すための関数(Python `shared_db.register_functions`)。
///   `FORMAT(x, '#,##0')` … Access の `Format`。CODESQL が「金額」列に付ける
///   `VBADATE(text)`     … TEXT 列と日付リテラルの比較を Access と同じにする
pub fn register_functions(conn: &Connection) {
    use rusqlite::functions::FunctionFlags;
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    let _ = conn.create_scalar_function("FORMAT", 2, flags, |ctx| {
        let v = ctx.get_raw(0);
        let fmt = crate::pyval::sql_str(ctx.get_raw(1));
        let fmt_is = matches!(ctx.get_raw(1), ValueRef::Text(_)) && fmt == "#,##0";
        Ok(match v {
            ValueRef::Null if fmt_is => String::new(),
            ValueRef::Null => String::new(),
            other if fmt_is => crate::vba::format_thousands(&crate::pyval::sql_str(other)),
            other => crate::pyval::sql_str(other),
        })
    });
    let _ = conn.create_scalar_function("VBADATE", 1, flags, |ctx| {
        Ok(match ctx.get_raw(0) {
            ValueRef::Null => String::new(),
            other => crate::vba::normalize_date_text(&crate::pyval::sql_str(other)),
        })
    });
}

/// 列名・表名を `[ ]` で囲む(VBA と同じ書き方)。
pub fn q(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

/// SQLite の内部表と、Web 版だけの隠した表を除いた表(表の順)。
pub fn table_names(conn: &Connection) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(mut st) = conn.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY rowid") {
        if let Ok(rows) = st.query_map([], |r| r.get::<_, String>(0)) {
            for n in rows.flatten() {
                if n != BROUGHT_REGISTRY && n != TOOL_SETTINGS_TABLE {
                    out.push(n);
                }
            }
        }
    }
    out
}

pub fn table_exists(conn: &Connection, name: &str) -> bool {
    table_names(conn).iter().any(|n| n == name)
}

/// 隠した表も含めて、あるか。
pub fn table_exists_any(conn: &Connection, name: &str) -> bool {
    conn.query_row("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?", [name], |_| Ok(())).is_ok()
}

pub fn column_names(conn: &Connection, table: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(mut st) = conn.prepare(&format!("PRAGMA table_info({})", q(table))) {
        if let Ok(rows) = st.query_map([], |r| r.get::<_, String>(1)) {
            out.extend(rows.flatten());
        }
    }
    out
}

/// 列名 → 宣言の型(大文字)。
pub fn decl_types(conn: &Connection, table: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Ok(mut st) = conn.prepare(&format!("PRAGMA table_info({})", q(table))) {
        if let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?.unwrap_or_default().to_uppercase()))) {
            out.extend(rows.flatten());
        }
    }
    out
}

pub const SYSTEM_TABLES: [&str; 4] = [ID_TABLE, SET_TABLE, FLT_TABLE, TYPE_TABLE];

pub fn is_system_table(name: &str) -> bool {
    SYSTEM_TABLES.contains(&name) || name.ends_with(SETTING_SUFFIX) || name.starts_with(HISTORY_PREFIX)
}

pub fn user_tables(conn: &Connection) -> Vec<String> {
    table_names(conn).into_iter().filter(|n| !is_system_table(n)).collect()
}

/// この接続の .sqlite3 のパス(PRAGMA database_list。この PC で選んだ表を覚える鍵)。
pub fn db_key(conn: &Connection) -> String {
    conn.query_row("PRAGMA database_list", [], |r| r.get::<_, Option<String>>(2)).ok().flatten().unwrap_or_default()
}

pub fn db_file(conn: &Connection) -> Option<PathBuf> {
    let k = db_key(conn);
    if k.is_empty() { None } else { Some(PathBuf::from(k)) }
}

// ------------------------------------------------------------------
// 値 → 文字(Python の str() と同じ書き方)
// ------------------------------------------------------------------
/// Python `repr(float)`(= str(float))。最短で元に戻る桁、指数は 1e-05 / 1.5e+16 の形。
pub fn py_float(f: f64) -> String {
    if f.is_nan() {
        return "nan".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    let e = format!("{:e}", f); // 例: "1.5e16" "-1e-5" "1.2345e2"
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let neg = mant.starts_with('-');
    let digits: String = mant.trim_start_matches('-').chars().filter(|c| *c != '.').collect();
    let sign = if neg { "-" } else { "" };
    if (-4..16).contains(&exp) {
        let n = digits.len() as i32;
        let s = if exp >= 0 {
            if n <= exp + 1 {
                format!("{}{}.0", digits, "0".repeat((exp + 1 - n) as usize))
            } else {
                format!("{}.{}", &digits[..(exp + 1) as usize], &digits[(exp + 1) as usize..])
            }
        } else {
            format!("0.{}{}", "0".repeat((-exp - 1) as usize), digits)
        };
        format!("{sign}{s}")
    } else {
        let m = if digits.len() > 1 { format!("{}.{}", &digits[..1], &digits[1..]) } else { digits.clone() };
        format!("{sign}{m}e{}{:02}", if exp < 0 { "-" } else { "+" }, exp.abs())
    }
}

/// Python `str(bytes)`(b'...' の形)。
fn py_bytes(b: &[u8]) -> String {
    let quote = if b.contains(&b'\'') && !b.contains(&b'"') { '"' } else { '\'' };
    let mut s = String::from("b");
    s.push(quote);
    for &c in b {
        match c {
            b'\\' => s.push_str("\\\\"),
            b'\t' => s.push_str("\\t"),
            b'\n' => s.push_str("\\n"),
            b'\r' => s.push_str("\\r"),
            c if c as char == quote => {
                s.push('\\');
                s.push(quote);
            }
            0x20..=0x7e => s.push(c as char),
            c => s.push_str(&format!("\\x{c:02x}")),
        }
    }
    s.push(quote);
    s
}

/// `simple_table.text_of` / `settings_tables._text`: NULL は ""、整数の小数は小数点なし、ほかは str()。
pub fn text_of(v: ValueRef<'_>) -> String {
    match v {
        ValueRef::Null => String::new(),
        ValueRef::Integer(i) => i.to_string(),
        ValueRef::Real(f) => {
            if f.is_finite() && f.fract() == 0.0 {
                // Python: str(int(f))。大きな数も桁をそのまま出す。-0.0 は "0"
                if f == 0.0 { "0".into() } else { format!("{:.0}", f) }
            } else {
                py_float(f)
            }
        }
        ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
        ValueRef::Blob(b) => py_bytes(b),
    }
}

/// 値は VBA と同じく全部文字で(`settings_tables.read_table`)。
pub fn read_table(conn: &Connection, table: &str, where_: &str, order_by: &str) -> rusqlite::Result<(Vec<String>, Vec<Vec<String>>)> {
    let mut sql = format!("SELECT * FROM {}", q(table));
    if !where_.is_empty() {
        sql += &format!(" WHERE {where_}");
    }
    if !order_by.is_empty() {
        sql += &format!(" ORDER BY {order_by}");
    }
    let mut st = conn.prepare(&sql)?;
    let cols: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
    let n = cols.len();
    let rows = st.query_map([], |r| (0..n).map(|i| r.get_ref(i).map(text_of)).collect::<rusqlite::Result<Vec<_>>>())?;
    Ok((cols, rows.collect::<rusqlite::Result<Vec<_>>>()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_like_python() {
        for (f, want) in [(0.1, "0.1"), (1e-5, "1e-05"), (1.5e16, "1.5e+16"), (123.456, "123.456"), (0.0001, "0.0001"),
            (1234567890123456.7, "1234567890123456.8"), (-2.5, "-2.5"), (1e16, "1e+16"), (0.30000000000000004, "0.30000000000000004")] {
            assert_eq!(py_float(f), want, "{f}");
        }
    }

    #[test]
    fn text_of_like_python() {
        assert_eq!(text_of(ValueRef::Real(3.0)), "3");
        assert_eq!(text_of(ValueRef::Real(-0.0)), "0");
        assert_eq!(text_of(ValueRef::Real(1e20)), "100000000000000000000");
        assert_eq!(text_of(ValueRef::Null), "");
        assert_eq!(text_of(ValueRef::Blob(b"a'b\x00")), "b\"a'b\\x00\"");
    }
}
