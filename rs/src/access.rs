//! 権限の画面とログイン(Python 版 `app/routes/auth.py`・`app/routes/easy.py` の権限ぶん・
//! `dbviewer/admin_password.py`・`dbviewer/access_rights.py` の書く側)。
//! - 管理者パスワード: 既定 nisk(DBVIEWER_ADMIN_PASSWORD)。変えたものは PBKDF2-SHA256・20 万回・塩 16 バイト
//! - 鍵はこのプロセスの中だけ。30 分さわらなければ掛かる。5 回まちがえたら 30 秒待たせる
//! - アクセス権限の行を足す・直す・消す(書く前に控え。ほかの PC が先に変えていたら書かない)

use crate::auth::{network_id, pc_name, Auth, Session, LABEL_EDIT, LABEL_VIEW};
use crate::list::{body_obj, refuse, str_or, truthy};
use crate::settings_file::SettingsFile;
use crate::web::{AppState, SentOverride};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type St = Arc<AppState>;

pub const TABLE: &str = "アクセス権限";
pub const COLUMNS: [&str; 6] = ["管理番号", "ログインID", "PC名", "権限", "有効", "備考"];
const MSG_CHANGED: &str = "ほかの PC が先にこの行を変えていました。いまの中身を出したので、もう一度直してください。";

// ------------------------------------------------------------------
// 管理者パスワード
// ------------------------------------------------------------------
const SCHEME: &str = "pbkdf2";
const ITERATIONS: u32 = 200_000;
const SALT_BYTES: usize = 16;
const MIN_LENGTH: usize = 4;
const IDLE_LOCK: Duration = Duration::from_secs(30 * 60);
const MAX_MISSES: u32 = 5;
const COOL_DOWN: Duration = Duration::from_secs(30);

fn default_password() -> String {
    std::env::var("DBVIEWER_ADMIN_PASSWORD").unwrap_or_else(|_| "nisk".into())
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

fn encode(password: &str, salt: &[u8], iterations: u32) -> String {
    let mut out = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password.as_bytes(), salt, iterations, &mut out);
    [SCHEME.to_string(), iterations.to_string(), b64().encode(salt), b64().encode(out)].join("$")
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn matches(password: &str, stored: &str) -> bool {
    let parts: Vec<&str> = stored.split('$').collect();
    if parts.len() != 4 || parts[0] != SCHEME {
        return false;
    }
    let (Ok(iter), Ok(salt)) = (parts[1].trim().parse::<u32>(), b64().decode(parts[2])) else { return false };
    if iter == 0 {
        return false;
    }
    same(encode(password, &salt, iter).as_bytes(), stored.as_bytes())
}

fn stored(st: &AppState) -> Option<String> {
    match st.settings.get("admin_password") {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s),
        _ => None,
    }
}

pub fn verify(st: &AppState, password: &str) -> bool {
    match stored(st) {
        Some(s) => matches(password, &s),
        None => same(password.as_bytes(), default_password().as_bytes()),
    }
}

struct Lock {
    until: Option<Instant>,
    misses: u32,
    wait_until: Option<Instant>,
}

static KEY: Mutex<Lock> = Mutex::new(Lock { until: None, misses: 0, wait_until: None });

fn key() -> std::sync::MutexGuard<'static, Lock> {
    KEY.lock().unwrap_or_else(|e| e.into_inner())
}

/// 開いているか(使えば延びる)。
pub fn is_open() -> bool {
    let mut g = key();
    match g.until {
        Some(t) if Instant::now() < t => {
            g.until = Some(Instant::now() + IDLE_LOCK);
            true
        }
        _ => false,
    }
}

pub fn peek() -> bool {
    key().until.map_or(false, |t| Instant::now() < t)
}

pub fn unlock(st: &AppState, password: &str) -> (bool, String, &'static str) {
    {
        let g = key();
        if let Some(w) = g.wait_until {
            let now = Instant::now();
            if now < w {
                return (false, format!("続けてまちがえたので、{} 秒待ってください。", (w - now).as_secs_f64() as u64 + 1), "cool_down");
            }
        }
    }
    let ok = verify(st, password);
    let mut g = key();
    if ok {
        g.until = Some(Instant::now() + IDLE_LOCK);
        g.misses = 0;
        return (true, "鍵を開けました(30 分さわらなければ掛かります)。".into(), "");
    }
    g.until = None;
    g.misses += 1;
    if g.misses >= MAX_MISSES {
        g.misses = 0;
        g.wait_until = Some(Instant::now() + COOL_DOWN);
    }
    (false, "パスワードが違います。".into(), "bad_password")
}

fn change(st: &AppState, current: &str, new: &str, confirm: &str) -> (bool, String, &'static str) {
    if !verify(st, current) {
        return (false, "いまのパスワードが違います。".into(), "wrong_password");
    }
    if new.chars().count() < MIN_LENGTH {
        return (false, format!("新しいパスワードは {MIN_LENGTH} 文字以上にしてください。"), "too_short");
    }
    if new != confirm {
        return (false, "確認のために入れたものと一致しません。".into(), "mismatch");
    }
    if new == current {
        return (false, "いまと同じパスワードです。".into(), "same");
    }
    let mut salt = [0u8; SALT_BYTES];
    let _ = getrandom::getrandom(&mut salt);
    st.settings.save("admin_password", Value::String(encode(new, &salt, ITERATIONS)));
    (true, "管理者パスワードを変えました(この PC だけ)。".into(), "")
}

// ------------------------------------------------------------------
// アクセス権限の表(設定ファイル)
// ------------------------------------------------------------------
pub fn master_path(st: &AppState) -> PathBuf {
    let sf = SettingsFile::new(&st.settings, &st.conf);
    match sf.ensure() {
        Ok(p) => p,
        Err(e) => {
            crate::logging::warn("access_rights", &format!("設定ファイルを開けません: {}", crate::simple::sql_err(&e)));
            sf.path()
        }
    }
}

fn pick(r: &Map<String, Value>, keys: &[&str]) -> Value {
    Value::Object(keys.iter().map(|k| (k.to_string(), r.get(*k).cloned().unwrap_or(Value::Null))).collect())
}

fn perm_text(r: &Map<String, Value>) -> String {
    match r.get("権限") {
        Some(v) if truthy(Some(v)) => crate::pyval::strip(&crate::pyval::str_of(v)).to_string(),
        _ => String::new(),
    }
}

fn is_edit(r: &Map<String, Value>) -> bool {
    let n = crate::vba::norm_key(&r.get("権限").map(crate::settings_file::value_text).unwrap_or_default());
    ["編集可", "dbviewer:edit"].iter().any(|w| crate::vba::norm_key(w) == n)
}

/// 設定の画面: どのファイルを読んでいるか・誰が編集可か(Python `overview`)。
pub fn overview(st: &AppState) -> Value {
    let path = master_path(st);
    let mut out = json!({"path": path.display().to_string(), "found": false, "edit_rows": [], "rows": 0, "problem": "",
                         "permission": LABEL_EDIT, "table": TABLE});
    match Auth::read_rows(&path) {
        Err(e) => out["problem"] = json!(e),
        Ok(rows) => {
            out["found"] = json!(true);
            out["rows"] = json!(rows.len());
            out["edit_rows"] = Value::Array(rows.iter().filter(|r| is_edit(r)).map(|r| pick(r, &["管理番号", "ログインID", "PC名", "有効", "備考"])).collect());
        }
    }
    out
}

fn all_rows(path: &Path) -> Result<Vec<Value>, String> {
    let rows = Auth::read_rows(path)?;
    let mut out: Vec<(i128, Value)> = rows.iter().map(|r| (r.get("管理番号").and_then(crate::pyval::int_of).unwrap_or(0), pick(r, &COLUMNS))).collect();
    out.sort_by_key(|(n, _)| *n);
    Ok(out.into_iter().map(|(_, v)| v).collect())
}

fn permissions_in_use(path: &Path) -> Vec<String> {
    let Ok(rows) = Auth::read_rows(path) else { return vec![LABEL_EDIT.into(), LABEL_VIEW.into()] };
    let mut seen: Vec<String> = rows.iter().map(perm_text).filter(|s| !s.is_empty() && s != LABEL_EDIT && s != LABEL_VIEW).collect();
    seen.sort();
    seen.dedup();
    let mut out = vec![LABEL_EDIT.to_string(), LABEL_VIEW.to_string()];
    out.extend(seen);
    out
}

struct WriteResult {
    ok: bool,
    message: String,
    reason: String,
    no: i64,
    backup: String,
}

fn wr(ok: bool, message: impl Into<String>, reason: &str, no: i64) -> WriteResult {
    WriteResult { ok, message: message.into(), reason: reason.into(), no, backup: String::new() }
}

static BACKED_UP: Mutex<Option<HashSet<String>>> = Mutex::new(None);

pub fn forget_backups() {
    *BACKED_UP.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// 書く前に控え(鍵を開けてから最初の 1 回)。
fn backup(st: &AppState, path: &Path) -> Result<String, String> {
    let k = path.display().to_string();
    if BACKED_UP.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(false, |s| s.contains(&k)) {
        return Ok(String::new());
    }
    let folder = st.conf.local_dir("backup");
    std::fs::create_dir_all(&folder).map_err(|e| crate::admin::io_text(&e))?;
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let suffix = path.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
    let dest = folder.join(format!("{stem}_アクセス権限の前_{}{suffix}", chrono::Local::now().format("%Y%m%d_%H%M%S")));
    crate::admin::copy_db(path, &dest).map_err(|e| crate::admin::io_text(&e))?;
    BACKED_UP.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashSet::new).insert(k);
    Ok(dest.display().to_string())
}

fn write(st: &AppState, path: &Path, work: impl FnOnce(&Connection) -> rusqlite::Result<WriteResult>) -> WriteResult {
    let saved = match backup(st, path) {
        Ok(b) => b,
        Err(e) => return wr(false, format!("控えを取れなかったので書きません: {e}"), "backup_failed", 0),
    };
    let conn = match Connection::open(path) {
        Ok(c) => c,
        Err(e) => return wr(false, format!("設定ファイルを開けません: {}", crate::simple::sql_err(&e)), "failed", 0),
    };
    let _ = conn.busy_timeout(Duration::from_secs(5));
    if let Err(e) = conn.execute_batch("BEGIN IMMEDIATE") {
        return wr(false, format!("書けませんでした(ほかの PC が使っているかもしれません): {}", crate::simple::sql_err(&e)), "busy", 0);
    }
    let mut r = match work(&conn) {
        Ok(r) => {
            let end = if r.ok { conn.execute_batch("COMMIT") } else { conn.execute_batch("ROLLBACK") };
            if let Err(e) = end {
                let _ = conn.execute_batch("ROLLBACK");
                return wr(false, format!("書けませんでした(ほかの PC が使っているかもしれません): {}", crate::simple::sql_err(&e)), "busy", 0);
            }
            r
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            return wr(false, format!("書けませんでした: {}", crate::simple::sql_err(&e)), "failed", 0);
        }
    };
    r.backup = saved;
    r
}

fn current_row(conn: &Connection, no: i64) -> rusqlite::Result<Option<Vec<(String, String)>>> {
    let mut stmt = conn.prepare(&format!("SELECT * FROM \"{TABLE}\" WHERE \"管理番号\" = ?"))?;
    let names: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
    stmt.query_row([no], |r| {
        let mut out = Vec::new();
        for (i, n) in names.iter().enumerate() {
            out.push((n.clone(), crate::pyval::sql_str(r.get_ref(i)?)));
        }
        Ok(out)
    })
    .optional()
}

fn same_as_seen(now: &[(String, String)], seen: Option<&Map<String, Value>>) -> bool {
    let Some(seen) = seen else { return true };
    COLUMNS.iter().filter(|k| seen.contains_key(**k)).all(|k| {
        let a = now.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap_or_default();
        a == crate::pyval::text_or_empty(&seen[*k])
    })
}

fn has_ctrl(s: &str) -> bool {
    s.chars().any(|c| (c as u32) < 32)
}

/// Python `_clean`: (書く値, だめなら理由)。
fn clean(row: &Map<String, Value>) -> Result<Vec<(&'static str, rusqlite::types::Value)>, String> {
    use rusqlite::types::Value as S;
    let st = |k: &str| crate::pyval::strip(&str_or(row, k, "")).to_string();
    let (login, pc, perm, note) = (st("ログインID"), st("PC名"), st("権限"), st("備考"));
    let on = row.get("有効");
    let off = match on {
        Some(Value::Bool(false)) => true,
        Some(Value::Number(n)) => n.as_f64() == Some(0.0),
        Some(Value::String(s)) => s == "0" || !crate::auth::enabled(on),
        _ => false,
    };
    if perm.is_empty() {
        return Err(format!("権限を選んでください({LABEL_EDIT} / {LABEL_VIEW})。"));
    }
    if login.is_empty() && pc.is_empty() {
        return Err("ログインID か PC名 のどちらかは入れてください(両方空の行は誰にも効きません)。".into());
    }
    for (name, v) in [("ログインID", &login), ("PC名", &pc), ("権限", &perm), ("備考", &note)] {
        if v.chars().count() > 200 || has_ctrl(v) {
            return Err(format!("「{name}」が長すぎるか、使えない文字があります。"));
        }
    }
    Ok(vec![("ログインID", S::Text(login)), ("PC名", S::Text(pc)), ("権限", S::Text(perm)), ("有効", S::Integer(if off { 0 } else { 1 })), ("備考", S::Text(note))])
}

/// Python の `int(s) if s.isdigit() else 0`。数字だけなのに int にできなければ ValueError(500)。
fn digits_or_zero(text: &str) -> Result<i64, String> {
    if text.is_empty() || !text.chars().all(|c| c.is_numeric()) {
        return Ok(0);
    }
    crate::pyval::parse_int(text).and_then(|i| i64::try_from(i).ok()).ok_or_else(|| format!("ValueError: invalid literal for int() with base 10: {}", crate::pyval::repr(&json!(text))))
}

fn save_row(st: &AppState, path: &Path, row: &Map<String, Value>, seen: Option<&Map<String, Value>>) -> Result<WriteResult, String> {
    let values = match clean(row) {
        Ok(v) => v,
        Err(p) => return Ok(wr(false, p, "bad_input", 0)),
    };
    let no = digits_or_zero(crate::pyval::strip(&str_or(row, "管理番号", "")))?;
    Ok(write(st, path, |conn| {
        if no != 0 {
            let Some(now) = current_row(conn, no)? else { return Ok(wr(false, "その行はもうありません(ほかの PC が消しました)。", "gone", no)) };
            if !same_as_seen(&now, seen) {
                return Ok(wr(false, MSG_CHANGED, "conflict", no));
            }
            let sets: Vec<String> = values.iter().map(|(k, _)| format!("\"{k}\" = ?")).collect();
            let mut params: Vec<rusqlite::types::Value> = values.iter().map(|(_, v)| v.clone()).collect();
            params.push(rusqlite::types::Value::Integer(no));
            conn.execute(&format!("UPDATE \"{TABLE}\" SET {} WHERE \"管理番号\" = ?", sets.join(", ")), rusqlite::params_from_iter(params))?;
            return Ok(wr(true, format!("{no} 番の行を直しました。"), "", no));
        }
        let cols: Vec<String> = values.iter().map(|(k, _)| format!("\"{k}\"")).collect();
        let marks = vec!["?"; values.len()].join(", ");
        conn.execute(&format!("INSERT INTO \"{TABLE}\" ({}) VALUES ({marks})", cols.join(", ")), rusqlite::params_from_iter(values.iter().map(|(_, v)| v.clone())))?;
        let id = conn.last_insert_rowid();
        Ok(wr(true, format!("{id} 番の行を足しました。"), "", id))
    }))
}

fn delete_row(st: &AppState, path: &Path, no: i64, seen: Option<&Map<String, Value>>) -> WriteResult {
    write(st, path, |conn| {
        let Some(now) = current_row(conn, no)? else { return Ok(wr(false, "その行はもうありません(ほかの PC が消しました)。", "gone", no)) };
        if !same_as_seen(&now, seen) {
            return Ok(wr(false, MSG_CHANGED, "conflict", no));
        }
        conn.execute(&format!("DELETE FROM \"{TABLE}\" WHERE \"管理番号\" = ?"), [no])?;
        Ok(wr(true, format!("{no} 番の行を消しました。"), "", no))
    })
}

// ------------------------------------------------------------------
// 道
// ------------------------------------------------------------------
fn auth(st: &AppState) -> Auth<'_> {
    Auth::new(&st.settings, &st.conf)
}

fn session_dict(s: Option<&Session>) -> Value {
    match s {
        None => json!({"logged_in": false, "user_id": "", "level": 0, "edit": false, "label": "", "developer": false}),
        Some(s) => json!({"logged_in": true, "user_id": s.user_id, "level": s.level, "edit": s.can_edit(), "label": s.label(),
                          "developer": s.developer, "rights": s.rights.clone().unwrap_or(Value::Null)}),
    }
}

fn body(headers: &HeaderMap, b: &[u8]) -> Result<Map<String, Value>, Response> {
    body_obj(headers, b).map_err(|e| crate::web::server_error(&e))
}

macro_rules! blocking {
    ($name:ident, $inner:ident) => {
        pub async fn $name(State(st): State<St>, headers: HeaderMap, b: Bytes) -> Response {
            crate::trace::blocking(move || $inner(&st, &headers, &b)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
        }
    };
}

blocking!(api_session, session);
blocking!(api_login, login);
blocking!(api_logout, logout);
blocking!(api_rights, rights);
blocking!(api_settings_file, choose_settings_file);
blocking!(api_unlock, access_unlock);
blocking!(api_rows, access_rows);
blocking!(api_save, access_save);
blocking!(api_delete, access_delete);
blocking!(api_password, access_password);

/// `GET /login`(この PC の ID・PC 名・編集可 / 閲覧のみ)。
pub async fn login_page(State(st): State<St>, headers: HeaderMap, uri: Uri) -> Response {
    let st2 = st.clone();
    let h2 = headers.clone();
    crate::trace::blocking(move || {
        let a = auth(&st2);
        let rights = match a.current().and_then(|s| s.rights) {
            Some(r) => r,
            None => a.evaluate(&network_id(), &pc_name()).dict,
        };
        let last = st2.settings.get("last_user").filter(|v| truthy(Some(v))).map(|v| crate::pyval::str_of(&v)).unwrap_or_else(network_id);
        let next = crate::web::query_get(uri.query(), "next").unwrap_or_else(|| "/list".into());
        let base = crate::web::shell_context(&st2, "list", &h2);
        let ctx = minijinja::context! { rights => rights, use_id => network_id(), use_pc => pc_name(), last_user => last, next_url => next, ..base };
        crate::web::render(&st2, "login.html", ctx)
    })
    .await
    .unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

fn session(st: &AppState, _h: &HeaderMap, _b: &[u8]) -> Response {
    let a = auth(st);
    let s = a.current().unwrap_or_else(|| a.ensure());
    Json(session_dict(Some(&s))).into_response()
}

fn login(st: &AppState, h: &HeaderMap, b: &[u8]) -> Response {
    let b = match body(h, b) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let s = auth(st).sign_in();
    let get = |k: &str| s.rights.as_ref().and_then(|r| r.get(k)).cloned().unwrap_or(json!(""));
    crate::trace::event("login.ok", &format!("{}{}", s.label(), if s.developer { "(開発者)" } else { "" }), "INFO",
        Some(json!({"id": s.user_id, "pc": pc_name(), "source": get("source"), "note": get("reason")})), &[]);
    let mut out = session_dict(Some(&s));
    out["note"] = get("reason");
    out["next"] = json!(str_or(&b, "next", "/list"));
    Json(out).into_response()
}

fn logout(_st: &AppState, _h: &HeaderMap, _b: &[u8]) -> Response {
    crate::auth::end();
    Json(json!({"ok": true, "next": "/login"})).into_response()
}

fn rights(st: &AppState, _h: &HeaderMap, _b: &[u8]) -> Response {
    let s = auth(st).ensure();
    let can_change = s.can_edit() || peek();
    let mut me = match &s.rights {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    };
    me.entry("login_id").or_insert(json!(network_id()));
    me.entry("pc").or_insert(json!(pc_name()));
    me.insert("label".into(), json!(s.label()));
    me.insert("edit".into(), json!(s.can_edit()));
    let d_edit = s.rights.as_ref().and_then(|r| r.get("edit")).map_or(true, |v| truthy(Some(v)));
    if s.developer && s.rights.is_some() && !d_edit {
        let r = me.get("reason").filter(|v| truthy(Some(v))).map(crate::pyval::str_of).unwrap_or_default();
        me.insert("reason".into(), json!(r + "(開発者の PC なので 編集可)"));
    }
    let master = overview(st);
    let file = SettingsFile::new(&st.settings, &st.conf).info();
    Json(json!({"me": me, "master": master, "file": file, "can_change": can_change, "admin": peek(), "custom_password": stored(st).is_some()})).into_response()
}

fn choose_settings_file(st: &AppState, h: &HeaderMap, b: &[u8]) -> Response {
    let s = auth(st).ensure();
    if !(s.can_edit() || is_open()) {
        return refuse("level", "設定ファイルを替えるには 編集可 の権限か、管理者パスワードの鍵が要ります(下の「アクセス権限を直す」で鍵を開けてください)。", StatusCode::FORBIDDEN);
    }
    let b = match body(h, b) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let text = crate::pyval::strip(&str_or(&b, "path", "")).trim_matches('"').to_string();
    let sf = SettingsFile::new(&st.settings, &st.conf);
    let target = match sf.check_target(&text) {
        Ok(t) => t,
        Err(p) => return refuse("bad_path", &p, StatusCode::UNPROCESSABLE_ENTITY),
    };
    let fresh = !target.exists();
    if let Err(e) = sf.ensure_at(&target) {
        return refuse("failed", &format!("設定ファイルを作れません: {}", crate::simple::sql_err(&e)), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let shown = target.display().to_string();
    st.settings.save("settings_file", json!(if text.is_empty() { String::new() } else { shown.clone() }));
    crate::trace::event("settings.file", &shown, "INFO", Some(json!({"path": shown, "created": fresh, "by": s.user_id})), &[]);
    let now = auth(st).sign_in();
    let message = if fresh { format!("設定ファイルを作りました: {shown}") } else { format!("設定ファイルを {shown} にしました。") };
    Json(json!({"ok": true, "message": format!("{message}(この PC は {})", now.label()), "created": fresh, "file": sf.info()})).into_response()
}

fn with_sent(mut r: Response, sent: Value) -> Response {
    r.extensions_mut().insert(SentOverride(sent));
    r
}

fn access_unlock(st: &AppState, h: &HeaderMap, b: &[u8]) -> Response {
    let b = match body(h, b) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let sent = json!({"lock": truthy(b.get("lock")), "password": "***"});
    let s = auth(st).ensure();
    if truthy(b.get("lock")) {
        key().until = None;
        forget_backups();
        return with_sent(Json(json!({"ok": true, "admin": false, "message": "鍵を掛けました。"})).into_response(), sent);
    }
    let (ok, msg, reason) = unlock(st, &str_or(&b, "password", ""));
    crate::trace::event("access.unlock", if ok { "鍵を開けました" } else { &msg }, if ok { "INFO" } else { "WARN" }, Some(json!({"by": s.user_id, "pc": pc_name()})), &[]);
    let r = if ok { Json(json!({"ok": true, "admin": true, "message": msg})).into_response() } else { refuse(reason, &msg, StatusCode::FORBIDDEN) };
    with_sent(r, sent)
}

fn access_rows(st: &AppState, _h: &HeaderMap, _b: &[u8]) -> Response {
    let path = master_path(st);
    let rows = match all_rows(&path) {
        Ok(r) => r,
        Err(e) => return refuse("unreadable", &format!("設定ファイルのアクセス権限を読めません: {e}"), StatusCode::CONFLICT),
    };
    Json(json!({"path": path.display().to_string(), "rows": rows, "columns": COLUMNS, "permissions": permissions_in_use(&path),
                "admin": peek(), "me": {"login_id": network_id(), "pc": pc_name()}})).into_response()
}

fn after_write(st: &AppState, r: WriteResult, event: &str, data: Vec<(String, Value)>) -> Response {
    let mut d: Map<String, Value> = data.into_iter().collect();
    d.insert("reason".into(), json!(r.reason));
    d.insert("backup".into(), json!(r.backup));
    d.insert("by".into(), json!(auth(st).ensure().user_id));
    crate::trace::event(event, &r.message, if r.ok { "INFO" } else { "WARN" }, Some(Value::Object(d)), &[]);
    if r.ok {
        auth(st).sign_in();
    }
    let status = if r.ok { StatusCode::OK } else if ["conflict", "gone", "busy"].contains(&r.reason.as_str()) { StatusCode::CONFLICT } else { StatusCode::UNPROCESSABLE_ENTITY };
    let label = auth(st).current().map(|s| s.label().to_string()).unwrap_or_default();
    (status, Json(json!({"ok": r.ok, "message": r.message, "reason": r.reason, "no": r.no, "backup": r.backup, "label": label}))).into_response()
}

fn need_admin() -> Option<Response> {
    if is_open() { None } else { Some(refuse("locked", "管理者パスワードで鍵を開けてください。", StatusCode::FORBIDDEN)) }
}

fn access_save(st: &AppState, h: &HeaderMap, b: &[u8]) -> Response {
    if let Some(r) = need_admin() {
        return r;
    }
    let path = master_path(st);
    let b = match body(h, b) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let row = match b.get("row") {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    };
    let seen = match b.get("seen") {
        Some(Value::Object(m)) => Some(m.clone()),
        _ => None,
    };
    let r = match save_row(st, &path, &row, seen.as_ref()) {
        Ok(r) => r,
        Err(e) => return crate::web::server_error(&e),
    };
    let data = COLUMNS.iter().map(|k| (k.to_string(), row.get(*k).cloned().unwrap_or(Value::Null))).collect();
    after_write(st, r, "access.save", data)
}

fn access_delete(st: &AppState, h: &HeaderMap, b: &[u8]) -> Response {
    if let Some(r) = need_admin() {
        return r;
    }
    let path = master_path(st);
    let b = match body(h, b) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let no_text = str_or(&b, "no", "");
    if no_text.is_empty() || !no_text.chars().all(|c| c.is_numeric()) {
        return refuse("bad_input", "消す行が分かりません。", StatusCode::UNPROCESSABLE_ENTITY);
    }
    let no = match digits_or_zero(&no_text) {
        Ok(n) => n,
        Err(e) => return crate::web::server_error(&e),
    };
    let seen = match b.get("seen") {
        Some(Value::Object(m)) => Some(m.clone()),
        _ => None,
    };
    let r = delete_row(st, &path, no, seen.as_ref());
    after_write(st, r, "access.delete", vec![("no".into(), json!(no)), ("row".into(), seen.map(Value::Object).unwrap_or(Value::Null))])
}

fn access_password(st: &AppState, h: &HeaderMap, b: &[u8]) -> Response {
    let b = match body(h, b) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let sent = json!({"current": "***", "new": "***", "confirm": "***"});
    let (ok, msg, reason) = change(st, &str_or(&b, "current", ""), &str_or(&b, "new", ""), &str_or(&b, "confirm", ""));
    crate::trace::event("access.password", &msg, if ok { "INFO" } else { "WARN" }, Some(json!({"by": auth(st).ensure().user_id})), &[]);
    let r = if ok {
        Json(json!({"ok": true, "message": msg})).into_response()
    } else {
        refuse(reason, &msg, if reason == "wrong_password" { StatusCode::FORBIDDEN } else { StatusCode::UNPROCESSABLE_ENTITY })
    };
    with_sent(r, sent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pbkdf2_same_as_python() {
        // python: hashlib.pbkdf2_hmac("sha256", b"abcd", b"0123456789abcdef", 1000)
        let e = encode("abcd", b"0123456789abcdef", 1000);
        assert!(e.starts_with("pbkdf2$1000$MDEyMzQ1Njc4OWFiY2RlZg==$"));
        assert!(matches("abcd", &e));
        assert!(!matches("abce", &e));
        assert!(!matches("abcd", "pbkdf2$x$y$z"));
    }
}
