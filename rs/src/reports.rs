//! 帳票(Python 版 `dbviewer/reports/`・`app/routes/report.py` の `/api/report/run`)。
//!
//! 全般設定「帳票」は `フォルダ/原紙ファイル/原紙シート名/プロシージャ名[/引数]`。使うのはプロシージャ名と引数だけ。
//! Excel の原紙は使わず、印刷用の画面(A4・余白 6mm)で出す。
//!     REPORT       … 作業標準管理の一覧帳票(VBA 実出力と照合済み。空行・小計・Total・GrandTotal・罫線)
//!     SUITOUREPORT … 仮払出納帳 / DAITYOREPORT … ISO 文書台帳 / GIKAKUREPORT … 技革保管リスト(中身は空)

use crate::files::h;
use crate::list::{body_obj, open, refuse};
use crate::printing::{py_float, round3, render_html, PageSetup, PORTRAIT, SAFE_MARGIN_MM};
use crate::vba::{cdate, number_text, val};
use crate::web::AppState;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Datelike;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

type St = Arc<AppState>;

pub const NAMES: [&str; 4] = ["REPORT", "SUITOUREPORT", "DAITYOREPORT", "GIKAKUREPORT"];
const MSG_BAD_SETTING: &str = "正しくデータが設定されていません。";
const KEY_ITEM: &str = "管理番号";

#[derive(Clone, Default)]
pub struct Cell {
    pub value: String,
    pub number: bool,
}

fn cell(v: &str) -> Cell {
    Cell { value: v.into(), number: false }
}

fn num_cell(v: String) -> Cell {
    Cell { value: v, number: true }
}

#[derive(Clone)]
pub struct Row {
    pub cells: Vec<Cell>,
    pub kind: &'static str,
    pub border_all: bool,
    pub bottom_double: bool,
    pub bottom_thin: bool,
}

fn row_of(cells: Vec<Cell>, kind: &'static str) -> Row {
    Row { cells, kind, border_all: false, bottom_double: false, bottom_thin: false }
}

#[derive(Default)]
pub struct Grid {
    pub rows: Vec<Row>,
}

impl Grid {
    pub fn width(&self) -> usize {
        self.rows.iter().map(|r| r.cells.len()).max().unwrap_or(0)
    }
}

/// Python の `float(str(text).strip())` が通り、空でない。
fn is_number(text: &str) -> bool {
    let s = crate::pyval::strip(text);
    !s.is_empty() && crate::pyval::parse_float(s).is_some()
}

// ------------------------------------------------------------------
// REPORT(作業標準管理)
// ------------------------------------------------------------------
const COLUMNS: [&str; 13] = ["作業名", "作業NO", "Ⅰ", "Ⅱ", "Ⅲ", "Ⅳ", "RA", "PC化", "危険度分類ランク", "廃止", "文書番号", "更新者", "更新日"];
const SUM_COLS: [usize; 4] = [3, 4, 5, 6];
const WIDTH_COLS: usize = 13;

fn prefix(no: &str) -> &str {
    no.split('-').next().unwrap_or("")
}

fn blank(n: usize) -> Row {
    row_of(vec![Cell::default(); n], "blank")
}

pub fn sagyo(table: &[Vec<String>]) -> Grid {
    // 1. 13 列を名前で選ぶ
    let header = table.first().cloned().unwrap_or_default();
    let idx: Vec<Option<usize>> = COLUMNS.iter().map(|c| header.iter().position(|h| h == c)).collect();
    let mut rows = vec![row_of(COLUMNS.iter().map(|c| cell(c)).collect(), "header")];
    for r in table.iter().skip(1) {
        let cells = idx.iter().enumerate().map(|(j, i)| {
            let v = i.and_then(|i| r.get(i)).cloned().unwrap_or_default();
            let number = SUM_COLS.contains(&(j + 1)) && is_number(&v);
            Cell { value: v, number }
        }).collect();
        rows.push(row_of(cells, "data"));
    }
    // 3. 作業NO の頭が変わったら空行(下から上へ、行 3 以上)
    let mut i = rows.len();
    while i >= 3 {
        if prefix(&rows[i - 1].cells[1].value) != prefix(&rows[i - 2].cells[1].value) {
            rows.insert(i - 1, blank(WIDTH_COLS));
        }
        i -= 1;
    }
    let last_row = rows.len();
    rows.push(blank(WIDTH_COLS));
    let mut total = row_of(vec![Cell::default(); WIDTH_COLS + 1], "total");
    // 4. Total
    total.cells[0] = cell("Total");
    let mut grand = 0.0;
    for a in SUM_COLS {
        let mut s = 0.0;
        for r in rows.iter().take(last_row).filter(|r| r.kind == "data") {
            s += val(&r.cells[a - 1].value);
        }
        total.cells[a - 1] = num_cell(number_text(s));
        grand += s;
    }
    total.cells[12] = cell("GrandTotal");
    total.cells[13] = num_cell(number_text(grand));
    rows.push(total);
    // 5. 小計(1〜LastRow+1 を上から。空欄の行に書く)
    for a in SUM_COLS {
        let mut sub = 0.0;
        for k in 0..=last_row {
            if !rows[k].cells[a - 1].value.is_empty() {
                sub += val(&rows[k].cells[a - 1].value);
                rows[k].border_all = true;
            } else {
                rows[k].cells[0] = cell("小計");
                rows[k].cells[a - 1] = num_cell(number_text(sub));
                rows[k].kind = "subtotal";
                if k >= 1 {
                    rows[k - 1].bottom_double = true;
                }
                rows[k].bottom_thin = true;
                sub = 0.0;
            }
        }
    }
    Grid { rows }
}

// ------------------------------------------------------------------
// ほかのシステムの帳票(Python `others`。実データが無いので未検証のまま、VBA のセル配置を写す)
// ------------------------------------------------------------------
fn grid_from(cells: &HashMap<(usize, usize), Cell>, borders: &[usize]) -> Grid {
    let max_r = cells.keys().map(|k| k.0).max().unwrap_or(1);
    let max_c = cells.keys().map(|k| k.1).max().unwrap_or(1);
    let rows = (1..=max_r).map(|r| {
        let mut row = row_of((1..=max_c).map(|c| cells.get(&(r, c)).cloned().unwrap_or_default()).collect(), "data");
        row.border_all = borders.contains(&r);
        row
    }).collect();
    Grid { rows }
}

fn fj(header: &[String], name: &str) -> usize {
    header.iter().position(|h| h == name).map(|i| i + 1).unwrap_or(0)
}

/// VBA `ModeValue`(最頻値。同数なら並べ替え後の先のもの)。
pub fn mode_value(values: &[String]) -> String {
    if values.is_empty() {
        return String::new();
    }
    let mut v = values.to_vec();
    v.sort();
    let (mut best, mut best_n, mut cnt) = (v[0].clone(), 0usize, 1usize);
    for i in 0..v.len() - 1 {
        if v[i] == v[i + 1] {
            cnt += 1;
        } else {
            if cnt > best_n {
                best_n = cnt;
                best = v[i].clone();
            }
            cnt = 1;
        }
    }
    if cnt > best_n {
        best = v[v.len() - 1].clone();
    }
    best
}

fn num_like(text: &str) -> bool {
    !crate::pyval::strip(text).is_empty() && crate::pyval::parse_float(&text.replace(',', "")).is_some()
}

fn at(r: &[String], j: usize) -> String {
    if j == 0 { String::new() } else { r.get(j - 1).cloned().unwrap_or_default() }
}

pub fn suitou(table: &[Vec<String>]) -> Grid {
    let header = table.first().cloned().unwrap_or_default();
    let f: Vec<usize> = ["日付", "使用内容", "差", "残高", "担当者", "整理番号"].iter().map(|n| fj(&header, n)).collect();
    let sj = [0usize, 1, 4, 10, 13, 17, 19];
    let mut cells: HashMap<(usize, usize), Cell> = HashMap::new();
    let (mut months, mut yms) = (Vec::new(), Vec::new());
    let data: &[Vec<String>] = if table.is_empty() { &[] } else { &table[1..] };
    let mut n = 0;
    for (i, r) in data.iter().enumerate() {
        let i = i + 1;
        n += 1;
        for j in 1..=6 {
            let v = at(r, f[j - 1]);
            let number = (j == 3 || j == 4) && num_like(&v);
            cells.insert((i + 6, sj[j]), Cell { value: v, number });
        }
        if let Some(d) = cdate(&at(r, f[0])) {
            months.push(d.month().to_string());
            let y = d.format("%Y").to_string();
            yms.push(format!("{}{:02}01", y.chars().skip(2).collect::<String>(), d.month()));
        }
    }
    cells.insert((3, 1), cell(&mode_value(&months)));
    cells.insert((4, 10), cell(&mode_value(&yms)));
    let mut k = 6 + n + 1;
    cells.insert((k, sj[1]), cell("合計"));
    let mut s = 0.0;
    if f[2] != 0 {
        for r in data {
            s += val(&at(r, f[2]));
        }
    }
    cells.insert((k, sj[3]), num_cell(number_text(s)));
    cells.insert((k, sj[4]), num_cell(if f[3] != 0 { data.last().map(|r| at(r, f[3])).unwrap_or_default() } else { String::new() }));
    k += 1;
    let coins = [10000.0, 5000.0, 1000.0, 500.0, 100.0, 50.0, 10.0, 5.0, 1.0];
    cells.insert((1 + k, 1), cell("金種"));
    for (i, c) in coins.iter().enumerate() {
        cells.insert((2 + i + k, 1), num_cell(format!("{}", *c as i64)));
    }
    cells.insert((11 + k, 1), cell("合計金額"));
    let kj = fj(&header, "金種増減");
    let mut sums = [0.0f64; 10];
    for r in data {
        let s = at(r, kj);
        if s.contains(',') {
            let parts: Vec<&str> = s.split(',').collect();
            for (j, sum) in sums.iter_mut().enumerate().skip(1) {
                *sum += if j < parts.len() { val(parts[j]) } else { 0.0 };
            }
        }
    }
    for i in 2..=10 {
        cells.insert((i + k, 4), num_cell(number_text(sums[i - 1])));
    }
    let mut total = 0.0;
    for i in 1..=9 {
        let t = sums[i] * coins[i - 1];
        total += t;
        cells.insert((k + i + 1, 10), num_cell(number_text(t)));
    }
    cells.insert((1 + k, 4), cell("枚数"));
    cells.insert((11 + k, 4), cell("-"));
    cells.insert((1 + k, 10), cell("金額"));
    cells.insert((11 + k, 10), num_cell(number_text(total)));
    let borders: Vec<usize> = (6..6 + data.len() + 2).collect();
    grid_from(&cells, &borders)
}

pub fn daityo(table: &[Vec<String>], args: &[String]) -> Grid {
    let rev_index = if args.len() > 4 { val(&args[4]).trunc() as i64 } else { 10 };
    let header = table.first().cloned().unwrap_or_default();
    let mut names: Vec<String> = ["文書番号", "最新版", "規定名称", "使用フラグ", "制定日"].iter().map(|s| s.to_string()).collect();
    names.extend((1..=30).map(|i| format!("R{i}")));
    let f: Vec<usize> = names.iter().map(|n| fj(&header, n)).collect();
    let mut cells: HashMap<(usize, usize), Cell> = HashMap::new();
    for (j, name) in names.iter().enumerate() {
        cells.insert((2, j + 1), cell(name));
    }
    for (i, r) in table.iter().skip(1).enumerate() {
        for j in 1..=35 {
            cells.insert((i + 3, j), cell(&at(r, f[j - 1])));
        }
    }
    let mut g = grid_from(&cells, &[]);
    // 印刷範囲は 5 + RevCntIndex 列まで(Python の del cells[width:]。負なら後ろから)
    let width = 5 + rev_index;
    for row in &mut g.rows {
        let len = row.cells.len() as i64;
        let start = if width >= 0 { width.min(len) } else { (len + width).max(0) };
        row.cells.truncate(start as usize);
    }
    g
}

/// 帳票の登録簿(VBA `Application.Run(reportArr(3), ...)` の代わり)。
fn build(proc_name: &str, table: &[Vec<String>], args: &[String]) -> Grid {
    match proc_name {
        "REPORT" => sagyo(table),
        "SUITOUREPORT" => suitou(table),
        "DAITYOREPORT" => daityo(table, args),
        _ => Grid::default(), // GIKAKUREPORT: VBA は中身が空
    }
}

// ------------------------------------------------------------------
// 印刷用 HTML(Python `render.to_html`)
// ------------------------------------------------------------------
const MIN_WIDTH: f64 = 10.25;
const MAX_WIDTH: f64 = 60.0;
const MM_PER_WIDTH: f64 = 1.9;

fn column_widths(g: &Grid) -> Vec<f64> {
    let w = g.width().max(13);
    let mut out = vec![MIN_WIDTH; w];
    for row in &g.rows {
        for (j, c) in row.cells.iter().enumerate() {
            let mut length = 0.0;
            for ch in c.value.chars() {
                length += if ch as u32 > 0x7F { 2.0 } else { 1.1 };
            }
            out[j] = out[j].max(MAX_WIDTH.min(length + 2.0));
        }
    }
    out
}

pub fn to_html(g: &Grid, title: &str) -> String {
    let setup = PageSetup { paper: "A4", orientation: PORTRAIT, margin_mm: SAFE_MARGIN_MM, extra_css: crate::printing::REPORT_CSS.replace("@@SIZE@@", "10") };
    let widths = column_widths(g);
    let total: f64 = widths.iter().sum::<f64>() * MM_PER_WIDTH;
    let printable = setup.paper_size_mm().0 - 2.0 * setup.effective_margin_mm();
    let zoom = if total <= printable { 1.0 } else { round3(printable / total) };
    let mut parts = vec![if zoom < 1.0 { format!("<table class=\"rep\" style=\"zoom:{}\">", py_float(zoom)) } else { "<table class=\"rep\">".to_string() }];
    parts.push(format!("<colgroup>{}</colgroup>", widths.iter().map(|w| format!("<col style=\"width:{:.1}mm\">", w * MM_PER_WIDTH)).collect::<String>()));
    for row in &g.rows {
        let cls: Vec<&str> = [("all", row.border_all), ("dbl", row.bottom_double), ("thin", row.bottom_thin)].iter().filter(|x| x.1).map(|x| x.0).collect();
        parts.push(format!("<tr class=\"{}\">", cls.join(" ")));
        let mut cells = row.cells.clone();
        if !cells.is_empty() {
            while cells.len() < 13 {
                cells.push(Cell::default());
            }
        }
        for c in cells.iter().take(14) {
            parts.push(format!("<td class=\"{}\">{}</td>", if c.number { "n" } else { "" }, h(&c.value)));
        }
        parts.push("</tr>".into());
    }
    parts.push("</table>".into());
    render_html(title, &setup, &[parts.concat()])
}

// ------------------------------------------------------------------
// 道
// ------------------------------------------------------------------
/// 一覧の全行(Python `records.full_list`: VBA の CODESQL をそのまま通す)。
fn full_list(conn: &Connection, setup: &crate::setup::Setup) -> Result<(Vec<String>, Vec<Vec<String>>), String> {
    let built = crate::sql_builder::build(&setup.conv_rows, &setup.general.main_table, "", &setup.general.init_filter, "", KEY_ITEM);
    run_query(conn, &built.sql)
}

/// SQL を流して (列名, 全行) を文字列で返す(VBA `DBconnection.init`)。
pub fn run_query(conn: &Connection, sql: &str) -> Result<(Vec<String>, Vec<Vec<String>>), String> {
    let fail = |e: rusqlite::Error| format!("エラーが発生しました。\n下記SQL文内で指定するﾌｨｰﾙﾄﾞ名が、マスタに存在しない可能性があります。\n\n{sql}\n({})", crate::simple::sql_err(&e));
    let mut st = conn.prepare(sql).map_err(fail)?;
    let columns: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
    let n = columns.len();
    let mut rows_out = Vec::new();
    let mut rows = st.query([]).map_err(fail)?;
    while let Some(r) = rows.next().map_err(fail)? {
        let mut v = Vec::with_capacity(n);
        for i in 0..n {
            v.push(crate::db::text_of(r.get_ref(i).map_err(fail)?));
        }
        rows_out.push(v);
    }
    Ok((columns, rows_out))
}

fn rowids_to_keys(conn: &Connection, table: &str, rowids: &[Value]) -> Vec<String> {
    let ids: Vec<i64> = rowids.iter().filter_map(|r| match r {
        Value::Bool(b) => Some(*b as i64),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
        Value::String(s) => crate::pyval::parse_int(s).and_then(|n| i64::try_from(n).ok()),
        _ => None,
    }).collect();
    let mut found: HashMap<i64, String> = HashMap::new();
    for part in ids.chunks(500) {
        let sql = format!("SELECT rowid, {} FROM {} WHERE rowid IN ({})", crate::db::q(KEY_ITEM), crate::db::q(table), part.iter().map(|_| "?").collect::<Vec<_>>().join(","));
        if let Ok(mut st) = conn.prepare(&sql) {
            if let Ok(mut rows) = st.query(rusqlite::params_from_iter(part.iter())) {
                while let Ok(Some(r)) = rows.next() {
                    if let (Ok(id), Ok(k)) = (r.get::<_, i64>(0), r.get_ref(1)) {
                        found.insert(id, crate::db::text_of(k));
                    }
                }
            }
        }
    }
    ids.iter().filter_map(|i| found.get(i).cloned()).collect()
}

fn run_inner(st: &AppState, hd: &HeaderMap, raw: &[u8]) -> Response {
    let (conn, setup) = match open(st) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let b = match body_obj(hd, raw) {
        Ok(b) => b,
        Err(e) => return crate::web::server_error(&e),
    };
    let report_str = &setup.general.report_str;
    let parts: Vec<String> = report_str.split('/').map(String::from).collect();
    if !report_str.contains('/') || parts.len() < 4 {
        return refuse("report_setting", MSG_BAD_SETTING, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let proc_name = parts[3].clone();
    if !NAMES.contains(&proc_name.as_str()) {
        return refuse("report_setting", &format!("対象となるプログラムが存在しません。プログラム名を確認してください。\n指定プログラム : {proc_name}\n候補プログラム : {}", NAMES.join(",")), StatusCode::UNPROCESSABLE_ENTITY);
    }
    if setup.general.main_table != setup.general.configured_main {
        return refuse("report_table", &format!("帳票は [{}] の表で作ります。一覧でその表を選んでください。", setup.general.configured_main), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let (columns, mut rows) = match full_list(&conn, &setup) {
        Ok(x) => x,
        Err(e) => return refuse("sql", &e, StatusCode::UNPROCESSABLE_ENTITY),
    };
    let mut keys: Option<Value> = b.get("keys").cloned();
    if let Some(Value::Array(list)) = &keys {
        if b.get("by") == Some(&json!("rowid")) {
            // 一覧は行を rowid で持つ。帳票の行は 管理番号 で選ぶので、置き換える
            keys = Some(json!(rowids_to_keys(&conn, &setup.general.main_table, list)));
        }
    }
    if let Some(Value::Array(list)) = &keys {
        if let Some(ki) = columns.iter().position(|c| c == KEY_ITEM) {
            // 並びは帳票の決まり(一覧 SQL の順)のまま。使うのは「どの行か」だけ
            let wanted: std::collections::HashSet<String> = list.iter().map(crate::pyval::str_of).collect();
            rows.retain(|r| r.get(ki).map_or(false, |k| wanted.contains(k)));
        }
    }
    if rows.is_empty() {
        return refuse("empty", "帳票にする行がありません。絞り込みを見直してください。", StatusCode::UNPROCESSABLE_ENTITY);
    }
    let mut table = vec![columns];
    table.extend(rows.iter().cloned());
    let grid = build(&proc_name, &table, &parts);
    let sheet = chrono::Local::now().format("%Y-%m-%d").to_string();
    let html = to_html(&grid, &format!("{} {sheet}", setup.general.main_table));
    let pid = crate::printing::keep(html);
    crate::logging::info("app.routes.report", &format!("帳票: {proc_name} {} 行", rows.len()));
    crate::trace::event("report", &proc_name, "INFO", Some(json!({"source_rows": rows.len(), "keys": keys})), &[]);
    Json(json!({"ok": true, "preview": format!("/report/preview?id={pid}"), "rows": grid.rows.len(), "source_rows": rows.len(), "sheet": sheet})).into_response()
}

pub async fn api_run(State(st): State<St>, headers: HeaderMap, b: Bytes) -> Response {
    crate::trace::blocking(move || run_inner(&st, &headers, &b)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_like_vba() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(mode_value(&v(&["3", "1", "3", "2"])), "3");
        assert_eq!(mode_value(&v(&["b", "a"])), "a");
        assert_eq!(mode_value(&v(&[])), "");
    }
}
