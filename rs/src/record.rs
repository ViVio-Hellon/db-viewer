//! VBA 版の道: レコードの編集画面と、一覧の 1 マスの直し(Python 版 `app/routes/record.py`・`dbviewer/editing.py`・
//! `ado_sql.py`・`input_types.py`・`history.py`・`numbering.py`・`choices.py`・`cell_edit.py`)。
//!
//! 画面(MF1 の編集ページ)は _設定 の行ごとに 1 欄。登録は VBA `REG_EXE` / `adoSQL` と同じ順・同じ文言:
//! 質問(新規登録しますか? など)→ はい/いいえ → 履歴(H_)を先に書く → 本体を書く。
//! VBA の癖(UPDATE は 1 列目を除く全列、DELETE は最初の 1 行だけ、値は文字列で書く)もそのまま。
//! Web で足した守り: 画面が読んだときの行と違っていれば書かない(別の端末が先に直していた)。

use crate::db::{column_names, q, read_table, table_exists, table_names, text_of};
use crate::list::{body_obj, refuse, truthy};
use crate::setup::{ConvRow, Setup};
use crate::vba::{cdate, cv, to_narrow};
use crate::web::AppState;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use regex::Regex;
use rusqlite::Connection;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

type St = Arc<AppState>;

const KEY_ITEM: &str = "管理番号";
const NL_MARK: &str = "|||||";
pub const MSG_NOT_SELECTED: &str = "対象が選択されていません。";
const MSG_REQUIRED: &str = "必須箇所が埋まっていません。";
const MSG_NOT_MODIFIED: &str = "修正箇所がないため、キャンセルします。";
const MSG_RULE_ERROR: &str = "ルール適用外です。マスタファイルを設定し直してください。";
const FILE_KINDS: [&str; 6] = ["PDF", "TXT", "XLS", "ZIP", "CSV", "DOCX"];

// ------------------------------------------------------------------
// VBA の関数
// ------------------------------------------------------------------
static NUMERIC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?\s*$").unwrap());

/// VBA `IsNumeric`(カンマ区切りも数値とみなす)。
fn is_numeric(s: &str) -> bool {
    !crate::pyval::strip(s).is_empty() && NUMERIC.is_match(&s.replace(',', ""))
}

fn is_date(s: &str) -> bool {
    cdate(s).is_some()
}

fn now_text() -> String {
    chrono::Local::now().format("%Y/%m/%d %H:%M:%S").to_string()
}

/// Python `int(val(x))`。
fn val_int(s: &str) -> i64 {
    crate::vba::val(s).trunc() as i64
}

fn field_dic(cols: &[String]) -> HashMap<String, usize> {
    let mut m = HashMap::new();
    for (i, c) in cols.iter().enumerate() {
        m.insert(crate::vba::clean(c), i + 1);
    }
    m
}

/// Python `str.isdigit()`(Unicode の数字)。
fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_numeric() && (c.to_digit(10).is_some() || ('０'..='９').contains(&c)))
}

fn digit_int(s: &str) -> i64 {
    s.chars().fold(0i64, |n, c| n.saturating_mul(10).saturating_add(c.to_digit(10).or_else(|| ('０'..='９').contains(&c).then(|| c as u32 - '０' as u32)).unwrap_or(0) as i64))
}

// ------------------------------------------------------------------
// 入力形式(Python `input_types.parse`)
// ------------------------------------------------------------------
#[derive(Clone, Debug)]
pub struct InputSpec {
    pub raw: String,
    pub kind: &'static str,
    pub color: &'static str,
    pub locked: bool,
    pub enabled: bool,
    pub lines: i64,
    pub form_name: String,
    pub form_args: Vec<String>,
    pub auto_tag: String,
    pub date_limit: String,
    pub link_field: String,
    pub link_func: String,
    pub link_args: Vec<String>,
    pub num_mode: i64,
    pub num_min: f64,
    pub num_max: f64,
    pub num_step: f64,
    pub master: String,
    pub multi: bool,
    pub message: String,
}

fn spec(raw: &str, kind: &'static str, color: &'static str, locked: bool, enabled: bool) -> InputSpec {
    InputSpec { raw: raw.into(), kind, color, locked, enabled, lines: 1, form_name: String::new(), form_args: vec![], auto_tag: String::new(),
                date_limit: String::new(), link_field: String::new(), link_func: String::new(), link_args: vec![], num_mode: 0, num_min: 0.0,
                num_max: 0.0, num_step: 1.0, master: String::new(), multi: false, message: String::new() }
}

pub fn parse_input(text: &str) -> InputSpec {
    let inp = text;
    let ini: String = inp.chars().take(1).collect();
    let cvv = cv(inp);
    let mut lines = 1;
    if inp.contains('/') {
        let tail = inp.split('/').nth(1).unwrap_or("");
        if is_digits(tail) {
            lines = digit_int(tail).max(1);
        }
    }
    if inp.is_empty() || ini == "/" {
        let mut s = spec(inp, "free", "ivory", false, true);
        s.lines = lines;
        return s;
    }
    if ini == "$" {
        let parts: Vec<&str> = inp.split('/').collect();
        let mut s = spec(inp, "form", "rococo", true, false);
        s.form_name = parts[0].chars().skip(1).collect();
        s.form_args = if parts.len() > 1 { parts[1].split(',').map(String::from).collect() } else { vec![] };
        return s;
    }
    if cvv == "#VIEW#" {
        let mut s = spec(inp, "view", "ivory", true, false);
        s.auto_tag = cvv;
        return s;
    }
    if ini == "#" {
        let mut s = spec(inp, "auto", "rococo", true, false);
        s.auto_tag = cvv;
        return s;
    }
    if cvv.starts_with("CALENDER") {
        let parts: Vec<&str> = inp.split('/').collect();
        let head = parts[0];
        let mut s = spec(inp, "calender", "oyster", true, true);
        s.date_limit = head.split('@').nth(1).filter(|_| head.contains('@')).unwrap_or("").to_string();
        if parts.len() > 3 {
            s.link_field = parts[1].into();
            s.link_func = parts[2].into();
            s.link_args = if parts[3].contains(',') { parts[3].split(',').map(String::from).collect() } else { vec![parts[3].into()] };
        }
        return s;
    }
    if cvv == "数値変換" {
        return spec(inp, "numconv", "ivory", false, true);
    }
    if cvv.starts_with("数値") {
        let parts: Vec<&str> = inp.split('/').collect();
        let mut s = spec(inp, "num", "oyster", true, true);
        let last: String = parts[0].chars().last().map(String::from).unwrap_or_default();
        s.num_mode = if is_digits(&last) { digit_int(&last) } else { 0 };
        // Python は 1 つずつ入れ、読めない所で止まる(前のものは入ったまま)
        let num = |t: &str| crate::pyval::parse_float(t);
        if parts.len() > 1 {
            match num(parts[1]) {
                Some(v) => s.num_min = v,
                None => return s,
            }
        }
        if parts.len() > 2 {
            match num(parts[2]) {
                Some(v) => s.num_max = v,
                None => return s,
            }
        }
        if parts.len() > 3 {
            if let Some(v) = num(parts[3]) {
                s.num_step = v;
            }
        }
        return s;
    }
    let cini = cv(&ini);
    if cini == "M" || cini == "S" {
        let mut s = spec(inp, "master", "champagne", true, true);
        s.master = inp.chars().skip(1).collect();
        s.multi = ini == "m";
        return s;
    }
    if inp == "フィールド" {
        return spec(inp, "field", "champagne", true, true);
    }
    if inp == "フォルダ" {
        return spec(inp, "folder", "champagne", true, true);
    }
    let mut s = spec(inp, "error", "error", true, true);
    s.message = MSG_RULE_ERROR.into();
    s
}

/// 自動項目に入れる値(Python `auto_value`)。対象外なら None。
fn auto_value(s: &InputSpec, mode: &str, user: &str, pc: &str, now: &str) -> Option<String> {
    let (new, md) = (mode == "新規", mode == "修正");
    let t = s.auto_tag.as_str();
    if (t == "#NEWUSER#" && new) || (t == "#UPUSER#" && md) {
        return Some(user.into());
    }
    if (t == "#NEWPC#" && new) || (t == "#USEPC#" && md) {
        return Some(pc.into());
    }
    if (t == "#NEWDATE#" && new) || (t == "#UPDATE#" && md) {
        return Some(now.into());
    }
    None
}

// ------------------------------------------------------------------
// 採番(Python `numbering`)
// ------------------------------------------------------------------
/// 1 から順に見て、無い番号の最小。空なら 1。
pub fn get_new_no(conn: &Connection, table: &str) -> rusqlite::Result<i64> {
    let (cols, rows) = read_table(conn, table, "", "")?;
    if rows.is_empty() {
        return Ok(1);
    }
    let fj = field_dic(&cols);
    let k = fj.get(KEY_ITEM).copied().filter(|k| *k > 0).unwrap_or(1);
    let used: std::collections::HashSet<String> = rows.iter().map(|r| val_int(r.get(k - 1).map(String::as_str).unwrap_or("")).to_string()).collect();
    for i in 1..=(rows.len() as i64 + 1) {
        if !used.contains(&i.to_string()) {
            return Ok(i);
        }
    }
    Ok(rows.len() as i64 + 1)
}

/// 日付 + 3 桁連番(Python `get_new_code`)。
fn get_new_code(conn: &Connection, main: &str, field: &str, d: chrono::NaiveDateTime, now_code: &str) -> rusqlite::Result<String> {
    let dstr = d.format("%Y%m%d").to_string();
    let (cols, rows) = read_table(conn, main, &format!("{} LIKE '{dstr}%'", q(field)), "")?;
    if rows.is_empty() {
        return Ok(format!("{dstr}001"));
    }
    let fj = field_dic(&cols);
    let j = fj.get(field).copied().unwrap_or(0);
    let mut ck: std::collections::HashSet<String> = Default::default();
    let mut xnum = 0;
    for r in &rows {
        let code = if j > 0 { r[j - 1].clone() } else { String::new() };
        let tail: String = code.chars().rev().take(3).collect::<Vec<_>>().into_iter().rev().collect();
        let dnum = val_int(&tail);
        ck.insert(dnum.to_string());
        xnum = xnum.max(dnum);
    }
    for i in 1..=(xnum + 1) {
        if !ck.contains(&i.to_string()) || format!("{dstr}{i:03}") == now_code {
            xnum = i;
            break;
        }
    }
    Ok(format!("{dstr}{xnum:03}"))
}

// ------------------------------------------------------------------
// 選択肢(Python `choices`)
// ------------------------------------------------------------------
pub struct TagInfo {
    pub kind: String,
    pub directory: PathBuf,
}

/// `種類/絶対パス/相対パス` → (種類, 実際のフォルダ)。
pub fn tag_info(tag: &str, base_dir: &Path, server_dir: &Path) -> TagInfo {
    if tag.contains('/') {
        let p: Vec<&str> = tag.split('/').collect();
        let mut abs = if !p[1].is_empty() { p[1].to_string() } else { base_dir.display().to_string() };
        if p.len() >= 3 {
            abs = if p[2].is_empty() { server_dir.display().to_string() } else { crate::local_paths::join(server_dir, p[2]).display().to_string() };
        }
        return TagInfo { kind: p[0].into(), directory: crate::local_paths::norm(Path::new(&abs)) };
    }
    TagInfo { kind: tag.into(), directory: base_dir.to_path_buf() }
}

fn link_display(conn: &Connection, ms_join: &str, value: &str) -> String {
    if !ms_join.contains('/') || value.is_empty() {
        return String::new();
    }
    let p: Vec<&str> = ms_join.split('/').collect();
    if p.len() < 3 || !table_exists(conn, p[0]) {
        return String::new();
    }
    let Ok((cols, rows)) = read_table(conn, p[0], "", "") else { return String::new() };
    let fj = field_dic(&cols);
    let (j, k) = (fj.get(p[1]).copied().unwrap_or(0), fj.get(p[2]).copied().unwrap_or(0));
    if j == 0 || k == 0 {
        return String::new();
    }
    rows.iter().find(|r| r[j - 1] == value).map(|r| format!(" {}", r[k - 1])).unwrap_or_default()
}

fn folder_files(dir: &Path, ext: &str) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut names: Vec<String> = rd.filter_map(|e| e.ok()).filter(|e| e.path().is_file()).map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.to_lowercase().ends_with(&ext.to_lowercase())).collect();
    names.sort();
    names.into_iter().map(|n| n.split('.').next().unwrap_or("").to_string()).collect()
}

// ------------------------------------------------------------------
// 画面の組立(Python `editing.build_form`)
// ------------------------------------------------------------------
#[derive(Clone)]
pub struct Field {
    pub no: usize,
    pub name: String,
    pub value: String,
    pub original: String,
    pub spec: InputSpec,
    pub required: bool,
    pub his_rec: String,
    pub dsp_type: String,
    pub ms_join: String,
    pub color_rule: String,
    pub is_key: bool,
    pub link_display: String,
    pub file_kind: String,
    pub file_dir: String,
    pub icons: Vec<Value>,
}

impl Field {
    fn to_dict(&self) -> Value {
        let s = &self.spec;
        json!({
            "no": self.no, "name": self.name, "value": self.value, "original": self.original,
            "input_type": s.raw, "kind": s.kind, "color": s.color, "locked": s.locked, "enabled": s.enabled, "lines": s.lines,
            "auto_tag": s.auto_tag, "form_name": s.form_name, "form_args": s.form_args, "date_limit": s.date_limit,
            "link_field": s.link_field, "link_func": s.link_func, "link_args": s.link_args,
            "num": {"mode": s.num_mode, "min": s.num_min, "max": s.num_max, "step": s.num_step},
            "master": s.master, "multi": s.multi, "message": s.message, "required": self.required, "his_rec": self.his_rec,
            "dsp_type": self.dsp_type, "ms_join": self.ms_join, "color_rule": self.color_rule, "is_key": self.is_key,
            "link_display": self.link_display, "file_kind": self.file_kind, "file_dir": self.file_dir, "icons": self.icons,
            "is_date": is_date(&self.value),
        })
    }
}

pub struct RecordForm {
    pub mode: String,
    pub key: String,
    pub fields: Vec<Field>,
    pub keys: Vec<String>,
    pub his_flag: bool,
}

impl RecordForm {
    fn to_dict(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("mode".into(), json!(self.mode));
        m.insert("key".into(), json!(self.key));
        m.insert("fields".into(), json!(self.fields.iter().map(Field::to_dict).collect::<Vec<_>>()));
        m.insert("keys".into(), json!(self.keys));
        m.insert("his_flag".into(), json!(self.his_flag));
        m.insert("message".into(), json!(""));
        m
    }
}

fn nl_conv(t: &str) -> String {
    t.replace(NL_MARK, "\r\n")
}

/// 思わぬエラー(Python では例外が上がる所)。
pub struct Oops {
    pub kind: String,
    pub message: String,
}

fn oops(e: &rusqlite::Error) -> Oops {
    let constraint = matches!(e, rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::ConstraintViolation);
    Oops { kind: if constraint { "IntegrityError" } else { "OperationalError" }.into(), message: crate::simple::sql_err(e) }
}

fn key_index(setup: &Setup) -> usize {
    field_dic(&setup.main_columns).get(KEY_ITEM).copied().unwrap_or(0)
}

fn conv_row(setup: &Setup, i: usize, name: &str) -> ConvRow {
    setup.conv_rows.get(i - 1).cloned().unwrap_or(ConvRow { item: name.into(), ..Default::default() })
}

pub fn his_flag(conn: &Connection, setup: &Setup) -> bool {
    let names = table_names(conn);
    let mut flag = false;
    for r in &setup.conv_rows {
        if !r.his_rec.is_empty() {
            flag = true;
            if !names.contains(&r.his_rec) {
                return false;
            }
        }
    }
    flag
}

pub fn build_form(conn: &Connection, setup: &Setup, mode: &str, key: &str, list_sql: &str, list_keys: Option<&[String]>, base_dir: &Path, server_dir: &Path) -> Result<RecordForm, Oops> {
    let main = &setup.general.main_table;
    let new = mode == "新規";
    let mut key = key.to_string();
    let mut record: Option<Vec<String>> = None;
    if new {
        key = get_new_no(conn, main).map_err(|e| oops(&e))?.to_string();
    } else {
        if key.is_empty() {
            return Err(Oops { kind: "OperationalError".into(), message: MSG_NOT_SELECTED.into() });
        }
        let mut st = conn.prepare(&format!("SELECT * FROM {} WHERE {} = ?", q(main), q(KEY_ITEM))).map_err(|e| oops(&e))?;
        let n = st.column_count();
        let mut rows = st.query([&key]).map_err(|e| oops(&e))?;
        if let Some(r) = rows.next().map_err(|e| oops(&e))? {
            record = Some((0..n).map(|i| r.get_ref(i).map(text_of).unwrap_or_default()).collect());
        }
    }
    let keys = all_keys(conn, setup, list_sql, list_keys).map_err(|e| oops(&e))?;
    let ki = key_index(setup);
    let mut fields = Vec::new();
    for (i0, name) in setup.main_columns.iter().enumerate() {
        let i = i0 + 1;
        let r = conv_row(setup, i, name);
        let sp = parse_input(&r.input_type);
        let is_key = ki == i;
        let val = if is_key { key.clone() } else { record.as_ref().and_then(|rec| rec.get(i0).cloned()).unwrap_or_default() };
        let mut f = Field { no: i, name: name.clone(), original: nl_conv(&val), value: val.clone(), required: r.reg_con == "必須", his_rec: r.his_rec.clone(),
                            dsp_type: r.dsp_type.clone(), ms_join: r.ms_join.clone(), color_rule: r.color.clone(), is_key, link_display: String::new(),
                            file_kind: String::new(), file_dir: String::new(), icons: vec![], spec: sp };
        if new && is_key {
            f.original = key.clone();
        }
        let info = tag_info(&r.dsp_type, base_dir, server_dir);
        if info.kind == "連動" {
            f.link_display = link_display(conn, &r.ms_join, &val);
        }
        if mode == "参照" {
            if FILE_KINDS.contains(&info.kind.as_str()) {
                f.file_kind = info.kind.clone();
                f.file_dir = info.directory.display().to_string();
            } else if info.kind == "ICON" {
                let names: Vec<&str> = if val.contains(',') { val.split(',').collect() } else { vec![val.as_str()] };
                for n in names.into_iter().filter(|n| !n.is_empty()) {
                    let p = info.directory.join(format!("{n}.jpg"));
                    f.icons.push(json!({"name": n, "path": p.display().to_string(), "exists": p.is_file()}));
                }
            }
        }
        fields.push(f);
    }
    Ok(RecordForm { mode: mode.into(), key, fields, keys, his_flag: his_flag(conn, setup) })
}

/// レコード画面の ▲▼ で辿る管理番号(一覧に並んでいる順 → 一覧 SQL → メイン表の全部)。
fn all_keys(conn: &Connection, setup: &Setup, list_sql: &str, list_keys: Option<&[String]>) -> rusqlite::Result<Vec<String>> {
    let k = key_index(setup);
    if k == 0 {
        return Ok(vec![]);
    }
    if let Some(lk) = list_keys.filter(|l| !l.is_empty()) {
        let mut out: Vec<String> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for x in lk {
            if seen.insert(x.clone()) {
                out.push(x.clone());
            }
        }
        return Ok(out);
    }
    if !list_sql.is_empty() {
        let r = (|| -> rusqlite::Result<Vec<String>> {
            let mut st = conn.prepare(list_sql)?;
            let mut rows = st.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(text_of(r.get_ref(k - 1)?));
            }
            Ok(out)
        })();
        if let Ok(v) = r {
            return Ok(v);
        }
    }
    let mut st = conn.prepare(&format!("SELECT {k} FROM {t} ORDER BY {k}", k = q(KEY_ITEM), t = q(&setup.general.main_table)))?;
    let v = st.query_map([], |r| r.get_ref(0).map(text_of))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(v)
}

// ------------------------------------------------------------------
// adoSQL(Python `ado_sql`)
// ------------------------------------------------------------------
pub struct Ado {
    pub ok: bool,
    pub message: String,
    pub reason: &'static str,
    pub executed: &'static str,
}

fn ado_no(message: &str, reason: &'static str) -> Ado {
    Ado { ok: false, message: message.into(), reason, executed: "" }
}

const MSG_CONFLICT: &str = "別の端末で先に変更されています。画面を読み込み直して、いまの内容を確かめてからやり直してください。";

fn msgs(exe: &str) -> (&'static str, &'static str, &'static str, &'static str) {
    match exe {
        "ADDNEW" => ("登録がキャンセルされました。", "新規登録しますか？", "既に登録されているデータがあります。\n上書きしますか？", "データを新規登録しました！"),
        "UPDATE" => ("登録がキャンセルされました。", "登録データがありません。新規登録しますか？", "上書き登録しますか？", "データを更新しました！"),
        _ => ("削除がキャンセルされました。", "登録されていないか、既に削除済みです。", "登録データを削除しますか？", "データを削除しました！"),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn ado_sql(conn: &Connection, table: &str, mode: &str, values: &[String], key_field: &str, skip_msg: bool, key_filter: &str, confirmed: bool, answer: Option<bool>, seen: Option<&[String]>) -> Result<Ado, Oops> {
    let exe = match mode {
        "新規" | "ADDNEW" => "ADDNEW",
        "修正" | "UPDATE" => "UPDATE",
        "削除" | "DELETE" => "DELETE",
        _ => return Err(Oops { kind: "ValueError".into(), message: "正しい引数(モード)が入力されていません。".into() }),
    };
    let (cancel, no_rec, has_rec, done) = msgs(exe);
    let columns = column_names(conn, table);
    let mut vals: Vec<String> = values.to_vec();
    while vals.len() < columns.len() {
        vals.push(String::new());
    }
    let where_ = if !key_filter.is_empty() {
        key_filter.to_string()
    } else {
        let ki = columns.iter().position(|c| c == key_field).unwrap_or(0);
        format!("{}='{}'", q(&columns[ki]), vals[ki].replace('\'', "''"))
    };
    let rows: Vec<(i64, Vec<String>)> = (|| -> rusqlite::Result<Vec<(i64, Vec<String>)>> {
        let mut st = conn.prepare(&format!("SELECT rowid, * FROM {} WHERE {where_} ORDER BY rowid", q(table)))?;
        let n = st.column_count();
        let mut rs = st.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rs.next()? {
            out.push((r.get::<_, i64>(0)?, (1..n).map(|i| r.get_ref(i).map(text_of).unwrap_or_default()).collect()));
        }
        Ok(out)
    })().map_err(|e| oops(&e))?;
    let none = rows.is_empty();
    if !skip_msg && !confirmed {
        if exe == "DELETE" {
            return Ok(if none { ado_no(no_rec, "cancelled") } else { ado_no(has_rec, "question") });
        }
        return Ok(ado_no(if none { no_rec } else { has_rec }, "question"));
    }
    if !skip_msg && confirmed && answer == Some(false) {
        return Ok(ado_no(cancel, "cancelled"));
    }
    let real = match exe {
        "ADDNEW" | "UPDATE" => if none { "ADDNEW" } else { "UPDATE" },
        _ => if none { "" } else { "DELETE" },
    };
    if real.is_empty() {
        return Ok(ado_no(no_rec, "cancelled"));
    }
    if let (Some(seen), Some(first)) = (seen, rows.first()) {
        let n = first.1.len().min(seen.len());
        if first.1[..n] != seen[..n] {
            crate::logging::warn_fmt("ado_sql", "競合: %s %s を別の端末が先に変更", &format!("競合: {table} {where_} を別の端末が先に変更"));
            return Ok(ado_no(MSG_CONFLICT, "conflict"));
        }
    }
    let r = (|| -> rusqlite::Result<()> {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let n = columns.len();
        let res = match real {
            "ADDNEW" => conn.execute(&format!("INSERT INTO {} ({}) VALUES ({})", q(table), columns.iter().map(|c| q(c)).collect::<Vec<_>>().join(", "),
                                             columns.iter().map(|_| "?").collect::<Vec<_>>().join(", ")), rusqlite::params_from_iter(vals[..n].iter())),
            "UPDATE" => conn.execute(&format!("UPDATE {} SET {} WHERE {where_}", q(table), columns[1..].iter().map(|c| format!("{}=?", q(c))).collect::<Vec<_>>().join(", ")),
                                     rusqlite::params_from_iter(vals[1..n].iter())),
            _ => conn.execute(&format!("DELETE FROM {} WHERE rowid = ?", q(table)), [rows[0].0]),
        };
        match res {
            Ok(_) => conn.execute_batch("COMMIT"),
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    })();
    if let Err(e) = r {
        let o = oops(&e);
        crate::logging::error_exc("ado_sql", "adoSQL 失敗: %s %s", &format!("adoSQL 失敗: {table} {real}"), &o.kind, &o.message);
        return Ok(ado_no(&format!("エラー番号  :{}\nエラーの内容:{}", o.kind, o.message), "error"));
    }
    crate::logging::info("ado_sql", &format!("adoSQL: {real} {table} ({where_})"));
    Ok(Ado { ok: true, message: if skip_msg { String::new() } else { done.into() }, reason: "", executed: real })
}

// ------------------------------------------------------------------
// 登録(Python `editing.execute`)
// ------------------------------------------------------------------
pub struct Exec {
    pub ok: bool,
    pub message: String,
    pub reason: String,
    pub fields_ng: Vec<usize>,
    pub values: Map<String, Value>,
    pub reset_filters: bool,
    pub executed: String,
}

fn ex(ok: bool, message: &str, reason: &str) -> Exec {
    Exec { ok, message: message.into(), reason: reason.into(), fields_ng: vec![], values: Map::new(), reset_filters: false, executed: String::new() }
}

fn values_of(fields: &[Field]) -> Map<String, Value> {
    fields.iter().map(|f| (f.name.clone(), json!(f.value))).collect()
}

/// 「|||||」を持つ値は複数行の欄(Python と同じく、そのまま比べる)。
fn comp_str(before: &str, after: &str) -> (String, String) {
    let a: Vec<&str> = if before.contains(',') { before.split(',').collect() } else { vec![before] };
    let b: Vec<&str> = if after.contains(',') { after.split(',').collect() } else { vec![after] };
    let mut inc: Vec<&str> = Vec::new();
    for v in &b {
        if !inc.contains(v) {
            inc.push(v);
        }
    }
    let mut dec: Vec<&str> = Vec::new();
    for v in &a {
        if !dec.contains(v) {
            dec.push(v);
        }
    }
    let inc: Vec<&str> = inc.into_iter().filter(|v| !a.contains(v)).collect();
    let dec: Vec<&str> = dec.into_iter().filter(|v| !b.contains(v)).collect();
    (inc.join(","), dec.join(","))
}

#[allow(clippy::too_many_arguments)]
pub fn execute(conn: &Connection, setup: &Setup, mode: &str, fields: &mut [Field], user: &str, pc: &str, confirmed: bool, answer: Option<bool>, seen: Option<&[String]>) -> Result<Exec, Oops> {
    let main = setup.general.main_table.clone();
    let ki = key_index(setup);
    let key = if ki > 0 { fields[ki - 1].value.clone() } else { fields.first().map(|f| f.value.clone()).unwrap_or_default() };
    let sql_filter = format!("[{KEY_ITEM}] = {key}");
    let delete = mode == "削除";
    if mode == "新規" || mode == "修正" {
        for f in fields.iter_mut() {
            if f.spec.kind == "numconv" {
                if is_numeric(&f.value) {
                    f.value = to_narrow(&f.value);
                } else if !f.value.is_empty() {
                    f.value = "0".into();
                }
            }
        }
        let ng: Vec<usize> = fields.iter().filter(|f| f.required && f.value.is_empty()).map(|f| f.no).collect();
        if !ng.is_empty() {
            let mut e = ex(false, MSG_REQUIRED, "required");
            e.fields_ng = ng;
            e.values = values_of(fields);
            return Ok(e);
        }
        if mode == "修正" && !fields.iter().any(|f| f.value != f.original) {
            return Ok(ex(false, MSG_NOT_MODIFIED, "not_modified"));
        }
        for f in fields.iter() {
            let limit = &f.spec.date_limit;
            if limit.is_empty() || !is_date(&f.value) {
                continue;
            }
            let d = cdate(&f.value).unwrap();
            let now = chrono::Local::now().naive_local();
            if (limit == "過去" && d > now) || (limit == "未来" && d < now) {
                let mut e = ex(false, &format!("{limit}しか入力できません。入力がキャンセルされます。"), "date_limit");
                e.fields_ng = vec![f.no];
                return Ok(e);
            }
        }
    } else if mode == "参照" {
        return Ok(ex(false, "", "view"));
    }
    let now = now_text();
    let values: Vec<String> = fields.iter().map(|f| auto_value(&f.spec, mode, user, pc, &now).unwrap_or_else(|| f.value.clone())).collect();
    if !(confirmed && answer == Some(true)) {
        let probe = ado_sql(conn, &main, mode, &values, "", false, &sql_filter, confirmed, answer, None)?;
        if !probe.ok {
            let mut e = ex(false, &probe.message, probe.reason);
            e.values = values_of(fields);
            return Ok(e);
        }
    }
    if his_flag(conn, setup) {
        for f in fields.iter() {
            if f.value != f.original && f.his_rec.starts_with(crate::db::HISTORY_PREFIX) {
                let (inc, dec) = comp_str(&f.original, &f.value);
                let arr = vec![get_new_no(conn, &f.his_rec).map_err(|e| oops(&e))?.to_string(), mode.to_string(), key.clone(), f.original.clone(),
                               if delete { String::new() } else { f.value.clone() }, inc, dec, pc.to_string(), user.to_string(), now_text()];
                let r = ado_sql(conn, &f.his_rec, "ADDNEW", &arr, KEY_ITEM, true, &format!("[{KEY_ITEM}] = '{}'", arr[0]), false, None, None)?;
                if !r.ok {
                    return Ok(ex(false, &r.message, r.reason));
                }
            }
        }
    }
    let r = ado_sql(conn, &main, mode, &values, "", false, &sql_filter, true, Some(true), seen)?;
    if !r.ok {
        return Ok(ex(false, &r.message, r.reason));
    }
    let mut e = ex(true, &r.message, "");
    e.values = values_of(fields);
    e.reset_filters = delete;
    e.executed = r.executed.into();
    Ok(e)
}

fn fields_from_payload(form: &mut RecordForm, values: &Map<String, Value>, originals: Option<&Map<String, Value>>) {
    let s = |v: &Value| if v.is_null() { String::new() } else { crate::pyval::str_of(v) };
    for f in form.fields.iter_mut() {
        if let Some(v) = values.get(&f.name) {
            if !f.is_key {
                f.value = s(v);
            }
        }
        if let Some(v) = originals.and_then(|o| o.get(&f.name)) {
            f.original = s(v);
        }
    }
}

// ------------------------------------------------------------------
// 道
// ------------------------------------------------------------------
fn dirs(st: &AppState) -> (PathBuf, PathBuf) {
    (crate::app_config::app_root(), crate::settings_page::ref_now(st).0)
}

fn level(st: &AppState) -> i64 {
    crate::list::level(st)
}

/// Python `auth.check_mode`: (通したモード, 断りの文言)。ダブルクリックで修正に足りなければ参照に落とす。
fn check_mode(mode: &str, lv: i64, click: &str) -> (String, String) {
    if lv >= crate::auth::required_level(mode) {
        return (mode.into(), String::new());
    }
    if mode == "修正" && click == "DblClick" {
        return ("参照".into(), String::new());
    }
    (String::new(), crate::list::MSG_NO_LEVEL.into())
}

fn bad(o: Oops) -> Response {
    crate::web::server_error_typed(&o.kind, &o.message)
}

fn body(h: &HeaderMap, b: &[u8]) -> Result<Map<String, Value>, Response> {
    body_obj(h, b).map_err(|e| crate::web::server_error(&e))
}

macro_rules! try_r {
    ($e:expr) => {
        match $e {
            Ok(x) => x,
            Err(r) => return r,
        }
    };
}

/// Python `str(body.get(k) or default)`。
fn s_or(b: &Map<String, Value>, k: &str, d: &str) -> String {
    if truthy(b.get(k)) { crate::pyval::str_of(&b[k]) } else { d.to_string() }
}

fn form_inner(st: &AppState, hd: &HeaderMap, raw: &[u8]) -> Response {
    let (conn, setup) = try_r!(crate::list::open(st));
    let b = try_r!(body(hd, raw));
    let mode = s_or(&b, "mode", "参照");
    let key = s_or(&b, "key", "");
    let click = s_or(&b, "click", "ButtonClick");
    let lv = level(st);
    let (mode, refused) = check_mode(&mode, lv, &click);
    if !refused.is_empty() {
        return refuse("level", &refused, StatusCode::FORBIDDEN);
    }
    if mode != "新規" && key.is_empty() {
        return refuse("not_selected", MSG_NOT_SELECTED, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let (base, server) = dirs(st);
    let list_keys: Option<Vec<String>> = match b.get("list_keys") {
        Some(Value::Array(a)) => Some(a.iter().take(50_000).map(crate::pyval::str_of).collect()),
        _ => None,
    };
    let form = try_r!(build_form(&conn, &setup, &mode, &key, &s_or(&b, "list_sql", ""), list_keys.as_deref(), &base, &server).map_err(bad));
    let mut out = form.to_dict();
    out.insert("level".into(), json!(lv));
    out.insert("label".into(), json!(crate::auth::current_session().map(|s| s.label().to_string()).unwrap_or_default()));
    out.insert("main_table".into(), json!(setup.general.main_table));
    Json(Value::Object(out)).into_response()
}

fn execute_inner(st: &AppState, hd: &HeaderMap, raw: &[u8]) -> Response {
    let (conn, setup) = try_r!(crate::list::open(st));
    let b = try_r!(body(hd, raw));
    let mode = s_or(&b, "mode", "");
    let key = s_or(&b, "key", "");
    let (mode, refused) = check_mode(&mode, level(st), "ButtonClick");
    if !refused.is_empty() {
        return refuse("level", &refused, StatusCode::FORBIDDEN);
    }
    if !["新規", "修正", "削除"].contains(&mode.as_str()) {
        return refuse("mode", "参照モードでは実行できません。", StatusCode::UNPROCESSABLE_ENTITY);
    }
    let (base, server) = dirs(st);
    let mut form = try_r!(build_form(&conn, &setup, if mode != "新規" { "修正" } else { "新規" }, &key, "", None, &base, &server).map_err(bad));
    if mode == "新規" {
        if !key.is_empty() {
            form.key = key.clone();
        }
        let k = form.key.clone();
        for f in form.fields.iter_mut().filter(|f| f.is_key) {
            f.value = k.clone();
            f.original = k.clone();
        }
    }
    let empty = Map::new();
    let values = b.get("values").and_then(Value::as_object).filter(|_| truthy(b.get("values"))).unwrap_or(&empty);
    let originals = b.get("originals").and_then(Value::as_object).filter(|_| truthy(b.get("originals")));
    fields_from_payload(&mut form, values, originals);
    let mut seen: Option<Vec<String>> = None;
    if (mode == "修正" || mode == "削除") && truthy(b.get("originals")) {
        let o = originals.cloned().unwrap_or_default();
        let mut sv: Vec<String> = form.fields.iter().map(|f| o.get(&f.name).map(crate::pyval::str_of).unwrap_or_else(|| f.original.clone())).collect();
        let ki = key_index(&setup);
        if ki > 0 {
            sv[ki - 1] = key.clone();
        }
        seen = Some(sv);
    }
    let answer = match b.get("answer") {
        None | Some(Value::Null) => None,
        Some(v) => Some(truthy(Some(v))),
    };
    let user = crate::auth::current_session().map(|s| s.user_id).unwrap_or_else(crate::auth::network_id);
    let result = try_r!(execute(&conn, &setup, &mode, &mut form.fields, &user, &crate::auth::pc_name(), truthy(b.get("confirmed")), answer, seen.as_deref()).map_err(bad));
    let status = if result.ok || result.reason == "question" { StatusCode::OK } else if result.reason == "conflict" { StatusCode::CONFLICT } else { StatusCode::UNPROCESSABLE_ENTITY };
    if result.reason != "question" {
        let changes: Map<String, Value> = form.fields.iter().filter(|f| f.value != f.original).map(|f| (f.name.clone(), json!([f.original, f.value]))).collect();
        crate::trace::event("record.save", &result.message, if result.ok { "INFO" } else { "WARN" },
            Some(json!({"mode": mode, "key": form.key, "executed": result.executed, "reason": result.reason, "changes": changes, "fields_ng": result.fields_ng})), &[]);
    }
    (status, Json(json!({"ok": result.ok, "message": result.message, "reason": result.reason, "fields_ng": result.fields_ng, "values": result.values,
                         "reset_filters": result.reset_filters, "executed": result.executed, "key": form.key}))).into_response()
}

fn choices_inner(st: &AppState, hd: &HeaderMap, raw: &[u8]) -> Response {
    let (conn, setup) = try_r!(crate::list::open(st));
    let b = try_r!(body(hd, raw));
    let kind = s_or(&b, "kind", "");
    let multi = truthy(b.get("multi"));
    let read = |name: &str| read_table(&conn, name, "", "");
    let (name, cols, rows, value_col, link_col) = match kind.as_str() {
        "master" => {
            let name = s_or(&b, "name", "");
            if !table_exists(&conn, &name) {
                return refuse("master", &format!("マスタ [{name}] がありません。"), StatusCode::UNPROCESSABLE_ENTITY);
            }
            let (cols, rows) = try_r!(read(&name).map_err(|e| bad(oops(&e))));
            let fj = field_dic(&cols);
            let mut j = fj.get(&name).copied().unwrap_or(0);
            if s_or(&b, "parent", "MF1") == "MF2" {
                j = 2;
            }
            if j == 0 {
                j = if cols.len() >= 2 { 2 } else { 1 };
            }
            (name, cols, rows, j, 0)
        }
        "link" => {
            let ms = s_or(&b, "ms_join", "");
            let p: Vec<&str> = ms.split('/').collect();
            let name = p[0].to_string();
            if !table_exists(&conn, &name) {
                return refuse("master", &format!("マスタ [{name}] がありません。"), StatusCode::UNPROCESSABLE_ENTITY);
            }
            let (cols, rows) = try_r!(read(&name).map_err(|e| bad(oops(&e))));
            let fj = field_dic(&cols);
            let mut j = p.get(1).and_then(|x| fj.get(*x).copied()).unwrap_or(0);
            let k = p.get(2).and_then(|x| fj.get(*x).copied()).unwrap_or(0);
            if j == 0 {
                j = if cols.len() >= 2 { 2 } else { 1 };
            }
            (name, cols, rows, j, k)
        }
        "field" => {
            let list_sql = s_or(&b, "list_sql", "");
            let built;
            let sql = if list_sql.is_empty() {
                built = crate::sql_builder::build(&setup.conv_rows, &setup.general.main_table, "", &setup.general.init_filter, "", KEY_ITEM).sql;
                &built
            } else {
                &list_sql
            };
            let cols = crate::reports::run_query(&conn, sql).map(|x| x.0).unwrap_or_else(|_| setup.main_columns.clone());
            return Json(json!({"kind": kind, "items": cols})).into_response();
        }
        "folder" => {
            let (base, server) = dirs(st);
            let info = tag_info(&s_or(&b, "dsp_type", ""), &base, &server);
            return Json(json!({"kind": kind, "items": folder_files(&info.directory, &info.kind), "directory": info.directory.display().to_string()})).into_response();
        }
        _ => return refuse("kind", "未知の選択肢です。", StatusCode::UNPROCESSABLE_ENTITY),
    };
    Json(json!({"kind": kind, "name": name, "columns": cols, "rows": rows, "value_col": value_col, "link_col": link_col, "multi": multi})).into_response()
}

fn new_code_inner(st: &AppState, hd: &HeaderMap, raw: &[u8]) -> Response {
    let (conn, setup) = try_r!(crate::list::open(st));
    let b = try_r!(body(hd, raw));
    let d = match b.get("date") {
        None | Some(Value::Null) => None,
        Some(v) => cdate(&crate::pyval::str_of(v)),
    };
    let Some(d) = d else { return refuse("date", "日付が読めません。", StatusCode::UNPROCESSABLE_ENTITY) };
    let s = |k: &str| b.get(k).map(crate::pyval::str_of).unwrap_or_default();
    let code = try_r!(get_new_code(&conn, &setup.general.main_table, &s("field"), d, &s("current")).map_err(|e| bad(oops(&e))));
    Json(json!({"code": code})).into_response()
}

fn open_file_inner(hd: &HeaderMap, raw: &[u8]) -> Response {
    let b = try_r!(body(hd, raw));
    let dir = s_or(&b, "dir", "");
    let name = s_or(&b, "name", "");
    let kind = s_or(&b, "kind", "");
    let target = crate::local_paths::join(Path::new(&dir), &if kind.is_empty() { name } else { format!("{name}.{kind}") });
    if !target.is_file() {
        return refuse("open", "ファイル参照に失敗しました。アドレスを再チェックしてください。", StatusCode::UNPROCESSABLE_ENTITY);
    }
    if !cfg!(windows) {
        return refuse("open", &format!("この OS では開けません: {}", target.display()), StatusCode::UNPROCESSABLE_ENTITY);
    }
    if let Err(e) = crate::files::launch(&target) {
        return refuse("open", &format!("ファイル参照に失敗しました。アドレスを再チェックしてください。\n{e}"), StatusCode::UNPROCESSABLE_ENTITY);
    }
    Json(json!({"ok": true, "path": target.display().to_string()})).into_response()
}

fn icon_inner(st: &AppState, uri: &Uri) -> Response {
    let path = crate::web::query_get(uri.query(), "path").unwrap_or_default();
    let (base, server) = dirs(st);
    let resolved = crate::paths::py_resolve(Path::new(&path));
    let suf = crate::files::py_suffix(&crate::local_paths::name(&resolved)).to_lowercase();
    let allowed = [&server, &server, &base];
    let inside = allowed.iter().any(|a| resolved.display().to_string().starts_with(&crate::paths::py_resolve(a).display().to_string()));
    if ![".jpg", ".jpeg", ".png"].contains(&suf.as_str()) || !inside {
        return refuse("icon", "その場所の画像は出せません。", StatusCode::FORBIDDEN);
    }
    match std::fs::read(&resolved) {
        Ok(data) => {
            let mut r = Response::new(axum::body::Body::from(data));
            r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(if suf == ".png" { "image/png" } else { "image/jpeg" }));
            r
        }
        Err(_) => refuse("icon", "画像がありません。", StatusCode::NOT_FOUND),
    }
}

// ------------------------------------------------------------------
// 一覧の 1 マス(Python `cell_edit`)
// ------------------------------------------------------------------
const MSG_CELL_DONE: &str = "保存しました。";
const MSG_CELL_CONFLICT: &str = "他の端末が先にこのマスを変えていました。いまの値に置き換えたので、もう一度直してください。";
const MSG_NOT_LIST_COLUMN: &str = "この列は一覧で作った列(マスタ結合・追加表示)なので直せません。元の列を直してください。";

fn not_editable_why(f: &Field) -> String {
    let k = f.spec.kind;
    if f.is_key {
        return "管理番号は直せません。".into();
    }
    match k {
        "auto" => return "自動で入る項目です(登録者・更新日など)。".into(),
        "view" => return "表示だけの項目です。".into(),
        "form" => return "専用フォームの項目です。修正画面で直してください。".into(),
        "error" => return "入力形式の設定が正しくありません(ルール適用外)。".into(),
        _ => {}
    }
    if !f.spec.link_field.is_empty() {
        return "ほかの欄と連動する項目です。修正画面で直してください。".into();
    }
    if !["free", "numconv", "master", "calender", "num", "folder", "field"].contains(&k) {
        return "この形式は修正画面で直してください。".into();
    }
    String::new()
}

fn list_row(conn: &Connection, setup: &Setup, key: i64) -> Result<Option<Vec<String>>, Response> {
    let b = crate::sql_builder::build(&setup.conv_rows, &setup.general.main_table, &format!("[{KEY_ITEM}] = {key}"), "", "", KEY_ITEM);
    match crate::reports::run_query(conn, &b.sql) {
        Ok((_, rows)) => Ok(rows.into_iter().next()),
        Err(e) => Err(crate::web::server_error_typed("ListError", &e)),
    }
}

fn is_money(setup: &Setup, column: &str) -> bool {
    setup.conv_rows.iter().find(|r| r.item == column).map_or(false, |r| r.ind_type == "金額")
}

fn same(a: &str, b: &str, money: bool) -> bool {
    let (a, b) = (a.replace("\r\n", "\n"), b.replace("\r\n", "\n"));
    if a == b {
        return true;
    }
    money && (a.replace(',', "") == b.replace(',', "") || crate::vba::format_thousands(&a) == b)
}

fn money_value(v: &str) -> String {
    let plain = to_narrow(crate::pyval::strip(v)).replace(',', "");
    if !plain.is_empty() && is_numeric(&plain) { plain } else { v.to_string() }
}

/// Python `str(key).strip().lstrip("-").isdigit()`。
fn key_ok(key: &str) -> bool {
    is_digits(crate::pyval::strip(key).trim_start_matches('-'))
}

fn cell_inner(st: &AppState, hd: &HeaderMap, raw: &[u8]) -> Response {
    let (conn, setup) = try_r!(crate::list::open(st));
    let (_, refused) = check_mode("修正", level(st), "ButtonClick");
    if !refused.is_empty() {
        return refuse("level", &refused, StatusCode::FORBIDDEN);
    }
    let b = try_r!(body(hd, raw));
    let key = s_or(&b, "key", "");
    let column = s_or(&b, "column", "");
    let txt = |k: &str| match b.get(k) {
        None | Some(Value::Null) => String::new(),
        Some(v) => crate::pyval::str_of(v),
    };
    let (value, seen) = (txt("value"), txt("seen"));
    let user = crate::auth::current_session().map(|s| s.user_id).unwrap_or_else(crate::auth::network_id);
    let (base, server) = dirs(st);
    let done = |ok: bool, message: &str, reason: &str, row: Option<Vec<String>>, changed: Map<String, Value>| (ok, message.to_string(), reason.to_string(), row, changed);
    let r: (bool, String, String, Option<Vec<String>>, Map<String, Value>) = match (|| -> Result<_, Response> {
        if !key_ok(&key) {
            return Ok(done(false, MSG_NOT_SELECTED, "not_selected", None, Map::new()));
        }
        let kn: i64 = crate::pyval::parse_int(&key).and_then(|n| i64::try_from(n).ok()).unwrap_or(0);
        let specs = build_form(&conn, &setup, "新規", "", "", None, &base, &server).map_err(bad)?;
        let Some(sf) = specs.fields.iter().find(|f| f.name == column) else { return Ok(done(false, MSG_NOT_LIST_COLUMN, "not_editable", None, Map::new())) };
        let why = not_editable_why(sf);
        if !why.is_empty() {
            return Ok(done(false, &why, "not_editable", None, Map::new()));
        }
        let mut form = build_form(&conn, &setup, "修正", &key, "", None, &base, &server).map_err(bad)?;
        let Some(ti) = form.fields.iter().position(|f| f.name == column) else { return Ok(done(false, "その行はもうありません(ほかの端末が消しました)。", "gone", None, Map::new())) };
        if !form.fields.iter().any(|f| f.is_key && !f.original.is_empty()) {
            return Ok(done(false, "その行はもうありません(ほかの端末が消しました)。", "gone", None, Map::new()));
        }
        let money = is_money(&setup, &column);
        if !same(&form.fields[ti].original, &seen, money) {
            return Ok(done(false, MSG_CELL_CONFLICT, "conflict", list_row(&conn, &setup, kn)?, Map::new()));
        }
        let value = if money { money_value(&value) } else { value.clone() };
        form.fields[ti].value = value.clone();
        if same(&form.fields[ti].original, &value, false) {
            return Ok(done(true, "", "unchanged", list_row(&conn, &setup, kn)?, Map::new()));
        }
        let db_row: Vec<String> = form.fields.iter().map(|f| f.original.clone()).collect();
        let res = execute(&conn, &setup, "修正", &mut form.fields, &user, &crate::auth::pc_name(), true, Some(true), Some(&db_row)).map_err(bad)?;
        if !res.ok {
            let reason = if res.reason.is_empty() { "error".to_string() } else { res.reason.clone() };
            let row = if reason == "conflict" { list_row(&conn, &setup, kn)? } else { None };
            return Ok(done(false, if res.message.is_empty() { "保存できませんでした。" } else { &res.message }, &reason, row, Map::new()));
        }
        let changed: Map<String, Value> = form.fields.iter().filter(|f| f.value != f.original).map(|f| (f.name.clone(), json!(f.value))).collect();
        Ok(done(true, MSG_CELL_DONE, "", list_row(&conn, &setup, kn)?, changed))
    })() {
        Ok(x) => x,
        Err(resp) => return resp,
    };
    let (ok, message, reason, row, changed) = r;
    let status = if ok { StatusCode::OK } else if reason == "conflict" { StatusCode::CONFLICT } else { StatusCode::UNPROCESSABLE_ENTITY };
    if reason != "unchanged" {
        crate::trace::event("cell.save", &message, if ok { "INFO" } else { "WARN" },
            Some(json!({"key": b.get("key"), "column": b.get("column"), "before": b.get("seen"), "after": b.get("value"), "reason": reason, "changed": changed})), &[]);
    }
    let mtime = crate::shared::Shared::new(&st.settings, &st.conf).mtime();
    (status, Json(json!({"ok": ok, "message": message, "reason": reason, "row": row, "changed": changed, "db_mtime": mtime}))).into_response()
}

fn value_inner(st: &AppState, hd: &HeaderMap, raw: &[u8]) -> Response {
    let (conn, setup) = try_r!(crate::list::open(st));
    let b = try_r!(body(hd, raw));
    let key = s_or(&b, "key", "");
    let column = s_or(&b, "column", "");
    let gone = || refuse("gone", "その行はもうありません(ほかの端末が消しました)。", StatusCode::NOT_FOUND);
    if !key_ok(&key) {
        return gone();
    }
    let (base, server) = dirs(st);
    let form = try_r!(build_form(&conn, &setup, "修正", &key, "", None, &base, &server).map_err(bad));
    match form.fields.iter().find(|f| f.name == column) {
        Some(f) => Json(json!({"value": f.original})).into_response(),
        None => gone(),
    }
}

macro_rules! blocking {
    ($name:ident, $inner:ident) => {
        pub async fn $name(State(st): State<St>, headers: HeaderMap, b: Bytes) -> Response {
            crate::trace::blocking(move || $inner(&st, &headers, &b)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
        }
    };
}

blocking!(api_form, form_inner);
blocking!(api_execute, execute_inner);
blocking!(api_choices, choices_inner);
blocking!(api_new_code, new_code_inner);
blocking!(api_cell, cell_inner);
blocking!(api_value, value_inner);

pub async fn api_open_file(headers: HeaderMap, b: Bytes) -> Response {
    crate::trace::blocking(move || open_file_inner(&headers, &b)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

pub async fn api_icon(State(st): State<St>, uri: Uri) -> Response {
    crate::trace::blocking(move || icon_inner(&st, &uri)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

/// レコードの編集画面。
pub async fn page(State(st): State<St>, headers: HeaderMap, uri: Uri) -> Response {
    let q = uri.query();
    let base = crate::web::shell_context(&st, "list", &headers);
    let ctx = minijinja::context! {
        rec_mode => crate::web::query_get(q, "mode").unwrap_or_else(|| "参照".into()),
        rec_key => crate::web::query_get(q, "key").unwrap_or_default(),
        rec_click => crate::web::query_get(q, "click").unwrap_or_else(|| "ButtonClick".into()),
        ..base
    };
    crate::web::render(&st, "record.html", ctx)
}

/// `/master`・`/browse` は一覧へ(Python `redirect("/list")`)。
pub async fn to_list() -> Response {
    let mut r = (StatusCode::FOUND, "<!doctype html>\n<html lang=en>\n<title>Redirecting...</title>\n<h1>Redirecting...</h1>\n<p>You should be redirected automatically to the target URL: <a href=\"/list\">/list</a>. If not, click the link.\n").into_response();
    r.headers_mut().insert(header::LOCATION, HeaderValue::from_static("/list"));
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputs_like_python() {
        assert_eq!(parse_input("").kind, "free");
        assert_eq!(parse_input("/3").lines, 3);
        let s = parse_input("$CoinInputFm/a,b");
        assert_eq!((s.kind, s.form_name.as_str(), s.form_args.len()), ("form", "CoinInputFm", 2));
        assert_eq!(parse_input("#view#").kind, "view");
        assert_eq!(parse_input("#NEWUSER#").auto_tag, "#NEWUSER#");
        let c = parse_input("calender@過去/区分/f/x,y");
        assert_eq!((c.kind, c.date_limit.as_str(), c.link_field.as_str(), c.link_args.len()), ("calender", "過去", "区分", 2));
        let n = parse_input("数値1/0/10/x");
        assert_eq!((n.num_mode, n.num_min, n.num_max, n.num_step), (1, 0.0, 10.0, 1.0));
        assert!(parse_input("m区分マスタ").multi);
        assert_eq!(parse_input("ぜんぜん").kind, "error");
        assert_eq!(comp_str("a,b,c", "b,d"), ("d".to_string(), "a,c".to_string()));
    }
}
