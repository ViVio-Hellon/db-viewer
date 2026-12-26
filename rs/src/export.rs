//! 出力(一覧の「出力」: ファイルに保存。Python 版 `app/routes/export.py`・`dbviewer/table_browse.py`・
//! `vendor/xlsx_writer.py`)。
//!
//! 画面に出している表を、設定「出力先」のフォルダに書く(ダウンロードはしない)。
//!     csv  … カンマ区切り。値にカンマ・改行・" があれば "…" で囲む(Python の csv と同じ)
//!     tsv  … タブ区切り(.txt)
//!     xlsx … Excel が無くても作れる(シート 1 枚。数に見える値は数で持つ)
//! 文字コードは CP932(Shift_JIS)か UTF-8(BOM 付き)。CP932 で書けない字は「?」(Python の errors="replace")。
//! CP932 の対応表は Python の cp932 から作った `assets/cp932_encode.bin`(差分試験が古さを見張る)。

use crate::list::{body_obj, refuse, truthy};
use crate::web::AppState;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

type St = Arc<AppState>;

pub const MSG_DONE: &str = "出力しました。";
pub const MSG_EMPTY: &str = "出す行がありません。絞り込みを見直してください。";
const MAX_EXPORT_ROWS: usize = 200_000;
const DEFAULT_FORMAT: &str = "csv";
const DEFAULT_ENCODING: &str = "cp932";
const FORMATS: [(&str, &str, &str); 3] = [("csv", "csv", ","), ("tsv", "txt", "\t"), ("xlsx", "xlsx", "")];
pub const ENCODINGS: [(&str, &str); 2] = [("cp932", "Shift_JIS(CP932)"), ("utf-8-sig", "UTF-8(BOM 付き)")];

// ------------------------------------------------------------------
// CP932(Python の cp932 と同じ表)
// ------------------------------------------------------------------
static CP932: LazyLock<HashMap<u16, u16>> = LazyLock::new(|| {
    let raw: &[u8] = include_bytes!("../assets/cp932_encode.bin");
    raw.chunks_exact(4).map(|c| (u16::from_be_bytes([c[0], c[1]]), u16::from_be_bytes([c[2], c[3]]))).collect()
});

/// Python `text.encode("cp932", errors="replace")`。
pub fn encode_cp932(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for c in text.chars() {
        let u = c as u32;
        if u < 0x80 {
            out.push(u as u8);
            continue;
        }
        match (u <= 0xFFFF).then(|| CP932.get(&(u as u16))).flatten() {
            Some(&b) if b < 0x100 => out.push(b as u8),
            Some(&b) => out.extend_from_slice(&b.to_be_bytes()),
            None => out.push(b'?'),
        }
    }
    out
}

// ------------------------------------------------------------------
// 出し方
// ------------------------------------------------------------------
/// Python `csv.writer(delimiter=sep, lineterminator="\r\n", quoting=QUOTE_MINIMAL)` の 1 行(ほかの部品から使う口)。
pub fn csv_line(fields: &[String], sep: char) -> String {
    csv_row(fields, sep)
}

/// Python `csv.writer(delimiter=sep, lineterminator="\r\n", quoting=QUOTE_MINIMAL)` の 1 行。
fn csv_row(fields: &[String], sep: char) -> String {
    let mut out = String::new();
    if fields.len() == 1 && fields[0].is_empty() {
        return "\"\"\r\n".into(); // 空の 1 列だけの行は空行と区別するため "" にする(Python と同じ)
    }
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            out.push(sep);
        }
        if f.chars().any(|c| c == sep || c == '"' || c == '\r' || c == '\n') {
            out.push('"');
            out.push_str(&f.replace('"', "\"\""));
            out.push('"');
        } else {
            out.push_str(f);
        }
    }
    out.push_str("\r\n");
    out
}

/// 出力先。設定「出力先」、空ならこの PC のローカル領域(work/出力)。
pub fn export_dir(st: &AppState) -> PathBuf {
    crate::settings_page::export_dir(st)
}

/// VBA `Format(Now, "YYYYMMDD_HHMMSS")`。
pub fn default_name() -> String {
    chrono::Local::now().format("%Y%m%d_%H%M%S").to_string()
}

/// ファイル名に使えない字を _ に。フォルダを含めさせない。
fn safe_name(name: &str) -> String {
    let out: String = name.chars().map(|c| if "\\/:*?\"<>|".contains(c) || (c as u32) < 32 { '_' } else { c }).collect();
    let out = out.trim_matches([' ', '.']);
    let cut: String = out.chars().take(120).collect();
    if cut.is_empty() { default_name() } else { cut }
}

/// 同じ名前があれば `_2` を付ける(上書きしない)。
fn unique(p: PathBuf) -> PathBuf {
    if !p.exists() {
        return p;
    }
    let name = crate::local_paths::name(&p);
    let suf = crate::files::py_suffix(&name);
    let stem = &name[..name.len() - suf.len()];
    let dir = crate::local_paths::parent(&p);
    let mut n = 2;
    loop {
        let c = dir.join(format!("{stem}_{n}{suf}"));
        if !c.exists() {
            return c;
        }
        n += 1;
    }
}

/// xlsx で数として持つもの(先頭 0 の桁や、有効 15 桁を超える数字は文字のまま)。
enum XVal {
    Text(String),
    Int(i64),
    Float(f64),
}

fn xnumber(value: &str) -> XVal {
    let s = crate::pyval::strip(value);
    let b: Vec<char> = s.chars().collect();
    if s.is_empty() || (b.len() > 1 && b[0] == '0' && b[1] != '.') {
        return XVal::Text(value.into());
    }
    let Some(n) = crate::pyval::parse_float(s) else { return XVal::Text(value.into()) };
    let head = s.split('e').next().unwrap_or("").split('E').next().unwrap_or("");
    let digits: String = head.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.trim_start_matches('0').len() > 15 {
        return XVal::Text(value.into());
    }
    if n.is_finite() && n == n.trunc() && !s.contains('.') && !s.to_lowercase().contains('e') {
        return XVal::Int(n as i64);
    }
    XVal::Float(n)
}

/// XML / Excel に載せられない字(TAB・LF・CR 以外の制御文字、U+FFFE・U+FFFF)を取り、32,767 字に収める。
fn clean_text(t: &str) -> String {
    t.chars().filter(|c| !matches!(*c as u32, 0x00..=0x08 | 0x0B | 0x0C | 0x0E..=0x1F | 0xFFFE | 0xFFFF)).take(32767).collect()
}

fn xml_escape(t: &str) -> String {
    t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn column_letter(mut i: usize) -> String {
    let mut s = String::new();
    while i > 0 {
        let r = (i - 1) % 26;
        i = (i - 1) / 26;
        s.insert(0, (65 + r as u8) as char);
    }
    s
}

fn cell_xml(r: &str, v: &XVal) -> String {
    match v {
        XVal::Int(n) => format!("<c r=\"{r}\"><v>{n}</v></c>"),
        XVal::Float(f) if !f.is_finite() => {
            let shown = if f.is_nan() { "nan" } else if *f > 0.0 { "inf" } else { "-inf" };
            format!("<c r=\"{r}\" t=\"inlineStr\"><is><t>{shown}</t></is></c>")
        }
        XVal::Float(f) => format!("<c r=\"{r}\"><v>{}</v></c>", crate::office_preview::format_g(*f, 17)),
        XVal::Text(t) => {
            if t.is_empty() {
                return String::new();
            }
            let t = clean_text(t);
            if t.is_empty() {
                return String::new();
            }
            format!("<c r=\"{r}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>", xml_escape(&t))
        }
    }
}

const XML_HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
const NS_MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const NS_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn styles() -> String {
    format!("{XML_HEAD}<styleSheet xmlns=\"{NS_MAIN}\"><fonts count=\"1\"><font><sz val=\"11\"/><name val=\"Calibri\"/></font></fonts>\
<fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill></fills>\
<borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders>\
<cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>\
<cellXfs count=\"4\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/>\
<xf numFmtId=\"14\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/>\
<xf numFmtId=\"22\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/>\
<xf numFmtId=\"21\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/></cellXfs>\
<cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles></styleSheet>")
}

/// 1 枚のシート「Sheet1」の xlsx(Python `xlsx_writer.write_xlsx` と同じ中身)。
fn write_xlsx(path: &Path, columns: &[String], rows: &[Vec<String>]) -> Result<(), String> {
    if columns.len() > 16384 {
        return Err(format!("テーブル『Sheet1』の列数 {} が Excel の上限 16384 を超えています。出力形式に SQLite3 を選んでください。", columns.len()));
    }
    if rows.len() + 1 > 1_048_576 {
        return Err(format!("テーブル『Sheet1』の行数 {} が Excel の上限 1048575 行を超えています。出力形式に SQLite3 を選んでください。", rows.len()));
    }
    let f = std::fs::File::create(path).map_err(|e| crate::logging::os_error_text(&e, path))?;
    let mut z = zip::ZipWriter::new(f);
    // 中の時刻は Python の zipfile と同じく書いたときの時刻
    let now = chrono::Local::now().naive_local();
    use chrono::{Datelike, Timelike};
    let when = zip::DateTime::from_date_and_time(now.year() as u16, now.month() as u8, now.day() as u8, now.hour() as u8, now.minute() as u8, now.second() as u8).unwrap_or_default();
    let opt = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).last_modified_time(when);
    let io = |e: std::io::Error| crate::logging::os_error_text(&e, path);
    let ze = |e: zip::result::ZipError| e.to_string();
    let put = |z: &mut zip::ZipWriter<std::fs::File>, name: &str, text: &str| -> Result<(), String> {
        z.start_file(name, opt).map_err(ze)?;
        z.write_all(text.as_bytes()).map_err(io)
    };
    put(&mut z, "[Content_Types].xml", &format!("{XML_HEAD}<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
<Default Extension=\"xml\" ContentType=\"application/xml\"/>\
<Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\
<Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>\
<Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/></Types>"))?;
    put(&mut z, "_rels/.rels", &format!("{XML_HEAD}<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>"))?;
    put(&mut z, "xl/workbook.xml", &format!("{XML_HEAD}<workbook xmlns=\"{NS_MAIN}\" xmlns:r=\"{NS_REL}\"><sheets><sheet name=\"Sheet1\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>"))?;
    put(&mut z, "xl/_rels/workbook.xml.rels", &format!("{XML_HEAD}<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet1.xml\"/>\
<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/></Relationships>"))?;
    put(&mut z, "xl/styles.xml", &styles())?;
    // シート本体
    let ncol = if columns.is_empty() { rows.iter().map(Vec::len).max().unwrap_or(0) } else { columns.len() }.min(16384);
    let header = usize::from(!columns.is_empty());
    let nrow = rows.len() + header;
    let mut s = format!("{XML_HEAD}<worksheet xmlns=\"{NS_MAIN}\">");
    if ncol > 0 && nrow > 0 {
        s.push_str(&format!("<dimension ref=\"A1:{}{nrow}\"/>", column_letter(ncol)));
    }
    if !columns.is_empty() {
        s.push_str("<cols>");
        for (i, c) in columns.iter().enumerate() {
            let w = (c.chars().count() + 2).max(10).min(40);
            s.push_str(&format!("<col min=\"{n}\" max=\"{n}\" width=\"{w}\" customWidth=\"1\"/>", n = i + 1));
        }
        s.push_str("</cols>");
    }
    s.push_str("<sheetData>");
    let mut row_no = 0;
    if !columns.is_empty() {
        row_no = 1;
        let cells: String = columns.iter().enumerate().map(|(i, c)| cell_xml(&format!("{}1", column_letter(i + 1)), &XVal::Text(c.clone()))).collect();
        s.push_str(&format!("<row r=\"1\">{cells}</row>"));
    }
    for r in rows {
        row_no += 1;
        let mut cells = String::new();
        for i in 0..ncol {
            if let Some(v) = r.get(i) {
                cells.push_str(&cell_xml(&format!("{}{row_no}", column_letter(i + 1)), &xnumber(v)));
            }
        }
        s.push_str(&format!("<row r=\"{row_no}\">{cells}</row>"));
    }
    s.push_str("</sheetData></worksheet>");
    put(&mut z, "xl/worksheets/sheet1.xml", &s)?;
    z.finish().map_err(ze)?;
    Ok(())
}

/// 表を書く。戻り値は書いた場所。
pub fn export(columns: &[String], rows: &[Vec<String>], dir: &Path, name: &str, fmt: &str, encoding: &str) -> Result<PathBuf, String> {
    let mut fmt = if fmt.is_empty() { DEFAULT_FORMAT.to_string() } else { fmt.to_lowercase() };
    if fmt == "txt" {
        fmt = "tsv".into();
    }
    let Some((_, ext, sep)) = FORMATS.iter().find(|(k, _, _)| *k == fmt) else {
        return Err("形式は csv / tsv / xlsx のどれかにしてください。".into());
    };
    let encoding = if ENCODINGS.iter().any(|(k, _)| *k == encoding) { encoding } else { DEFAULT_ENCODING };
    crate::paths::make_dirs(dir).map_err(|(e, p)| crate::logging::os_error_text(&e, &p))?;
    let path = unique(dir.join(format!("{}.{ext}", safe_name(name))));
    if fmt == "xlsx" {
        write_xlsx(&path, columns, rows)?;
        return Ok(path);
    }
    let sep = sep.chars().next().unwrap();
    let mut text = csv_row(columns, sep);
    for r in rows {
        text.push_str(&csv_row(r, sep));
    }
    let bytes = if encoding == "cp932" { encode_cp932(&text) } else { [b"\xef\xbb\xbf".as_slice(), text.as_bytes()].concat() };
    std::fs::write(&path, bytes).map_err(|e| crate::logging::os_error_text(&e, &path))?;
    Ok(path)
}

// ------------------------------------------------------------------
// 道
// ------------------------------------------------------------------
pub fn export_settings(st: &AppState) -> Value {
    let fmt = st.settings.get_str("export_format");
    let enc = st.settings.get_str("export_encoding");
    let fmt = if fmt.is_empty() { DEFAULT_FORMAT.to_string() } else { fmt };
    let enc = if enc.is_empty() { DEFAULT_ENCODING.to_string() } else { enc };
    let encs: Map<String, Value> = ENCODINGS.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
    json!({"dir": export_dir(st).display().to_string(),
           "format": if FORMATS.iter().any(|f| f.0 == fmt) { fmt } else { DEFAULT_FORMAT.into() },
           "encoding": if ENCODINGS.iter().any(|e| e.0 == enc) { enc } else { DEFAULT_ENCODING.into() },
           "encodings": encs, "can_open": cfg!(windows)})
}

pub async fn api_settings(State(st): State<St>) -> Response {
    crate::trace::blocking(move || Json(export_settings(&st)).into_response()).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

/// 送られた表(列・行)を文字にそろえる(Python `[str(c) for c in columns]`・`"" if v is None else str(v)`)。
pub fn table_of(b: &Map<String, Value>) -> Option<(Vec<String>, Vec<Vec<String>>)> {
    let (Some(Value::Array(cols)), Some(Value::Array(rows))) = (b.get("columns"), b.get("rows")) else { return None };
    if cols.is_empty() {
        return None;
    }
    let columns = cols.iter().map(crate::pyval::str_of).collect();
    let rows = rows.iter().map(|r| match r {
        Value::Array(a) => a.iter().map(|v| if v.is_null() { String::new() } else { crate::pyval::str_of(v) }).collect(),
        _ => vec![],
    }).collect();
    Some((columns, rows))
}

fn export_inner(st: &AppState, hd: &HeaderMap, raw: &[u8]) -> Response {
    let b = match body_obj(hd, raw) {
        Ok(b) => b,
        Err(e) => return crate::web::server_error(&e),
    };
    let Some((columns, rows)) = table_of(&b) else { return refuse("bad_table", "出す表の指定が正しくありません。", StatusCode::BAD_REQUEST) };
    if rows.is_empty() {
        return refuse("empty", MSG_EMPTY, StatusCode::UNPROCESSABLE_ENTITY);
    }
    if rows.len() > MAX_EXPORT_ROWS {
        return refuse("too_many", &format!("一度に出せるのは {} 行までです。", crate::db_files::comma(MAX_EXPORT_ROWS as i64)), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let info = export_settings(st);
    let or = |k: &str, d: &str| if truthy(b.get(k)) { crate::pyval::str_of(&b[k]) } else { info[d].as_str().unwrap_or("").to_string() };
    let fmt = or("format", "format");
    let enc = or("encoding", "encoding");
    let name = if truthy(b.get("name")) { crate::pyval::strip(&crate::pyval::str_of(&b["name"])).to_string() } else { String::new() };
    let name = if name.is_empty() { default_name() } else { name };
    let path = match export(&columns, &rows, &export_dir(st), &name, &fmt, &enc) {
        Ok(p) => p,
        Err(e) => return refuse("export", &format!("出力できませんでした: {e}"), StatusCode::UNPROCESSABLE_ENTITY),
    };
    crate::logging::info("app.routes.export", &format!("出力: {} ({} 行 × {} 列)", path.display(), rows.len(), columns.len()));
    crate::trace::event("export", &path.display().to_string(), "INFO", Some(json!({"rows": rows.len(), "columns": columns, "format": fmt, "encoding": enc})), &[]);
    Json(json!({"ok": true, "message": MSG_DONE, "path": path.display().to_string(), "dir": crate::local_paths::parent(&path).display().to_string(),
                "rows": rows.len(), "can_open": info["can_open"]})).into_response()
}

pub async fn api_export(State(st): State<St>, headers: HeaderMap, b: Bytes) -> Response {
    crate::trace::blocking(move || export_inner(&st, &headers, &b)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

/// 出力先のフォルダをエクスプローラーで開く(このアプリは同じ PC で動いている)。
fn open_inner(st: &AppState) -> Response {
    let folder = export_dir(st);
    if !cfg!(windows) {
        return refuse("not_windows", &format!("この PC ではフォルダを開けません。場所: {}", folder.display()), StatusCode::NOT_IMPLEMENTED);
    }
    if let Err((e, p)) = crate::paths::make_dirs(&folder) {
        return refuse("open", &format!("フォルダを開けませんでした: {}", crate::logging::os_error_text(&e, &p)), StatusCode::UNPROCESSABLE_ENTITY);
    }
    if let Err(e) = crate::files::launch(&folder) {
        return refuse("open", &format!("フォルダを開けませんでした: {e}"), StatusCode::UNPROCESSABLE_ENTITY);
    }
    Json(json!({"ok": true, "dir": folder.display().to_string()})).into_response()
}

pub async fn api_open(State(st): State<St>) -> Response {
    crate::trace::blocking(move || open_inner(&st)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_like_python() {
        let r = |v: &[&str], sep: char| csv_row(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>(), sep);
        assert_eq!(r(&["a", "b,c", "d\"e", "f\ng", "h\ri", " x ", "", "é"], ','), "a,\"b,c\",\"d\"\"e\",\"f\ng\",\"h\ri\", x ,,é\r\n");
        assert_eq!(r(&["a", "b,c", "a\tb"], '\t'), "a\tb,c\t\"a\tb\"\r\n");
        assert_eq!(r(&[""], ','), "\"\"\r\n");
        assert_eq!(r(&["", ""], ','), ",\r\n");
        assert_eq!(r(&[], ','), "\r\n");
    }

    #[test]
    fn cp932_like_python() {
        assert_eq!(encode_cp932("aあ"), vec![b'a', 0x82, 0xA0]);
        assert_eq!(encode_cp932("ｱ"), vec![0xB1]);
        assert_eq!(encode_cp932("¥−😀"), vec![b'?', 0x81, 0x7C, b'?']);
        assert_eq!(encode_cp932("－～"), vec![0x81, 0x7C, 0x81, 0x60]);
        assert_eq!(encode_cp932("①ⅰ"), vec![0x87, 0x40, 0xEE, 0xEF]);
    }

    #[test]
    fn names_like_python() {
        assert_eq!(safe_name(" a/b:c. "), "a_b_c");
        assert_eq!(column_letter(1), "A");
        assert_eq!(column_letter(27), "AA");
        assert!(matches!(xnumber("007"), XVal::Text(_)));
        assert!(matches!(xnumber("12"), XVal::Int(12)));
        assert!(matches!(xnumber("1.5"), XVal::Float(_)));
        assert!(matches!(xnumber("1e3"), XVal::Float(_)));
        assert!(matches!(xnumber("12345678901234567"), XVal::Text(_)));
        assert!(matches!(xnumber("0.5"), XVal::Float(_)));
    }
}
