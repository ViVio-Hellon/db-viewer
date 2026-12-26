//! 設定画面(Python 版 `app/routes/settings.py` と `presenters/settings.py`)。
//!
//! 面: いまの状態・かんたん設定・接続先・参照/出力・動作・Access 取り込み・ログ・配布設定・この端末。
//! 表を持ってくる・Access 取り込み(長時間処理)は R6、ログの画面は R8 で移す。

use crate::auth::Auth;
use crate::db::{ID_TABLE, SET_TABLE};
use crate::list::{body_obj, refuse, truthy};
use crate::settings_file::{same_file, SettingsFile};
use crate::shared::Shared as SharedDb;
use crate::web::{AppState, Shared as St};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

pub const OK: &str = "ok";
pub const WARN: &str = "warn";
pub const NG: &str = "ng";
pub const INFO: &str = "info";

pub const TABS: [(&str, &str); 9] = [
    ("status", "いまの状態"),
    ("easy", "かんたん設定"),
    ("source", "接続先"),
    ("paths", "参照・出力"),
    ("behavior", "動作"),
    ("access", "Access 取り込み"),
    ("log", "ログ"),
    ("dist", "配布設定"),
    ("terminal", "この端末"),
];
pub const DEFAULT_TAB: &str = "status";
const FORMATS: [&str; 3] = ["csv", "tsv", "xlsx"];
const ENCODINGS: [(&str, &str); 2] = [("cp932", "Shift_JIS(CP932)"), ("utf-8-sig", "UTF-8(BOM 付き)")];
const MAX_LOG_KEEP_DAYS: i64 = 3650;
const DEFAULT_LOG_KEEP_DAYS: i64 = 90;
const REFUSE_BAD_INPUT: &str = "bad_input";
pub const MSG_DB_LOCKED: &str = "接続先を直すのは 編集可 の人か、管理者パスワードで鍵を開けたときだけです(かんたん設定 →「アクセス権限」の鍵と同じ)。";
const REF_KINDS: [&str; 7] = ["PDF", "ICON", "TXT", "XLS", "ZIP", "CSV", "DOCX"];

fn level_label(lv: &str) -> &'static str {
    match lv {
        OK => "問題なし",
        WARN => "要確認",
        NG => "足りません",
        _ => "情報",
    }
}

fn rank(lv: &str) -> i32 {
    match lv {
        OK => 1,
        WARN => 2,
        NG => 3,
        _ => 0,
    }
}

fn worst<'a>(levels: impl Iterator<Item = &'a str>) -> &'static str {
    let mut w = INFO;
    for l in levels {
        if rank(l) > rank(w) {
            w = match l {
                OK => OK,
                WARN => WARN,
                NG => NG,
                _ => INFO,
            };
        }
    }
    w
}

struct Check {
    label: String,
    value: String,
    level: &'static str,
    detail: String,
}

fn check(label: &str, value: impl Into<String>, level: &'static str, detail: impl Into<String>) -> Check {
    Check { label: label.into(), value: value.into(), level, detail: detail.into() }
}

struct Section {
    title: &'static str,
    mark: &'static str,
    action: (&'static str, &'static str),
    checks: Vec<Check>,
}

impl Section {
    fn new(title: &'static str, mark: &'static str, action: (&'static str, &'static str)) -> Self {
        Section { title, mark, action, checks: vec![] }
    }
    fn level(&self) -> &'static str {
        worst(self.checks.iter().map(|c| c.level))
    }
    /// 画面に出す形(`action` は API では {label, tab} か null、画面の型では [名前, 面])。
    fn dict(&self, for_page: bool) -> Value {
        let lv = self.level();
        let action = if for_page {
            json!([self.action.0, self.action.1])
        } else if self.action.0.is_empty() {
            Value::Null
        } else {
            json!({"label": self.action.0, "tab": self.action.1})
        };
        json!({"title": self.title, "mark": self.mark, "level": lv, "badge_tone": lv, "label": level_label(lv), "action": action,
               "checks": self.checks.iter().map(|c| json!({"label": c.label, "value": c.value, "level": c.level, "detail": c.detail})).collect::<Vec<_>>()})
    }
}

const FIX_SOURCE: (&str, &str) = ("接続先を直す", "source");
const FIX_EASY: (&str, &str) = ("かんたん設定で直す", "easy");

fn open_ro(path: &Path) -> rusqlite::Result<Connection> {
    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    c.busy_timeout(std::time::Duration::from_millis(crate::db::BUSY_TIMEOUT_MS))?;
    Ok(c)
}

fn db_section(db_path: Option<&Path>) -> Section {
    let mut s = Section::new("業務DB(接続先)", "Ｄ", FIX_SOURCE);
    let Some(p) = db_path else {
        s.checks.push(check("DB ファイル", "(決めていません)", NG, crate::db::MSG_NOT_SET));
        return s;
    };
    let shown = p.display().to_string();
    if !crate::db::file_ok(p) {
        s.checks.push(check("DB ファイル", shown, NG, "アクセス許可がないか、ファイルが存在しないため参照できません。接続先の DB ファイルのパスを確かめてください。Access(.accdb)からまだ変換していないなら「Access 取り込み」で変換します。"));
        return s;
    }
    let r = (|| -> Result<(u64, Vec<String>), String> {
        let size = std::fs::metadata(p).map_err(|e| crate::admin::io_text(&e))?.len();
        let c = open_ro(p).map_err(|e| crate::simple::sql_err(&e))?;
        let mut st = c.prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name").map_err(|e| crate::simple::sql_err(&e))?;
        let names = st.query_map([], |r| r.get::<_, String>(0)).and_then(|it| it.collect::<rusqlite::Result<Vec<_>>>()).map_err(|e| crate::simple::sql_err(&e))?;
        Ok((size, names))
    })();
    match r {
        Ok((size, names)) => {
            s.checks.push(check("DB ファイル", shown, OK, format!("{} バイト / 表 {}", crate::db_files::comma(size as i64), names.len())));
            let missing: Vec<&str> = [SET_TABLE, ID_TABLE].into_iter().filter(|t| !names.iter().any(|n| n == t)).collect();
            if missing.is_empty() {
                s.checks.push(check("設定の表", "そろっています", OK, format!("{SET_TABLE}、{ID_TABLE}")));
            } else {
                s.checks.push(check("設定の表", "無くても使えます", INFO, format!("無い表: {}(どの表も一覧で選んで見て直せます)", missing.join("、"))));
            }
        }
        Err(e) => s.checks.push(check("DB ファイル", shown, NG, format!("開けません: {e}"))),
    }
    s
}

fn rights_check(st: &AppState) -> Check {
    let me = match Auth::new(&st.settings, &st.conf).current() {
        Some(s) => format!("この PC は {}", s.label()),
        None => String::new(),
    };
    let o = crate::access::overview(st);
    let path = o["path"].as_str().unwrap_or("").to_string();
    if o["found"] != json!(true) {
        return check("直せる人", "設定ファイルのアクセス権限を読めません", WARN, format!("{path}: {} {me}", o["problem"].as_str().unwrap_or("")));
    }
    if o["rows"].as_i64().unwrap_or(0) == 0 {
        return check("直せる人", "誰でも(アクセス権限の表に行が無い)", INFO, "かんたん設定 → 権限 で行を足すと 編集可 / 閲覧のみ が効きます");
    }
    let n = o["edit_rows"].as_array().map_or(0, Vec::len);
    check("直せる人", format!("編集可 の行の人・PC({n} 行)"), OK, format!("{path} {me}"))
}

fn setup_section(st: &AppState, db_path: &Path) -> Section {
    let mut s = Section::new("一覧の表と列の設定", "設", FIX_EASY);
    if !crate::db::file_ok(db_path) {
        s.checks.push(check("検査", "DB ファイルが無いので確かめられません", INFO, ""));
        return s;
    }
    let conn = match open_ro(db_path) {
        Ok(c) => c,
        Err(e) => {
            s.checks.push(check("検査", "読めません", NG, crate::simple::sql_err(&e)));
            return s;
        }
    };
    let setup = match crate::setup::load_setup_full(&conn, &st.settings) {
        Ok(x) => x,
        Err(crate::setup::SetupFail::Setup(m)) => {
            s.checks.push(check("表示する表", "ありません", NG, m));
            return s;
        }
        Err(crate::setup::SetupFail::Server(m)) => {
            let m = m.split_once(": ").map(|(_, b)| b.to_string()).unwrap_or(m);
            s.checks.push(check("検査", "読めません", NG, m));
            return s;
        }
    };
    let has_general = crate::db::table_exists(&conn, SET_TABLE);
    let auto_conv = !crate::db::table_exists(&conn, &setup.general.conv_table());
    let g = &setup.general;
    s.checks.push(check("一覧の表", g.main_table.clone(), OK, if setup.auto_main { "一覧の上で選んだ表(この PC で覚える)" } else { "全般設定の「メインテーブル名」" }));
    s.checks.push(check("列の設定", "かんたん設定(表示・入力・印刷)", if auto_conv { INFO } else { OK }, format!("本体 {} 列", setup.main_columns.len())));
    s.checks.push(rights_check(st));
    if has_general {
        let or = |v: &str, d: &str| if v.is_empty() { d.to_string() } else { v.to_string() };
        s.checks.push(check("初期表示", or(&g.init_view, "(空 = 行数制限なし)"), INFO, ""));
        s.checks.push(check("初期フィルタ", or(&g.init_filter, "(なし)"), INFO, ""));
        s.checks.push(check("帳票", or(&g.report_str, "(なし)"), INFO, ""));
        s.checks.push(check("テーブル閲覧", or(&g.browse_str, "(空 = 全部の表)"), INFO, ""));
    }
    if !setup.column_problems.is_empty() {
        s.checks.push(check("CheckColumns(VBA 版の決まり)", "合っていない表があります", INFO, setup.column_problems.join("\n")));
    }
    if !auto_conv && !setup.format_ok {
        s.checks.push(check("formatCheck(_設定 の 11 列)", "要確認", WARN, "ﾃﾞｰﾀﾃｰﾌﾞﾙのﾌｫｰﾏｯﾄに問題があります。最新の書式になっているか確認してください。"));
    }
    s
}

/// Python `socket.gethostname()`。
pub fn host_name() -> String {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{ComputerNamePhysicalDnsHostname, GetComputerNameExW};
        let mut buf = [0u16; 256];
        let mut n: u32 = buf.len() as u32;
        if unsafe { GetComputerNameExW(ComputerNamePhysicalDnsHostname, buf.as_mut_ptr(), &mut n) } != 0 {
            return String::from_utf16_lossy(&buf[..n as usize]);
        }
        return std::env::var("COMPUTERNAME").unwrap_or_default();
    }
    #[cfg(not(windows))]
    {
        std::fs::read_to_string("/proc/sys/kernel/hostname")
            .or_else(|_| std::fs::read_to_string("/etc/hostname"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    }
}

fn terminal_values(st: &AppState) -> Value {
    let user = std::env::var("USERNAME").ok().filter(|s| !s.is_empty()).or_else(|| std::env::var("USER").ok()).unwrap_or_default();
    json!({
        "pc_name": host_name(),
        "user": user,
        "version": st.conf.version_label(),
        "app_root": crate::app_config::app_root().display().to_string(),
        "local_root": st.conf.local_root().display().to_string(),
        "log_dir": crate::logging::current_dir().display().to_string(),
        "config_path": st.settings.path().display().to_string(),
    })
}

fn version_problem(st: &AppState) -> String {
    let v = st.conf.version();
    let re = regex::Regex::new(r"^\d+\.\d+\.\d+$").unwrap();
    // Python の `$` は末尾の改行 1 つの前でも合う
    let body = v.strip_suffix('\n').unwrap_or(&v);
    if re.is_match(body) && body.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return String::new();
    }
    format!("版の書き方が違います: {}。config/app.json の version は「1.0.0」のように数字3つで書いてください。", crate::pyval::repr(&Value::String(v)))
}

fn terminal_section(st: &AppState) -> Section {
    let t = terminal_values(st);
    let g = |k: &str| t[k].as_str().unwrap_or("").to_string();
    let mut s = Section::new("この端末", "端", ("", ""));
    s.checks.push(check("PC 名", g("pc_name"), INFO, ""));
    s.checks.push(check("ログイン ID(OS)", if g("user").is_empty() { "(不明)".into() } else { g("user") }, INFO, ""));
    s.checks.push(check("版", g("version"), INFO, g("app_root")));
    s.checks.push(check("ローカル領域", g("local_root"), INFO, format!("ログ: {}", g("log_dir"))));
    let problem = version_problem(st);
    if !problem.is_empty() {
        s.checks.push(check("config/app.json", "要確認", WARN, problem));
    }
    if !st.conf.load_error.is_empty() {
        s.checks.push(check("config/app.json", "既定値で動作", WARN, st.conf.load_error.clone()));
    }
    s
}

fn writable(p: &Path) -> bool {
    std::fs::metadata(p).map(|m| !m.permissions().readonly()).unwrap_or(false)
}

fn folder_state(p: &Path, create_later: bool) -> Value {
    if p.is_dir() {
        return if writable(p) { json!({"level": OK, "text": "あります(書けます)"}) } else { json!({"level": WARN, "text": "ありますが、書き込めません"}) };
    }
    if create_later {
        return json!({"level": INFO, "text": "まだ無い(最初の保存で作ります)"});
    }
    json!({"level": WARN, "text": "見つかりません"})
}

fn setting_text(st: &AppState, key: &str) -> String {
    st.settings.get(key).map(|v| crate::pyval::str_or_empty(&v)).unwrap_or_default()
}

pub fn export_dir(st: &AppState) -> PathBuf {
    let text = crate::pyval::strip(&setting_text(st, "export_dir")).to_string();
    let default = st.conf.local_dir("work").join("出力");
    if text.is_empty() { default } else { crate::paths::resolve_dir(&text, &default) }
}

/// 参照ファイルの起点(Python `ref_base.current`)→ (場所, どこで決めたか, 入れてあった文字, 接続先の番号)。
pub fn ref_now(st: &AppState) -> (PathBuf, &'static str, String, Option<i64>) {
    let sh = SharedDb::new(&st.settings, &st.conf);
    let server = sh.server_dir();
    let db_text = sh.configured();
    let (conn_ref, no) = if db_text.is_empty() {
        (String::new(), None)
    } else {
        match SettingsFile::new(&st.settings, &st.conf).ref_dir_of(&db_text) {
            Ok(x) => x,
            Err(e) => {
                crate::logging::warn("ref_base", &format!("接続先の参照フォルダを読めませんでした: {}", crate::simple::sql_err(&e)));
                (String::new(), None)
            }
        }
    };
    if !conn_ref.is_empty() {
        return (crate::paths::resolve_dir(&conn_ref, &server), "connection", conn_ref, no);
    }
    let pc = crate::pyval::strip(&setting_text(st, "ref_dir")).to_string();
    if !pc.is_empty() {
        return (crate::paths::resolve_dir(&pc, &server), "pc", pc, None);
    }
    (server, "db", String::new(), None)
}

fn ref_label(source: &str, no: Option<i64>) -> String {
    match source {
        "connection" => format!("接続先 {} 番の「参照フォルダ」", no.map(|n| n.to_string()).unwrap_or_else(|| "None".into())),
        "pc" => "この PC の「参照ファイルの起点」".into(),
        _ => "DB ファイルのあるフォルダ".into(),
    }
}

fn ref_uses(db_path: &Path) -> Vec<Value> {
    let Ok(conn) = crate::db::connect(db_path) else { return vec![] };
    let general = crate::setup::load_general(&conn);
    if general.main_table.is_empty() {
        return vec![];
    }
    let Ok(conv) = crate::setup::load_conv_checked(&conn, &general.conv_table()) else { return vec![] };
    let mut out = Vec::new();
    for r in conv.rows {
        let kind = if r.dsp_type.is_empty() { String::new() } else { r.dsp_type.split('/').next().unwrap_or("").to_uppercase() };
        if REF_KINDS.contains(&kind.as_str()) {
            let parts: Vec<&str> = r.dsp_type.split('/').collect();
            let where_ = if parts.len() >= 3 && !parts[2].is_empty() {
                format!("相対: {}", parts[2])
            } else if parts.len() >= 2 && !parts[1].is_empty() {
                format!("絶対: {}", parts[1])
            } else {
                "アプリのフォルダ".into()
            };
            out.push(json!({"item": r.item, "kind": kind, "where": where_}));
        }
    }
    out
}

const REPORTS: [&str; 4] = ["REPORT", "SUITOUREPORT", "DAITYOREPORT", "GIKAKUREPORT"];

fn report_info(db_path: &Path) -> Value {
    let text = crate::db::connect(db_path).map(|c| crate::setup::load_general(&c).report_str).unwrap_or_default();
    if text.is_empty() {
        return json!({"setting": "", "proc": "", "level": INFO, "text": "全般設定「帳票」が空なので、一覧に「帳票」ボタンは出ません(「印刷」はいつでも使えます)。"});
    }
    let parts: Vec<&str> = text.split('/').collect();
    if !text.contains('/') || parts.len() < 4 {
        return json!({"setting": text, "proc": "", "level": WARN, "text": "正しくデータが設定されていません。"});
    }
    let proc_ = parts[3];
    if !REPORTS.contains(&proc_) {
        return json!({"setting": text, "proc": "", "level": WARN,
                      "text": format!("対象となるプログラムが存在しません。プログラム名を確認してください。\n指定プログラム : {proc_}\n候補プログラム : {}", REPORTS.join(","))});
    }
    let template: Vec<&str> = parts[..3].iter().copied().filter(|p| !p.is_empty()).collect();
    let template = template.join("/");
    let mut t = format!("帳票 {proc_} を印刷用の画面で出します。");
    if !template.is_empty() {
        t += &format!("原紙({template})は使いません。");
    }
    json!({"setting": text, "proc": proc_, "level": OK, "text": t})
}

fn wanted_log_dir(text: &str) -> PathBuf {
    if text.is_empty() { crate::logging::default_dir() } else { crate::logging::tool_log_dir(&crate::paths::resolve_dir(text, &crate::app_config::app_root())) }
}

/// Python `int(x)`(数・数の文字・真偽)。だめなら None。
fn py_int(v: &Value) -> Option<i64> {
    match v {
        Value::Bool(b) => Some(*b as i64),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
        Value::String(s) => crate::pyval::parse_int(s).and_then(|i| i64::try_from(i).ok()),
        _ => None,
    }
}

fn log_state(st: &AppState) -> Value {
    let text = crate::pyval::strip(&setting_text(st, "log_dir")).to_string();
    let wanted = wanted_log_dir(&text);
    let actual = crate::logging::current_dir();
    let mut state = folder_state(&actual, true);
    let mut problem = String::new();
    if wanted != actual {
        problem = format!("設定の出力先({})に書けないため、この PC の既定の場所に書いています(5 分ごとに試し直します)。", wanted.display());
        state = json!({"level": WARN, "text": "既定の場所に書いています"});
    }
    let keep = match st.settings.get("log_keep_days") {
        None => DEFAULT_LOG_KEEP_DAYS,
        Some(v) => py_int(&v).unwrap_or(DEFAULT_LOG_KEEP_DAYS),
    }
    .max(0);
    let today = crate::trace::read(1, true, 2000);
    let count = |lv: &str| today.iter().filter(|r| r.get("lv").and_then(Value::as_str) == Some(lv)).count();
    json!({
        "dir": text,
        "dir_real": actual.display().to_string(),
        "dir_default": crate::logging::default_dir().display().to_string(),
        "dir_state": state,
        "problem": problem,
        "keep_days": keep,
        "pc": crate::trace::pc_name(),
        "file": crate::trace::file_for_today().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        "errors_today": count("ERROR"),
        "warns_today": count("WARN"),
        "open_errors": crate::why_sheet::open_errors(crate::why_sheet::OPEN_DAYS),
        "open_days": 2,
        "can_open": cfg!(windows),
    })
}

fn choice(st: &AppState, key: &str, allowed: &[&str], default: &str) -> String {
    let v = setting_text(st, key);
    if allowed.contains(&v.as_str()) { v } else { default.into() }
}

struct View {
    sections: Vec<Section>,
    state: Map<String, Value>,
}

impl View {
    fn level(&self) -> &'static str {
        worst(self.sections.iter().map(|s| s.level()))
    }
}

fn build(st: &AppState) -> View {
    let sh = SharedDb::new(&st.settings, &st.conf);
    let db_text = sh.configured();
    let db_path = sh.db_path();
    let (ref_path, ref_source, ref_text, ref_no) = ref_now(st);
    let sections = vec![db_section(if db_text.is_empty() { None } else { Some(&db_path) }), setup_section(st, &db_path), terminal_section(st)];
    let exp = export_dir(st);
    let access_log = match st.settings.get("access_log") {
        None => true,
        Some(v) => truthy(Some(&v)),
    };
    let relogin = st.settings.get("relogin_minutes").filter(|v| truthy(Some(v))).and_then(|v| py_int(&v)).unwrap_or(0);
    let state = json!({
        "db_path_text": db_text,
        "db_path": if db_text.is_empty() { String::new() } else { db_path.display().to_string() },
        "export_dir": setting_text(st, "export_dir"),
        "export_dir_real": exp.display().to_string(),
        "export_dir_state": folder_state(&exp, true),
        "export_format": choice(st, "export_format", &FORMATS, "csv"),
        "export_encoding": choice(st, "export_encoding", &ENCODINGS.map(|e| e.0), "cp932"),
        "encodings": Value::Object(ENCODINGS.iter().map(|(k, v)| (k.to_string(), json!(v))).collect()),
        "can_open": cfg!(windows),
        "ref_dir": setting_text(st, "ref_dir"),
        "ref_dir_real": ref_path.display().to_string(),
        "ref_dir_state": folder_state(&ref_path, false),
        "ref_source": ref_label(ref_source, ref_no),
        "ref_conn": if ref_source == "connection" { ref_text } else { String::new() },
        "ref_uses": ref_uses(&db_path),
        "report": report_info(&db_path),
        "access_log": access_log,
        "relogin_minutes": relogin,
        "accdb_source": setting_text(st, "accdb_source"),
        "accdb_target": setting_text(st, "accdb_target"),
        "log": log_state(st),
        "terminal": terminal_values(st),
    });
    let Value::Object(state) = state else { unreachable!() };
    View { sections, state }
}

fn tab_badges(view: &View) -> Value {
    let mut out = Map::new();
    let lv = view.level();
    if lv == WARN || lv == NG {
        out.insert("status".into(), json!({"level": lv, "text": level_label(lv)}));
        out.insert("source".into(), json!({"level": lv, "text": level_label(lv)}));
    }
    let open = crate::why_sheet::open_errors(crate::why_sheet::OPEN_DAYS);
    let problem = view.state["log"]["problem"].as_str().unwrap_or("");
    if !problem.is_empty() {
        out.insert("log".into(), json!({"level": WARN, "text": "出力先"}));
    } else if open > 0 {
        out.insert("log".into(), json!({"level": WARN, "text": format!("エラー{open}件")}));
    }
    Value::Object(out)
}

fn to_dict(view: &View) -> Map<String, Value> {
    let lv = view.level();
    let mut out = Map::new();
    out.insert("level".into(), json!(lv));
    out.insert("level_label".into(), json!({OK: level_label(OK), WARN: level_label(WARN), NG: level_label(NG), INFO: level_label(INFO)}));
    out.insert("sections".into(), Value::Array(view.sections.iter().map(|s| s.dict(false)).collect()));
    for (k, v) in &view.state {
        out.insert(k.clone(), v.clone());
    }
    out.insert("tab_badges".into(), tab_badges(view));
    out
}

fn state_dict(st: &AppState) -> Map<String, Value> {
    to_dict(&build(st))
}

// ------------------------------------------------------------------
// 保存
// ------------------------------------------------------------------
struct SaveResult {
    ok: bool,
    message: String,
    reason: String,
    field: String,
}

fn saved(message: impl Into<String>) -> SaveResult {
    SaveResult { ok: true, message: message.into(), reason: String::new(), field: String::new() }
}

fn refused(message: impl Into<String>, reason: &str, field: &str) -> SaveResult {
    SaveResult { ok: false, message: message.into(), reason: reason.into(), field: field.into() }
}

fn save_db_path(st: &AppState, text: &str) -> SaveResult {
    let text = crate::pyval::strip(text).trim_matches('"').to_string();
    if text.is_empty() {
        st.settings.save("db_path", json!(""));
        return saved("DB ファイルを空にしました(一覧には何も出ません)。");
    }
    let path = crate::paths::resolve_dir(&text, &crate::app_config::app_root());
    let shown = path.display().to_string();
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if path.is_dir() {
        return refused(format!("フォルダではなく、DB ファイルを選んでください: {shown}"), REFUSE_BAD_INPUT, "db_path");
    }
    let suffix = crate::db_files::suffix_of(&path);
    if suffix == ".accdb" || suffix == ".mdb" {
        return refused("Access のファイルは直接は開けません。「Access 取り込み」で .sqlite3 にしてから選んでください。", REFUSE_BAD_INPUT, "db_path");
    }
    if !crate::db_files::SQLITE_SUFFIXES.contains(&suffix.as_str()) {
        return refused(format!("開けるのは .sqlite3 / .db のファイルです: {name}"), REFUSE_BAD_INPUT, "db_path");
    }
    if !path.is_file() {
        return refused(format!("アクセス許可がないか、ファイルが存在しないため参照できません。\n{shown}"), REFUSE_BAD_INPUT, "db_path");
    }
    let info = crate::db_files::inspect_sqlite(&path);
    let note = info.get("note").and_then(Value::as_str).unwrap_or("").to_string();
    if info.get("kind").and_then(Value::as_str) != Some(crate::db_files::KIND_OPEN) {
        return refused(format!("{name} は開けません: {note}"), REFUSE_BAD_INPUT, "db_path");
    }
    let sf = SettingsFile::new(&st.settings, &st.conf);
    let r = (|| -> rusqlite::Result<Option<SaveResult>> {
        if sf.find_db(&text)?.is_none() {
            if !Auth::new(&st.settings, &st.conf).ensure().can_edit() {
                return Ok(Some(refused("接続先に無い DB です。接続先を足すのは 編集可 の人だけです(接続先の一覧から選んでください)。", "level", "db_path")));
            }
            sf.add_db(&text)?;
        }
        Ok(None)
    })();
    match r {
        Ok(Some(refusal)) => return refusal,
        Ok(None) => {}
        Err(e) => return refused(format!("設定ファイルを開けないので、接続先に足せません: {}", crate::simple::sql_err(&e)), REFUSE_BAD_INPUT, "db_path"),
    }
    st.settings.save("db_path", json!(text));
    saved(format!("{name} を開きます({note})。"))
}

fn save_log_dir(st: &AppState, text: &str) -> SaveResult {
    let target = wanted_log_dir(text);
    let before = crate::logging::current_dir();
    if target == before {
        st.settings.save("log_dir", json!(text));
        crate::trace::set_log_dir_setting(text, &crate::app_config::app_root());
        return saved("");
    }
    let why = crate::logging::probe_writable(&target);
    if !why.is_empty() {
        return refused(format!("記録の置き場所に書き込めません: {}({why})", target.display()), REFUSE_BAD_INPUT, "log_dir");
    }
    let data = json!({"from": before.display().to_string(), "to": target.display().to_string()});
    crate::trace::event("log.moved", &format!("記録の置き場所を {} に移します", target.display()), "INFO", Some(data.clone()), &[]);
    let why = crate::logging::set_dir(&target);
    if !why.is_empty() {
        return refused(format!("記録の置き場所に書き込めません: {}({why})", target.display()), REFUSE_BAD_INPUT, "log_dir");
    }
    st.settings.save("log_dir", json!(text));
    crate::trace::set_log_dir_setting(text, &crate::app_config::app_root());
    crate::trace::event("log.moved", &format!("記録の置き場所を {} から移しました", before.display()), "INFO", Some(data), &[]);
    saved("")
}

fn save(st: &AppState, body: &Map<String, Value>) -> SaveResult {
    let mut message = "設定を保存しました。".to_string();
    let text_of = |k: &str| crate::pyval::str_or_empty(body.get(k).unwrap_or(&Value::Null));
    if body.contains_key("db_path") {
        let r = save_db_path(st, &text_of("db_path"));
        if !r.ok {
            return r;
        }
        message = r.message;
    }
    for key in ["export_dir", "ref_dir", "accdb_source"] {
        if body.contains_key(key) {
            st.settings.save(key, json!(crate::pyval::strip(&text_of(key))));
        }
    }
    if body.contains_key("export_format") {
        let f = text_of("export_format");
        if !FORMATS.contains(&f.as_str()) {
            return refused("形式は csv / tsv / xlsx のどれかにしてください。", REFUSE_BAD_INPUT, "export_format");
        }
        st.settings.save("export_format", json!(f));
    }
    if body.contains_key("export_encoding") {
        let e = text_of("export_encoding");
        if !ENCODINGS.iter().any(|x| x.0 == e) {
            return refused("文字コードの指定が正しくありません。", REFUSE_BAD_INPUT, "export_encoding");
        }
        st.settings.save("export_encoding", json!(e));
    }
    if body.contains_key("access_log") {
        st.settings.save("access_log", json!(truthy(body.get("access_log"))));
    }
    if body.contains_key("log_keep_days") {
        let keep = py_int(&body["log_keep_days"]).unwrap_or(-1);
        if !(0..=MAX_LOG_KEEP_DAYS).contains(&keep) {
            return refused(format!("残す日数は 0〜{MAX_LOG_KEEP_DAYS} の整数で入れてください(0 = 消さない)。"), REFUSE_BAD_INPUT, "log_keep_days");
        }
        st.settings.save("log_keep_days", json!(keep));
    }
    if body.contains_key("log_dir") {
        let r = save_log_dir(st, crate::pyval::strip(&text_of("log_dir")));
        if !r.ok {
            return r;
        }
    }
    if body.contains_key("relogin_minutes") {
        let v = &body["relogin_minutes"];
        let minutes = if truthy(Some(v)) { py_int(v) } else { Some(0) };
        let Some(m) = minutes else {
            return refused("無操作の分数は整数で入れてください。", REFUSE_BAD_INPUT, "relogin_minutes");
        };
        st.settings.save("relogin_minutes", json!(m.max(0)));
    }
    saved(message)
}

// ------------------------------------------------------------------
// 経路
// ------------------------------------------------------------------
fn bad_body(e: String) -> Response {
    refuse("bad_request", &e, StatusCode::BAD_REQUEST)
}

fn error_400(r: &SaveResult) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error": {"code": r.reason, "message": r.message, "field": r.field}}))).into_response()
}

macro_rules! blocking {
    ($name:ident, $inner:ident) => {
        pub async fn $name(State(st): State<St>, headers: HeaderMap, uri: Uri, b: Bytes) -> Response {
            crate::trace::blocking(move || $inner(&st, &headers, uri.query(), &b)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
        }
    };
}

blocking!(page, page_inner);
blocking!(api_state, state_inner);
blocking!(api_save, save_inner);
blocking!(api_db_files, db_files_inner);
blocking!(api_db_choices, db_choices_inner);
blocking!(api_db_forget, db_forget_inner);
blocking!(api_db_clear, db_clear_inner);
blocking!(api_open_db, open_db_inner);
blocking!(api_fs_list, fs_list_inner);
blocking!(api_dist_state, dist_state_inner);
blocking!(api_dist_export, dist_export_inner);
blocking!(api_dist_reapply, dist_reapply_inner);
blocking!(api_dist_remove, dist_remove_inner);
blocking!(api_dbs, dbs_inner);
blocking!(api_dbs_save, dbs_save_inner);
blocking!(api_dbs_delete, dbs_delete_inner);

fn page_inner(st: &AppState, h: &HeaderMap, _q: Option<&str>, _b: &[u8]) -> Response {
    let view = build(st);
    let state = to_dict(&view);
    let lv = view.level();
    let badge = if lv == WARN || lv == NG { Some((level_label(lv).to_string(), "todo".to_string())) } else { None };
    let base = crate::web::shell_context_badge(st, "settings", h, badge);
    let mut view_page = view.state.clone();
    view_page.insert("sections".into(), Value::Array(view.sections.iter().map(|s| s.dict(true)).collect()));
    let tabs: Vec<Value> = TABS.iter().map(|(k, l)| json!([k, l])).collect();
    let ctx = minijinja::context! {
        view => Value::Object(view_page),
        state => Value::Object(state.clone()),
        tabs => tabs,
        default_tab => DEFAULT_TAB,
        tab_badges => state["tab_badges"].clone(),
        level_label => state["level_label"].clone(),
        ..base
    };
    crate::web::render(st, "settings.html", ctx)
}

fn state_inner(st: &AppState, _h: &HeaderMap, _q: Option<&str>, _b: &[u8]) -> Response {
    Json(Value::Object(state_dict(st))).into_response()
}

fn save_inner(st: &AppState, h: &HeaderMap, _q: Option<&str>, b: &[u8]) -> Response {
    let body = match body_obj(h, b) {
        Ok(b) => b,
        Err(e) => return bad_body(e),
    };
    let r = save(st, &body);
    crate::trace::event("settings.save", &r.message, if r.ok { "INFO" } else { "WARN" }, Some(Value::Object(body.clone())), &[]);
    if !r.ok {
        return error_400(&r);
    }
    let mut out = state_dict(st);
    out.insert("message".into(), json!(r.message));
    Json(Value::Object(out)).into_response()
}

fn db_files_inner(st: &AppState, _h: &HeaderMap, q: Option<&str>, _b: &[u8]) -> Response {
    let sh = SharedDb::new(&st.settings, &st.conf);
    let text = crate::web::query_get(q, "path").unwrap_or_default();
    let text = crate::pyval::strip(&text);
    let folder = if text.is_empty() { sh.server_dir() } else { crate::paths::resolve_dir(text, &crate::app_config::app_root()) };
    let current = if sh.is_set() { Some(sh.db_path()) } else { None };
    Json(crate::db_files::scan(&folder, current.as_deref())).into_response()
}

fn can_edit(st: &AppState) -> bool {
    Auth::new(&st.settings, &st.conf).ensure().can_edit()
}

fn may_edit_dbs(st: &AppState) -> bool {
    can_edit(st) || crate::access::is_open()
}

fn db_choices_inner(st: &AppState, _h: &HeaderMap, _q: Option<&str>, _b: &[u8]) -> Response {
    Json(crate::db_files::choices(st, can_edit(st))).into_response()
}

fn clear_selection(st: &AppState) {
    st.settings.save("db_path", json!(""));
}

fn db_forget_inner(st: &AppState, h: &HeaderMap, _q: Option<&str>, b: &[u8]) -> Response {
    let body = match body_obj(h, b) {
        Ok(b) => b,
        Err(e) => return bad_body(e),
    };
    let path = body.get("path").map(crate::pyval::str_of).unwrap_or_default();
    let s = Auth::new(&st.settings, &st.conf).ensure();
    if !may_edit_dbs(st) {
        return refuse("level", MSG_DB_LOCKED, StatusCode::FORBIDDEN);
    }
    let sh = SharedDb::new(&st.settings, &st.conf);
    let root = crate::app_config::app_root();
    let current = sh.is_set() && same_file(&path, &sh.configured(), &root);
    let sf = SettingsFile::new(&st.settings, &st.conf);
    match sf.remove_db(&path) {
        Ok(true) => {}
        Ok(false) => return refuse("gone", "その接続先はもうありません。", StatusCode::NOT_FOUND),
        Err(e) => return crate::web::server_error(&format!("OperationalError: {}", crate::simple::sql_err(&e))),
    }
    if current {
        clear_selection(st);
    }
    crate::trace::event("db.forget", "接続先から外した", "INFO", Some(json!({"path": path, "by": s.user_id, "current": current})), &[]);
    let mut out = crate::db_files::choices(st, can_edit(st));
    out["cleared"] = json!(current);
    if current {
        out["message_done"] = json!("いま開いていた DB を接続先から外し、選択も外しました(ファイルは消していません)。");
    }
    Json(out).into_response()
}

fn db_clear_inner(st: &AppState, _h: &HeaderMap, _q: Option<&str>, _b: &[u8]) -> Response {
    let was = SharedDb::new(&st.settings, &st.conf).configured();
    clear_selection(st);
    crate::trace::event("db.clear", "見る DB の選択を外した", "INFO", Some(json!({"path": was})), &[]);
    let mut out = crate::db_files::choices(st, can_edit(st));
    out["message_done"] = json!(if was.is_empty() { "もともと選んでいません。" } else { "見る DB の選択を外しました(接続先の一覧はそのまま)。" });
    Json(out).into_response()
}

fn open_db_inner(st: &AppState, h: &HeaderMap, _q: Option<&str>, b: &[u8]) -> Response {
    let body = match body_obj(h, b) {
        Ok(b) => b,
        Err(e) => return bad_body(e),
    };
    let text = body.get("path").map(crate::pyval::str_of).unwrap_or_default();
    let r = save_db_path(st, &text);
    crate::trace::event("db.open", &r.message, if r.ok { "INFO" } else { "WARN" }, Some(json!({"path": body.get("path").cloned().unwrap_or(Value::Null)})), &[]);
    if !r.ok {
        return error_400(&r);
    }
    let mut out = state_dict(st);
    out.insert("message".into(), json!(r.message));
    Json(Value::Object(out)).into_response()
}

fn fs_list_inner(_st: &AppState, _h: &HeaderMap, q: Option<&str>, _b: &[u8]) -> Response {
    let path = crate::web::query_get(q, "path").unwrap_or_default();
    let access = crate::web::query_get(q, "access").as_deref() == Some("1");
    Json(crate::fs_browse::browse(&path, access)).into_response()
}

// ---- 配布設定 ----
fn dist_reply(st: &AppState, r: crate::distribution::DistResult) -> Response {
    crate::trace::event("distribution", &r.message, if r.ok { "INFO" } else { "WARN" }, None, &[]);
    if !r.ok {
        let status = match r.reason.as_str() {
            crate::distribution::REFUSE_NEED_PASSWORD => StatusCode::FORBIDDEN,
            crate::distribution::REFUSE_FAILED => StatusCode::INTERNAL_SERVER_ERROR,
            _ => StatusCode::BAD_REQUEST,
        };
        return refuse(&r.reason, &r.message, status);
    }
    Json(json!({"dist": crate::distribution::summary(st), "message": r.message})).into_response()
}

fn password_of(body: &Map<String, Value>) -> String {
    body.get("password").map(crate::pyval::str_of).unwrap_or_default()
}

fn dist_state_inner(st: &AppState, _h: &HeaderMap, _q: Option<&str>, _b: &[u8]) -> Response {
    Json(json!({"dist": crate::distribution::summary(st)})).into_response()
}

fn dist_export_inner(st: &AppState, h: &HeaderMap, _q: Option<&str>, b: &[u8]) -> Response {
    let body = match body_obj(h, b) {
        Ok(b) => b,
        Err(e) => return bad_body(e),
    };
    let items: Option<Vec<String>> = match body.get("items") {
        Some(Value::Array(a)) => a.iter().map(|x| x.as_str().map(str::to_string)).collect(),
        _ => None,
    };
    let Some(items) = items else {
        return refuse("bad_input", "入れる項目の形が違います。", StatusCode::BAD_REQUEST);
    };
    let r = crate::distribution::export(st, &password_of(&body), &items, truthy(body.get("contents")));
    dist_reply(st, r)
}

fn dist_reapply_inner(st: &AppState, h: &HeaderMap, _q: Option<&str>, b: &[u8]) -> Response {
    let body = match body_obj(h, b) {
        Ok(b) => b,
        Err(e) => return bad_body(e),
    };
    let r = crate::distribution::reapply(st, &password_of(&body));
    dist_reply(st, r)
}

fn dist_remove_inner(st: &AppState, h: &HeaderMap, _q: Option<&str>, b: &[u8]) -> Response {
    let body = match body_obj(h, b) {
        Ok(b) => b,
        Err(e) => return bad_body(e),
    };
    let r = crate::distribution::remove(st, &password_of(&body));
    dist_reply(st, r)
}

// ---- 接続先の登録 ----
fn db_table(st: &AppState) -> Result<Value, String> {
    let sh = SharedDb::new(&st.settings, &st.conf);
    let now = sh.configured();
    let root = crate::app_config::app_root();
    let sf = SettingsFile::new(&st.settings, &st.conf);
    let rows = sf.db_rows().map_err(|e| crate::simple::sql_err(&e))?;
    let rows: Vec<Value> = rows
        .into_iter()
        .map(|mut r| {
            let text = crate::pyval::strip(&crate::pyval::str_or_empty(r.get("パス").unwrap_or(&Value::Null))).to_string();
            let exists = !text.is_empty() && crate::paths::resolve_dir(&text, &root).is_file();
            r.insert("exists".into(), json!(exists));
            r.insert("current".into(), json!(!now.is_empty() && !text.is_empty() && same_file(&text, &now, &root)));
            Value::Object(r)
        })
        .collect();
    Ok(json!({"rows": rows, "file": sf.path().display().to_string(), "can_change": may_edit_dbs(st), "admin": crate::access::peek(), "current": now}))
}

fn dbs_inner(st: &AppState, _h: &HeaderMap, _q: Option<&str>, _b: &[u8]) -> Response {
    match db_table(st) {
        Ok(v) => Json(v).into_response(),
        Err(e) => refuse("unreadable", &format!("設定ファイルの接続先を読めません: {e}"), StatusCode::CONFLICT),
    }
}

fn obj_of(v: Option<&Value>) -> Option<Map<String, Value>> {
    match v {
        Some(Value::Object(m)) => Some(m.clone()),
        _ => None,
    }
}

fn dbs_save_inner(st: &AppState, h: &HeaderMap, _q: Option<&str>, b: &[u8]) -> Response {
    if !may_edit_dbs(st) {
        return refuse("locked", MSG_DB_LOCKED, StatusCode::FORBIDDEN);
    }
    let body = match body_obj(h, b) {
        Ok(b) => b,
        Err(e) => return bad_body(e),
    };
    let row = obj_of(body.get("row")).unwrap_or_default();
    let seen = obj_of(body.get("seen"));
    let sh = SharedDb::new(&st.settings, &st.conf);
    let root = crate::app_config::app_root();
    let was_current = seen.as_ref().map_or(false, |s| !s.is_empty())
        && sh.is_set()
        && same_file(&crate::pyval::str_or_empty(seen.as_ref().and_then(|s| s.get("パス")).unwrap_or(&Value::Null)), &sh.configured(), &root);
    let sf = SettingsFile::new(&st.settings, &st.conf);
    let (ok, mut message, no) = match sf.save_db_row(&row, seen.as_ref()) {
        Ok(x) => x,
        Err(e) => (false, format!("書けませんでした(ほかの PC が使っているかもしれません): {}", crate::simple::sql_err(&e)), 0),
    };
    let logged: Map<String, Value> = crate::settings_file::DB_COLUMNS.iter().map(|k| (k.to_string(), row.get(*k).cloned().unwrap_or(Value::Null))).collect();
    crate::trace::event("dbs.save", &message, if ok { "INFO" } else { "WARN" }, Some(json!({"no": no, "row": logged})), &[]);
    if !ok {
        return refuse("refused", &message, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let full = sf
        .db_rows()
        .ok()
        .and_then(|rows| rows.into_iter().find(|r| r.get("管理番号").and_then(Value::as_i64) == Some(no)))
        .map(|r| crate::pyval::strip(&crate::pyval::str_or_empty(r.get("パス").unwrap_or(&Value::Null))).to_string())
        .unwrap_or_default();
    if was_current && !full.is_empty() && !same_file(&full, &sh.configured(), &root) {
        st.settings.save("db_path", json!(full));
        message += " いま開いている DB だったので、この PC の選択も新しいパスにしました。";
    }
    match db_table(st) {
        Ok(mut out) => {
            out["message"] = json!(message);
            out["reload"] = json!(was_current);
            Json(out).into_response()
        }
        Err(e) => crate::web::server_error(&format!("OperationalError: {e}")),
    }
}

fn dbs_delete_inner(st: &AppState, h: &HeaderMap, _q: Option<&str>, b: &[u8]) -> Response {
    if !may_edit_dbs(st) {
        return refuse("locked", MSG_DB_LOCKED, StatusCode::FORBIDDEN);
    }
    let body = match body_obj(h, b) {
        Ok(b) => b,
        Err(e) => return bad_body(e),
    };
    let no = crate::pyval::str_or_empty(body.get("no").unwrap_or(&Value::Null));
    // Python `str.isdigit()`(空は通さない)
    let Some(n) = (if !no.is_empty() && no.chars().all(|c| c.is_ascii_digit()) { no.parse::<i64>().ok() } else { None }) else {
        return refuse("bad_input", "消す行が分かりません。", StatusCode::BAD_REQUEST);
    };
    let seen = obj_of(body.get("seen"));
    let sf = SettingsFile::new(&st.settings, &st.conf);
    let (ok, mut message, gone) = match sf.delete_db_row(n, seen.as_ref()) {
        Ok(x) => x,
        Err(e) => (false, format!("消せませんでした(ほかの PC が使っているかもしれません): {}", crate::simple::sql_err(&e)), None),
    };
    let logged = gone.clone().map(Value::Object).or_else(|| seen.clone().map(Value::Object)).unwrap_or(Value::Null);
    crate::trace::event("dbs.delete", &message, if ok { "INFO" } else { "WARN" }, Some(json!({"no": n, "row": logged})), &[]);
    if !ok {
        return refuse("refused", &message, StatusCode::CONFLICT);
    }
    let sh = SharedDb::new(&st.settings, &st.conf);
    let root = crate::app_config::app_root();
    let current = gone.as_ref().map_or(false, |g| !g.is_empty())
        && sh.is_set()
        && same_file(&crate::pyval::str_or_empty(gone.as_ref().and_then(|g| g.get("パス")).unwrap_or(&Value::Null)), &sh.configured(), &root);
    if current {
        clear_selection(st);
        message += " いま開いていた DB だったので、見る DB の選択も外しました。";
    }
    match db_table(st) {
        Ok(mut out) => {
            out["message"] = json!(message);
            out["reload"] = json!(current);
            Json(out).into_response()
        }
        Err(e) => crate::web::server_error(&format!("OperationalError: {e}")),
    }
}

