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
