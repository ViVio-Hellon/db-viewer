//! 配布設定(Python 版 `distribution.py`)── 1 台で決めた設定を、配った先の PC でそのまま使う。
//!
//! `配布設定\` の中身:
//!     設定.json            設定ファイルの場所・開く DB・参照/出力/記録の置き場所・管理者パスワード(撹拌した値)…
//!     設定ファイル.json    設定ファイルの中身(接続先・かんたん設定・アクセス権限)。選んだときだけ
//!     はじめに読む.txt     何が入っているか・配った先で何が起きるか
//!
//! 読み込むときの決まり: **その PC で変えたものは上書きしない**(新しい配布設定なら、前の配布のまま
//! 変えていない項目は入れ替える)。書き出す・消す・読み込み直すには管理者パスワードが要る。

use crate::settings_file::{self, SettingsFile};
use crate::web::AppState;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const SETTINGS_NAME: &str = "設定.json";
pub const CONTENTS_NAME: &str = "設定ファイル.json";
pub const README_NAME: &str = "はじめに読む.txt";
pub const FORMAT: i64 = 1;
pub const KEY_APPLIED: &str = "distribution_applied";
pub const CONTENTS: &str = "settings_contents";
pub const CONTENTS_LABEL: &str = "設定ファイルの中身(接続先・かんたん設定・アクセス権限)";
pub const REFUSE_NEED_PASSWORD: &str = "need_password";
pub const REFUSE_BAD_INPUT: &str = "bad_input";
pub const REFUSE_FAILED: &str = "failed";

/// (鍵, 画面の名前, 既定で入れるか)。鍵は user_config.json の鍵そのもの。
pub const ITEMS: [(&str, &str, bool); 13] = [
    ("settings_file", "設定ファイルの場所(権限・かんたん設定・接続先)", true),
    ("db_path", "開く DB", true),
    ("ref_dir", "参照ファイルの起点", true),
    ("export_dir", "出力先", true),
    ("export_format", "出力の形式", true),
    ("export_encoding", "出力の文字コード", true),
    ("log_dir", "記録(ログ)の置き場所", true),
    ("log_keep_days", "記録を残す日数", true),
    ("access_log", "Access.log を書く", true),
    ("relogin_minutes", "無操作で再ログイン(分)", true),
    ("accdb_source", "Access 取り込みの元(.accdb)", false),
    ("accdb_target", "Access 取り込みの保存先", false),
    ("admin_password", "管理者パスワード", true),
];
const PATH_KEYS: [&str; 7] = ["settings_file", "db_path", "ref_dir", "export_dir", "log_dir", "accdb_source", "accdb_target"];

fn label_of(key: &str) -> &'static str {
    ITEMS.iter().find(|i| i.0 == key).map(|i| i.1).unwrap_or("")
}

fn is_item(key: &str) -> bool {
    ITEMS.iter().any(|i| i.0 == key)
}

const LOG: &str = "distribution";

pub fn dir() -> PathBuf {
    match std::env::var("DBVIEWER_DISTRIBUTION_DIR") {
        Ok(v) if !v.is_empty() => PathBuf::from(v),
        _ => crate::app_config::app_root().join("配布設定"),
    }
}

fn settings_path(base: &Path) -> PathBuf {
    base.join(SETTINGS_NAME)
}

fn contents_path(base: &Path) -> PathBuf {
    base.join(CONTENTS_NAME)
}

fn now_text() -> String {
    chrono::Local::now().format("%Y/%m/%d %H:%M:%S").to_string()
}

/// Python `platform.node()`。
fn node_name() -> String {
    crate::settings_page::host_name()
}

fn digest(data: &Value) -> String {
    let text = crate::trace::py_json_sorted(data);
    let h = Sha256::digest(text.as_bytes());
    h.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Default)]
pub struct DistResult {
    pub ok: bool,
    pub message: String,
    pub reason: String,
    pub applied: Vec<String>,
    pub kept: Vec<String>,
}

fn refuse(message: impl Into<String>, reason: &str) -> DistResult {
    DistResult { ok: false, message: message.into(), reason: reason.into(), ..Default::default() }
}

// ------------------------------------------------------------------
// 設定ファイルの中身(JSON にして配る)
// ------------------------------------------------------------------
fn sql_to_json(v: rusqlite::types::ValueRef<'_>) -> Value {
    use rusqlite::types::ValueRef as V;
    match v {
        V::Null => Value::Null,
        V::Integer(i) => Value::from(i),
        V::Real(f) => serde_json::Number::from_f64(f).map(Value::Number).unwrap_or(Value::Null),
        V::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
        V::Blob(b) => Value::String(String::from_utf8_lossy(b).into_owned()),
    }
}

/// 設定ファイルの 3 つの表の行。ファイルが無ければ None。
pub fn dump_contents(p: &Path) -> rusqlite::Result<Option<Map<String, Value>>> {
    if !p.is_file() {
        return Ok(None);
    }
    let conn = Connection::open_with_flags(p, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_secs(10))?;
    let have: Vec<String> = conn.prepare("SELECT name FROM sqlite_master WHERE type='table'")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    let mut out = Map::new();
    for (table, cols) in settings_file::tables() {
        if !have.iter().any(|h| h == table) {
            out.insert(table.into(), json!([]));
            continue;
        }
        let names: Vec<String> = conn.prepare(&format!("PRAGMA table_info(\"{table}\")"))?.query_map([], |r| r.get(1))?.collect::<rusqlite::Result<_>>()?;
        let usec: Vec<&str> = cols.iter().copied().filter(|c| names.iter().any(|n| n == c)).collect();
        let sql = format!("SELECT {} FROM \"{table}\" ORDER BY rowid", usec.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", "));
        let mut st = conn.prepare(&sql)?;
        let rows: Vec<Value> = st
            .query_map([], |r| {
                let mut m = Map::new();
                for (i, c) in usec.iter().enumerate() {
                    m.insert(c.to_string(), sql_to_json(r.get_ref(i)?));
                }
                Ok(Value::Object(m))
            })?
            .collect::<rusqlite::Result<_>>()?;
        out.insert(table.into(), Value::Array(rows));
    }
    Ok(Some(out))
}

/// 読んだ中身を、知っている表・列だけにする。形が違えば None。
fn clean_contents(data: Option<&Value>) -> Option<Map<String, Value>> {
    let Some(Value::Object(data)) = data else { return None };
    let mut out = Map::new();
    for (table, cols) in settings_file::tables() {
        let rows = match data.get(table) {
            None => vec![],
            Some(v) if !crate::list::truthy(Some(v)) => vec![],
            Some(Value::Array(a)) => a.clone(),
            Some(_) => return None,
        };
        let rows: Vec<Value> = rows
            .iter()
            .filter_map(|r| match r {
                Value::Object(m) => Some(Value::Object(cols.iter().filter(|c| m.contains_key(**c)).map(|c| (c.to_string(), m[*c].clone())).collect())),
                _ => None,
            })
            .collect();
        out.insert(table.into(), Value::Array(rows));
    }
    Some(out)
}

fn replace(src: &Path, target: &Path) -> std::io::Result<()> {
    let tries = 5;
    for attempt in 1..=tries {
        match std::fs::rename(src, target) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && attempt < tries => {
                std::thread::sleep(Duration::from_millis(200 * attempt as u64));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// 中身から設定ファイルを作る(あれば置き換える)。隣に作ってから差し替える。
pub fn write_contents(target: &Path, contents: &Map<String, Value>) -> Result<(), String> {
    if let Some(d) = target.parent() {
        std::fs::create_dir_all(d).map_err(|e| crate::admin::io_text(&e))?;
    }
    let tmp = target.with_file_name(format!("{}.配布から", target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
    if tmp.exists() {
        std::fs::remove_file(&tmp).map_err(|e| crate::admin::io_text(&e))?;
    }
    (|| -> rusqlite::Result<()> {
        let conn = Connection::open(&tmp)?;
        settings_file::create_tables(&conn)?;
        conn.execute_batch("BEGIN")?;
        for (table, rows) in contents {
            let Some((_, cols)) = settings_file::tables().into_iter().find(|(t, _)| t == table) else { continue };
            for row in rows.as_array().map(Vec::as_slice).unwrap_or(&[]) {
                let Value::Object(m) = row else { continue };
                let use_cols: Vec<&str> = cols.iter().copied().filter(|c| m.contains_key(*c)).collect();
                if use_cols.is_empty() {
                    continue;
                }
                let sql = format!(
                    "INSERT INTO \"{table}\" ({}) VALUES ({})",
                    use_cols.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", "),
                    use_cols.iter().map(|_| "?").collect::<Vec<_>>().join(", ")
                );
                let vals: Vec<rusqlite::types::Value> = use_cols.iter().map(|c| settings_file::json_to_sql(&m[*c])).collect();
                conn.execute(&sql, rusqlite::params_from_iter(vals))?;
            }
        }
        conn.execute_batch("COMMIT")
    })()
    .map_err(|e| crate::simple::sql_err(&e))?;
    replace(&tmp, target).map_err(|e| crate::admin::io_text(&e))?;
    settings_file::forget_ready(target);
    Ok(())
}

fn replace_file(target: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = target.with_file_name(format!("{}.書き出し中", target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
    let r = std::fs::write(&tmp, data).and_then(|_| replace(&tmp, target));
    if tmp.exists() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// 名前の . と .. を畳み、あるところまでは本当の場所にする(Python `Path.resolve()`)。
fn resolve_loose(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(p) };
    let mut norm = PathBuf::new();
    for c in abs.components() {
        match c {
            std::path::Component::ParentDir => {
                norm.pop();
            }
            std::path::Component::CurDir => {}
            other => norm.push(other.as_os_str()),
        }
    }
    let mut base = norm.clone();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(real) = std::fs::canonicalize(&base) {
            let mut out = real;
            for r in rest.iter().rev() {
                out.push(r);
            }
            return out;
        }
        match (base.file_name().map(|n| n.to_os_string()), base.parent().map(Path::to_path_buf)) {
            (Some(n), Some(parent)) => {
                rest.push(n);
                base = parent;
            }
            _ => return norm,
        }
    }
}

/// この PC の中だけの場所か(ローカル領域・この人のフォルダ)。共有フォルダは違う。
pub fn is_here(st: &AppState, p: &Path) -> bool {
    let text = p.display().to_string();
    if text.starts_with("\\\\") || text.starts_with("//") {
        return false;
    }
    let mut roots = vec![st.conf.local_root()];
    let home = std::env::var("USERPROFILE").ok().filter(|s| !s.is_empty()).or_else(|| std::env::var("HOME").ok()).unwrap_or_default();
    if !home.is_empty() {
        roots.push(PathBuf::from(home));
    }
    let rp = resolve_loose(p);
    roots.iter().any(|r| rp.starts_with(resolve_loose(r)))
}

// ------------------------------------------------------------------
// 読む
// ------------------------------------------------------------------
pub struct Bundle {
    pub settings: Map<String, Value>,
    pub contents: Option<Map<String, Value>>,
    pub created_at: String,
    pub created_on: String,
}

impl Bundle {
    fn fingerprint(&self) -> String {
        digest(&json!({"settings": self.settings, "contents": self.contents}))
    }
}

fn read_json(p: &Path) -> Result<Value, String> {
    let bytes = std::fs::read(p).map_err(|e| crate::admin::io_text(&e))?;
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    serde_json::from_str(text).map_err(|e| e.to_string())
}

fn str_meta(m: &Map<String, Value>, k: &str) -> String {
    match m.get(k) {
        None => String::new(),
        Some(v) => crate::pyval::str_of(v),
    }
}

/// 置いてある配布設定。無い・読めない・形が違うなら None。
pub fn read(base: &Path) -> Option<Bundle> {
    if !base.is_dir() {
        return None;
    }
    let mut settings = Map::new();
    let mut meta = Map::new();
    let path = settings_path(base);
    if path.exists() {
        let data = match read_json(&path) {
            Ok(d) => d,
            Err(e) => {
                crate::logging::warn(LOG, &format!("配布設定を読めませんでした: {e}"));
                return None;
            }
        };
        match data {
            Value::Object(m) if m.get("format") == Some(&json!(FORMAT)) => {
                if let Some(Value::Object(raw)) = m.get("settings") {
                    for (k, v) in raw {
                        if is_item(k) {
                            settings.insert(k.clone(), v.clone());
                        }
                    }
                }
                meta = m;
            }
            _ => {
                crate::logging::warn(LOG, &format!("配布設定の形が違うため読みません: {}", path.display()));
                return None;
            }
        }
    }
    let mut contents = None;
    let cpath = contents_path(base);
    if cpath.exists() {
        match read_json(&cpath) {
            Ok(Value::Object(m)) => contents = clean_contents(m.get("tables")),
            Ok(_) => crate::logging::warn(LOG, "配布設定の設定ファイルの中身を読めませんでした: 'list' object has no attribute 'get'"),
            Err(e) => crate::logging::warn(LOG, &format!("配布設定の設定ファイルの中身を読めませんでした: {e}")),
        }
    }
    if settings.is_empty() && contents.is_none() {
        return None;
    }
    Some(Bundle { settings, contents, created_at: str_meta(&meta, "created_at"), created_on: str_meta(&meta, "created_on") })
}

/// 画面・はじめに読む.txt に出す形。**管理者パスワードの値は出さない。**
pub fn show(key: &str, value: &Value) -> String {
    if key == "admin_password" {
        return "(設定済み)".into();
    }
    if let Value::Bool(b) = value {
        return if *b { "する" } else { "しない" }.into();
    }
    let text = crate::pyval::text_or_empty(value);
    if crate::pyval::strip(&text).is_empty() { "(既定)".into() } else { text }
}

fn count(contents: &Map<String, Value>) -> String {
    settings_file::tables()
        .iter()
        .map(|(t, _)| format!("{t} {} 行", contents.get(*t).and_then(Value::as_array).map_or(0, Vec::len)))
        .collect::<Vec<_>>()
        .join(" / ")
}

/// 空の値(入っていないのと同じ)。False・0 は「しない」という値なので空ではない。
fn blank(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => crate::pyval::strip(s).is_empty(),
        _ => false,
    }
}

/// 設定画面に出す、配布設定のいまと、この PC のいまの値。
pub fn summary(st: &AppState) -> Value {
    let base = dir();
    let bundle = read(&base);
    let current = st.settings.load_all();
    let applied = st.settings.get(KEY_APPLIED);
    let sf = SettingsFile::new(&st.settings, &st.conf).path();
    let sf_here = is_here(st, &sf);
    let items: Vec<Value> = ITEMS
        .iter()
        .map(|(key, label, default)| {
            let have = current.contains_key(*key) && !blank(current.get(*key));
            let value = current.get(*key).cloned().unwrap_or(Value::Null);
            let here = have && PATH_KEYS.contains(key) && is_here(st, Path::new(&crate::pyval::str_of(&value)));
            json!({"key": key, "label": label, "default": *default && have, "set": have,
                   "value": if have { show(key, &value) } else { "(既定のまま。入れなくても配った先も既定)".into() },
                   "here": here})
        })
        .collect();
    let applied_at = match &applied {
        Some(Value::Object(m)) => m.get("at").map(|v| crate::pyval::str_of(v)).unwrap_or_default(),
        _ => String::new(),
    };
    let mut out = json!({
        "exists": bundle.is_some(),
        "path": base.display().to_string(),
        "items": items,
        "contents": {"key": CONTENTS, "label": CONTENTS_LABEL, "default": sf_here && sf.is_file(),
                     "file": sf.display().to_string(), "here": sf_here, "exists": sf.is_file()},
        "applied_at": applied_at,
        "bundle": [],
        "created_at": "",
        "created_on": "",
    });
    let Some(b) = bundle else { return out };
    let mut rows: Vec<Value> = b.settings.iter().map(|(k, v)| json!({"label": label_of(k), "value": show(k, v)})).collect();
    if let Some(c) = &b.contents {
        rows.push(json!({"label": CONTENTS_LABEL, "value": format!("{CONTENTS_NAME}({})", count(c))}));
    }
    out["bundle"] = Value::Array(rows);
    out["created_at"] = json!(b.created_at);
    out["created_on"] = json!(b.created_on);
    out
}

// ------------------------------------------------------------------
// 書き出す(配る側)
// ------------------------------------------------------------------
fn authorized(st: &AppState, password: &str) -> bool {
    if crate::access::is_open() {
        return true;
    }
    !password.is_empty() && crate::access::unlock(st, password).0
}

pub fn export(st: &AppState, password: &str, items: &[String], with_contents: bool) -> DistResult {
    if !authorized(st, password) {
        return refuse("配布設定を書き出すには管理者パスワードが要ります。", REFUSE_NEED_PASSWORD);
    }
    let unknown: Vec<&str> = items.iter().map(String::as_str).filter(|k| !is_item(k)).collect();
    if !unknown.is_empty() {
        return refuse(format!("知らない項目です: {}", unknown.join(", ")), REFUSE_BAD_INPUT);
    }
    if items.is_empty() && !with_contents {
        return refuse("入れる項目を 1 つ以上選んでください。", REFUSE_BAD_INPUT);
    }
    let current = st.settings.load_all();
    let mut settings = Map::new();
    for k in items {
        if current.contains_key(k) && !blank(current.get(k)) {
            settings.insert(k.clone(), current[k].clone());
        }
    }
    let defaults: Vec<&str> = items.iter().filter(|k| !settings.contains_key(*k)).map(|k| label_of(k)).collect();
    let sf_path = SettingsFile::new(&st.settings, &st.conf).path();
    let mut contents = None;
    if with_contents {
        match dump_contents(&sf_path) {
            Err(e) => return refuse(format!("設定ファイルを読めませんでした: {}({})", sf_path.display(), crate::simple::sql_err(&e)), REFUSE_FAILED),
            Ok(None) => return refuse(format!("設定ファイルがまだありません: {}", sf_path.display()), REFUSE_BAD_INPUT),
            Ok(Some(c)) => contents = Some(c),
        }
    }
    if settings.is_empty() && contents.is_none() {
        return refuse(format!("書き出せる設定が無いので、フォルダは作っていません({} はこの PC で変えていないため既定のままです)。", defaults.join("・")), REFUSE_BAD_INPUT);
    }
    let base = dir();
    let meta = json!({"format": FORMAT, "created_at": now_text(), "created_on": node_name(), "settings": settings});
    let r = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(&base)?;
        match &contents {
            Some(c) => replace_file(&contents_path(&base), crate::trace::py_json_indent(&json!({"format": FORMAT, "tables": c}), 2).as_bytes())?,
            None => {
                if contents_path(&base).exists() {
                    std::fs::remove_file(contents_path(&base))?;
                }
            }
        }
        let mut readme = vec![0xEF, 0xBB, 0xBF];
        readme.extend(readme_text(&meta, contents.as_ref()).into_bytes());
        replace_file(&base.join(README_NAME), &readme)?;
        replace_file(&settings_path(&base), crate::trace::py_json_indent(&meta, 2).as_bytes())
    })();
    if let Err(e) = r {
        let e = crate::admin::io_text(&e);
        crate::logging::warn(LOG, &format!("配布設定を書き出せませんでした: {e}"));
        return refuse(format!("配布設定を書き出せませんでした: {}({e})。フォルダに書く権限があるか、開いているファイルが無いか確かめてください。", base.display()), REFUSE_FAILED);
    }
    let Some(written) = read(&base) else {
        return refuse(format!("配布設定を書いたはずの {} から読み直せませんでした。", base.display()), REFUSE_FAILED);
    };
    let cd = contents.as_ref().map(|c| digest(&Value::Object(c.clone())));
    mark_applied(st, &written, &settings, cd, true);
    let mut names: Vec<String> = settings.keys().map(|k| label_of(k).to_string()).collect();
    if contents.is_some() {
        names.push(CONTENTS_LABEL.into());
    }
    let mut message = format!("配布設定を書き出しました({} 項目): {}。配るときは scripts\\make_dist.bat で配布用フォルダを作ってください(このフォルダも入ります)。", names.len(), base.display());
    let here: Vec<&str> = settings.iter().filter(|(k, v)| PATH_KEYS.contains(&k.as_str()) && is_here(st, Path::new(&crate::pyval::str_of(v)))).map(|(k, _)| label_of(k)).collect();
    if !here.is_empty() {
        message += &format!(" この PC の中を指している場所があります(配った先に同じ場所が無いと使えません): {}。", here.join("・"));
    }
    if !defaults.is_empty() {
        message += &format!(" 既定のままなので入れていないもの(配った先も既定で動きます): {}。", defaults.join("・"));
    }
    crate::logging::info(LOG, &format!("配布設定を書き出しました: {}", names.join(", ")));
    DistResult { ok: true, message, applied: names, ..Default::default() }
}

fn readme_text(meta: &Value, contents: Option<&Map<String, Value>>) -> String {
    let mut lines: Vec<String> = vec![
        "DBビューア 配布設定".into(),
        String::new(),
        format!("作成: {}({})", meta["created_at"].as_str().unwrap_or(""), meta["created_on"].as_str().unwrap_or("")),
        String::new(),
        "このフォルダに入っているもの".into(),
    ];
    if let Some(m) = meta["settings"].as_object() {
        for (k, v) in m {
            lines.push(format!("  {}: {}", label_of(k), show(k, v)));
        }
    }
    if let Some(c) = contents {
        lines.push(format!("  {CONTENTS_LABEL}: {CONTENTS_NAME}({})", count(c)));
    }
    for l in [
        "",
        "配った先で起きること",
        "  起動したときにこのフォルダを読み込みます。",
        "  無い項目・空の項目は埋めます。書き出し直したものなら、前の配布のまま変えていない",
        "  項目も新しい値に入れ替えます。その PC で変えた設定は上書きしません。",
        "  設定ファイルの中身は、その PC の設定ファイルがまだ無ければ、それで作ります。",
        "  揃えたいときは、設定 →「配布設定」→「配布設定を読み込み直す」(管理者パスワード)。",
        "",
    ] {
        lines.push(l.into());
    }
    lines.join("\n")
}

pub fn remove(st: &AppState, password: &str) -> DistResult {
    if !authorized(st, password) {
        return refuse("配布設定を消すには管理者パスワードが要ります。", REFUSE_NEED_PASSWORD);
    }
    let base = dir();
    if base.exists() {
        if let Err(e) = std::fs::remove_dir_all(&base) {
            return refuse(format!("消せませんでした: {}", crate::admin::io_text(&e)), REFUSE_FAILED);
        }
    }
    crate::logging::info(LOG, "配布設定を消しました");
    DistResult { ok: true, message: "配布設定を消しました。この PC の設定はそのままです。".into(), ..Default::default() }
}

// ------------------------------------------------------------------
// 読み込む(配られた側)
// ------------------------------------------------------------------
struct Applied {
    at: String,
    fingerprint: String,
    values: Map<String, Value>,
    contents: String,
}

fn applied_record(st: &AppState) -> Option<Applied> {
    let Some(Value::Object(raw)) = st.settings.get(KEY_APPLIED) else { return None };
    let s = |k: &str| raw.get(k).map(crate::pyval::str_of).unwrap_or_default();
    let values = match raw.get("values") {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    };
    Some(Applied { at: s("at"), fingerprint: s("fingerprint"), values, contents: s("contents") })
}

fn mark_applied(st: &AppState, bundle: &Bundle, values: &Map<String, Value>, contents_digest: Option<String>, touched: bool) {
    let prev = applied_record(st);
    let mut merged = prev.as_ref().map(|p| p.values.clone()).unwrap_or_default();
    for (k, v) in values {
        merged.insert(k.clone(), v.clone());
    }
    let at = if touched { now_text() } else { prev.as_ref().map(|p| p.at.clone()).unwrap_or_default() };
    let contents = contents_digest.unwrap_or_else(|| prev.as_ref().map(|p| p.contents.clone()).unwrap_or_default());
    st.settings.save(KEY_APPLIED, json!({"at": at, "fingerprint": bundle.fingerprint(), "values": merged, "contents": contents}));
}

fn apply(st: &AppState, bundle: &Bundle, overwrite: bool) -> DistResult {
    let mut result = DistResult { ok: true, ..Default::default() };
    let current = st.settings.load_all();
    let record = applied_record(st);
    let renewed = record.as_ref().map_or(false, |r| !r.fingerprint.is_empty() && r.fingerprint != bundle.fingerprint());
    let mut given = Map::new();
    for (key, value) in &bundle.settings {
        let have = current.get(key);
        let take = if overwrite || !current.contains_key(key) || blank(have) {
            true
        } else if have == Some(value) {
            given.insert(key.clone(), value.clone());
            continue;
        } else {
            renewed && record.as_ref().map_or(false, |r| r.values.get(key).is_some() && have == r.values.get(key))
        };
        if take && st.settings.save(key, value.clone()) {
            result.applied.push(label_of(key).into());
            given.insert(key.clone(), value.clone());
        } else if !take {
            result.kept.push(label_of(key).into());
        }
    }
    let mut contents_digest = None;
    if let Some(c) = &bundle.contents {
        let target = SettingsFile::new(&st.settings, &st.conf).path();
        let want = digest(&Value::Object(c.clone()));
        let have_digest = if target.is_file() {
            match dump_contents(&target) {
                Ok(Some(m)) => digest(&Value::Object(m)),
                Ok(None) => digest(&Value::Null),
                Err(_) => "?".into(),
            }
        } else {
            String::new()
        };
        let here = is_here(st, &target);
        let rec_contents = record.as_ref().map(|r| r.contents.clone()).unwrap_or_default();
        if have_digest == want {
            contents_digest = Some(want);
        } else if !target.is_file() || (here && (overwrite || (renewed && !have_digest.is_empty() && have_digest == rec_contents))) {
            match write_contents(&target, c) {
                Ok(()) => {
                    result.applied.push(CONTENTS_LABEL.into());
                    contents_digest = Some(want);
                    crate::logging::info(LOG, &format!("配布設定の中身で設定ファイルを作りました: {}", target.display()));
                }
                Err(e) => crate::logging::warn(LOG, &format!("配布設定の中身で設定ファイルを作れませんでした: {}({e})", target.display())),
            }
        } else {
            result.kept.push(format!("{CONTENTS_LABEL}{}", if here { "" } else { "(共有フォルダのものは上書きしません)" }));
        }
    }
    let touched = !result.applied.is_empty();
    mark_applied(st, bundle, &given, contents_digest, touched);
    result
}

/// 起動時に呼ぶ。`配布設定\` があれば、**その PC に無いものだけ**読む。
pub fn apply_on_start(st: &AppState) -> DistResult {
    let Some(bundle) = read(&dir()) else { return DistResult { ok: true, ..Default::default() } };
    let mut result = apply(st, &bundle, false);
    if !result.applied.is_empty() {
        crate::logging::info(LOG, &format!("配布設定を読み込みました: {}(この PC の値なので読まなかったもの: {})", result.applied.join(", "),
            if result.kept.is_empty() { "なし".to_string() } else { result.kept.join(", ") }));
        result.message = "配布設定を読み込みました".into();
    }
    result
}

/// 設定画面から。**すでにあるものも上書きして**読み込み直す。
pub fn reapply(st: &AppState, password: &str) -> DistResult {
    if !authorized(st, password) {
        return refuse("配布設定を読み込み直すには管理者パスワードが要ります。", REFUSE_NEED_PASSWORD);
    }
    let Some(bundle) = read(&dir()) else { return refuse("配布設定が置かれていません。", REFUSE_BAD_INPUT) };
    let mut result = apply(st, &bundle, true);
    result.message = format!("配布設定を読み込みました({} 項目)", result.applied.len());
    if !result.kept.is_empty() {
        result.message += &format!("。読まなかったもの: {}", result.kept.join("・"));
    }
    result
}
