//! ファイルの列: 探す・開く・プレビュー(Python 版 `app/routes/files.py`・`simple_table` のファイルの部分・
//! `easy_setup.try_place`)。
//!
//! **その列に入っている値だけ**を開く(どこのファイルでも開ける口にしない)。現物を開く のは決まった形式だけ。
//! 相対パスは「参照ファイルの起点」から。ダウンロードはさせない(`Content-Disposition: inline`)。
//! Excel・Word の中身は `office_preview`、その PC の Excel・Word に PDF にしてもらうのは `office_bridge`。

use crate::db::{column_names, q, table_exists, text_of};
use crate::difflib;
use crate::list::body_obj;
use crate::local_paths::{self, join, norm, parent, relative};
use crate::pyval::{is_space, str_of, str_or_empty};
use crate::simple::ColumnSetting;
use crate::web::AppState;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rusqlite::Connection;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

type St = Arc<AppState>;

pub const CLICK_OPEN: &str = "open";
pub const CLICK_PREVIEW: &str = "preview";
const MATCH_TEXT: &str = crate::simple::MATCH_TEXT;
const PLACE_MARK: &str = "{値}";
const WILD: char = '*';

/// プレビューでそのまま出すもの(拡張子 → 種類)。
const PREVIEW_TYPES: [(&str, &str); 10] = [
    (".pdf", "application/pdf"), (".png", "image/png"), (".jpg", "image/jpeg"), (".jpeg", "image/jpeg"),
    (".gif", "image/gif"), (".bmp", "image/bmp"), (".webp", "image/webp"),
    (".txt", "text/plain"), (".csv", "text/plain"), (".log", "text/plain"),
];
/// 開くもの(拡張子 → 種類)。現物を開く のはこれだけ(実行ファイルなどは開かない)。
const OPEN_KINDS: [(&str, &str); 16] = [
    (".xlsx", "Excel"), (".xlsm", "Excel"), (".xls", "Excel"), (".csv", "Excel"),
    (".docx", "Word"), (".docm", "Word"), (".doc", "Word"), (".pdf", "PDF"),
    (".png", "画像"), (".jpg", "画像"), (".jpeg", "画像"), (".gif", "画像"), (".bmp", "画像"), (".webp", "画像"),
    (".txt", "テキスト"), (".log", "テキスト"),
];
/// アプリの窓の中で HTML にして見せるもの(R4b)。
const OFFICE_PREVIEW: [&str; 3] = [".xlsx", ".xlsm", ".docx"];
/// 名前で探すとき(拡張子を書かなかった)の順: Excel → Word → PDF → ほか。
const FIND_ORDER: [&str; 16] = [".xlsx", ".xlsm", ".xls", ".docx", ".docm", ".doc", ".pdf", ".csv",
    ".png", ".jpg", ".jpeg", ".gif", ".bmp", ".webp", ".txt", ".log"];

const INDEX_TTL: Duration = Duration::from_secs(300);
const INDEX_RETRY: Duration = Duration::from_secs(10);
const MAX_WALK_FILES: usize = 50_000;
const MAX_WALK_DEPTH: usize = 8;
const MAX_FOUND: usize = 30;
const MAX_NEAR: usize = 8;
const TOKEN: &str = "0123456789abcdefghijklmnopqrstuvwxyz-.";

fn open_kind_of_suffix(s: &str) -> Option<&'static str> {
    OPEN_KINDS.iter().find(|(k, _)| *k == s).map(|x| x.1)
}

// ------------------------------------------------------------------
// Python の Path の名前の決まり
// ------------------------------------------------------------------
/// Python `PurePath(name).suffix`。
pub fn py_suffix(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 && i < name.len() - 1 => name[i..].to_string(),
        _ => String::new(),
    }
}

/// Python `PurePath(name).stem`。
fn py_stem(name: &str) -> String {
    let s = py_suffix(name);
    name[..name.len() - s.len()].to_string()
}

fn path_name(p: &Path) -> String {
    local_paths::name(p)
}

/// 拡張子を除いた名前(開ける形式の拡張子だけ外す。Python `_P_stem`)。
fn p_stem(name: &str) -> String {
    let s = py_suffix(&name.replace(WILD, "x"));
    if open_kind_of_suffix(&s.to_lowercase()).is_some() { name[..name.len() - s.len()].to_string() } else { name.to_string() }
}

/// ファイルの種類(Excel・Word・PDF…)。開けない形式なら空。
pub fn open_kind(p: &Path) -> &'static str {
    let text = p.display().to_string().replace('\\', "/");
    let last = text.rsplit('/').next().unwrap_or("");
    open_kind_of_suffix(&py_suffix(last).to_lowercase()).unwrap_or("")
}

fn mtime(p: &Path) -> f64 {
    std::fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

// ------------------------------------------------------------------
// 値 → 行き先
// ------------------------------------------------------------------
fn py_strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// 押したマスの値と DB の値を比べる形(前後の空白類・見えない文字を取る。中は変えない)。
pub fn clean_value(text: &str) -> String {
    let mut t = text.to_string();
    loop {
        let next = py_strip(&t).trim_matches(|c| crate::easy::is_invisible(c)).to_string();
        if next == t {
            return t;
        }
        t = next;
    }
}

/// Python `urllib.parse.quote(v, safe=safe)`。
pub fn quote(v: &str, safe: &str) -> String {
    let mut out = String::new();
    for b in v.bytes() {
        let c = b as char;
        if b.is_ascii_alphanumeric() || "_.-~".contains(c) || (b < 128 && safe.contains(c)) {
            out.push(c);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Python `urllib.parse.quote_plus(v, safe="")`。
fn quote_plus(v: &str) -> String {
    quote(v, " ").replace(' ', "+")
}

/// Python `urllib.parse.unquote`。
fn unquote(v: &str) -> String {
    let b = v.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(x) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|t| u8::from_str_radix(t, 16).ok()) {
                out.push(x);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Python `html.escape(s, quote=True)`。
pub fn h(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

/// 開く列の、そのマスの行き先 → (種類, 行き先)。種類は "url" / "file" / ""(開けない)。
pub fn click_target(s: &ColumnSetting, value: &str, row: Option<&HashMap<String, String>>) -> (&'static str, String) {
    let text = py_strip(value).trim_matches('"').to_string();
    if !(s.click == CLICK_OPEN || s.click == CLICK_PREVIEW) || text.is_empty() {
        return ("", String::new());
    }
    let place = &s.place;
    let target = if place.is_empty() {
        text
    } else {
        let is_url = crate::easy::URL_OK.is_match(place);
        let put = |v: &str| if is_url { quote(v, "") } else { v.to_string() };
        let marks = crate::easy::row_marks(place);
        if place.contains(PLACE_MARK) || !marks.is_empty() {
            let mut t = place.replace(PLACE_MARK, &put(&text));
            for name in &marks {
                if let Some(v) = row.and_then(|r| r.get(name)) {
                    t = t.replace(&format!("{{{name}}}"), &put(py_strip(v)));
                }
            }
            t
        } else {
            format!("{place}{}", put(&text))
        }
    };
    if crate::easy::URL_OK.is_match(&target) {
        return ("url", target);
    }
    if crate::easy::SCHEME.is_match(&target) && !crate::easy::DRIVE.is_match(&target) {
        return ("", String::new());
    }
    ("file", target)
}

/// セルの値 → ファイルの場所。絶対パスはそのまま、相対パスは 参照ファイルの起点 から。
pub fn file_target(value: &str, base: &Path) -> Option<PathBuf> {
    let text = py_strip(value).trim_matches('"').to_string();
    if text.is_empty() {
        return None;
    }
    let p = PathBuf::from(&text);
    if !p.is_absolute() && !crate::easy::DRIVE.is_match(&text) {
        return Some(join(base, &text));
    }
    Some(norm(&p))
}

fn row_of(conn: &Connection, table: &str, rowid: i64) -> rusqlite::Result<Option<HashMap<String, String>>> {
    let mut st = conn.prepare(&format!("SELECT * FROM {} WHERE rowid = ?", q(table)))?;
    let names: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
    let mut rows = st.query([rowid])?;
    match rows.next()? {
        None => Ok(None),
        Some(r) => {
            let mut m = HashMap::new();
            for (i, n) in names.iter().enumerate() {
                m.insert(n.clone(), text_of(r.get_ref(i)?));
            }
            Ok(Some(m))
        }
    }
}

/// Python `int(str(rowid))`(だめなら None)。
fn rowid_of(v: Option<&Value>) -> Option<i64> {
    match v {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(x) => crate::pyval::parse_int(&str_of(x)).and_then(|n| i64::try_from(n).ok()),
    }
}

fn codes(t: &str) -> String {
    t.chars().map(|c| format!("U+{:04X}", c as u32)).collect::<Vec<_>>().join(" ")
}

/// 「表に入っていません」のとき、その行の DB の値の中身(文字の番号)を記録に残す。
fn log_mismatch(conn: &Connection, table: &str, column: &str, value: &str, rowid: Option<i64>) {
    use rusqlite::types::ValueRef;
    let actual: Option<(Value, String, String)> = rowid.and_then(|id| {
        conn.query_row(&format!("SELECT {c}, typeof({c}) FROM {t} WHERE rowid = ?", c = q(column), t = q(table)), [id], |r| {
            let v = r.get_ref(0)?;
            let (shown, code) = match v {
                ValueRef::Null => (Value::Null, String::new()),
                ValueRef::Integer(i) => (json!(i), codes(&i.to_string())),
                ValueRef::Real(f) => (json!(f), codes(&crate::pyval::sql_str(v))),
                ValueRef::Text(_) | ValueRef::Blob(_) => {
                    let s = crate::pyval::sql_str(v);
                    (Value::String(s.clone()), codes(&s))
                }
            };
            Ok((shown, r.get::<_, String>(1)?, code))
        }).ok()
    });
    let (shown, kind, code) = match &actual {
        Some((v, k, c)) => (crate::pyval::repr(v), k.clone(), c.clone()),
        None => ("None".to_string(), "None".to_string(), String::new()),
    };
    crate::logging::warn_fmt("simple_table", "表に入っていない値: 表=%s 列=%s 送った値=%r [%s] / その行(rowid=%s)の値=%r 型=%s [%s]", &format!(
        "表に入っていない値: 表={table} 列={column} 送った値={} [{}] / その行(rowid={})の値={shown} 型={kind} [{code}]",
        crate::pyval::repr(&Value::String(value.into())), codes(value), rowid.map(|r| r.to_string()).unwrap_or_else(|| "None".into())));
}

pub enum Where {
    Url(String),
    File(PathBuf),
    /// 値からファイルの場所が作れなかった(Python の target が None)
    NoFile,
}

/// 押したマスの行き先(Python `simple_table.resolve`)。**その表のその列に入っている値だけ**。
pub fn resolve(conn: &Connection, sf: &crate::settings_file::SettingsFile, table: &str, column: &str, value: &str, base: &Path, need: &str, rowid: Option<&Value>) -> Result<Where, String> {
    if !table_exists(conn, table) || !column_names(conn, table).iter().any(|c| c == column) {
        return Err("その表・列がありません。".into());
    }
    let settings = crate::simple::load(conn, sf, table);
    let Some(s) = settings.iter().find(|s| s.name == column) else { return Err("その表・列がありません。".into()) };
    let opens = s.click == CLICK_OPEN || s.click == CLICK_PREVIEW;
    if need == CLICK_OPEN && s.click != CLICK_OPEN {
        return Err(format!("「{column}」は現物を開く列ではありません(かんたん設定のクリックを「現物を開く」に)。"));
    }
    if need == CLICK_PREVIEW && s.input != "file" && !opens {
        return Err(format!("「{column}」は開く列ではありません(かんたん設定のクリックを「プレビュー」か、入力を「ファイル」に)。"));
    }
    let want = clean_value(value);
    let key_row = rowid_of(rowid);
    let mut hit = false;
    if let Some(id) = key_row {
        let got: Option<String> = conn.query_row(&format!("SELECT {} FROM {} WHERE rowid = ?", q(column), q(table)), [id], |r| r.get_ref(0).map(text_of)).ok();
        if got.map_or(false, |g| clean_value(&g) == want) {
            hit = true;
        }
    }
    if !hit {
        hit = conn.query_row(&format!("SELECT 1 FROM {} WHERE CAST({} AS TEXT) = ? LIMIT 1", q(table), q(column)), [value], |_| Ok(())).is_ok();
    }
    if !hit {
        if let Ok(mut st) = conn.prepare(&format!("SELECT DISTINCT {c} FROM {t} WHERE {c} IS NOT NULL", c = q(column), t = q(table))) {
            if let Ok(mut rows) = st.query([]) {
                while let Ok(Some(r)) = rows.next() {
                    if r.get_ref(0).map(text_of).map_or(false, |v| clean_value(&v) == want) {
                        hit = true;
                        break;
                    }
                }
            }
        }
    }
    if !hit {
        log_mismatch(conn, table, column, value, key_row);
        return Err("その値は表に入っていません(保存してから開いてください)。".into());
    }
    if opens {
        let cols = column_names(conn, table);
        let marks: Vec<String> = crate::easy::row_marks(&s.place).into_iter().filter(|m| cols.contains(m)).collect();
        let mut row = None;
        if !marks.is_empty() {
            let Some(key) = key_row else { return Err("どの行か分からないので開けません(一覧を読み直してください)。".into()) };
            let found = row_of(conn, table, key).map_err(|e| format!("SQL: {}", crate::simple::sql_err(&e)))?;
            let Some(found) = found else { return Err("その行はもうありません(一覧を読み直してください)。".into()) };
            if clean_value(found.get(column).map(String::as_str).unwrap_or("")) != clean_value(value) {
                return Err("その行の値が変わっています(一覧を読み直してください)。".into());
            }
            row = Some(found);
        }
        let (kind, target) = click_target(s, value, row.as_ref());
        return match kind {
            "" => Err(format!("この値は開けません(URL でもファイルの場所でもない): {value}")),
            "url" => Ok(Where::Url(target)),
            _ => Ok(file_target(&target, base).map_or(Where::NoFile, Where::File)),
        };
    }
    Ok(file_target(value, base).map_or(Where::NoFile, Where::File))
}

// ------------------------------------------------------------------
// フォルダの目録(サブフォルダも探す)
// ------------------------------------------------------------------
#[derive(Clone, Default)]
struct Stats {
    dirs: usize,
    files: usize,
    denied: usize,
    error: String,
    truncated: bool,
}

type Entry = (PathBuf, String, String);
static INDEX: LazyLock<Mutex<HashMap<String, (Instant, Vec<Entry>, Stats)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// フォルダの下の、開ける形式のファイル → (場所, 名前の比べる形, 拡張子を除いた比べる形)。
fn walk(folder: &Path) -> (Vec<Entry>, Stats) {
    let mut out: Vec<Entry> = Vec::new();
    let mut st = Stats::default();
    let mut stack: Vec<(PathBuf, usize)> = vec![(folder.to_path_buf(), 0)];
    while let Some((here, depth)) = stack.pop() {
        if out.len() >= MAX_WALK_FILES {
            st.truncated = true;
            break;
        }
        let entries: Vec<std::fs::DirEntry> = match std::fs::read_dir(&here).and_then(|rd| rd.collect::<std::io::Result<Vec<_>>>()) {
            Ok(v) => v,
            Err(e) => {
                st.denied += 1;
                if st.error.is_empty() {
                    st.error = format!("{}: {}", here.display(), crate::logging::os_error_text(&e, &here));
                }
                continue;
            }
        };
        st.dirs += 1;
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            let p = here.join(&name);
            if ft.is_dir() {
                if depth < MAX_WALK_DEPTH && !name.starts_with('.') {
                    stack.push((p, depth + 1));
                }
            } else if (ft.is_file() || (ft.is_symlink() && p.is_file())) && !name.starts_with("~$") {
                st.files += 1;
                if open_kind_of_suffix(&py_suffix(&name).to_lowercase()).is_some() {
                    out.push((p, crate::easy::name_key(&name), crate::easy::name_key(&py_stem(&name))));
                }
            }
        }
    }
    (out, st)
}

fn entries_stats(folder: &Path, fresh: bool) -> (Vec<Entry>, Stats, Duration) {
    let key = folder.display().to_string();
    {
        let g = INDEX.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, items, stats)) = g.get(&key) {
            if !fresh && at.elapsed() < INDEX_TTL {
                return (items.clone(), stats.clone(), at.elapsed());
            }
        }
    }
    let (items, stats) = walk(folder);
    INDEX.lock().unwrap_or_else(|e| e.into_inner()).insert(key, (Instant::now(), items.clone(), stats.clone()));
    (items, stats, Duration::ZERO)
}

/// ファイル名 → (比べ方, 拡張子まで比べるか)。
fn name_matcher(name: &str, how: &str) -> (Box<dyn Fn(&str, &str) -> bool>, bool) {
    let has_ext = open_kind_of_suffix(&py_suffix(&name.replace(WILD, "x")).to_lowercase()).is_some();
    if how == MATCH_TEXT && !name.contains(WILD) {
        let want = crate::easy::name_key(&if has_ext { name.to_string() } else { p_stem(name) });
        return (Box::new(move |full: &str, stem: &str| contains_token(if has_ext { full } else { stem }, &want)), has_ext);
    }
    if !name.contains(WILD) {
        let want = crate::easy::name_key(name);
        return (Box::new(move |full: &str, stem: &str| (if has_ext { full } else { stem }) == want), has_ext);
    }
    let pat = name.split(WILD).map(|p| regex::escape(&crate::easy::name_key(p))).collect::<Vec<_>>().join(".*");
    let rx = regex::Regex::new(&format!("(?s)^{pat}$")).expect("場所の決まりの形");
    (Box::new(move |full: &str, stem: &str| rx.is_match(if has_ext { full } else { stem })), has_ext)
}

/// Python `(?<![token])want(?![token])` の search(番号の続きは当たりにしない)。
fn contains_token(text: &str, want: &str) -> bool {
    let tok = |c: Option<char>| c.map_or(false, |c| TOKEN.contains(c));
    let mut starts: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    starts.push(text.len());
    for i in starts {
        if !text[i..].starts_with(want) {
            continue;
        }
        let before = text[..i].chars().next_back();
        let after = text[i + want.len()..].chars().next();
        if !tok(before) && !tok(after) {
            return true;
        }
    }
    false
}

/// そのファイル。無ければそのフォルダとサブフォルダから、名前が同じとみなせるものを探す。
pub fn find_files(path: &Path, how: &str) -> Vec<PathBuf> {
    if path.is_file() {
        return vec![path.to_path_buf()];
    }
    let folder = parent(path);
    if !folder.is_dir() {
        return vec![];
    }
    let (test, _) = name_matcher(&path_name(path), how);
    let pick = |items: &[Entry]| items.iter().filter(|(_, f, s)| test(f, s)).map(|x| x.0.clone()).collect::<Vec<_>>();
    let (items, _, age) = entries_stats(&folder, false);
    let mut hits = pick(&items);
    if hits.is_empty() && age > INDEX_RETRY {
        hits = pick(&entries_stats(&folder, true).0);
    }
    if hits.is_empty() {
        return vec![];
    }
    let order = |f: &Path| FIND_ORDER.iter().position(|e| *e == py_suffix(&path_name(f)).to_lowercase()).unwrap_or(FIND_ORDER.len());
    let mut keyed: Vec<(usize, f64, PathBuf)> = hits.into_iter().map(|f| (order(&f), -mtime(&f), f)).collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)));
    let mut best: Vec<((String, String), PathBuf)> = Vec::new();
    for (_, _, f) in keyed {
        let key = (parent(&f).display().to_string(), crate::easy::name_key(&py_stem(&path_name(&f))));
        if !best.iter().any(|(k, _)| *k == key) {
            best.push((key, f));
        }
    }
    let mut out: Vec<(bool, f64, PathBuf)> = best.into_iter().map(|(_, f)| (parent(&f) != folder, -mtime(&f), f)).collect();
    out.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)));
    out.into_iter().take(MAX_FOUND).map(|x| x.2).collect()
}

/// 同じ名前は無いが、似た名前のファイル(新しい順)。
pub fn near_files(path: &Path) -> Vec<PathBuf> {
    let folder = parent(path);
    if !folder.is_dir() {
        return vec![];
    }
    let (items, _, _) = entries_stats(&folder, false);
    let nm = path_name(path);
    let want = crate::easy::name_key(&if open_kind_of_suffix(&py_suffix(&nm).to_lowercase()).is_some() { py_stem(&nm) } else { nm.clone() });
    let mut hits: Vec<PathBuf> = Vec::new();
    let add = |p: &PathBuf, hits: &mut Vec<PathBuf>| {
        if !hits.contains(p) {
            hits.push(p.clone());
        }
    };
    let first = want.split('_').next().unwrap_or("").to_string();
    if want.contains('_') && !first.contains(WILD) {
        let no = first;
        let n = no.chars().count();
        for (p, _, stem) in &items {
            if !no.is_empty() && stem.starts_with(&no) && (stem.chars().count() == n || !"0123456789-.".contains(stem.chars().nth(n).unwrap_or(' '))) {
                add(p, &mut hits);
            }
        }
    } else if !want.contains(WILD) {
        let mut stems: Vec<(String, Vec<PathBuf>)> = Vec::new();
        for (p, _, stem) in &items {
            match stems.iter_mut().find(|(s, _)| s == stem) {
                Some((_, v)) => v.push(p.clone()),
                None => stems.push((stem.clone(), vec![p.clone()])),
            }
        }
        let names: Vec<String> = stems.iter().map(|x| x.0.clone()).collect();
        for stem in difflib::close_matches(&want, &names, MAX_NEAR, 0.75) {
            if let Some((_, ps)) = stems.iter().find(|(s, _)| *s == stem) {
                for p in ps {
                    add(p, &mut hits);
                }
            }
        }
    }
    let mut keyed: Vec<(f64, PathBuf)> = hits.into_iter().map(|f| (-mtime(&f), f)).collect();
    keyed.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    keyed.into_iter().take(MAX_NEAR).map(|x| x.1).collect()
}

/// 集めたファイル名を、探す名前に近い順に(「試す」で、本当に探したかを見せる)。
pub fn closest_names(path: &Path, how: &str) -> Map<String, Value> {
    const LIMIT: usize = 15;
    let (folder, nm) = local_paths::split(path);
    let mut out = Map::new();
    out.insert("reached".into(), json!(false));
    out.insert("folder".into(), json!(folder.display().to_string()));
    out.insert("collected".into(), json!(0));
    out.insert("dirs".into(), json!(0));
    out.insert("closest".into(), json!([]));
    if !local_paths::reachable(&folder) {
        return out;
    }
    let (items, stats, _) = entries_stats(&folder, false);
    out.insert("reached".into(), json!(true));
    out.insert("collected".into(), json!(items.len()));
    out.insert("dirs".into(), json!(stats.dirs));
    let (test, has_ext) = name_matcher(&nm, how);
    let want = crate::easy::name_key(&if has_ext { nm.replace(WILD, "") } else { p_stem(&nm).replace(WILD, "") });
    let mut scored: Vec<(f64, bool, &PathBuf)> = items.iter().map(|(p, full, stem)| {
        let hit = test(full, stem);
        let r = if hit { 1.0 } else { difflib::ratio(&want, if has_ext { full } else { stem }, false) };
        (r, hit, p)
    }).collect();
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.2.display().to_string().cmp(&b.2.display().to_string())));
    let closest: Vec<Value> = scored.into_iter().take(LIMIT).map(|(r, hit, p)| {
        let pp = parent(p);
        let rel = relative(&pp, &folder).unwrap_or_else(|| pp.display().to_string());
        json!({"name": path_name(p), "folder": if rel == "." { String::new() } else { rel }, "score": difflib::py_round(r * 100.0), "match": hit})
    }).collect();
    out.insert("closest".into(), json!(closest));
    out
}

/// 見つからなかった理由(フォルダに届かない・何を探したか・読めなかったフォルダ・打ち切り)。
pub fn explain_missing(path: &Path) -> String {
    let (folder, nm) = local_paths::split(path);
    if !local_paths::reachable(&folder) {
        return format!("探すフォルダに届きません: {}。{}", folder.display(), local_paths::unreachable_text(&folder));
    }
    let (_, st, _) = entries_stats(&folder, false);
    let how = if nm.contains(WILD) { "に当てはまる名前" } else { "と同じとみなせる名前" };
    let mut msg = format!("{} と、その下のフォルダ {} 個(ファイル {} 個)を探しましたが、「{nm}」{how}はありませんでした(全角・半角・大文字小文字・空白は問わずに比べています。名前の付け方が違うときは、場所の決まりに * を使うと幅を持たせられます)。",
        folder.display(), st.dirs.saturating_sub(1), crate::db_files::comma(st.files as i64));
    if st.denied > 0 {
        msg += &format!(" 読めなかったフォルダが {} 個あります({})。", st.denied, st.error);
    }
    if st.truncated {
        msg += &format!(" ファイルが多すぎるので {} 個で打ち切りました。", crate::db_files::comma(MAX_WALK_FILES as i64));
    }
    msg
}

// ------------------------------------------------------------------
// 道(Python `app/routes/files.py`)
// ------------------------------------------------------------------
const LOGGER: &str = "app.routes.files";

enum Got {
    Url(String),
    File(PathBuf),
    /// (探した場所, 候補, 一言)。同じ名前がいくつものフォルダにある・似た名前しか無い
    Choose(PathBuf, Vec<PathBuf>, String),
}

enum Refuse {
    /// 画面・答えに出す断り(文, 状態)
    Say(String, u16),
    /// 思わぬエラー(そのまま返す)
    Resp(Response),
}

fn html(status: u16, body: String) -> Response {
    let mut r = (StatusCode::from_u16(status).unwrap_or(StatusCode::OK), body).into_response();
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    r
}

/// 窓に出す断りの文。
fn page(message: &str, status: u16) -> Response {
    html(status, format!("<!doctype html><meta charset='utf-8'><title>プレビュー</title><body style='font-family:sans-serif;padding:24px'><p>{}</p></body>", h(message)))
}

/// URL のプレビュー: アプリの窓の中の枠に出す。
fn url_page(url: &str) -> Response {
    let u = h(url);
    let shown = h(&unquote(url));
    let body = format!(r#"<!doctype html><html lang="ja"><meta charset="utf-8"><title>{title}</title>
<style>html,body{{margin:0;height:100%;font:13px system-ui,"Yu Gothic UI",sans-serif}}
header{{display:flex;gap:10px;align-items:center;padding:6px 12px;border-bottom:1px solid #ccd5db;background:#eef3f5;color:#1b2730}}
header code{{overflow-wrap:anywhere}} a{{color:#0e6b84}} iframe{{border:0;width:100%;height:calc(100% - 40px)}}
@media (prefers-color-scheme: dark){{header{{background:#1a252c;color:#e2eaef;border-color:#2b3942}} a{{color:#5cc0d6}}}}</style>
<header><b>URL</b><code>{shown}</code><a id="ext" href="{u}" target="_blank" rel="noopener">既定のブラウザで開く</a>
<small>出ないときは、相手のページが枠の中に出すのを断っています。</small></header>
<iframe src="{u}" referrerpolicy="no-referrer"></iframe>
<script>/* デスクトップ版の窓は新しいタブを持たないので、外枠に既定のブラウザで開いてもらう */
document.getElementById("ext").addEventListener("click", function (e) {{
  var t = window.__TAURI__;
  if (t && t.core && t.core.invoke) {{ e.preventDefault(); t.core.invoke("open_external", {{ url: this.href }}); }}
}});</script></html>"#, title = h(url));
    html(200, body)
}

/// 候補の名札(探し始めたフォルダからの場所。/ で区切る)。
fn rel_or_name(p: &Path, base: &Path) -> String {
    relative(p, base).unwrap_or_else(|| path_name(p))
}

fn open_db(st: &AppState) -> Result<Connection, Refuse> {
    let sh = crate::shared::Shared::new(&st.settings, &st.conf);
    let conn = crate::db::connect(&sh.db_path()).map_err(|e| Refuse::Say(e.0, 409))?;
    match crate::setup::load_setup_full(&conn, &st.settings) {
        Ok(_) => Ok(conn),
        Err(crate::setup::SetupFail::Setup(m)) => Err(Refuse::Say(m, 409)),
        Err(crate::setup::SetupFail::Server(m)) => Err(Refuse::Resp(crate::web::server_error(&m))),
    }
}

/// (種類, 行き先)。rowid は場所の決まりに {列名} があるとき。pick は選んだ候補の名札。
fn where_(st: &AppState, table: &str, column: &str, value: &str, need: &str, rowid: Option<&Value>, pick: &str) -> Result<Got, Refuse> {
    let conn = open_db(st)?;
    let sf = crate::settings_file::SettingsFile::new(&st.settings, &st.conf);
    let base = crate::settings_page::ref_now(st).0;
    let target = match resolve(&conn, &sf, table, column, value, &base, need, rowid) {
        Err(e) if e.starts_with("SQL: ") => return Err(Refuse::Resp(crate::web::server_error(&e[5..]))),
        Err(e) => return Err(Refuse::Say(e, 403)),
        Ok(Where::Url(u)) => return Ok(Got::Url(u)),
        Ok(Where::NoFile) => return Err(Refuse::Say(format!("ファイルがありません: {value}"), 404)),
        Ok(Where::File(p)) => p,
    };
    let (target, note) = local_paths::reroute(&target);
    if !note.is_empty() {
        crate::logging::info(LOGGER, &note);
    }
    let how = crate::simple::load(&conn, &sf, table).into_iter().find(|s| s.name == column).map(|s| s.r#match).unwrap_or_default();
    let found = find_files(&target, &how);
    let tp = parent(&target);
    if !pick.is_empty() {
        let pool = if found.is_empty() { near_files(&target) } else { found };
        return match pool.into_iter().find(|f| rel_or_name(f, &tp) == pick) {
            Some(f) => Ok(Got::File(f)),
            None => Err(Refuse::Say("選んだファイルが見つかりません(動かされたかもしれません。もう一度押してください)。".into(), 404)),
        };
    }
    if found.len() > 1 {
        return Ok(Got::Choose(target, found, String::new()));
    }
    if found.is_empty() {
        let why = explain_missing(&target);
        crate::logging::info(LOGGER, &format!("ファイルがありません: {} / {why}", target.display()));
        let folder = local_paths::split(&target).0;
        if !local_paths::reachable(&folder) {
            return Err(Refuse::Say(format!("探すフォルダに届きません。{}かんたん設定の「場所」を直して「試す」で確かめてください。", local_paths::unreachable_text(&folder)), 404));
        }
        let near = near_files(&target);
        if !near.is_empty() {
            let note = format!("「{}」はありません。似た名前のファイルがあります。", path_name(&target));
            return Ok(Got::Choose(target, near, note));
        }
        return Err(Refuse::Say(format!("ファイルがありません: {}", path_name(&target)), 404));
    }
    Ok(Got::File(found.into_iter().next().unwrap()))
}

fn mtime_text(p: &Path) -> String {
    std::fs::metadata(p).and_then(|m| m.modified()).map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%Y/%m/%d %H:%M").to_string()).unwrap_or_default()
}

fn choices(target: &Path, found: &[PathBuf]) -> Vec<Value> {
    let tp = parent(target);
    found.iter().map(|f| {
        let fp = parent(f);
        let folder = if fp != tp { rel_or_name(&fp, &tp) } else { String::new() };
        json!({"pick": rel_or_name(f, &tp), "name": path_name(f), "folder": if folder.is_empty() { "(このフォルダ)".to_string() } else { folder },
               "mtime": mtime_text(f), "what": open_kind(f)})
    }).collect()
}

/// 問いの組(Python `request.args.items()`: 名前ごとに最初の値・出てきた順)。
fn query_pairs(q: Option<&str>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for pair in q.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let (k, v) = (crate::web::form_decode(k), crate::web::form_decode(v));
        if !out.iter().any(|(x, _)| *x == k) {
            out.push((k, v));
        }
    }
    out
}

fn arg(q: Option<&str>, key: &str) -> Option<String> {
    query_pairs(q).into_iter().find(|(k, _)| k == key).map(|x| x.1)
}

/// 同じ名前がいくつものフォルダにあるとき(または似た名前しか無いとき)、プレビューの窓で選ばせる。
fn choose_page(uri: &Uri, target: &Path, found: &[PathBuf], note: &str) -> Response {
    let args: Vec<(String, String)> = query_pairs(uri.query()).into_iter().filter(|(k, _)| !["pick", "go", "sheet"].contains(&k.as_str())).collect();
    let rows: String = choices(target, found).iter().map(|c| {
        let mut a = args.clone();
        a.push(("pick".into(), c["pick"].as_str().unwrap_or("").into()));
        let qs = a.iter().map(|(k, v)| format!("{}={}", quote_plus(k), quote_plus(v))).collect::<Vec<_>>().join("&");
        format!("<li><a href='{}'><b>{}</b> / {}</a><small>{}・{}</small></li>", h(&format!("{}?{qs}", uri.path())),
            h(c["folder"].as_str().unwrap_or("")), h(c["name"].as_str().unwrap_or("")), h(c["mtime"].as_str().unwrap_or("")), h(c["what"].as_str().unwrap_or("")))
    }).collect();
    let name = h(&path_name(target));
    let lead = if !note.is_empty() {
        format!("<p>{}</p><p>見るものを選んでください(新しい順)。</p>", h(note))
    } else {
        format!("<p>「{name}」と同じ名前のファイルが <b>{} か所</b>にあります。見るものを選んでください(新しい順)。</p>", found.len())
    };
    html(200, format!("<!doctype html><html lang='ja'><meta charset='utf-8'><title>{name} を選ぶ</title>\
<style>body{{font:14px system-ui,'Yu Gothic UI',sans-serif;padding:24px;color:#1b2730;background:#f6f8f9}}\
@media (prefers-color-scheme: dark){{body{{color:#e2eaef;background:#11191f}} a{{color:#7cc4e0}}}}\
ul{{list-style:none;padding:0;margin:12px 0}} li{{margin:0 0 8px}}\
a{{display:inline-block;padding:6px 10px;border:1px solid #9bb3bf;border-radius:6px;text-decoration:none;color:#0e6b84}}\
small{{margin-left:10px;color:#6b7c86}}</style>{lead}<ul>{rows}</ul></html>"))
}

fn suffix_of(p: &Path) -> String {
    py_suffix(&path_name(p))
}

/// この PC で Excel・Word に頼めるか(Python `office_bridge.available`: Windows で cscript と VBScript があるか)。
pub fn office_available() -> bool {
    cfg!(windows) && !cscript().is_empty() && worker_vbs().is_file()
}

pub fn worker_vbs() -> PathBuf {
    crate::app_config::app_root().join("dbviewer").join("office_bridge").join("office_pdf.vbs")
}

/// Python `office_bridge.cscript()`。
pub fn cscript() -> String {
    for name in ["cscript", "cscript.exe"] {
        if let Some(p) = which(name) {
            return p.display().to_string();
        }
    }
    let root = std::env::var("SystemRoot").or_else(|_| std::env::var("windir")).unwrap_or_else(|_| r"C:\Windows".into());
    let cand = PathBuf::from(root).join("System32").join("cscript.exe");
    if cand.is_file() { cand.display().to_string() } else { String::new() }
}

/// Python `shutil.which`(PATH から探す。Windows は PATHEXT も)。
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        let pe = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        let has = pe.split(';').any(|e| !e.is_empty() && name.to_lowercase().ends_with(&e.to_lowercase()));
        if has { vec![String::new()] } else { pe.split(';').filter(|e| !e.is_empty()).map(String::from).collect() }
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&path) {
        for e in &exts {
            let c = dir.join(format!("{name}{e}"));
            if c.is_file() && is_executable(&c) {
                return Some(c);
            }
        }
    }
    None
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(_p: &Path) -> bool {
    true
}

/// Excel・Word が PDF にするあいだの画面。すぐ同じ所を go=1 で開き直す。
fn waiting(target: &Path, app: &str) -> Response {
    let name = h(&path_name(target));
    html(200, format!("<!doctype html><html lang='ja'><meta charset='utf-8'><title>{name}</title>\
<style>body{{font:14px system-ui,'Yu Gothic UI',sans-serif;padding:32px;color:#1b2730;background:#f6f8f9}}\
@media (prefers-color-scheme: dark){{body{{color:#e2eaef;background:#11191f}}}}</style>\
<p><b>{name}</b></p><p>{app} で PDF にしています… (はじめは 10〜30 秒かかります。この窓は閉じずにお待ちください)</p>\
<script>var u=new URL(location.href);u.searchParams.set('go','1');location.replace(u.toString());</script></html>"))
}

fn pdf(data: Vec<u8>, stem: &str) -> Response {
    let mut r = Response::new(Body::from(data));
    let hs = r.headers_mut();
    hs.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/pdf"));
    hs.insert(header::CONTENT_DISPOSITION, HeaderValue::from_str(&format!("inline; filename*=UTF-8''{}.pdf", quote(stem, "/"))).unwrap());
    hs.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    r
}

/// Excel がシートごとに作った PDF。`sheet` が無ければシートのタブの画面、あればそのシートの PDF。
fn sheets_page(uri: &Uri, target: &Path, got: &crate::office_bridge::Converted) -> Response {
    let stem = py_stem(&path_name(target));
    if let Some(raw) = arg(uri.query(), "sheet") {
        let i = raw.parse::<usize>().ok().filter(|_| !raw.is_empty() && raw.chars().all(|c| c.is_ascii_digit()));
        let Some(sh) = i.and_then(|i| got.sheets.get(i)) else { return page("そのシートはありません。", 404) };
        if sh.data.is_empty() {
            return page(&format!("{}: {}", sh.name, if sh.note.is_empty() { "PDF にできませんでした" } else { &sh.note }), 422);
        }
        return pdf(sh.data.clone(), &format!("{stem}_{}", sh.name));
    }
    let mut args: Vec<(String, String)> = query_pairs(uri.query()).into_iter().filter(|(k, _)| k != "sheet").collect();
    match args.iter_mut().find(|(k, _)| k == "go") {
        Some(x) => x.1 = "1".into(),
        None => args.push(("go".into(), "1".into())),
    }
    let src = |i: usize| {
        let mut a = args.clone();
        a.push(("sheet".into(), i.to_string()));
        format!("{}?{}", uri.path(), a.iter().map(|(k, v)| format!("{}={}", quote_plus(k), quote_plus(v))).collect::<Vec<_>>().join("&"))
    };
    let rows: Vec<(String, bool, String)> = got.sheets.iter().map(|s| (s.name.clone(), !s.data.is_empty(), if s.data.is_empty() { "空".into() } else { String::new() })).collect();
    html(200, crate::office_preview::pdf_sheets_html(target, &rows, src, got.hidden_sheets))
}

/// .xls / .doc(や標準で読めなかったもの): その PC の Excel・Word に PDF にしてもらう。
fn via_office(uri: &Uri, target: &Path, table: &str, column: &str) -> Response {
    let app = crate::office_bridge::app_label(crate::office_bridge::kind_of(target));
    let name = path_name(target);
    if !office_available() {
        return page(&format!("{name} は {app} の形式です。この PC では {app} に頼めないので、プレビューできません(Windows で動かしてください)。「現物を開く」で見てください。"), 415);
    }
    if arg(uri.query(), "go").as_deref() != Some("1") {
        return waiting(target, app);
    }
    let started = Instant::now();
    let path_s = target.display().to_string();
    let got = match crate::office_bridge::convert(target) {
        Ok(g) => g,
        Err(e) => {
            crate::trace::event("file.preview_failed", &name, "WARN", Some(json!({"table": table, "column": column, "path": path_s, "code": e.code, "detail": e.detail})), &[]);
            return page(&format!("{name}: {e}"), 422);
        }
    };
    let sec = (started.elapsed().as_secs_f64() * 10.0).round_ties_even() / 10.0;
    crate::trace::event("file.preview", &name, "INFO", Some(json!({"table": table, "column": column, "path": path_s, "via": app, "as": got.kind, "sec": sec})), &[]);
    if got.kind == "sheets" {
        return sheets_page(uri, target, &got);
    }
    if got.kind == "pdf" {
        return pdf(got.data, &py_stem(&name));
    }
    let banner = format!("{app} で PDF にできなかったので、中身だけを出しています(書式・図は出しません)。");
    let made = if got.kind == "xlsx" { crate::office_preview::xlsx_html(target, Some(&got.data), &banner) } else { crate::office_preview::docx_html(target, Some(&got.data), &banner) };
    match made {
        Ok(t) => html(200, t),
        Err(crate::office_preview::PreviewError::Internal(m)) => crate::web::server_error(&m),
        Err(e) => page(&format!("{name}: {e}"), 415),
    }
}

fn refuse_page(r: Refuse) -> Response {
    match r {
        Refuse::Say(m, s) => page(&m, s),
        Refuse::Resp(r) => r,
    }
}

fn preview_inner(st: &AppState, uri: &Uri) -> Response {
    let qy = uri.query();
    let table = arg(qy, "table").unwrap_or_default();
    let column = arg(qy, "column").unwrap_or_default();
    let value = arg(qy, "value").unwrap_or_default();
    let rowid = arg(qy, "rowid").map(Value::String);
    let pick = arg(qy, "pick").unwrap_or_default();
    let target = match where_(st, &table, &column, &value, CLICK_PREVIEW, rowid.as_ref(), &pick) {
        Err(r) => return refuse_page(r),
        Ok(Got::Choose(t, f, n)) => return choose_page(uri, &t, &f, &n),
        Ok(Got::Url(u)) => {
            crate::trace::event("file.preview", &u, "INFO", Some(json!({"table": table, "column": column, "url": u})), &[]);
            return url_page(&u);
        }
        Ok(Got::File(p)) => p,
    };
    let suffix = suffix_of(&target).to_lowercase();
    let name = path_name(&target);
    if OFFICE_PREVIEW.contains(&suffix.as_str()) {
        let made = if suffix != ".docx" { crate::office_preview::xlsx_html(&target, None, "") } else { crate::office_preview::docx_html(&target, None, "") };
        return match made {
            Ok(t) => {
                crate::trace::event("file.preview", &name, "INFO", Some(json!({"table": table, "column": column, "path": target.display().to_string()})), &[]);
                html(200, t)
            }
            Err(crate::office_preview::PreviewError::Internal(m)) => crate::web::server_error(&m),
            Err(e) => {
                if !office_available() {
                    return page(&format!("{name}: {e}"), 415);
                }
                crate::logging::info(LOGGER, &format!("標準では読めないので Office に頼みます: {} ({e})", target.display()));
                via_office(uri, &target, &table, &column)
            }
        };
    }
    if !crate::office_bridge::kind_of(&target).is_empty() {
        return via_office(uri, &target, &table, &column);
    }
    let Some(mime) = PREVIEW_TYPES.iter().find(|(k, _)| *k == suffix).map(|x| x.1) else {
        let shown = suffix_of(&target);
        return page(&format!("この形式({})はプレビューできません: {name}", if shown.is_empty() { "拡張子なし".to_string() } else { shown }), 415);
    };
    let mut data = match std::fs::read(&target) {
        Ok(d) => d,
        Err(e) => return page(&format!("ファイルを読めません: {}", crate::logging::os_error_text(&e, &target)), 404),
    };
    let mut ctype = mime.to_string();
    if mime == "text/plain" {
        // 社内のテキストは Shift_JIS のことが多い。読めた文字コードで UTF-8 にそろえて見せる
        let body = data.strip_prefix(b"\xef\xbb\xbf".as_slice()).unwrap_or(&data);
        if let Ok(t) = std::str::from_utf8(body) {
            data = t.as_bytes().to_vec();
        } else if let Some(t) = encoding_rs::SHIFT_JIS.decode_without_bom_handling_and_without_replacement(&data) {
            data = t.into_owned().into_bytes();
        }
        ctype = "text/plain; charset=utf-8".into();
    }
    crate::trace::event("file.preview", &name, "INFO", Some(json!({"table": table, "column": column, "path": target.display().to_string()})), &[]);
    let mut r = Response::new(Body::from(data));
    let hs = r.headers_mut();
    hs.insert(header::CONTENT_TYPE, HeaderValue::from_str(&ctype).unwrap());
    hs.insert(header::CONTENT_DISPOSITION, HeaderValue::from_str(&format!("inline; filename*=UTF-8''{}", quote(&name, "/"))).unwrap());
    hs.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    r
}

pub async fn api_preview(State(st): State<St>, uri: Uri) -> Response {
    crate::trace::blocking(move || preview_inner(&st, &uri)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

fn body(h: &HeaderMap, b: &[u8]) -> Result<Map<String, Value>, Response> {
    body_obj(h, b).map_err(|e| crate::web::server_error(&e))
}

fn value_text(b: &Map<String, Value>) -> String {
    match b.get("value") {
        None | Some(Value::Null) => String::new(),
        Some(v) => str_of(v),
    }
}

fn check_inner(st: &AppState, hd: &HeaderMap, raw: &[u8]) -> Response {
    let b = match body(hd, raw) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let table = b.get("table").map(str_or_empty).unwrap_or_default();
    let column = b.get("column").map(str_or_empty).unwrap_or_default();
    let value = value_text(&b);
    let need = if b.get("need") == Some(&json!("open")) { CLICK_OPEN } else { CLICK_PREVIEW };
    let pick = b.get("pick").map(str_or_empty).unwrap_or_default();
    match where_(st, &table, &column, &value, need, b.get("rowid"), &pick) {
        Err(Refuse::Resp(r)) => r,
        Err(Refuse::Say(m, s)) => {
            crate::trace::event("file.missing", &m, "INFO", Some(json!({"table": table, "column": column, "value": value})), &[]);
            (StatusCode::from_u16(s).unwrap(), Json(json!({"error": {"code": "missing", "message": m}}))).into_response()
        }
        Ok(Got::Choose(t, f, note)) => {
            let message = if note.is_empty() {
                format!("「{}」と同じ名前のファイルが {} か所にあります。見るものを選んでください。", path_name(&t), f.len())
            } else {
                format!("{note} 見るものを選んでください。")
            };
            Json(json!({"ok": true, "kind": "choose", "choices": choices(&t, &f), "message": message})).into_response()
        }
        Ok(Got::Url(u)) => Json(json!({"ok": true, "kind": "url", "url": u})).into_response(),
        Ok(Got::File(p)) => Json(json!({"ok": true, "kind": "file", "name": path_name(&p)})).into_response(),
    }
}

/// その PC の既定のアプリで開く(Windows は Excel・Word・PDF の読み手)。
pub fn launch(p: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = p.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let verb: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
        // Python `os.startfile`(ShellExecute の "open")
        let got = unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), wide.as_ptr(), std::ptr::null(), std::ptr::null(), 1)
        } as isize;
        if got <= 32 {
            let e = std::io::Error::from_raw_os_error(got as i32);
            return Err(crate::logging::os_error_text(&e, p));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::process::CommandExt;
        let opener = which("xdg-open").or_else(|| which("open")).ok_or_else(|| "この PC には開くアプリがありません".to_string())?;
        std::process::Command::new(&opener)
            .arg(p)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn()
            .map(|_| ())
            .map_err(|e| crate::logging::os_error_text(&e, &opener))
    }
}

fn open_inner(st: &AppState, hd: &HeaderMap, raw: &[u8]) -> Response {
    let b = match body(hd, raw) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let table = b.get("table").map(str_or_empty).unwrap_or_default();
    let column = b.get("column").map(str_or_empty).unwrap_or_default();
    let value = value_text(&b);
    let pick = b.get("pick").map(str_or_empty).unwrap_or_default();
    let err = |s: u16, m: String| (StatusCode::from_u16(s).unwrap(), Json(json!({"error": {"code": "open", "message": m}}))).into_response();
    let target = match where_(st, &table, &column, &value, CLICK_OPEN, b.get("rowid"), &pick) {
        Err(Refuse::Resp(r)) => return r,
        Err(Refuse::Say(m, s)) => return err(s, m),
        Ok(Got::Choose(t, f, note)) => {
            let message = if note.is_empty() {
                format!("「{}」と同じ名前のファイルが {} か所にあります。開くものを選んでください。", path_name(&t), f.len())
            } else {
                format!("{note} 開くものを選んでください。")
            };
            return Json(json!({"ok": false, "kind": "choose", "choices": choices(&t, &f), "message": message})).into_response();
        }
        Ok(Got::Url(u)) => return Json(json!({"ok": true, "kind": "url", "url": u})).into_response(),
        Ok(Got::File(p)) => p,
    };
    let what = open_kind(&target);
    let name = path_name(&target);
    if what.is_empty() {
        let shown = suffix_of(&target);
        return err(415, format!("この形式({})は開きません: {name}(開けるのは Excel・Word・PDF・画像・テキスト)", if shown.is_empty() { "拡張子なし".to_string() } else { shown }));
    }
    if let Err(e) = launch(&target) {
        crate::logging::warn_fmt(LOGGER, "開けませんでした: %s (%s)", &format!("開けませんでした: {} ({e})", target.display()));
        return err(500, format!("開けませんでした: {e}"));
    }
    crate::trace::event("file.open", &name, "INFO", Some(json!({"table": table, "column": column, "path": target.display().to_string(), "kind": what})), &[]);
    Json(json!({"ok": true, "kind": "file", "what": what, "name": name, "message": format!("{what}で開きました: {name}")})).into_response()
}

pub async fn api_check(State(st): State<St>, headers: HeaderMap, b: Bytes) -> Response {
    crate::trace::blocking(move || check_inner(&st, &headers, &b)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

pub async fn api_open(State(st): State<St>, headers: HeaderMap, b: Bytes) -> Response {
    crate::trace::blocking(move || open_inner(&st, &headers, &b)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

// ------------------------------------------------------------------
// 場所の決まりを試す(Python `easy_setup.try_place`)
// ------------------------------------------------------------------
fn rel_easy(p: &Path, base: &Path) -> String {
    match relative(p, base) {
        None => p.display().to_string(),
        Some(r) if r == "." => "(このフォルダ)".into(),
        Some(r) => r,
    }
}

fn found_list(found: &[PathBuf], base: &Path) -> Vec<Value> {
    found.iter().map(|f| json!({"name": path_name(f), "folder": rel_easy(&parent(f), base)})).collect()
}

/// その場所の決まりで、表の行を使って本当に探してみる(保存はしない)。
pub fn try_place(conn: &Connection, table: &str, column: &str, place: &str, base: &Path, how: &str) -> Value {
    let cols = column_names(conn, table);
    if !table_exists(conn, table) || !cols.iter().any(|c| c == column) {
        return json!({"ok": false, "message": "その表・列がありません。"});
    }
    let problem = crate::easy::place_problem(place);
    let unknown: Vec<String> = crate::easy::row_marks(place).into_iter().filter(|m| !cols.contains(m)).collect();
    if !problem.is_empty() || !unknown.is_empty() {
        let m = if !problem.is_empty() { problem.to_string() } else { format!("{{{}}} という列は [{table}] にありません。", unknown[0]) };
        return json!({"ok": false, "message": m});
    }
    let mut setting = ColumnSetting::new(column);
    setting.click = CLICK_PREVIEW.into();
    setting.place = place.into();
    let rows: Vec<HashMap<String, String>> = (|| -> rusqlite::Result<Vec<HashMap<String, String>>> {
        let mut st = conn.prepare(&format!("SELECT * FROM {t} WHERE {c} IS NOT NULL AND CAST({c} AS TEXT) <> '' LIMIT 20", t = q(table), c = q(column)))?;
        let names: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
        let mut rows = st.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let mut m = HashMap::new();
            for (i, n) in names.iter().enumerate() {
                m.insert(n.clone(), text_of(r.get_ref(i)?));
            }
            out.push(m);
        }
        Ok(out)
    })().unwrap_or_default();
    if rows.is_empty() {
        return json!({"ok": false, "message": format!("「{column}」に値の入った行がありません。")});
    }
    let mut hits: Vec<(Value, Option<PathBuf>)> = Vec::new();
    let mut misses: Vec<(Value, Option<PathBuf>)> = Vec::new();
    let (mut tried, mut moved, mut moved_note) = (0usize, String::new(), String::new());
    for row in &rows {
        let value = py_strip(row.get(column).map(String::as_str).unwrap_or("")).to_string();
        let (kind, target) = click_target(&setting, &value, Some(row));
        if kind == "url" {
            return json!({"ok": true, "kind": "url", "value": value, "target": target, "tried": 1, "hit": 1, "message": format!("URL として開きます: {target}")});
        }
        if kind != "file" {
            continue;
        }
        tried += 1;
        let mut path = file_target(&target, base);
        if let Some(p) = path.clone() {
            let (np, note) = local_paths::reroute(&p);
            if !note.is_empty() && moved.is_empty() {
                moved = local_paths::split(&np).0.display().to_string();
                moved_note = note;
            }
            path = Some(np);
        }
        let found = path.as_ref().map(|p| find_files(p, how)).unwrap_or_default();
        let item = json!({"value": value, "target": path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "None".into()),
                          "found": path.as_ref().map(|p| found_list(&found, &parent(p))).unwrap_or_default()});
        if found.is_empty() { misses.push((item, path)) } else { hits.push((item, path)) }
    }
    if tried == 0 {
        return json!({"ok": false, "message": "開ける値の行がありません(URL でもファイルの場所でもない)。"});
    }
    let mut out = Map::new();
    out.insert("ok".into(), json!(true));
    out.insert("kind".into(), json!("file"));
    out.insert("tried".into(), json!(tried));
    out.insert("hit".into(), json!(hits.len()));
    let mut message = format!("先頭の {tried} 行で試しました: {} 行で見つかりました。", hits.len());
    if !moved.is_empty() {
        // 書いた場所のままでは届かず、読み替えて探した → 場所をそちらに直す案を出す
        let segs: Vec<&str> = place.split(['\\', '/']).collect();
        message += &format!(" {moved_note}。");
        if !segs[..segs.len() - 1].iter().any(|s| s.contains('{')) {
            let sep = if moved.contains('\\') { "\\" } else { "/" };
            out.insert("suggest".into(), json!(format!("{}{sep}{}", moved.trim_end_matches(['\\', '/']), segs[segs.len() - 1])));
            message += "場所をそちらに直してください。";
        }
    }
    if !misses.is_empty() && how != MATCH_TEXT {
        let could = misses.iter().filter(|(_, p)| p.as_ref().map_or(false, |p| !find_files(p, MATCH_TEXT).is_empty())).count();
        if could > 0 {
            out.insert("suggest_match".into(), json!(MATCH_TEXT));
            message += &format!(" 探し方を「文字列で探す」にすると、見つからなかった {} 行のうち {could} 行で見つかります(例: 0-1-1 で 0-1-1_ハンマーの取り扱い.xls)。", misses.len());
        }
    }
    out.insert("message".into(), json!(message));
    if let Some((item, _)) = hits.first() {
        out.insert("example".into(), item.clone());
    }
    if let Some((item, path)) = misses.first() {
        let mut item = item.as_object().cloned().unwrap_or_default();
        if let Some(p) = path {
            item.insert("why".into(), json!(explain_missing(p)));
            item.insert("near".into(), json!(found_list(&near_files(p), &parent(p))));
        }
        out.insert("missing".into(), Value::Object(item));
    }
    let pivot = misses.first().or(hits.first()).and_then(|x| x.1.clone());
    if let Some(pv) = pivot {
        let mut listing = closest_names(&pv, how);
        let (folder, nm) = local_paths::split(&pv);
        listing.insert("for".into(), json!(nm));
        if listing.get("reached") == Some(&json!(false)) {
            listing.insert("why".into(), json!(local_paths::unreachable_text(&folder)));
            listing.insert("tried".into(), json!(local_paths::diagnose(&folder)));
        }
        out.insert("listing".into(), Value::Object(listing));
    }
    Value::Object(out)
}

fn try_place_inner(st: &AppState, hd: &HeaderMap, raw: &[u8]) -> Response {
    let (conn, _setup) = match crate::list::open(st) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let b = match body(hd, raw) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let base = crate::settings_page::ref_now(st).0;
    let s = |k: &str| b.get(k).map(str_or_empty).unwrap_or_default();
    Json(try_place(&conn, &s("table"), &s("column"), py_strip(&s("place")), &base, &s("match"))).into_response()
}

pub async fn api_try_place(State(st): State<St>, headers: HeaderMap, b: Bytes) -> Response {
    crate::trace::blocking(move || try_place_inner(&st, &headers, &b)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_like_python() {
        assert_eq!(py_suffix("a.tar.gz"), ".gz");
        assert_eq!(py_suffix(".bashrc"), "");
        assert_eq!(py_suffix("a."), "");
        assert_eq!(py_stem("x.pdf"), "x");
        assert_eq!(p_stem("0-1-1*.PDF"), "0-1-1*");
        assert_eq!(p_stem("0-1-1.zip"), "0-1-1.zip");
        assert_eq!(quote("a b/ハ", "/"), "a%20b/%E3%83%8F");
        assert_eq!(quote_plus("a b/c"), "a+b%2Fc");
        assert_eq!(h("<a href='x'>&\""), "&lt;a href=&#x27;x&#x27;&gt;&amp;&quot;");
        assert_eq!(clean_value("\u{feff} 0-1-2\u{a0}"), "0-1-2");
    }

    #[test]
    fn token_search_like_python() {
        assert!(contains_token("0-1-1_はんまー", "0-1-1"));
        assert!(!contains_token("0-1-10_x", "0-1-1"));
        assert!(!contains_token("10-1-1", "0-1-1"));
        assert!(contains_token("作業0-1-1", "0-1-1"));
    }
}
