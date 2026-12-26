//! どの表でも見て直す(Python 版 `simple_table.py` の読む側: 列ごとの設定・一覧の行・編集の仕様・選択肢・クリック)。

use crate::db::*;
use crate::settings_file::SettingsFile;
use crate::vba::cv;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value};
use std::time::Duration;

pub const INPUTS: [(&str, &str); 8] = [
    ("text", "文字"),
    ("combo", "コンボボックス(選択肢から選ぶ)"),
    ("check", "チェック(はい / いいえ)"),
    ("spin", "スピンボタン(数)"),
    ("calendar", "カレンダー(日付)"),
    ("auto_new_user", "自動: 登録した人(足したとき)"),
    ("auto_upd_user", "自動: 直した人(足した・直したとき)"),
    ("file", "ファイル(PDF などをプレビュー)"),
];
pub const AUTO_NEW: &str = "auto_new_user";
pub const AUTO_UPD: &str = "auto_upd_user";
pub const CLICK_KEYS: [&str; 4] = ["", "copy", "open", "preview"];
pub const MATCH_TEXT: &str = "text";
pub const MAX_CHOICES: usize = 500;

#[derive(Debug, Clone)]
pub struct ColumnSetting {
    pub name: String,
    pub show: bool,
    pub input: String,
    pub step: String,
    pub print: bool,
    pub click: String,
    pub place: String,
    pub options: Vec<String>,
    pub r#match: String,
}

impl ColumnSetting {
    pub fn new(name: &str) -> Self {
        ColumnSetting { name: name.into(), show: true, input: "text".into(), step: "1".into(), print: true, click: String::new(), place: String::new(), options: vec![], r#match: String::new() }
    }

    /// Python `ColumnSetting.to_json`(name を除いた辞書。項目の順も同じ)。
    pub fn to_json(&self) -> Value {
        json!({"show": self.show, "input": self.input, "step": self.step, "print": self.print, "click": self.click,
               "place": self.place, "options": self.options, "match": self.r#match})
    }

    fn opens(&self) -> bool {
        self.click == "open" || self.click == "preview"
    }
}

fn parse(text: Option<String>) -> Map<String, Value> {
    match text.and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

fn raw_in(conn: &Connection, table: &str) -> Map<String, Value> {
    if !table_exists_any(conn, TOOL_SETTINGS_TABLE) {
        return Map::new();
    }
    let row = conn.query_row(&format!("SELECT {} FROM {} WHERE {} = ?", q("設定"), q(TOOL_SETTINGS_TABLE), q("表")), [table], |r| r.get::<_, Option<String>>(0));
    parse(row.ok().flatten())
}

/// 表の設定(JSON)。設定ファイル → 0.21.0 の保存先 → DB の中 の順に、あるものを読む。
pub fn raw(conn: &Connection, sf: &SettingsFile, table: &str) -> Map<String, Value> {
    if let Some(db) = db_file(conn) {
        let data = match sf.easy_read(&db, table) {
            Ok(t) => parse(t),
            Err(_) => Map::new(),
        };
        if !data.is_empty() {
            return data;
        }
        let old = sf.legacy_easy_file(&db);
        if old.is_file() {
            if let Ok(store) = Connection::open_with_flags(&old, OpenFlags::SQLITE_OPEN_READ_ONLY) {
                let _ = store.busy_timeout(Duration::from_secs(3));
                let data = raw_in(&store, table);
                if !data.is_empty() {
                    return data;
                }
            }
        }
    }
    raw_in(conn, table)
}

fn is_number(text: &str) -> bool {
    let t: String = {
        use unicode_normalization::UnicodeNormalization;
        text.nfkc().collect::<String>()
    };
    let t = t.replace(',', "");
    let t = t.trim();
    !t.is_empty() && t.parse::<f64>().is_ok()
}

/// VBA 版の入力形式 → (入力, 刻み)。
pub fn vba_input(raw: &str) -> (String, String) {
    let c = cv(raw);
    if c == "#NEWUSER#" {
        return (AUTO_NEW.into(), "1".into());
    }
    if c == "#UPUSER#" {
        return (AUTO_UPD.into(), "1".into());
    }
    if c.starts_with("CALENDER") {
        return ("calendar".into(), "1".into());
    }
    if c.starts_with("数値") && c != "数値変換" {
        let parts: Vec<&str> = raw.split('/').collect();
        let step = if parts.len() > 3 && is_number(parts[3]) { parts[3].trim().to_string() } else { "1".into() };
        return ("spin".into(), step);
    }
    let first = c.chars().next();
    if matches!(first, Some('S') | Some('M')) && raw.chars().count() > 1 {
        return ("combo".into(), "1".into());
    }
    ("text".into(), "1".into())
}

fn from_vba(conn: &Connection, table: &str) -> Vec<(String, ColumnSetting)> {
    let conv = format!("{table}{SETTING_SUFFIX}");
    if !table_exists(conn, &conv) {
        return vec![];
    }
    let mut out: Vec<(String, ColumnSetting)> = Vec::new();
    for r in crate::setup::load_conv(conn, &conv).rows {
        if !r.item.is_empty() && !out.iter().any(|(n, _)| *n == r.item) {
            let (inp, step) = vba_input(&r.input_type);
            let mut c = ColumnSetting::new(&r.item);
            c.input = inp;
            c.step = step;
            out.push((r.item.clone(), c));
        }
    }
    out
}

/// Python の bool(x)。
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map_or(true, |f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Python の str(x)(設定の値を文字にするとき)。
fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() { i.to_string() } else { crate::db::py_float(n.as_f64().unwrap_or(0.0)) }
        }
        other => other.to_string(),
    }
}

/// いまの列の並びで、列ごとの設定(Python `load`)。
pub fn load(conn: &Connection, sf: &SettingsFile, table: &str) -> Vec<ColumnSetting> {
    let saved = raw(conn, sf, table).get("columns").cloned();
    let saved_map = match &saved {
        Some(Value::Object(m)) => Some(m.clone()),
        _ => None,
    };
    let saved_truthy = saved.as_ref().map_or(false, truthy);
    let vba = if saved_truthy { vec![] } else { from_vba(conn, table) };
    let mut out = Vec::new();
    for name in column_names(conn, table) {
        let mut c = vba.iter().find(|(n, _)| *n == name).map(|(_, c)| c.clone()).unwrap_or_else(|| ColumnSetting::new(&name));
        if let Some(Value::Object(s)) = saved_map.as_ref().and_then(|m| m.get(&name)) {
            c.show = s.get("show").map_or(true, truthy);
            c.input = match s.get("input") {
                Some(Value::String(i)) if INPUTS.iter().any(|(k, _)| k == i) => i.clone(),
                _ => "text".into(),
            };
            c.step = match s.get("step") {
                Some(v) if truthy(v) => py_str(v),
                _ => "1".into(),
            };
            c.print = s.get("print").map_or(true, truthy);
            let click = match s.get("click") {
                Some(Value::String(x)) if x == "url" => "open".to_string(),
                Some(Value::String(x)) => x.clone(),
                _ => String::new(),
            };
            c.click = if CLICK_KEYS.contains(&click.as_str()) { click } else { String::new() };
            c.place = if c.opens() {
                let p = s.get("place").filter(|v| truthy(v)).or_else(|| s.get("url").filter(|v| truthy(v)));
                p.map(py_str).unwrap_or_default()
            } else {
                String::new()
            };
            c.options = match s.get("options") {
                Some(Value::Array(a)) if c.input == "combo" => a.iter().map(py_str).filter(|o| !o.trim().is_empty()).collect(),
                _ => vec![],
            };
            c.r#match = if s.get("match") == Some(&Value::String(MATCH_TEXT.into())) && c.opens() { MATCH_TEXT.into() } else { String::new() };
        }
        out.push(c);
    }
    out
}

/// コンボボックスの選択肢 = その列に入っている値(重ならない・並べて・500 まで)。
pub fn choices(conn: &Connection, table: &str, column: &str) -> Vec<String> {
    let sql = format!("SELECT DISTINCT {c} FROM {t} WHERE {c} IS NOT NULL AND CAST({c} AS TEXT) <> '' ORDER BY 1 LIMIT {MAX_CHOICES}", c = q(column), t = q(table));
    let mut out = Vec::new();
    if let Ok(mut st) = conn.prepare(&sql) {
        if let Ok(rows) = st.query_map([], |r| r.get_ref(0).map(text_of)) {
            out.extend(rows.flatten());
        }
    }
    out
}

pub fn edit_spec(conn: &Connection, table: &str, s: &ColumnSetting) -> Value {
    if s.input == AUTO_NEW || s.input == AUTO_UPD {
        let who = if s.input == AUTO_NEW { "足した人" } else { "直した人" };
        return json!({"inline": "", "input": s.input, "step": s.step, "why": format!("自動で入る項目です({who})。")});
    }
    if s.input == "file" {
        return json!({"inline": "file", "input": "file", "step": s.step});
    }
    let mut d = json!({"inline": "simple", "input": s.input, "step": s.step});
    if s.input == "combo" {
        if !s.options.is_empty() {
            d["choices"] = json!(s.options);
            d["fixed"] = json!(true);
        } else {
            d["choices"] = json!(choices(conn, table, &s.name));
        }
    }
    d
}

/// マスを押したときにすること(クリックを決めた列だけ)。
pub fn actions(settings: &[ColumnSetting], table: &str) -> Value {
    let mut m = Map::new();
    for c in settings.iter().filter(|c| !c.click.is_empty()) {
        m.insert(c.name.clone(), json!({"click": c.click, "place": c.place, "table": table, "column": c.name}));
    }
    Value::Object(m)
}

pub struct View {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub key_index: usize,
    pub print_columns: Vec<String>,
}

/// 表の行。列は 表示 の列だけ(並びは表のまま)、行の末尾に rowid。
pub fn view(conn: &Connection, settings: &[ColumnSetting], table: &str) -> Result<View, String> {
    if !table_exists(conn, table) {
        return Err(format!("表 [{table}] がありません。"));
    }
    let cols: Vec<String> = settings.iter().filter(|s| s.show).map(|s| s.name.clone()).collect();
    let mut rows = Vec::new();
    if !cols.is_empty() {
        let sel = cols.iter().map(|c| q(c)).collect::<Vec<_>>().join(", ");
        let mut st = conn.prepare(&format!("SELECT rowid, {sel} FROM {} ORDER BY rowid", q(table))).map_err(|e| e.to_string())?;
        let n = cols.len();
        let it = st
            .query_map([], |r| {
                let mut v: Vec<String> = (1..=n).map(|i| r.get_ref(i).map(text_of)).collect::<rusqlite::Result<_>>()?;
                v.push(r.get_ref(0).map(text_of)?);
                Ok(v)
            })
            .map_err(|e| e.to_string())?;
        for r in it {
            rows.push(r.map_err(|e| e.to_string())?);
        }
    }
    Ok(View {
        key_index: cols.len(),
        print_columns: settings.iter().filter(|s| s.show && s.print).map(|s| s.name.clone()).collect(),
        columns: cols,
        rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vba_inputs() {
        assert_eq!(vba_input("calender@過去").0, "calendar");
        assert_eq!(vba_input("数値1/0/100/0.5"), ("spin".into(), "0.5".into()));
        assert_eq!(vba_input("数値変換").0, "text");
        assert_eq!(vba_input("sマスタ").0, "combo");
        assert_eq!(vba_input("s").0, "text");
        assert_eq!(vba_input("#NEWUSER#").0, AUTO_NEW);
    }
}

// ------------------------------------------------------------------
// 書く(行は rowid で決める)。Python `simple_table.update / insert / delete / convert`
// ------------------------------------------------------------------
use crate::pyval::{int_from_float, text_or_empty, PyVal};
use std::collections::HashMap;

pub const MSG_CONFLICT: &str = "ほかの端末が先にこの行を変えていました。いまの値に置き換えたので、もう一度直してください。";
pub const MSG_GONE: &str = "その行はもうありません(ほかの端末が消しました)。";

const CHECK_TRUE: [&str; 15] = ["1", "-1", "true", "t", "yes", "y", "on", "はい", "有", "済", "✓", "✔", "○", "〇", "レ"];
const CHECK_FALSE: [&str; 13] = ["0", "false", "f", "no", "n", "off", "いいえ", "無", "未", "×", "✗", "-", ""];

pub struct WriteResult {
    pub ok: bool,
    pub message: String,
    pub reason: String,
    pub rowid: i64,
    /// 思わぬエラー(Python では例外が上まで出て 500 になる)
    pub server_error: Option<String>,
}

impl WriteResult {
    fn new(ok: bool, message: &str, reason: &str, rowid: i64) -> Self {
        WriteResult { ok, message: message.into(), reason: reason.into(), rowid, server_error: None }
    }
    fn server(msg: String) -> Self {
        WriteResult { ok: false, message: String::new(), reason: String::new(), rowid: 0, server_error: Some(msg) }
    }
}

pub fn number(text: &str) -> Option<f64> {
    use unicode_normalization::UnicodeNormalization;
    let t: String = text.nfkc().collect::<String>().replace(',', "");
    let t = t.trim();
    if t.is_empty() { None } else { crate::pyval::parse_float(t) }
}

/// チェックの値 → はい / いいえ。分からなければ None。
pub fn check_value(text: &str) -> Option<bool> {
    let mut t = crate::vba::norm_key(text);
    if t.ends_with(".0") {
        t.truncate(t.len() - 2);
    }
    if CHECK_TRUE.contains(&t.as_str()) {
        return Some(true);
    }
    if CHECK_FALSE.contains(&t.as_str()) {
        return Some(false);
    }
    None
}

fn date_re() -> &'static regex::Regex {
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    R.get_or_init(|| regex::Regex::new(r"^\s*(\d{4})[-/.年](\d{1,2})[-/.月](\d{1,2})日?\s*$").unwrap())
}
fn date8_re() -> &'static regex::Regex {
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    R.get_or_init(|| regex::Regex::new(r"^\s*(\d{4})(\d{2})(\d{2})\s*$").unwrap())
}

/// その列の日付の書き方。入っている値が 2026-10-15 ならそれ、ほかは 2026/10/15。
pub fn date_format(conn: &Connection, table: &str, column: &str) -> &'static str {
    let sql = format!("SELECT {c} FROM {t} WHERE {c} IS NOT NULL AND {c} <> '' LIMIT 1", c = q(column), t = q(table));
    let first: Option<rusqlite::types::Value> = conn.query_row(&sql, [], |r| r.get(0)).ok();
    match first {
        Some(rusqlite::types::Value::Text(t)) if regex::Regex::new(r"^\d{4}-\d").unwrap().is_match(&t) => "-",
        _ => "/",
    }
}

fn decl_map(conn: &Connection, table: &str) -> HashMap<String, String> {
    crate::db::decl_types(conn, table).into_iter().collect()
}

/// チェックの列に書く (はい, いいえ) の形。すでに入っている書き方に合わせる。
pub fn check_style(conn: &Connection, table: &str, column: &str, decl: &str) -> (PyVal, PyVal) {
    let sql = format!("SELECT DISTINCT {c} FROM {t} WHERE {c} IS NOT NULL LIMIT 50", c = q(column), t = q(table));
    let mut seen: Vec<String> = Vec::new();
    if let Ok(mut st) = conn.prepare(&sql) {
        if let Ok(rows) = st.query_map([], |r| r.get_ref(0).map(text_of)) {
            seen.extend(rows.flatten());
        }
    }
    let has = |x: &str| seen.iter().any(|s| s == x);
    let styles: [(PyVal, PyVal); 8] = [
        (PyVal::Int(-1), PyVal::Int(0)),
        (PyVal::Int(1), PyVal::Int(0)),
        (PyVal::Str("TRUE".into()), PyVal::Str("FALSE".into())),
        (PyVal::Str("True".into()), PyVal::Str("False".into())),
        (PyVal::Str("true".into()), PyVal::Str("false".into())),
        (PyVal::Str("はい".into()), PyVal::Str("いいえ".into())),
        (PyVal::Str("○".into()), PyVal::Str("×".into())),
        (PyVal::Str("有".into()), PyVal::Str("無".into())),
    ];
    for (t, f) in styles {
        let t_int = matches!(t, PyVal::Int(_));
        if has(&t.text()) || (has(&f.text()) && !t_int) {
            return (t, f);
        }
    }
    if has("1") || has("0") {
        return (PyVal::Int(1), PyVal::Int(0));
    }
    let numeric = ["INT", "REAL", "NUM", "DOUB", "FLOA", "BOOL"].iter().any(|k| decl.contains(k));
    if numeric { (PyVal::Int(1), PyVal::Int(0)) } else { (PyVal::Str("TRUE".into()), PyVal::Str("FALSE".into())) }
}

fn is_num_decl(decl: &str) -> bool {
    ["INT", "REAL", "NUM", "DOUB", "FLOA"].iter().any(|k| decl.contains(k))
}

/// 画面の値 → 書く値。(値, だめなら理由)。空は NULL(チェックは「いいえ」)。
pub fn convert(value: &Value, s: &ColumnSetting, decl: &str, sep: &str, check: &(PyVal, PyVal)) -> (PyVal, String) {
    let text = text_or_empty(value);
    if s.input == "check" {
        return match check_value(&text) {
            None => (PyVal::None, format!("「{}」は はい / いいえ のどちらかにしてください({text})。", s.name)),
            Some(true) => (check.0.clone(), String::new()),
            Some(false) => (check.1.clone(), String::new()),
        };
    }
    if crate::grid::py_strip(&text).is_empty() {
        return (PyVal::None, String::new());
    }
    if s.input == "combo" && !s.options.is_empty() && !s.options.contains(&text) {
        return (PyVal::None, format!("「{}」は決めた選択肢から選んでください({text})。", s.name));
    }
    if s.input == "spin" {
        let Some(n) = number(&text) else { return (PyVal::None, format!("「{}」は数を入れてください。", s.name)) };
        let int_ok = n.is_finite() && n.fract() == 0.0 && !s.step.contains('.');
        return (if int_ok { int_from_float(n) } else { PyVal::Float(n) }, String::new());
    }
    if s.input == "calendar" {
        let caps = date_re().captures(&text).or_else(|| date8_re().captures(&text));
        let Some(m) = caps else { return (PyVal::None, format!("「{}」は日付(2026/10/15 の形)を入れてください。", s.name)) };
        let n = |i: usize| crate::pyval::parse_int(&m[i]).unwrap_or(0) as i64;
        let (y, mo, d) = (n(1), n(2), n(3));
        let ok = y >= 1 && chrono::NaiveDate::from_ymd_opt(y as i32, mo as u32, d as u32).is_some() && (1..=12).contains(&mo) && d >= 1;
        if !ok {
            return (PyVal::None, format!("「{}」の日付がありません: {text}", s.name));
        }
        return (PyVal::Str(format!("{y:04}{sep}{mo:02}{sep}{d:02}")), String::new());
    }
    if is_num_decl(decl) {
        if let Some(n) = number(&text) {
            let int_ok = n.is_finite() && n.fract() == 0.0 && decl.contains("INT");
            return (if int_ok { int_from_float(n) } else { PyVal::Float(n) }, String::new());
        }
    }
    (PyVal::Str(text), String::new())
}

pub fn convert_row(conn: &Connection, sf: &SettingsFile, table: &str, values: &[(String, Value)]) -> (Vec<(String, PyVal)>, String) {
    let settings = load(conn, sf, table);
    let decl = decl_map(conn, table);
    let mut out = Vec::new();
    for (name, v) in values {
        let Some(s) = settings.iter().find(|c| &c.name == name) else { return (vec![], format!("[{table}] に無い列です: {name}")) };
        let d = decl.get(name).cloned().unwrap_or_default();
        let sep = if s.input == "calendar" { date_format(conn, table, name) } else { "/" };
        let check = if s.input == "check" { check_style(conn, table, name, &d) } else { (PyVal::Int(1), PyVal::Int(0)) };
        let (val, problem) = convert(v, s, &d, sep, &check);
        if !problem.is_empty() {
            return (vec![], problem);
        }
        // 同じ名前が 2 度来たら後の値(Python の dict と同じ)
        if let Some(slot) = out.iter_mut().find(|(n, _): &&mut (String, PyVal)| n == name) {
            slot.1 = val;
        } else {
            out.push((name.clone(), val));
        }
    }
    (out, String::new())
}

pub fn row_values(conn: &Connection, table: &str, rowid: i64, cols: &[String]) -> Option<Vec<String>> {
    let sel = if cols.is_empty() { "NULL".to_string() } else { cols.iter().map(|c| q(c)).collect::<Vec<_>>().join(", ") };
    let n = if cols.is_empty() { 1 } else { cols.len() };
    conn.query_row(&format!("SELECT {sel} FROM {} WHERE rowid = ?", q(table)), [rowid], |r| {
        let mut v: Vec<String> = (0..n).map(|i| r.get_ref(i).map(text_of)).collect::<rusqlite::Result<_>>()?;
        v.push(rowid.to_string());
        Ok(v)
    })
    .ok()
}

fn current(conn: &Connection, table: &str, rowid: i64) -> Option<Vec<(String, String)>> {
    let mut st = conn.prepare(&format!("SELECT * FROM {} WHERE rowid = ?", q(table))).ok()?;
    let cols: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
    st.query_row([rowid], |r| (0..cols.len()).map(|i| Ok((cols[i].clone(), r.get_ref(i).map(text_of)?))).collect::<rusqlite::Result<Vec<_>>>()).ok()
}

fn now_get<'a>(now: &'a [(String, String)], name: &str) -> Option<&'a String> {
    // Python の dict(同じ名前の列は後のもの)
    now.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v)
}

fn write(conn: &Connection, sql: &str, args: Vec<rusqlite::types::Value>) -> rusqlite::Result<i64> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    match conn.execute(sql, rusqlite::params_from_iter(args)) {
        Ok(_) => {
            let id = conn.last_insert_rowid();
            conn.execute_batch("COMMIT").map(|_| id).map_err(|e| {
                let _ = conn.execute_batch("ROLLBACK");
                e
            })
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

pub fn sql_err(e: &rusqlite::Error) -> String {
    match e {
        rusqlite::Error::SqliteFailure(f, Some(m)) => {
            let _ = f;
            m.clone()
        }
        rusqlite::Error::SqliteFailure(f, None) => f.to_string(),
        // 文の書き間違い: rusqlite は「in <SQL> at offset N」を足すが、Python の sqlite3 は SQLite の文だけ
        rusqlite::Error::SqlInputError { msg, .. } => msg.clone(),
        other => other.to_string(),
    }
}

fn auto_columns(conn: &Connection, sf: &SettingsFile, table: &str) -> Vec<(String, String)> {
    load(conn, sf, table).into_iter().filter(|c| c.input == AUTO_NEW || c.input == AUTO_UPD).map(|c| (c.name, c.input)).collect()
}

fn to_sql_all(vals: &[(String, PyVal)]) -> Result<Vec<rusqlite::types::Value>, String> {
    vals.iter().map(|(_, v)| v.to_sql()).collect()
}

pub fn update(conn: &Connection, sf: &SettingsFile, table: &str, rowid: i64, values: &[(String, Value)], seen: &[(String, Value)], user: &str) -> WriteResult {
    let auto = auto_columns(conn, sf, table);
    let is_auto = |k: &str| auto.iter().any(|(n, _)| n == k);
    let values: Vec<(String, Value)> = values.iter().filter(|(k, _)| !is_auto(k)).cloned().collect();
    let seen: Vec<(String, Value)> = seen.iter().filter(|(k, _)| !is_auto(k)).cloned().collect();
    let Some(now) = current(conn, table, rowid) else { return WriteResult::new(false, MSG_GONE, "gone", 0) };
    for (name, v) in &seen {
        if let Some(cur) = now_get(&now, name) {
            if *cur != text_or_empty(v) {
                return WriteResult::new(false, MSG_CONFLICT, "conflict", rowid);
            }
        }
    }
    let (conv, problem) = convert_row(conn, sf, table, &values);
    if !problem.is_empty() {
        return WriteResult::new(false, &problem, "bad_value", rowid);
    }
    let empty = String::new();
    let mut changed: Vec<(String, PyVal)> = conv.into_iter().filter(|(k, v)| v.text() != *now_get(&now, k).unwrap_or(&empty)).collect();
    if changed.is_empty() {
        return WriteResult::new(true, "変わっていません。", "unchanged", rowid);
    }
    if !user.is_empty() {
        for (k, kind) in &auto {
            if kind == AUTO_UPD {
                if let Some(slot) = changed.iter_mut().find(|(n, _)| n == k) {
                    slot.1 = PyVal::Str(user.into());
                } else {
                    changed.push((k.clone(), PyVal::Str(user.into())));
                }
            }
        }
    }
    let sets = changed.iter().map(|(k, _)| format!("{} = ?", q(k))).collect::<Vec<_>>().join(", ");
    let mut args = match to_sql_all(&changed) {
        Ok(a) => a,
        Err(e) => return WriteResult::server(e),
    };
    args.push(rusqlite::types::Value::Integer(rowid));
    if let Err(e) = write(conn, &format!("UPDATE {} SET {sets} WHERE rowid = ?", q(table)), args) {
        return WriteResult::new(false, &format!("書けませんでした: {}", sql_err(&e)), "failed", rowid);
    }
    WriteResult::new(true, "保存しました。", "", rowid)
}

pub fn insert(conn: &Connection, sf: &SettingsFile, table: &str, values: &[(String, Value)], user: &str) -> WriteResult {
    let auto = auto_columns(conn, sf, table);
    let vals: Vec<(String, Value)> = values.iter().filter(|(k, _)| !auto.iter().any(|(n, _)| n == k)).cloned().collect();
    let (conv, problem) = convert_row(conn, sf, table, &vals);
    if !problem.is_empty() {
        return WriteResult::new(false, &problem, "bad_value", 0);
    }
    let mut conv: Vec<(String, PyVal)> = conv.into_iter().filter(|(_, v)| *v != PyVal::None).collect();
    if !user.is_empty() {
        for (k, _) in &auto {
            if let Some(slot) = conv.iter_mut().find(|(n, _)| n == k) {
                slot.1 = PyVal::Str(user.into());
            } else {
                conv.push((k.clone(), PyVal::Str(user.into())));
            }
        }
    }
    let r = if conv.is_empty() {
        write(conn, &format!("INSERT INTO {} DEFAULT VALUES", q(table)), vec![])
    } else {
        let args = match to_sql_all(&conv) {
            Ok(a) => a,
            Err(e) => return WriteResult::server(e),
        };
        let cols = conv.iter().map(|(k, _)| q(k)).collect::<Vec<_>>().join(", ");
        let marks = conv.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
        write(conn, &format!("INSERT INTO {} ({cols}) VALUES ({marks})", q(table)), args)
    };
    match r {
        Ok(id) => WriteResult::new(true, "行を足しました。", "", id),
        Err(e) => WriteResult::new(false, &format!("足せませんでした: {}", sql_err(&e)), "failed", 0),
    }
}

pub fn delete(conn: &Connection, table: &str, rowid: i64, seen: &[(String, Value)]) -> WriteResult {
    let Some(now) = current(conn, table, rowid) else { return WriteResult::new(false, MSG_GONE, "gone", 0) };
    for (name, v) in seen {
        if let Some(cur) = now_get(&now, name) {
            if *cur != text_or_empty(v) {
                return WriteResult::new(false, MSG_CONFLICT, "conflict", rowid);
            }
        }
    }
    if let Err(e) = write(conn, &format!("DELETE FROM {} WHERE rowid = ?", q(table)), vec![rusqlite::types::Value::Integer(rowid)]) {
        return WriteResult::new(false, &format!("消せませんでした: {}", sql_err(&e)), "failed", rowid);
    }
    WriteResult::new(true, "削除しました。", "", rowid)
}

