//! かんたん設定と見えない文字(Python 版 `app/routes/easy.py`・`dbviewer/easy_setup.py`・`dbviewer/char_check.py`、
//! `simple_table.validate`・`save`)。
//! `/api/easy/try-place`(場所の決まりを本当に探して試す)は `files.rs`。

use crate::db::{column_names, decl_types, q, table_exists, table_names, text_of, user_tables, SETTING_SUFFIX};
use crate::list::{body_obj, open, refuse, str_or, truthy};
use crate::settings_file::SettingsFile;
use crate::simple::{ColumnSetting, INPUTS, MATCH_TEXT};
use crate::web::AppState;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use regex::Regex;
use rusqlite::Connection;
use serde_json::{json, Map, Value};
use std::sync::{Arc, LazyLock};

type St = Arc<AppState>;

pub const WRITE_LEVEL: i64 = crate::auth::EDIT_LEVEL;
pub const REFUSE_LEVEL: &str = "level";
const MSG_LEVEL: &str = "設定を保存するには 編集可 の権限が要ります(設定ファイルの「アクセス権限」に 権限 = 編集可 の行)。";
const EXAMPLES: usize = 5;
const KINDS_MAX: usize = 500;
const OPTIONS_MAX: usize = 200;
const OPTION_MAX: usize = 200;
const PLACE_MAX: usize = 500;
const PLACE_MARK: &str = "{値}";
const CLICKS: [(&str, &str); 4] = [("", "なし"), ("copy", "値をコピー"), ("open", "現物を開く(Excel・Word・PDF・URL)"), ("preview", "プレビュー(アプリの窓の中で見る)")];
const MATCHES: [(&str, &str); 2] = [("", "同じ名前"), (MATCH_TEXT, "文字列で探す(名前の中にこの文字があれば)")];

pub static URL_OK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^https?://[^\s]+\n?\z").unwrap());
pub static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9+.\-]*:").unwrap());
pub static DRIVE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z]:[\\/]|^\\\\").unwrap());
static ROW_MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([^{}]+)\}").unwrap());

struct EasyResult {
    ok: bool,
    message: String,
    reason: String,
    backup: String,
}

fn er(ok: bool, message: impl Into<String>, reason: &str) -> EasyResult {
    EasyResult { ok, message: message.into(), reason: reason.into(), backup: String::new() }
}

fn sf(st: &AppState) -> SettingsFile<'_> {
    SettingsFile::new(&st.settings, &st.conf)
}

fn has_settings(conn: &Connection, sf: &SettingsFile, table: &str) -> bool {
    crate::simple::raw(conn, sf, table).get("columns").map_or(false, |v| truthy(Some(v)))
}

fn vba_setting_tables(conn: &Connection) -> Vec<String> {
    table_names(conn).into_iter().filter(|n| n.ends_with(SETTING_SUFFIX)).collect()
}

fn values_of(conn: &Connection, table: &str, column: &str) -> (Vec<String>, usize) {
    let sql = format!("SELECT DISTINCT {c} FROM {t} WHERE {c} IS NOT NULL AND CAST({c} AS TEXT) <> '' ORDER BY 1 LIMIT {}", KINDS_MAX + 1, c = q(column), t = q(table));
    let Ok(mut st) = conn.prepare(&sql) else { return (vec![], 0) };
    let rows: Vec<String> = match st.query_map([], |r| r.get_ref(0).map(text_of)) {
        Ok(it) => match it.collect::<rusqlite::Result<Vec<_>>>() {
            Ok(v) => v,
            Err(_) => return (vec![], 0),
        },
        Err(_) => return (vec![], 0),
    };
    (rows.iter().take(EXAMPLES).cloned().collect(), rows.len())
}

/// 例に使う行: 空でない値がいちばん多い先頭のほうの行(Python `sample_row`)。
fn sample_row(conn: &Connection, table: &str) -> Map<String, Value> {
    let mut best = Map::new();
    if table.is_empty() {
        return best;
    }
    let Ok(mut st) = conn.prepare(&format!("SELECT * FROM {} LIMIT 50", q(table))) else { return best };
    let names: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
    let Ok(rows) = st.query_map([], |r| {
        let mut m = Map::new();
        for (i, n) in names.iter().enumerate() {
            m.insert(n.clone(), json!(crate::pyval::strip(&text_of(r.get_ref(i)?)).to_string()));
        }
        Ok(m)
    }) else { return best };
    let filled = |m: &Map<String, Value>| m.values().filter(|v| v.as_str().map_or(false, |s| !s.is_empty())).count();
    for row in rows.flatten() {
        if filled(&row) > filled(&best) {
            best = row;
        }
    }
    best
}

fn state(conn: &Connection, sf: &SettingsFile, st: &AppState, main_table: &str, level: i64, table: &str) -> Value {
    let mut tables = Vec::new();
    for name in user_tables(conn) {
        let n: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM {}", q(&name)), [], |r| r.get(0)).unwrap_or(-1);
        tables.push(json!({"name": name, "rows": n}));
    }
    let names: Vec<&str> = tables.iter().filter_map(|t| t["name"].as_str()).collect();
    let table = if names.contains(&table) { table.to_string() } else { main_table.to_string() };
    let types = decl_types(conn, &table);
    let columns: Vec<Value> = crate::simple::load(conn, sf, &table)
        .into_iter()
        .map(|c| {
            let (examples, kinds) = values_of(conn, &table, &c.name);
            let ty = types.iter().find(|(n, _)| *n == c.name).map(|(_, t)| t.clone()).unwrap_or_default();
            json!({"name": c.name, "type": ty, "show": c.show, "input": c.input, "step": c.step, "print": c.print, "click": c.click,
                   "place": c.place, "options": c.options, "match": c.r#match, "examples": examples, "kinds": kinds})
        })
        .collect();
    let vba = vba_setting_tables(conn);
    let db = crate::shared::Shared::new(&st.settings, &st.conf).db_path().display().to_string();
    let p = sf.path();
    json!({
        "db": db, "store": {"where": "file", "path": p.display().to_string(), "exists": p.is_file()}, "sample": sample_row(conn, &table),
        "tables": tables, "table": table, "columns": columns,
        "inputs": INPUTS.iter().map(|(k, l)| json!([k, l])).collect::<Vec<_>>(),
        "clicks": CLICKS.iter().map(|(k, l)| json!([k, l])).collect::<Vec<_>>(),
        "matches": MATCHES.iter().map(|(k, l)| json!([k, l])).collect::<Vec<_>>(),
        "level": level, "can_write": level >= WRITE_LEVEL, "has_id": table_exists(conn, crate::db::ID_TABLE),
        "vba_tables": vba,
        "from_vba": vba.contains(&format!("{table}{SETTING_SUFFIX}")) && !has_settings(conn, sf, &table),
    })
}

// ------------------------------------------------------------------
// 列の設定の確かめと保存(Python `simple_table.validate`・`save`)
// ------------------------------------------------------------------
/// ファイル名を比べる形(Python `name_key`)。
pub fn name_key(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    let t: String = name.nfkc().collect();
    let t: String = t.chars().map(|c| if ('\u{2010}'..='\u{2015}').contains(&c) || c == '\u{2212}' || c == '\u{ff0d}' { '-' } else { c }).filter(|c| !crate::pyval::is_space(*c)).collect();
    crate::vba::casefold(&t)
}

pub fn place_problem(place: &str) -> &'static str {
    if place.is_empty() || !place.contains('*') || URL_OK.is_match(place) {
        return "";
    }
    let parts: Vec<&str> = place.split(['\\', '/']).collect();
    if parts[..parts.len() - 1].iter().any(|s| s.contains('*')) {
        return "* はファイル名の所だけに書けます(フォルダの所には書けません。サブフォルダは自動で探します)。";
    }
    let last = parts[parts.len() - 1];
    let clue = ROW_MARK.replace_all(last, "").replace('*', "");
    if !ROW_MARK.is_match(last) && name_key(&clue).is_empty() {
        return "* だけでは探せません。番号などの手がかり({列名} か 文字)も書いてください。";
    }
    ""
}

pub fn row_marks(place: &str) -> Vec<String> {
    ROW_MARK.captures_iter(place).map(|c| c[1].to_string()).filter(|m| m != "値").collect()
}

fn has_ctrl(s: &str) -> bool {
    s.chars().any(|c| (c as u32) < 32)
}

/// Python `str.splitlines()`。
fn splitlines(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\r' => {
                if it.peek() == Some(&'\n') {
                    it.next();
                }
                out.push(std::mem::take(&mut cur));
            }
            '\n' | '\u{0b}' | '\u{0c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}' => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn validate(conn: &Connection, table: &str, rows: &[Map<String, Value>]) -> Result<Vec<ColumnSetting>, String> {
    let known = column_names(conn, table);
    let mut got: Vec<(String, ColumnSetting)> = Vec::new();
    for r in rows {
        let name = str_or(r, "name", "");
        if !known.contains(&name) {
            return Err(format!("[{table}] に無い列です: {name}"));
        }
        let inp = str_or(r, "input", "text");
        if !INPUTS.iter().any(|(k, _)| *k == inp) {
            return Err(format!("「{name}」の入力の種類が分かりません。"));
        }
        let step = crate::pyval::strip(&str_or(r, "step", "1")).to_string();
        if inp == "spin" {
            match crate::simple::number(&step) {
                Some(n) if n > 0.0 => {}
                _ => return Err(format!("「{name}」の刻みは 0 より大きい数にしてください。")),
            }
        }
        let click = str_or(r, "click", "");
        if !CLICKS.iter().any(|(k, _)| *k == click) {
            return Err(format!("「{name}」のクリックの種類が分かりません。"));
        }
        let opens = click == "open" || click == "preview";
        let place = if opens { crate::pyval::strip(&str_or(r, "place", "")).trim_matches('"').to_string() } else { String::new() };
        if !place.is_empty()
            && (place.chars().count() > PLACE_MAX || has_ctrl(&place) || (SCHEME.is_match(&place) && !DRIVE.is_match(&place) && !URL_OK.is_match(&place)))
        {
            return Err(format!("「{name}」の場所は、http:// か https:// で始まる URL か、ファイルの場所にしてください(マスの値を入れる所は {PLACE_MARK}。空なら値そのもの)。"));
        }
        let problem = place_problem(&place);
        if !problem.is_empty() {
            return Err(format!("「{name}」の場所: {problem}"));
        }
        if let Some(u) = row_marks(&place).into_iter().find(|m| !known.contains(m)) {
            return Err(format!("「{name}」の場所に書いた {{{u}}} という列は [{table}] にありません(同じ行のほかの列は {{列名}}、押したマスの値は {PLACE_MARK})。"));
        }
        let mut options: Vec<String> = Vec::new();
        if inp == "combo" {
            let raw: Vec<Value> = match r.get("options") {
                Some(v) if !truthy(Some(v)) => vec![],
                None => vec![],
                Some(Value::String(s)) => splitlines(s).into_iter().map(Value::String).collect(),
                Some(Value::Array(a)) => a.clone(),
                Some(_) => return Err(format!("「{name}」の選択肢の形が違います。")),
            };
            for o in raw {
                let o = crate::pyval::strip(&crate::pyval::str_of(&o)).to_string();
                if o.is_empty() || options.contains(&o) {
                    continue;
                }
                if o.chars().count() > OPTION_MAX || has_ctrl(&o) {
                    return Err(format!("「{name}」の選択肢が長すぎるか、使えない文字があります: {}", o.chars().take(30).collect::<String>()));
                }
                options.push(o);
            }
            if options.len() > OPTIONS_MAX {
                return Err(format!("「{name}」の選択肢は {OPTIONS_MAX} 個までにしてください。"));
            }
        }
        let m = if r.get("match") == Some(&json!(MATCH_TEXT)) && opens { MATCH_TEXT.to_string() } else { String::new() };
        let c = ColumnSetting {
            name: name.clone(),
            show: r.get("show").map_or(true, |v| truthy(Some(v))),
            input: inp,
            step: if step.is_empty() { "1".into() } else { step },
            print: r.get("print").map_or(true, |v| truthy(Some(v))),
            click,
            place,
            options,
            r#match: m,
        };
        match got.iter_mut().find(|(n, _)| *n == name) {
            Some(slot) => slot.1 = c,
            None => got.push((name, c)),
        }
    }
    if !got.is_empty() && !got.iter().any(|(_, c)| c.show) {
        return Err("表示する列を 1 つ以上選んでください。".into());
    }
    Ok(known.iter().map(|n| got.iter().find(|(g, _)| g == n).map(|(_, c)| c.clone()).unwrap_or_else(|| ColumnSetting::new(n))).collect())
}

fn save(conn: &Connection, sf: &SettingsFile, table: &str, settings: &[ColumnSetting], user: &str) -> Result<(), String> {
    let mut data = crate::simple::raw(conn, sf, table);
    let mut cols = match data.get("columns") {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    };
    for c in settings {
        cols.insert(c.name.clone(), c.to_json());
    }
    data.insert("columns".into(), Value::Object(cols));
    let Some(db) = crate::db::db_file(conn) else { return Err("見ている DB のファイルが分かりません。".into()) };
    sf.easy_write(&db, table, &crate::trace::py_json(&Value::Object(data)), user).map_err(|e| crate::simple::sql_err(&e))
}

fn save_columns(conn: &Connection, sf: &SettingsFile, table: &str, rows: &[Map<String, Value>], level: i64, user: &str) -> EasyResult {
    if level < WRITE_LEVEL {
        return er(false, MSG_LEVEL, REFUSE_LEVEL);
    }
    if !user_tables(conn).iter().any(|t| t == table) {
        return er(false, format!("[{table}] は設定できる表ではありません。"), "no_table");
    }
    let settings = match validate(conn, table, rows) {
        Ok(s) => s,
        Err(p) => return er(false, p, "bad_input"),
    };
    if let Err(e) = save(conn, sf, table, &settings, user) {
        crate::logging::error("easy_setup", &format!("列の設定を保存できません: {table}"));
        return er(false, format!("保存できませんでした: {e}"), "failed");
    }
    crate::logging::info("easy_setup", &format!("列の設定を保存: {table}({} 列)", settings.len()));
    let shown = settings.iter().filter(|s| s.show).count();
    er(true, format!("[{table}] の列の設定を保存しました(表示 {shown} / {} 列)。", settings.len()), "")
}

fn backup(st: &AppState, conn: &Connection, why: &str) -> std::io::Result<String> {
    let Some(path) = crate::db::db_file(conn) else { return Ok(String::new()) };
    if !path.is_file() {
        return Ok(String::new());
    }
    Ok(crate::admin::backup_copy(&st.conf, &path, why)?.display().to_string())
}

fn retire_vba(st: &AppState, conn: &Connection, sf: &SettingsFile, level: i64, user: &str) -> EasyResult {
    if level < WRITE_LEVEL {
        return er(false, MSG_LEVEL, REFUSE_LEVEL);
    }
    let vba = vba_setting_tables(conn);
    if vba.is_empty() {
        return er(false, "VBA 版の設定の表(_設定)はもうありません。", "no_table");
    }
    let saved = match backup(st, conn, "VBA 版の設定を消す前") {
        Ok(b) => b,
        Err(e) => return er(false, format!("書く前の控えを取れなかったので、やめました: {}", crate::admin::io_text(&e)), "failed"),
    };
    let users = user_tables(conn);
    let mut taken = Vec::new();
    let r = (|| -> Result<(), String> {
        for name in &vba {
            let base = &name[..name.len() - SETTING_SUFFIX.len()];
            if users.iter().any(|u| u == base) && !has_settings(conn, sf, base) {
                save(conn, sf, base, &crate::simple::load(conn, sf, base), user)?;
                taken.push(base.to_string());
            }
        }
        let sql = |s: &str| conn.execute_batch(s).map_err(|e| crate::simple::sql_err(&e));
        sql("BEGIN IMMEDIATE")?;
        for name in &vba {
            sql(&format!("DROP TABLE {}", q(name)))?;
        }
        sql("COMMIT")
    })();
    if let Err(e) = r {
        let _ = conn.execute_batch("ROLLBACK");
        crate::logging::error("easy_setup", "VBA 版の設定を消せません");
        let mut x = er(false, format!("消せませんでした: {e}"), "failed");
        x.backup = saved;
        return x;
    }
    crate::logging::info("easy_setup", &format!("VBA 版の設定を消しました: {}(取り込み: {})", crate::pyval::repr(&json!(vba)), crate::pyval::repr(&json!(taken))));
    let mut msg = format!("VBA 版の設定の表を消しました: {}。", vba.join("・"));
    if !taken.is_empty() {
        msg += &format!(" 入力の種類は かんたん設定 に取り込みました({})。", taken.join("・"));
    }
    let mut x = er(true, msg, "");
    x.backup = saved;
    x
}

// ------------------------------------------------------------------
// 見えない文字(Python `char_check`)
// ------------------------------------------------------------------
const MAX_FINDINGS: usize = 500;

/// 見えない文字か(Python `char_check.INVISIBLE` にある字)。
pub fn is_invisible(c: char) -> bool {
    invisible(c).is_some()
}

fn invisible(c: char) -> Option<&'static str> {
    Some(match c {
        '\u{a0}' => "NBSP",
        '\u{ad}' => "ソフトハイフン",
        '\u{200b}' => "ゼロ幅スペース",
        '\u{200c}' => "ゼロ幅非接合子",
        '\u{200d}' => "ゼロ幅接合子",
        '\u{2060}' => "ワードジョイナー",
        '\u{feff}' => "BOM",
        '\u{202f}' => "狭いNBSP",
        '\u{2028}' => "行区切り",
        '\u{2029}' => "段落区切り",
        _ => return None,
    })
}

fn char_name(c: char) -> String {
    if let Some(n) = invisible(c) {
        return n.into();
    }
    match c {
        ' ' => return "半角空白".into(),
        '\u{3000}' => return "全角空白".into(),
        '\t' => return "タブ".into(),
        '\r' => return "CR".into(),
        '\n' => return "改行".into(),
        _ => {}
    }
    let o = c as u32;
    if o < 32 || o == 0x7f {
        return format!("制御文字 U+{o:04X}");
    }
    if crate::pyval::is_space(c) {
        return format!("空白 U+{o:04X}");
    }
    String::new()
}

fn odd(c: char) -> bool {
    let o = c as u32;
    invisible(c).is_some() || (o < 32 && !"\t\r\n".contains(c)) || o == 0x7f
}

fn name_or_code(c: char) -> String {
    let n = char_name(c);
    if n.is_empty() { format!("U+{:04X}", c as u32) } else { n }
}

fn sorted_set(it: impl Iterator<Item = String>) -> Vec<String> {
    let mut v: Vec<String> = it.collect();
    v.sort();
    v.dedup();
    v
}

pub fn inspect_value(text: &str) -> Vec<String> {
    let mut kinds = Vec::new();
    let stripped = crate::pyval::strip(text);
    if stripped != text {
        let lead = &text[..text.len() - text.trim_start_matches(crate::pyval::is_space).len()];
        let trail = &text[text.trim_end_matches(crate::pyval::is_space).len()..];
        kinds.push(format!("前後に空白類({})", sorted_set(lead.chars().chain(trail.chars()).map(name_or_code)).join("・")));
    }
    let o = sorted_set(text.chars().filter(|c| odd(*c)).map(char_name));
    if !o.is_empty() {
        kinds.push(format!("見えない文字({})", o.join("・")));
    }
    if stripped.contains('\n') || stripped.contains('\r') {
        kinds.push("途中に改行".into());
    }
    if stripped.starts_with('\'') {
        kinds.push("先頭に '(Excel の名残かも)".into());
    }
    kinds
}

pub fn show(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let lead = n - text.trim_start_matches(crate::pyval::is_space).chars().count();
    let trail = text.trim_end_matches(crate::pyval::is_space).chars().count();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let name = char_name(c);
        if odd(c) || (!name.is_empty() && (i < lead || i >= trail)) || c == '\r' || c == '\n' {
            out += &format!("⟨{}⟩", if name.is_empty() { format!("U+{:04X}", c as u32) } else { name });
        } else {
            out.push(c);
        }
    }
    out
}

fn text_values(conn: &Connection, table: &str) -> rusqlite::Result<(Vec<String>, Vec<(i64, String, Vec<Option<String>>)>)> {
    let cols = column_names(conn, table);
    let sel = cols.iter().map(|c| q(c)).collect::<Vec<_>>().join(", ");
    let mut st = conn.prepare(&format!("SELECT rowid, {sel} FROM {}", q(table)))?;
    let n = cols.len();
    let rows = st.query_map([], |r| {
        let rowid: i64 = r.get(0)?;
        let head = crate::pyval::sql_str(r.get_ref(1)?);
        let head = if matches!(r.get_ref(1)?, rusqlite::types::ValueRef::Null) { String::new() } else { head };
        let mut vals = Vec::with_capacity(n);
        for i in 0..n {
            vals.push(match r.get_ref(i + 1)? {
                rusqlite::types::ValueRef::Text(t) => Some(String::from_utf8_lossy(t).into_owned()),
                _ => None,
            });
        }
        Ok((rowid, head, vals))
    })?;
    Ok((cols, rows.collect::<rusqlite::Result<Vec<_>>>()?))
}

fn check_table(conn: &Connection, table: &str) -> Result<Value, String> {
    if !table_exists(conn, table) {
        return Err(format!("表 [{table}] がありません。"));
    }
    let (cols, rows) = text_values(conn, table).map_err(|e| format!("SQL: {}", crate::simple::sql_err(&e)))?;
    let mut findings = Vec::new();
    let mut by_col = Map::new();
    let mut by_kind = Map::new();
    let mut total = 0usize;
    let bump = |m: &mut Map<String, Value>, k: &str| {
        let n = m.get(k).and_then(Value::as_i64).unwrap_or(0) + 1;
        m.insert(k.to_string(), json!(n));
    };
    for (rowid, head, vals) in &rows {
        for (col, v) in cols.iter().zip(vals) {
            let Some(v) = v.as_ref().filter(|v| !v.is_empty()) else { continue };
            let kinds = inspect_value(v);
            if kinds.is_empty() {
                continue;
            }
            total += 1;
            bump(&mut by_col, col);
            for k in &kinds {
                bump(&mut by_kind, k.split('(').next().unwrap_or(""));
            }
            if findings.len() < MAX_FINDINGS {
                findings.push(json!({"rowid": rowid, "head": head, "column": col, "value": v, "shown": show(v), "kinds": kinds}));
            }
        }
    }
    let count: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM {}", q(table)), [], |r| r.get(0)).unwrap_or(0);
    Ok(json!({"table": table, "head": cols.first().cloned().unwrap_or_default(), "total": total, "truncated": total > findings.len(),
              "findings": findings, "by_column": by_col, "by_kind": by_kind, "rows": count}))
    .map(|mut v: Value| {
        // Python と同じ項目の順(findings は total の次)
        let m = v.as_object_mut().unwrap();
        let mut out = Map::new();
        for k in ["table", "head", "total", "findings", "truncated", "by_column", "by_kind", "rows"] {
            out.insert(k.into(), m.remove(k).unwrap());
        }
        Value::Object(out)
    })
}

pub fn clean(text: &str, apostrophe: bool) -> String {
    let t: String = text.chars().filter(|c| !odd(*c)).collect();
    let mut t = crate::pyval::strip(&t).to_string();
    if apostrophe && t.starts_with('\'') {
        t = crate::pyval::strip(&t[1..]).to_string();
    }
    t
}

fn clean_table(st: &AppState, conn: &Connection, table: &str, apostrophe: bool) -> Result<Result<Value, String>, String> {
    if !table_exists(conn, table) {
        return Ok(Err(format!("表 [{table}] がありません。")));
    }
    let (cols, rows) = text_values(conn, table).map_err(|e| crate::simple::sql_err(&e))?;
    let mut todo: Vec<(i64, String, String, String)> = Vec::new();
    for (rowid, _, vals) in &rows {
        for (col, v) in cols.iter().zip(vals) {
            if let Some(v) = v.as_ref().filter(|v| !v.is_empty()) {
                let new = clean(v, apostrophe);
                if &new != v {
                    todo.push((*rowid, col.clone(), v.clone(), new));
                }
            }
        }
    }
    if todo.is_empty() {
        return Ok(Ok(json!({"ok": true, "changed": 0, "backup": "", "message": "取り除くものはありませんでした。"})));
    }
    let saved = backup(st, conn, &format!("見えない文字を取り除く前_{table}")).map_err(|e| format!("OSError: {}", crate::admin::io_text(&e)))?;
    if saved.is_empty() {
        return Ok(Ok(json!({"ok": false, "changed": 0, "backup": "", "message": "DB の控えを取れなかったので、書き換えていません。"})));
    }
    let r = (|| -> rusqlite::Result<()> {
        conn.execute_batch("SAVEPOINT char_clean")?;
        for (rowid, col, old, new) in &todo {
            let v: Option<&str> = if new.is_empty() { None } else { Some(new) };
            conn.execute(&format!("UPDATE {t} SET {c} = ? WHERE rowid = ? AND {c} = ?", t = q(table), c = q(col)), rusqlite::params![v, rowid, old])?;
        }
        conn.execute_batch("RELEASE char_clean")
    })();
    if let Err(e) = r {
        let _ = conn.execute_batch("ROLLBACK TO char_clean; RELEASE char_clean");
        return Ok(Ok(json!({"ok": false, "changed": 0, "backup": saved, "message": format!("書き換えられませんでした(何も変えていません): {}", crate::simple::sql_err(&e))})));
    }
    let changed_cols = sorted_set(todo.iter().map(|t| t.1.clone()));
    Ok(Ok(json!({"ok": true, "changed": todo.len(), "backup": saved,
        "message": format!("[{table}] の {} 個の値から見えない文字・前後の空白を取り除きました(列: {})。書く前の控え: {saved}", todo.len(), changed_cols.join("・"))})))
}

// ------------------------------------------------------------------
// 道
// ------------------------------------------------------------------
macro_rules! blocking {
    ($name:ident, $inner:ident) => {
        pub async fn $name(State(st): State<St>, headers: HeaderMap, b: Bytes) -> Response {
            crate::trace::blocking(move || $inner(&st, &headers, &b)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
        }
    };
}

blocking!(api_state, route_state);
blocking!(api_columns, route_columns);
blocking!(api_retire, route_retire);
blocking!(api_char_check, route_char_check);
blocking!(api_char_clean, route_char_clean);
blocking!(api_values, route_values);

macro_rules! try_r {
    ($e:expr) => {
        match $e {
            Ok(x) => x,
            Err(r) => return r,
        }
    };
}

fn body(h: &HeaderMap, b: &[u8]) -> Result<Map<String, Value>, Response> {
    body_obj(h, b).map_err(|e| crate::web::server_error(&e))
}

fn level(st: &AppState) -> i64 {
    crate::auth::Auth::new(&st.settings, &st.conf).level()
}

fn user(st: &AppState) -> String {
    let _ = st;
    crate::auth::current_session().map(|s| s.user_id).unwrap_or_default()
}

fn reply(r: EasyResult, event: &str, data: Vec<(&str, Value)>) -> Response {
    let mut d: Map<String, Value> = data.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    d.insert("reason".into(), json!(r.reason));
    d.insert("backup".into(), json!(r.backup));
    crate::trace::event(event, &r.message, if r.ok { "INFO" } else { "WARN" }, Some(Value::Object(d)), &[]);
    let status = if r.ok { StatusCode::OK } else if r.reason == REFUSE_LEVEL { StatusCode::FORBIDDEN } else { StatusCode::UNPROCESSABLE_ENTITY };
    (status, Json(json!({"ok": r.ok, "message": r.message, "reason": r.reason, "backup": r.backup, "level": 0}))).into_response()
}

fn route_state(st: &AppState, h: &HeaderMap, b: &[u8]) -> Response {
    let (conn, setup) = try_r!(open(st));
    let b = try_r!(body(h, b));
    let table = str_or(&b, "table", "");
    Json(state(&conn, &sf(st), st, &setup.general.main_table, level(st), &table)).into_response()
}

fn route_columns(st: &AppState, h: &HeaderMap, b: &[u8]) -> Response {
    let (conn, _setup) = try_r!(open(st));
    let b = try_r!(body(h, b));
    let rows: Vec<Map<String, Value>> = match b.get("rows") {
        v if !truthy(v) => vec![],
        Some(Value::Array(a)) if a.iter().all(Value::is_object) => a.iter().map(|r| r.as_object().unwrap().clone()).collect(),
        _ => return refuse("bad_rows", "送られた列の設定が読めません。", StatusCode::UNPROCESSABLE_ENTITY),
    };
    let table = str_or(&b, "table", "");
    let r = save_columns(&conn, &sf(st), &table, &rows, level(st), &user(st));
    reply(r, "easy.columns", vec![("table", json!(table)), ("count", json!(rows.len()))])
}

fn route_retire(st: &AppState, _h: &HeaderMap, _b: &[u8]) -> Response {
    let (conn, _setup) = try_r!(open(st));
    let r = retire_vba(st, &conn, &sf(st), level(st), &user(st));
    reply(r, "easy.retire_vba", vec![])
}

fn route_char_check(st: &AppState, h: &HeaderMap, b: &[u8]) -> Response {
    let (conn, _setup) = try_r!(open(st));
    let b = try_r!(body(h, b));
    match check_table(&conn, &str_or(&b, "table", "")) {
        Ok(v) => Json(v).into_response(),
        Err(e) if e.starts_with("SQL: ") => crate::web::server_error(&e[5..]),
        Err(e) => refuse("bad_input", &e, StatusCode::UNPROCESSABLE_ENTITY),
    }
}

fn route_char_clean(st: &AppState, h: &HeaderMap, b: &[u8]) -> Response {
    let (conn, _setup) = try_r!(open(st));
    if level(st) < WRITE_LEVEL {
        return refuse(REFUSE_LEVEL, "取り除くのは 編集可 の人だけです。", StatusCode::FORBIDDEN);
    }
    let b = try_r!(body(h, b));
    let table = str_or(&b, "table", "");
    let out = match clean_table(st, &conn, &table, truthy(b.get("apostrophe"))) {
        Err(e) => return crate::web::server_error(&e),
        Ok(Err(e)) => return refuse("bad_input", &e, StatusCode::UNPROCESSABLE_ENTITY),
        Ok(Ok(v)) => v,
    };
    let ok = out["ok"] == json!(true);
    crate::trace::event("char.clean", out["message"].as_str().unwrap_or(""), if ok { "INFO" } else { "WARN" },
        Some(json!({"table": table, "changed": out["changed"], "backup": out["backup"], "by": user(st)})), &[]);
    (if ok { StatusCode::OK } else { StatusCode::CONFLICT }, Json(out)).into_response()
}

fn route_values(st: &AppState, h: &HeaderMap, b: &[u8]) -> Response {
    let (conn, _setup) = try_r!(open(st));
    let b = try_r!(body(h, b));
    let (table, column) = (str_or(&b, "table", ""), str_or(&b, "column", ""));
    if !table_exists(&conn, &table) || !column_names(&conn, &table).contains(&column) {
        return refuse("bad_input", "その表・列がありません。", StatusCode::UNPROCESSABLE_ENTITY);
    }
    Json(json!({"values": crate::simple::choices(&conn, &table, &column)})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_and_show_like_python() {
        assert_eq!(inspect_value("\u{feff}10-12-2\u{a0}"), vec!["前後に空白類(NBSP)", "見えない文字(BOM・NBSP)"]);
        assert_eq!(show("\u{feff}10-12-2\u{a0}"), "⟨BOM⟩10-12-2⟨NBSP⟩");
        assert_eq!(inspect_value(" 'a\nb "), vec!["前後に空白類(半角空白)", "途中に改行", "先頭に '(Excel の名残かも)"]);
        assert_eq!(clean(" 'a\u{200b}b ", true), "ab");
        assert!(inspect_value("普通").is_empty());
    }

    #[test]
    fn place_rules() {
        assert_eq!(place_problem(r"\\srv\*\{値}.pdf"), "* はファイル名の所だけに書けます(フォルダの所には書けません。サブフォルダは自動で探します)。");
        assert_eq!(place_problem(r"C:\a\*"), "* だけでは探せません。番号などの手がかり({列名} か 文字)も書いてください。");
        assert_eq!(place_problem(r"C:\a\{番号}*"), "");
        assert_eq!(row_marks("{値}_{番号}"), vec!["番号"]);
        assert_eq!(splitlines("a\r\nb\n\nc"), vec!["a", "b", "", "c"]);
    }
}
