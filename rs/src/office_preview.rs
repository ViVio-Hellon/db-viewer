//! Excel・Word をアプリの窓の中で見る(Python 版 `dbviewer/office_preview.py`)。
//!
//! .xlsx / .docx の中身(zip の中の XML)を読み、HTML の表・文にして見せる(書式・図・グラフは出さない)。
//!     .xlsx / .xlsm … シートごとの表(値。日付の書式なら日付にする)。1 シート 2,000 行 × 100 列まで。
//!                     シートのタブで 1 枚ずつ見る。隠しシートは出さない(数だけ知らせる)
//!     .docx         … 段落(見出しは太字)と表。図は出さない
//! 壊れたファイル・暗号のかかったファイルは `PreviewError`(理由を窓に出す)。
//! 見た目の型紙(`assets/office_page.html`・`office_tabs.js`)は Python の `_page`・`TAB_SCRIPT` から作ったもの
//! (差分試験が古さを見張る)。

use crate::files::h;
use regex::Regex;
use roxmltree::{Document, Node};
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

const MAX_ROWS: usize = 2000;
const MAX_COLS: usize = 100;
const MAX_SHEETS: usize = 30;
const MAX_PARAS: usize = 5000;

const NS_S: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const NS_R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const NS_W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

// Windows の git は取り出すときに改行を CRLF にすることがあるので、Python と同じ LF に揃えて使う
static PAGE: LazyLock<String> = LazyLock::new(|| include_str!("../assets/office_page.html").replace("\r\n", "\n"));
static TAB_SCRIPT: LazyLock<String> = LazyLock::new(|| include_str!("../assets/office_tabs.js").replace("\r\n", "\n"));

/// プレビューできない(理由は文で)。
#[derive(Debug)]
pub enum PreviewError {
    Say(String),
    /// Python では例外がそのまま上がる所(思わぬエラー)
    Internal(String),
}

impl std::fmt::Display for PreviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PreviewError::Say(m) | PreviewError::Internal(m) => f.write_str(m),
        }
    }
}

type Zip = zip::ZipArchive<std::io::Cursor<Vec<u8>>>;

fn open(path: &Path, data: Option<&[u8]>) -> Result<Zip, PreviewError> {
    let bytes = match data {
        Some(d) => d.to_vec(),
        None => std::fs::read(path).map_err(|e| PreviewError::Say(format!("ファイルを読めません: {}", crate::logging::os_error_text(&e, path))))?,
    };
    zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|_| PreviewError::Say("ファイルが壊れているか、パスワードがかかっていて読めません。「現物を開く」で見てください。".into()))
}

/// zip の中の XML の文字(無ければ None)。
fn part(z: &mut Zip, name: &str) -> Result<Option<String>, PreviewError> {
    let mut f = match z.by_name(name) {
        Ok(f) => f,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(PreviewError::Internal(e.to_string())),
    };
    let mut raw = Vec::new();
    f.read_to_end(&mut raw).map_err(|e| PreviewError::Internal(e.to_string()))?;
    let text = String::from_utf8(raw).map_err(|_| PreviewError::Say(format!("ファイルの中身({name})を読めません。")))?;
    Ok(Some(text))
}

fn parse<'a>(text: &'a str, name: &str) -> Result<Document<'a>, PreviewError> {
    let opt = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
    Document::parse_with_options(text, opt).map_err(|_| PreviewError::Say(format!("ファイルの中身({name})を読めません。")))
}

fn is(n: &Node, ns: &str, name: &str) -> bool {
    n.is_element() && n.tag_name().name() == name && n.tag_name().namespace() == Some(ns)
}

fn kids<'a, 'i>(n: Node<'a, 'i>, ns: &'a str, name: &'a str) -> impl Iterator<Item = Node<'a, 'i>> + 'a {
    n.children().filter(move |c| is(c, ns, name))
}

fn kid<'a, 'i>(n: Node<'a, 'i>, ns: &'a str, name: &'a str) -> Option<Node<'a, 'i>> {
    kids(n, ns, name).next()
}

/// Python ET の `.text`(最初の子の前の文字)。
fn text_of<'a>(n: Node<'a, '_>) -> &'a str {
    n.first_child().filter(|c| c.is_text()).and_then(|c| c.text()).unwrap_or("")
}

fn attr<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> {
    n.attribute(name)
}

// ------------------------------------------------------------------
// Excel
// ------------------------------------------------------------------
/// "C12" → 2(0 始まり)。英字が無ければ -1。
fn col_index(r: &str) -> i64 {
    let mut n: i64 = 0;
    for c in r.chars().take_while(|c| c.is_ascii_uppercase()) {
        n = n * 26 + (c as i64 - 64);
    }
    n - 1
}

pub fn col_name(i: usize) -> String {
    let mut s = String::new();
    let mut i = i + 1;
    while i > 0 {
        let r = (i - 1) % 26;
        i = (i - 1) / 26;
        s.insert(0, (65 + r as u8) as char);
    }
    s
}

static FMT_STRIP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""[^"]*"|\[[^\]]*\]|\\."#).unwrap());
static FMT_DATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ymdhs]").unwrap());
static FMT_NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[#0.,%e+\- ]*$").unwrap());

fn date_fmt_id(id: i64) -> bool {
    (14..=22).contains(&id) || [27, 30, 36, 45, 46, 47, 50, 57].contains(&id)
}

/// 日付・時刻の書式になっているセルの書式番号(cellXfs の何番目か)。
fn date_styles(z: &mut Zip) -> Result<Vec<usize>, PreviewError> {
    let Some(text) = part(z, "xl/styles.xml")? else { return Ok(vec![]) };
    let doc = parse(&text, "xl/styles.xml")?;
    let root = doc.root_element();
    let mut custom: Vec<i64> = Vec::new();
    if let Some(fmts) = kid(root, NS_S, "numFmts") {
        for f in fmts.children().filter(Node::is_element) {
            let code = FMT_STRIP.replace_all(attr(f, "formatCode").unwrap_or(""), "").to_lowercase();
            if FMT_DATE.is_match(&code) && !FMT_NUM.is_match(&code) {
                custom.push(attr(f, "numFmtId").unwrap_or("0").trim().parse().unwrap_or(0));
            }
        }
    }
    let mut out = Vec::new();
    if let Some(xfs) = kid(root, NS_S, "cellXfs") {
        for (i, xf) in xfs.children().filter(Node::is_element).enumerate() {
            let fid: i64 = attr(xf, "numFmtId").unwrap_or("0").trim().parse().unwrap_or(0);
            if date_fmt_id(fid) || custom.contains(&fid) {
                out.push(i);
            }
        }
    }
    Ok(out)
}

/// Excel の日付の数 → 文字(Python `_excel_date`)。
fn excel_date(v: &str, date1904: bool) -> String {
    let Some(n) = crate::pyval::parse_float(v) else { return v.to_string() };
    if !n.is_finite() {
        return v.to_string();
    }
    let base = if date1904 { chrono::NaiveDate::from_ymd_opt(1904, 1, 1) } else { chrono::NaiveDate::from_ymd_opt(1899, 12, 30) }.unwrap().and_hms_opt(0, 0, 0).unwrap();
    // Python の timedelta(days=n) と同じく、マイクロ秒に丸める(偶数への丸め)
    let us = (n * 86_400_000_000.0).round_ties_even() as i64;
    let Some(d) = base.checked_add_signed(chrono::TimeDelta::microseconds(us)) else { return v.to_string() };
    if n == n.trunc() {
        return d.format("%Y/%m/%d").to_string();
    }
    if n < 1.0 {
        use chrono::Timelike;
        let t = d.format("%H:%M:%S").to_string();
        return if d.second() == 0 { t.strip_suffix(":00").unwrap_or(&t).to_string() } else { t };
    }
    d.format("%Y/%m/%d %H:%M").to_string()
}

/// Python `f"{f:.{p}g}"`。
pub fn format_g(f: f64, p: usize) -> String {
    if f.is_nan() {
        return "nan".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let sci = format!("{:.*e}", p - 1, f);
    let (mant, exp) = sci.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let strip = |s: &str| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() };
    if exp < -4 || exp >= p as i32 {
        format!("{}e{}{:02}", strip(mant), if exp < 0 { '-' } else { '+' }, exp.abs())
    } else {
        strip(&format!("{:.*}", (p as i32 - 1 - exp).max(0) as usize, f))
    }
}

/// "120.5" はそのまま、"0.30000000000000004" は 15 桁に丸めて見せる。
fn number(v: &str) -> String {
    let Some(f) = crate::pyval::parse_float(v) else { return v.to_string() };
    if f.is_finite() && f == f.trunc() && f.abs() < 1e15 {
        return format!("{}", f as i64);
    }
    format_g(f, 15)
}

pub struct Sheet {
    pub name: String,
    pub rows: Vec<Vec<String>>,
    pub cols: usize,
    pub truncated: bool,
    pub hidden: bool,
}

/// シートごとの表(Python `read_xlsx`)。
pub fn read_xlsx(path: &Path, data: Option<&[u8]>) -> Result<Vec<Sheet>, PreviewError> {
    let mut z = open(path, data)?;
    let Some(wb_text) = part(&mut z, "xl/workbook.xml")? else { return Err(PreviewError::Say("Excel のブックとして読めません。".into())) };
    let wb_doc = parse(&wb_text, "xl/workbook.xml")?;
    let wb = wb_doc.root_element();
    let date1904 = kid(wb, NS_S, "workbookPr").and_then(|p| attr(p, "date1904")).map_or(false, |v| v == "1" || v == "true");
    let mut target: Vec<(String, String)> = Vec::new();
    if let Some(rt) = part(&mut z, "xl/_rels/workbook.xml.rels")? {
        let rd = parse(&rt, "xl/_rels/workbook.xml.rels")?;
        for r in rd.root_element().children().filter(Node::is_element) {
            target.push((attr(r, "Id").unwrap_or("").to_string(), attr(r, "Target").unwrap_or("").to_string()));
        }
    }
    let mut shared: Vec<String> = Vec::new();
    if let Some(st) = part(&mut z, "xl/sharedStrings.xml")? {
        let sd = parse(&st, "xl/sharedStrings.xml")?;
        for si in sd.root_element().children().filter(Node::is_element) {
            shared.push(si.descendants().filter(|t| is(t, NS_S, "t")).map(text_of).collect());
        }
    }
    let dates = date_styles(&mut z)?;
    let listed: Vec<Node> = kid(wb, NS_S, "sheets").map(|s| s.children().filter(Node::is_element).collect()).unwrap_or_default();
    let mut sheets = Vec::new();
    for sh in listed.into_iter().take(MAX_SHEETS) {
        let name = attr(sh, "name").unwrap_or("").to_string();
        let rid = sh.attribute((NS_R, "id")).unwrap_or("");
        let t = target.iter().rev().find(|(k, _)| k == rid).map(|x| x.1.clone()).unwrap_or_default();
        let part_name = if let Some(x) = t.strip_prefix('/') { x.trim_start_matches('/').to_string() } else { format!("xl/{t}") };
        let mut rows: Vec<Vec<String>> = Vec::new();
        let mut width = 0;
        let mut truncated = false;
        if let Some(text) = part(&mut z, &part_name)? {
            let doc = parse(&text, &part_name)?;
            for row in doc.root_element().descendants().filter(|n| is(n, NS_S, "row")) {
                let r: i64 = match attr(row, "r") {
                    Some(v) => v.trim().parse().map_err(|_| PreviewError::Internal(format!("行の番号が読めません: {v}")))?,
                    None => rows.len() as i64 + 1,
                };
                let r = r - 1;
                if r >= MAX_ROWS as i64 {
                    truncated = true;
                    break;
                }
                let r = r.max(0) as usize;
                while rows.len() <= r {
                    rows.push(vec![]);
                }
                let cells = &mut rows[r];
                for c in kids(row, NS_S, "c") {
                    let ci: i64 = match attr(c, "r") {
                        Some(v) if !v.is_empty() => col_index(v),
                        _ => cells.len() as i64,
                    };
                    if ci >= MAX_COLS as i64 {
                        truncated = true;
                        continue;
                    }
                    let kind = attr(c, "t").unwrap_or("n");
                    let raw = kid(c, NS_S, "v").map(text_of).unwrap_or("");
                    let text = match kind {
                        "s" => raw.parse::<usize>().ok().filter(|_| raw.chars().all(|ch| ch.is_ascii_digit()) && !raw.is_empty()).and_then(|i| shared.get(i).cloned()).unwrap_or_default(),
                        "inlineStr" => c.descendants().filter(|t| is(t, NS_S, "t")).map(text_of).collect(),
                        "b" => (if raw == "1" { "TRUE" } else { "FALSE" }).to_string(),
                        "n" if !raw.is_empty() => {
                            let s: usize = attr(c, "s").unwrap_or("0").trim().parse().unwrap_or(0);
                            if dates.contains(&s) { excel_date(raw, date1904) } else { number(raw) }
                        }
                        _ => raw.to_string(),
                    };
                    if ci < 0 {
                        // Python は cells[-1](いちばん後ろ)に入れる
                        if let Some(last) = cells.last_mut() {
                            *last = text;
                        }
                        continue;
                    }
                    let ci = ci as usize;
                    while cells.len() <= ci {
                        cells.push(String::new());
                    }
                    cells[ci] = text;
                }
                width = width.max(cells.len());
            }
        }
        while rows.last().map_or(false, |r| r.iter().all(String::is_empty)) {
            rows.pop();
        }
        let hidden = matches!(attr(sh, "state"), Some("hidden") | Some("veryHidden"));
        sheets.push(Sheet { name, rows, cols: width, truncated, hidden });
    }
    Ok(sheets)
}

fn comma(n: usize) -> String {
    crate::db_files::comma(n as i64)
}

fn banner(text: &str) -> String {
    if text.is_empty() { String::new() } else { format!("<p class='note'>{}</p>", h(text)) }
}

pub fn sheet_tab(i: usize, name: &str, sub: &str, src: &str) -> String {
    let data_src = if src.is_empty() { String::new() } else { format!(" data-src='{}'", h(src)) };
    let small = if sub.is_empty() { String::new() } else { format!("<small>{}</small>", h(sub)) };
    format!("<button type='button' class='tab' role='tab' data-s='{i}'{data_src} aria-selected='{}'>{}{small}</button>", if i == 0 { "true" } else { "false" }, h(name))
}

pub fn sheet_bar(tabs: &[String], hidden: usize) -> String {
    let more = if hidden > 0 { format!("<span class='note'>隠しシート {hidden} 枚は出していません</span>") } else { String::new() };
    format!("<nav class='tabs' role='tablist' aria-label='シート'>{}{more}</nav>", tabs.concat())
}

/// 見出し・型紙(Python `_page`)。
pub fn page(path: &Path, kind: &str, inner: &str, script: &str, full: bool) -> String {
    let name = h(&crate::local_paths::name(path));
    let parent = h(&crate::local_paths::parent(path).display().to_string());
    let mode = if full { "プレビュー(Excel が作った PDF。シートのタブで切り替え)" } else { "プレビュー(中身だけ。書式・図は出しません)" };
    let script_tag = if script.is_empty() { String::new() } else { format!("<script>{script}</script>") };
    // 型紙の印は 1 回ずつ置き換える(中身に同じ印の文字があっても後から置き換えない)
    let mut out = String::with_capacity(PAGE.len() + inner.len());
    let mut rest = PAGE.as_str();
    while let Some(i) = rest.find("@@") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let j = after.find("@@").expect("型紙の印");
        out.push_str(match &after[..j] {
            "NAME" => &name,
            "PARENT" => &parent,
            "KIND" => kind,
            "BODYCLASS" => if full { "full" } else { "" },
            "MODE" => mode,
            "INNER" => inner,
            "SCRIPTTAG" => &script_tag,
            other => panic!("型紙の知らない印: {other}"),
        });
        rest = &after[j + 2..];
    }
    out.push_str(rest);
    out
}

/// シートのタブで 1 枚ずつ見せる(Python `xlsx_html`)。
pub fn xlsx_html(path: &Path, data: Option<&[u8]>, banner_text: &str) -> Result<String, PreviewError> {
    let sheets = read_xlsx(path, data)?;
    let visible: Vec<&Sheet> = sheets.iter().filter(|s| !s.hidden).collect();
    let shown: Vec<&Sheet> = if visible.is_empty() { sheets.iter().collect() } else { visible };
    let mut tabs = Vec::new();
    let mut bodies = String::new();
    for (i, sh) in shown.iter().enumerate() {
        let head: String = (0..sh.cols).map(|c| format!("<th>{}</th>", col_name(c))).collect();
        let mut body = String::new();
        for (r, row) in sh.rows.iter().enumerate() {
            let mut cells = String::new();
            for v in row.iter().map(String::as_str).chain(std::iter::repeat("").take(sh.cols.saturating_sub(row.len()))) {
                cells.push_str(&format!("<td>{}</td>", h(v)));
            }
            body.push_str(&format!("<tr><th>{}</th>{cells}</tr>", r + 1));
        }
        let note = if sh.truncated { format!("<p class='note'>大きいので {} 行 × {MAX_COLS} 列までを出しています。全部は「現物を開く」で。</p>", comma(MAX_ROWS)) } else { String::new() };
        let size = if sh.rows.is_empty() { "空".to_string() } else { format!("{} 行", comma(sh.rows.len())) };
        tabs.push(sheet_tab(i, &sh.name, &size, ""));
        let table = if sh.rows.is_empty() {
            "<p class='note'>(空のシート)</p>".to_string()
        } else {
            format!("<div class='wrap'><table><thead><tr><th></th>{head}</tr></thead><tbody>{body}</tbody></table></div>")
        };
        bodies.push_str(&format!("<section class='sheet' data-s='{i}'{}>{note}{table}</section>", if i == 0 { "" } else { " hidden" }));
    }
    let inner = format!("{}{}{bodies}", banner(banner_text), sheet_bar(&tabs, sheets.len() - shown.len()));
    Ok(page(path, "Excel", &inner, &TAB_SCRIPT, false))
}

/// Excel がシートごとに作った PDF を、シートのタブで 1 枚ずつ(Python `pdf_sheets_html`)。
/// sheets: (名前, 出せるか, 出せないときの一言)。`src(i)` はそのシートの PDF の場所。
pub fn pdf_sheets_html(path: &Path, sheets: &[(String, bool, String)], src: impl Fn(usize) -> String, hidden: usize) -> String {
    let mut tabs = Vec::new();
    let mut bodies = String::new();
    for (i, (name, ok, note)) in sheets.iter().enumerate() {
        let sub = if *ok { String::new() } else if note.is_empty() { "出せない".to_string() } else { note.clone() };
        tabs.push(sheet_tab(i, name, &sub, &if *ok { src(i) } else { String::new() }));
        if !ok {
            bodies.push_str(&format!("<section class='sheet' data-s='{i}' hidden><p class='note'>{}: {}</p></section>", h(name), h(if note.is_empty() { "PDF にできませんでした" } else { note })));
        }
    }
    let frame = "<iframe id='pdf' title='シートの PDF'></iframe>";
    page(path, "Excel", &format!("{}{bodies}{frame}", sheet_bar(&tabs, hidden)), &TAB_SCRIPT, true)
}

// ------------------------------------------------------------------
// Word
// ------------------------------------------------------------------
fn run_text(el: Node) -> String {
    let mut out = String::new();
    for n in el.descendants() {
        if is(&n, NS_W, "t") {
            out.push_str(text_of(n));
        } else if is(&n, NS_W, "tab") {
            out.push('\t');
        } else if is(&n, NS_W, "br") || is(&n, NS_W, "cr") {
            out.push('\n');
        }
    }
    out
}

static HEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(heading|見出し)\s*(\d)").unwrap());

/// Python の `int()` が読む数字 1 字の値(半角・全角。ほかの書き方の数字は推測で 1)。
fn digit_value(c: char) -> u32 {
    if let Some(d) = c.to_digit(10) {
        return d;
    }
    if ('０'..='９').contains(&c) {
        return c as u32 - '０' as u32;
    }
    1
}

fn para_html(p: Node) -> String {
    let name = kid(p, NS_W, "pPr").and_then(|pr| kid(pr, NS_W, "pStyle")).and_then(|s| s.attribute((NS_W, "val"))).unwrap_or("").to_lowercase();
    let text = run_text(p);
    if crate::pyval::strip(&text).is_empty() {
        return "<p class='blank'></p>".into();
    }
    let body = h(&text).replace('\n', "<br>");
    let m = HEADING.captures(&name);
    if m.is_some() || name == "title" {
        let n = m.map(|c| digit_value(c[2].chars().next().unwrap())).unwrap_or(1);
        let level = n.min(4) + 1;
        return format!("<h{level}>{body}</h{level}>");
    }
    let runs: Vec<Node> = kids(p, NS_W, "r").collect();
    let bold = runs.iter().filter(|r| !crate::pyval::strip(&run_text(**r)).is_empty())
        .all(|r| kid(*r, NS_W, "rPr").and_then(|pr| kid(pr, NS_W, "b")).is_some());
    if bold && !runs.is_empty() { format!("<p><b>{body}</b></p>") } else { format!("<p>{body}</p>") }
}

/// 段落と表(Python `docx_html`)。
pub fn docx_html(path: &Path, data: Option<&[u8]>, banner_text: &str) -> Result<String, PreviewError> {
    let mut z = open(path, data)?;
    let Some(text) = part(&mut z, "word/document.xml")? else { return Err(PreviewError::Say("Word の文書として読めません。".into())) };
    let doc = parse(&text, "word/document.xml")?;
    let root = doc.root_element();
    let mut out = String::new();
    let mut count = 0;
    if let Some(body) = kid(root, NS_W, "body") {
        for el in body.children().filter(Node::is_element) {
            count += 1;
            if count > MAX_PARAS {
                out.push_str(&format!("<p class='note'>長いので {} 段落までを出しています。全部は「現物を開く」で。</p>", comma(MAX_PARAS)));
                break;
            }
            if is(&el, NS_W, "p") {
                out.push_str(&para_html(el));
            } else if is(&el, NS_W, "tbl") {
                let mut rows = String::new();
                for tr in kids(el, NS_W, "tr") {
                    let cells: String = kids(tr, NS_W, "tc")
                        .map(|tc| format!("<td>{}</td>", kids(tc, NS_W, "p").map(|p| h(&run_text(p))).collect::<Vec<_>>().join("<br>")))
                        .collect();
                    rows.push_str(&format!("<tr>{cells}</tr>"));
                }
                out.push_str(&format!("<div class='wrap'><table class='doc'>{rows}</table></div>"));
            }
        }
    }
    let has_pics = root.descendants().any(|n| is(&n, NS_W, "drawing"));
    let note = if has_pics { "<p class='note'>図・写真は出していません(「現物を開く」で見られます)。</p>" } else { "" };
    Ok(page(path, "Word", &format!("{}{note}<article>{out}</article>", banner(banner_text)), "", false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_like_python() {
        assert_eq!(number("120.5"), "120.5");
        assert_eq!(number("0.30000000000000004"), "0.3");
        assert_eq!(number("12"), "12");
        assert_eq!(number("1E+20"), "1e+20");
        assert_eq!(number("abc"), "abc");
        assert_eq!(format_g(0.0001234, 15), "0.0001234");
        assert_eq!(format_g(0.00001234, 15), "1.234e-05");
        assert_eq!(format_g(123456789012345678.0, 15), "1.23456789012346e+17");
        assert_eq!(col_name(0), "A");
        assert_eq!(col_name(27), "AB");
        assert_eq!(col_index("AB12"), 27);
        assert_eq!(col_index("12"), -1);
    }

    #[test]
    fn templates_use_lf() {
        assert!(!PAGE.contains('\r') && !TAB_SCRIPT.contains('\r'));
        assert_eq!(PAGE.matches("@@").count(), 16);
    }

    #[test]
    fn dates_like_python() {
        assert_eq!(excel_date("45000", false), "2023/03/15");
        assert_eq!(excel_date("0.5", false), "12:00");
        assert_eq!(excel_date("0.50001", false), "12:00");
        assert_eq!(excel_date("0.50002", false), "12:00:01");
        assert_eq!(excel_date("45000.75", false), "2023/03/15 18:00");
        assert_eq!(excel_date("100", true), "1904/04/10");
    }
}
