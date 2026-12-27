//! 画面と API の土台(Python 版 `app/__init__.py`・`app/shell.py`・`app/routes/health.py` の R0 ぶん)。
//!
//! 守り(Python と同じ):
//! - Host 検証(127.0.0.1 / localhost だけ。DNS リバインディング対策)
//! - `/api/*` `/report/*` は起動トークン(`X-Tool-Token` / `?t=`)と同一オリジン確認。`/api/health` `/api/alive` は素通し
//! - ほかのサイト(`Sec-Fetch-Site: cross-site / same-site`)からの画面の読み込みは断る。無い場所は黙って 404
//! 画面: 既存の Jinja2 テンプレートを minijinja でそのまま描く。CSS/JS は exe に埋め込み、URL に版を付ける。

use crate::app_config::AppConfig;
use crate::user_settings::UserSettings;
use axum::body::Body;
use axum::extract::{Path as AxPath, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use include_dir::{include_dir, Dir};
use minijinja::{context, Environment, Value as JValue};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::Notify;

static STATIC_DIR: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../app/static");
static TEMPLATE_DIR: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../app/templates");
const BOOT_HTML: &str = include_str!("../assets/boot.html");

pub const TOKEN_REQUIRED_PREFIXES: [&str; 2] = ["/api/", "/report/"];
pub const TOKEN_EXEMPT_PATHS: [&str; 2] = ["/api/health", "/api/alive"];
pub const HEARTBEAT_MS: i64 = 20_000;

pub const FOREIGN_PAGE_HTML: &str = "<!doctype html><meta charset=\"utf-8\">\n<title>DBビューア</title>\n<body style=\"font-family:sans-serif;padding:2em;line-height:1.8\">\n<h1 style=\"font-size:1.2em\">この画面は、ほかのページから開かれたため表示しませんでした</h1>\n<p>いま使っている画面を守るためです(ほかのページがこのツールを読み込むと、\n使っている画面の操作ができなくなっていました)。</p>\n<p>ツールはデスクトップのショートカット(Start.vbs)か、ツールの画面から開いてください。</p>\n</body>";

pub struct AppState {
    pub conf: AppConfig,
    pub token: String,
    pub port: u16,
    pub started: Instant,
    pub ready: AtomicBool,
    pub stage: Mutex<(String, String)>,
    pub startup_error: Mutex<String>,
    pub settings: UserSettings,
    pub env: Environment<'static>,
    pub shutdown: Arc<Notify>,
}

pub type Shared = Arc<AppState>;

/// 起動トークン(Python `secrets.token_urlsafe(32)` と同じ長さ・同じ文字)。
pub fn new_token() -> String {
    use base64::Engine;
    let mut b = [0u8; 32];
    getrandom::getrandom(&mut b).expect("乱数");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

pub fn error_json(code: &str, message: &str) -> serde_json::Value {
    json!({"error": {"code": code, "message": message}})
}

fn templates(version: String) -> Environment<'static> {
    let mut env = Environment::new();
    // 文字の逃がし方は Jinja2(MarkupSafe)と同じにする: & < > " ' だけ(minijinja の既定は / まで逃がす)
    env.set_formatter(|out, state, value| {
        if state.auto_escape() == minijinja::AutoEscape::None || value.is_safe() {
            return minijinja::escape_formatter(out, state, value);
        }
        if value.is_none() || value.is_undefined() {
            return Ok(());
        }
        let text = value.to_string();
        let mut esc = String::with_capacity(text.len());
        for ch in text.chars() {
            match ch {
                '&' => esc.push_str("&amp;"),
                '<' => esc.push_str("&lt;"),
                '>' => esc.push_str("&gt;"),
                '"' => esc.push_str("&#34;"),
                '\'' => esc.push_str("&#39;"),
                c => esc.push(c),
            }
        }
        out.write_str(&esc).map_err(|_| minijinja::Error::new(minijinja::ErrorKind::WriteFailure, "書けません"))
    });
    // 改行は LF に揃える(Jinja2 の newline_sequence と同じ。Windows で取り出したテンプレートは CRLF になる)
    env.set_loader(|name| Ok(TEMPLATE_DIR.get_file(name).and_then(|f| f.contents_utf8()).map(|t| t.replace("\r\n", "\n"))));
    // Flask の url_for('static', filename=...) と同じ URL(版を付ける)
    env.add_function("url_for", move |endpoint: String, kwargs: minijinja::value::Kwargs| -> Result<String, minijinja::Error> {
        let filename: String = kwargs.get("filename")?;
        kwargs.assert_all_used()?;
        if endpoint != "static" {
            return Err(minijinja::Error::new(minijinja::ErrorKind::InvalidOperation, format!("未対応の url_for: {endpoint}")));
        }
        Ok(format!("/static/{filename}?v={version}"))
    });
    // Flask の tojson と同じ(鍵の順・ASCII だけ・< > & ' は \u で逃がす)
    env.add_filter("tojson", |v: minijinja::Value| -> Result<minijinja::Value, minijinja::Error> {
        let j: serde_json::Value = serde_json::to_value(&v).map_err(|e| minijinja::Error::new(minijinja::ErrorKind::InvalidOperation, e.to_string()))?;
        Ok(minijinja::Value::from_safe_string(flask_tojson(&j)))
    });
    // Python の dict.get と、設定画面の section.label()
    env.set_unknown_method_callback(|_state, value, method, args| {
        use minijinja::value::ValueKind;
        if value.kind() == ValueKind::Map {
            match (method, args) {
                ("get", [key]) => return Ok(value.get_item(key).ok().filter(|v| !v.is_undefined()).unwrap_or(minijinja::Value::from(()))),
                ("get", [key, default]) => return Ok(value.get_item(key).ok().filter(|v| !v.is_undefined()).unwrap_or(default.clone())),
                ("label", []) => return value.get_attr("label"),
                ("items", []) => {
                    let mut out = Vec::new();
                    for k in value.try_iter()? {
                        let v = value.get_item(&k)?;
                        out.push(minijinja::Value::from(vec![k, v]));
                    }
                    return Ok(minijinja::Value::from(out));
                }
                _ => {}
            }
        }
        Err(minijinja::Error::from(minijinja::ErrorKind::UnknownMethod))
    });
    env
}

/// Flask `tojson`: `json.dumps(sort_keys=True, ensure_ascii=True)` に < > & ' の逃がしを足したもの。
pub fn flask_tojson(v: &serde_json::Value) -> String {
    let text = crate::trace::py_json_sorted(v);
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\'' => out.push_str("\\u0027"),
            c if (c as u32) < 0x80 => out.push(c),
            c => {
                let mut buf = [0u16; 2];
                for u in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{:04x}", u));
                }
            }
        }
    }
    out
}

pub fn build_state(conf: AppConfig, token: String, port: u16, settings: UserSettings, shutdown: Arc<Notify>) -> Shared {
    let env = templates(conf.version());
    Arc::new(AppState {
        conf,
        token,
        port,
        started: Instant::now(),
        ready: AtomicBool::new(false),
        stage: Mutex::new(("アプリを準備中".into(), "prepare".into())),
        startup_error: Mutex::new(String::new()),
        settings,
        env,
        shutdown,
    })
}

pub fn router(state: Shared) -> Router {
    Router::new()
        .route("/", get(root))
        .route("/list", get(list_page))
        .route("/favicon.ico", get(|| async { StatusCode::NO_CONTENT }))
        .route("/static/{*path}", get(static_file))
        .route("/api/health", get(health))
        .route("/api/alive", post(alive))
        .route("/api/shutdown", post(shutdown))
        .route("/api/list/data", post(crate::list::api_data))
        .route("/api/list/form", post(crate::list::api_form))
        .route("/api/list/row-save", post(crate::list::api_row_save))
        .route("/api/list/row-add", post(crate::list::api_row_add))
        .route("/api/list/row-delete", post(crate::list::api_row_delete))
        .route("/api/list/view", post(crate::list::api_view))
        .route("/api/list/detail", get(list_detail_get).post(list_detail_set))
        .route("/api/list/add-column", post(crate::list::api_add_column))
        .route("/api/list/drop-table", post(crate::list::api_drop_table))
        .route("/login", get(crate::access::login_page))
        .route("/api/session", get(crate::access::api_session))
        .route("/api/login", post(crate::access::api_login))
        .route("/api/logout", post(crate::access::api_logout))
        .route("/api/easy/rights", post(crate::access::api_rights))
        .route("/api/easy/settings-file", post(crate::access::api_settings_file))
        .route("/api/easy/access/unlock", post(crate::access::api_unlock))
        .route("/api/easy/access/rows", post(crate::access::api_rows))
        .route("/api/easy/access/save", post(crate::access::api_save))
        .route("/api/easy/access/delete", post(crate::access::api_delete))
        .route("/api/easy/access/password", post(crate::access::api_password))
        .route("/api/easy/state", post(crate::easy::api_state))
        .route("/api/easy/columns", post(crate::easy::api_columns))
        .route("/api/easy/retire", post(crate::easy::api_retire))
        .route("/api/easy/char-check", post(crate::easy::api_char_check))
        .route("/api/easy/char-clean", post(crate::easy::api_char_clean))
        .route("/api/easy/values", post(crate::easy::api_values))
        .route("/settings", get(crate::settings_page::page))
        .route("/api/settings/state", get(crate::settings_page::api_state))
        .route("/api/settings/save", post(crate::settings_page::api_save))
        .route("/api/settings/db-files", get(crate::settings_page::api_db_files))
        .route("/api/settings/db-choices", get(crate::settings_page::api_db_choices))
        .route("/api/settings/db-forget", post(crate::settings_page::api_db_forget))
        .route("/api/settings/db-clear", post(crate::settings_page::api_db_clear))
        .route("/api/settings/open-db", post(crate::settings_page::api_open_db))
        .route("/api/settings/dbs", get(crate::settings_page::api_dbs))
        .route("/api/settings/dbs/save", post(crate::settings_page::api_dbs_save))
        .route("/api/settings/dbs/delete", post(crate::settings_page::api_dbs_delete))
        .route("/api/settings/table-bring/plan", get(crate::table_bring::api_plan))
        .route("/api/settings/table-bring/upload", post(crate::table_bring::api_upload).layer(axum::extract::DefaultBodyLimit::max(1024 * 1024 * 1024 + 1024 * 1024)))
        .route("/api/settings/table-bring", post(crate::table_bring::api_bring))
        .route("/api/settings/table-refresh", post(crate::table_bring::api_refresh))
        .route("/api/settings/accdb-import", post(crate::accdb::api_import))
        .route("/api/jobs", get(crate::jobs::api_jobs))
        .route("/record", get(crate::record::page))
        .route("/master", get(crate::record::to_list))
        .route("/browse", get(crate::record::to_list))
        .route("/api/log/client", post(crate::log_api::api_client))
        .route("/api/log/events", get(crate::log_api::api_events))
        .route("/api/log/chain", get(crate::log_api::api_chain))
        .route("/api/log/open", post(crate::log_api::api_open))
        .route("/api/log/sheet", get(crate::log_api::api_sheet).post(crate::log_api::api_save_sheet))
        .route("/api/log/export", post(crate::log_api::api_export))
        .route("/api/log/summary", get(crate::log_api::api_summary))
        .route("/api/record/form", post(crate::record::api_form))
        .route("/api/record/execute", post(crate::record::api_execute))
        .route("/api/record/choices", post(crate::record::api_choices))
        .route("/api/record/new-code", post(crate::record::api_new_code))
        .route("/api/record/open-file", post(crate::record::api_open_file))
        .route("/api/record/icon", get(crate::record::api_icon))
        .route("/api/list/cell", post(crate::record::api_cell))
        .route("/api/list/value", post(crate::record::api_value))
        .route("/api/fs/list", get(crate::settings_page::api_fs_list))
        .route("/api/file/preview", get(crate::files::api_preview).layer(axum::middleware::from_fn(keep_alive_page)))
        .route("/api/file/check", post(crate::files::api_check))
        .route("/api/file/open", post(crate::files::api_open))
        .route("/api/easy/try-place", post(crate::files::api_try_place))
        .route("/api/export/settings", get(crate::export::api_settings))
        .route("/api/export", post(crate::export::api_export))
        .route("/api/export/open", post(crate::export::api_open))
        .route("/api/print", post(crate::printing::api_print))
        .route("/api/report/run", post(crate::reports::api_run))
        .route("/report/preview", get(crate::printing::page_preview).layer(axum::middleware::from_fn(keep_alive_page)))
        .route("/api/dist/state", get(crate::settings_page::api_dist_state))
        .route("/api/dist/export", post(crate::settings_page::api_dist_export))
        .route("/api/dist/reapply", post(crate::settings_page::api_dist_reapply))
        .route("/api/dist/remove", post(crate::settings_page::api_dist_remove))
        .fallback(not_found)
        .layer(middleware::from_fn(write_lock))
        .layer(middleware::from_fn_with_state(state.clone(), security))
        .layer(middleware::from_fn(record))
        .with_state(state)
}

// ------------------------------------------------------------------
// 記録(要求ごとに記録番号。書く操作・断り・エラーを残す)と、応答の頭書き
// ------------------------------------------------------------------
pub const QUIET_PATHS: [&str; 5] = ["/api/health", "/api/alive", "/api/jobs", "/favicon.ico", "/api/log/client"];
pub const RID_HEADER: &str = "X-Request-Id";
pub const SCREEN_HEADER: &str = "X-Screen-Id";
pub const STATIC_MAX_AGE: u64 = 7 * 24 * 60 * 60;
const MAX_BODY: usize = 256 * 1024 * 1024;

/// 応答に付ける印: 思わぬエラーを記録済み(Python g.recorded)。
#[derive(Clone)]
pub struct Recorded;

/// 記録に残す「送った値」を伏せ字にしたもの(Python `g.trace_sent`)。答えの拡張に入れる
#[derive(Clone)]
pub struct SentOverride(pub serde_json::Value);

fn is_json_type(ct: &str) -> bool {
    let mime = ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    mime == "application/json" || (mime.starts_with("application/") && mime.ends_with("+json"))
}

async fn record(req: Request, next: Next) -> Response {
    let t0 = Instant::now();
    let rid = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
    let (parts, body) = req.into_parts();
    let bytes = axum::body::to_bytes(body, MAX_BODY).await.unwrap_or_default();
    let ct = parts.headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let sent = if is_json_type(&ct) { serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or(serde_json::Value::Null) } else { serde_json::Value::Null };
    let path = percent_decode_path(parts.uri.path());
    let query = parts.uri.query().unwrap_or("").to_string();
    let method = parts.method.clone();
    let ctx = crate::trace::ReqCtx {
        rid: rid.clone(),
        sid: parts.headers.get(SCREEN_HEADER).and_then(|v| v.to_str().ok()).unwrap_or("").to_string(),
        path: if query.is_empty() { path.clone() } else { crate::trace::clean_path(&format!("{path}?{query}")) },
        method: method.to_string(),
        sent: sent.clone(),
        t0: Some(t0),
    };
    let static_v = path.starts_with("/static/") && !query_param(Some(&query), "v").is_empty();
    let req = Request::from_parts(parts, Body::from(bytes));
    let keep = ctx.clone();
    let res = crate::trace::TASK_CTX.scope(ctx, async move { next.run(req).await }).await;
    let (mut parts, body) = res.into_parts();
    let h = &mut parts.headers;
    h.insert(RID_HEADER, HeaderValue::from_str(&rid).unwrap());
    h.insert("X-Content-Type-Options", HeaderValue::from_static("nosniff"));
    h.insert("X-Frame-Options", HeaderValue::from_static("SAMEORIGIN"));
    h.insert("Referrer-Policy", HeaderValue::from_static("no-referrer"));
    if path.starts_with("/static/") {
        let v = if static_v { format!("public, max-age={STATIC_MAX_AGE}, immutable") } else { "no-cache".into() };
        h.insert(header::CACHE_CONTROL, HeaderValue::from_str(&v).unwrap());
    } else {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        h.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
        h.insert(header::EXPIRES, HeaderValue::from_static("0"));
    }
    let recorded = parts.extensions.get::<Recorded>().is_some();
    let sent = parts.extensions.get::<SentOverride>().map(|o| o.0.clone()).unwrap_or(sent);
    if path.starts_with("/static/") || QUIET_PATHS.contains(&path.as_str()) || recorded {
        return Response::from_parts(parts, body);
    }
    let status = parts.status.as_u16();
    let is_api = path.starts_with("/api/");
    let rct = parts.headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let mime = rct.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if method == Method::GET && status < 400 {
        if !is_api && mime == "text/html" {
            crate::trace::TASK_CTX.scope(keep, async { crate::trace::event("screen", "", "INFO", None, &[("st", json!(status))]) }).await;
        }
        return Response::from_parts(parts, body);
    }
    let ms = (t0.elapsed().as_secs_f64() * 1000.0).round() as i64;
    let (body, err) = if is_json_type(&rct) {
        let b = axum::body::to_bytes(body, MAX_BODY).await.unwrap_or_default();
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap_or(serde_json::Value::Null);
        let mut err = v.get("error").cloned().filter(|e| !e.is_null() && e != &json!({}) && e != &json!("")).unwrap_or(json!({}));
        if (err == json!({})) && v.is_object() && v.get("ok") == Some(&json!(false)) {
            err = json!({"code": v.get("reason").cloned().unwrap_or(json!("")), "message": v.get("message").cloned().unwrap_or(json!(""))});
        }
        (Body::from(b), err)
    } else {
        (body, json!({}))
    };
    let (msg, code) = match &err {
        serde_json::Value::Object(m) => (m.get("message").map(crate::settings_file::value_text).unwrap_or_default(), m.get("code").cloned().unwrap_or(json!(""))),
        _ => (String::new(), json!("")),
    };
    let has_err = match &err {
        serde_json::Value::Object(m) => !m.is_empty(),
        serde_json::Value::Null => false,
        serde_json::Value::String(s) => !s.is_empty(),
        _ => true,
    };
    let level = if status >= 500 { "ERROR" } else if status >= 400 || has_err { "WARN" } else { "INFO" };
    crate::trace::TASK_CTX
        .scope(keep, async { crate::trace::event("request", &msg, level, Some(json!({"sent": sent, "reason": code})), &[("st", json!(status)), ("ms", json!(ms))]) })
        .await;
    Response::from_parts(parts, body)
}

fn percent_decode_path(p: &str) -> String {
    let b = p.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 1 && i + 2 <= b.len() - 1 {
            if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or(""), 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 書く要求は 1 つずつ通す(Python `_WRITE_LOCK`)。心拍と長時間処理の様子見は待たせない。
static WRITE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
pub const NO_LOCK_PREFIXES: [&str; 2] = ["/api/jobs", "/api/alive"];

async fn write_lock(req: Request, next: Next) -> Response {
    // 要求が来ている = 誰かが見ている(Python `_note_someone_is_here`)。心拍の口は除く
    if req.uri().path() != "/api/alive" {
        if let Some(w) = crate::idle::get() {
            w.beat(req.headers().get(SCREEN_HEADER).and_then(|v| v.to_str().ok()).unwrap_or(""), None, false);
        }
    }
    let write = !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) && !NO_LOCK_PREFIXES.iter().any(|p| req.uri().path().starts_with(p));
    if write {
        let _g = WRITE_LOCK.lock().await;
        return next.run(req).await;
    }
    next.run(req).await
}

/// 思わぬエラー(Python `_unexpected`)。記録番号を出し、記録に 1 行(error.server)。
pub fn server_error(what: &str) -> Response {
    // 文の頭に「種類: 」があれば(Python の例外の種類)、それを exc.type にする
    let (kind, msg) = match what.split_once(": ") {
        Some((k, m)) if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric()) && k.ends_with("Error") => (k.to_string(), m.to_string()),
        _ => ("RuntimeError".to_string(), what.to_string()),
    };
    server_error_typed(&kind, &msg)
}

pub fn server_error_typed(kind: &str, what: &str) -> Response {
    let ctx = crate::trace::current_ctx().unwrap_or_default();
    crate::logging::error_no_trace("app", &format!("思わぬエラー rid={} {} {}\n{what}", ctx.rid, ctx.method, ctx.path.split('?').next().unwrap_or("")));
    let ms = ctx.t0.map(|t| (t.elapsed().as_secs_f64() * 1000.0).round() as i64);
    let mut extra = vec![("st", json!(500))];
    if let Some(ms) = ms {
        extra.push(("ms", json!(ms)));
    }
    crate::trace::event_exc("error.server", what, "ERROR", Some(json!({"sent": ctx.sent})), &extra, kind);
    let message = format!("思わぬエラーが起きました。記録番号 {} を管理者に伝えてください(設定 →「ログ」で中身を見られます)。", ctx.rid);
    let mut body = error_json("server_error", &message);
    body["rid"] = json!(ctx.rid);
    let mut res = (StatusCode::INTERNAL_SERVER_ERROR, Json(body)).into_response();
    res.extensions_mut().insert(Recorded);
    res
}

// ------------------------------------------------------------------
// 守り
// ------------------------------------------------------------------
/// 問いの値(無ければ None。Python `request.args.get`)。
pub fn query_get(q: Option<&str>, key: &str) -> Option<String> {
    for pair in q.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if percent_decode(&k.replace('+', " ")) == key {
            return Some(percent_decode(&v.replace('+', " ")));
        }
    }
    None
}

pub fn query_param(q: Option<&str>, key: &str) -> String {
    for pair in q.unwrap_or("").split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == key {
            return percent_decode(v);
        }
    }
    String::new()
}

/// 問いの名前・値(`+` は空白)。
pub fn form_decode(s: &str) -> String {
    percent_decode(&s.replace('+', " "))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 0 && i + 2 <= b.len() - 1 {
            if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or(""), 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 時間で中身が漏れない比べ方(Python `secrets.compare_digest`)。
fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn is_known_route(path: &str) -> bool {
    matches!(path, "/" | "/list" | "/login" | "/favicon.ico" | "/api/health" | "/api/alive" | "/api/shutdown" | "/api/session" | "/api/login" | "/api/logout" | "/api/jobs" | "/record" | "/master" | "/browse") || path.starts_with("/static/") || path.starts_with("/api/list/") || path.starts_with("/api/easy/")
        || path == "/settings"
        || path.starts_with("/api/settings/")
        || path.starts_with("/api/fs/")
        || path.starts_with("/api/dist/")
        || path.starts_with("/api/file/")
        || path.starts_with("/api/record/")
        || path.starts_with("/api/log/")
        || matches!(path, "/api/export" | "/api/export/settings" | "/api/export/open" | "/api/print" | "/report/preview" | "/api/report/run")
}

/// デスクトップ版の窓から来た要求の印(`desktop::Core::handle` だけが付ける。TCP からは付かない)
#[derive(Clone, Copy, Debug)]
pub struct Bridged;

/// デスクトップ版の窓の宛先(Python `BRIDGE_HOSTS` と同じ)。Windows(WebView2)は http://app.localhost、ほかは app://localhost
pub const BRIDGE_HOSTS: [&str; 2] = ["app.localhost", "localhost"];

async fn security(State(st): State<Shared>, req: Request, next: Next) -> Response {
    let headers = req.headers().clone();
    let path = req.uri().path().to_string();
    let bridged = req.extensions().get::<Bridged>().is_some();
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| if bridged { req.uri().host().map(str::to_string) } else { None })
        .unwrap_or_default()
        .split(':')
        .next()
        .unwrap_or("")
        .to_string();
    // 窓からの要求は TCP を通らないのでリバインディングの心配は無いが、知らない宛先は断る
    let host_ok = host == "127.0.0.1" || host == "localhost" || (bridged && (BRIDGE_HOSTS.contains(&host.as_str()) || host.is_empty()));
    if !host_ok {
        crate::logging::warn("app", &format!("Host不一致で拒否: {host}"));
        return (StatusCode::BAD_REQUEST, Json(error_json("bad_host", "このアドレスからは利用できません"))).into_response();
    }
    let site = headers.get("Sec-Fetch-Site").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    if !TOKEN_REQUIRED_PREFIXES.iter().any(|p| path.starts_with(p)) {
        if req.method() == Method::GET && !path.starts_with("/static/") && (site == "cross-site" || site == "same-site") {
            if !is_known_route(&path) {
                return (StatusCode::NOT_FOUND, "").into_response();
            }
            crate::logging::warn("app", &format!("ほかのページからの画面の読み込みを断りました: {path} ({site})"));
            return (StatusCode::FORBIDDEN, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], FOREIGN_PAGE_HTML).into_response();
        }
        login_required(&st, &path);
        return next.run(req).await;
    }
    if !site.is_empty() && site != "same-origin" && site != "none" {
        crate::logging::warn("app", &format!("別オリジンからの要求を拒否: {site} {path}"));
        return (StatusCode::FORBIDDEN, Json(error_json("cross_origin", "別のページからは利用できません"))).into_response();
    }
    if TOKEN_EXEMPT_PATHS.contains(&path.as_str()) {
        return next.run(req).await;
    }
    let supplied = headers
        .get("X-Tool-Token")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| query_param(req.uri().query(), "t"));
    if !same_bytes(supplied.as_bytes(), st.token.as_bytes()) {
        crate::logging::warn("app", &format!("トークン不一致で拒否: {path}"));
        return (StatusCode::UNAUTHORIZED, Json(error_json("bad_token", "この画面は無効になりました。アプリを開き直してください"))).into_response();
    }
    login_required(&st, &path);
    next.run(req).await
}

pub const LOGIN_EXEMPT_PREFIXES: [&str; 4] = ["/static/", "/api/settings/", "/api/fs/", "/api/log/"];
pub const LOGIN_EXEMPT_PATHS: [&str; 11] = ["/", "/login", "/api/login", "/api/logout", "/api/session", "/api/health", "/api/alive", "/api/jobs", "/api/shutdown", "/settings", "/favicon.ico"];

/// 画面を開けば、この PC のログイン ID・PC 名で自動で入る(Python `_login_required`)。
fn login_required(st: &AppState, path: &str) {
    let a = crate::auth::Auth::new(&st.settings, &st.conf);
    if LOGIN_EXEMPT_PATHS.contains(&path) || LOGIN_EXEMPT_PREFIXES.iter().any(|p| path.starts_with(p)) {
        if a.current().is_some() {
            a.touch();
        }
        return;
    }
    a.ensure();
    a.touch();
}

// ------------------------------------------------------------------
// 画面
// ------------------------------------------------------------------
fn favicon_svg() -> String {
    // Python `shell.favicon` と同じ(modes.MAIN の色と印)
    "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 32 32\"><rect width=\"32\" height=\"32\" rx=\"6\" fill=\"#0e6b84\"/><text x=\"16\" y=\"21\" font-size=\"13\" font-family=\"sans-serif\" font-weight=\"bold\" text-anchor=\"middle\" fill=\"#ffffff\">DB</text></svg>".to_string()
}

fn db_ribbon(st: &AppState) -> (String, String) {
    let sh = crate::shared::Shared::new(&st.settings, &st.conf);
    if !sh.is_set() {
        return ("(DB を決めていません)".into(), String::new());
    }
    let full = sh.db_path().display().to_string();
    let name = full.rsplit(['\\', '/']).next().unwrap_or(&full).to_string();
    (name, full)
}

/// この PC のログイン ID(Python `auth.network_id`。VBA `NetWorkID`)。
pub fn network_id() -> String {
    std::env::var("USERNAME").ok().filter(|s| !s.is_empty()).or_else(|| std::env::var("USER").ok()).unwrap_or_default()
}

pub fn shell_context(st: &AppState, active: &str, headers: &HeaderMap) -> JValue {
    shell_context_badge(st, active, headers, None)
}

/// `settings` の見出し(画面が決めたもの。無ければ、まだ対策済にしていないエラーの数)。
pub fn shell_context_badge(st: &AppState, active: &str, headers: &HeaderMap, settings_badge: Option<(String, String)>) -> JValue {
    let settings_badge = settings_badge.or_else(|| {
        let n = crate::why_sheet::open_errors_cached();
        if n > 0 { Some((format!("エラー{n}件"), "todo".to_string())) } else { None }
    });
    let (sb, sk) = settings_badge.unwrap_or_else(|| (String::new(), "todo".into()));
    let nav = vec![
        context! { key => "list", label => "一覧", url => "/list", note => "表を選んで見る・直す・印刷・出力", badge => "", badge_kind => "todo", ready => true },
        context! { key => "settings", label => "設定", url => "/settings", note => "接続先・パス・この端末", badge => sb, badge_kind => sk, ready => true },
    ];
    let (db, db_path) = db_ribbon(st);
    let s = crate::auth::Auth::new(&st.settings, &st.conf).current();
    let (user, level, developer) = match &s {
        Some(s) => (s.user_id.clone(), s.label().to_string(), s.developer),
        None => (String::new(), String::new(), false),
    };
    let screen_id = headers.get("X-Screen-Id").and_then(|v| v.to_str().ok()).filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    context! {
        active => active,
        nav => nav,
        mode => "main",
        display_name => st.conf.display_name(),
        version_label => st.conf.version_label(),
        favicon => favicon_svg(),
        token => st.token.clone(),
        screen_id => screen_id,
        // 利用者と権限は R3(権限)で Python と同じ判定にする
        ribbon => context! { db => db, db_path => db_path, user => user, level => level, developer => developer },
        health_poll_ms => st.conf.health_poll_seconds() * 1000,
        log_poll_ms => (st.conf.job_poll_ms() * 3).max(500),
        alive_poll_ms => HEARTBEAT_MS,
    }
}

pub fn render(st: &AppState, name: &str, ctx: JValue) -> Response {
    match st.env.get_template(name).and_then(|t| t.render(ctx)) {
        Ok(html) => Html(html).into_response(),
        Err(e) => {
            crate::logging::error("app", &format!("画面を描けませんでした: {name}: {e:#}"));
            (StatusCode::INTERNAL_SERVER_ERROR, Json(error_json("server", "画面を描けませんでした"))).into_response()
        }
    }
}

/// 待機画面(Python `boot_screen.render` と同じ HTML)。
pub fn boot_html(conf: &AppConfig, token: &str, home_url: &str) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let js = |s: &str| {
        let j = serde_json::to_string(s).unwrap();
        j[1..j.len() - 1].to_string()
    };
    BOOT_HTML
        .replace("@@DISPLAY_NAME@@", &esc(&conf.display_name()))
        .replace("@@VERSION_LABEL@@", &esc(&conf.version_label()))
        .replace("@@POLL_MS@@", &conf.job_poll_ms().to_string())
        .replace("@@APP_ID@@", &js(&conf.app_id()))
        .replace("@@TOKEN@@", &js(token))
        .replace("@@HOME_URL@@", &js(home_url))
}

async fn root(State(st): State<Shared>) -> Response {
    if !st.ready.load(Ordering::SeqCst) {
        return Html(boot_html(&st.conf, &st.token, "/list")).into_response();
    }
    Redirect::to("/list").into_response()
}

async fn list_page(State(st): State<Shared>, headers: HeaderMap) -> Response {
    let ctx = shell_context(&st, "list", &headers);
    render(&st, "list.html", ctx)
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/vnd.microsoft.icon",
        "woff2" => "font/woff2",
        "json" => "application/json",
        "html" => "text/html; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// 静的ファイル(Flask の send_static_file と同じく ETag を付け、同じなら 304)。
async fn static_file(AxPath(path): AxPath<String>, headers: HeaderMap) -> Response {
    if path.contains("..") {
        return not_found_response("/static/");
    }
    match STATIC_DIR.get_file(&path) {
        Some(f) => {
            let data = f.contents();
            // 中身から作る印(FNV-1a)。exe に埋め込んだので、入れ替えれば変わる
            let mut h: u64 = 0xcbf29ce484222325;
            for &b in data {
                h ^= b as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
            let etag = format!("\"{}-{:016x}\"", data.len(), h);
            let hit = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()).map_or(false, |v| v.split(',').any(|t| t.trim() == etag || t.trim() == "*"));
            let mut res = if hit { (StatusCode::NOT_MODIFIED, ()).into_response() } else { Response::new(Body::from(data)) };
            if !hit {
                res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type(&path)));
            }
            res.headers_mut().insert(header::ETAG, HeaderValue::from_str(&etag).unwrap());
            res
        }
        None => not_found_response("/static/"),
    }
}

fn not_found_response(path: &str) -> Response {
    let msg = if path.starts_with("/api/") { "その操作はありません" } else { "ページが見つかりません" };
    (StatusCode::NOT_FOUND, Json(error_json("not_found", msg))).into_response()
}

async fn not_found(req: Request) -> Response {
    not_found_response(req.uri().path())
}

// ------------------------------------------------------------------
// API
// ------------------------------------------------------------------
fn db_mtime(st: &AppState) -> Option<f64> {
    crate::shared::Shared::new(&st.settings, &st.conf).mtime()
}

async fn health(State(st): State<Shared>) -> Json<serde_json::Value> {
    let (stage, stage_key) = st.stage.lock().unwrap().clone();
    let uptime = (st.started.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    Json(json!({
        "app_id": st.conf.app_id(),
        "display_name": st.conf.display_name(),
        "version": st.conf.version(),
        "app_root": crate::app_config::app_root().display().to_string(),
        "mode": "main",
        "port": st.port,
        "pid": std::process::id(),
        "ready": st.ready.load(Ordering::SeqCst),
        "stage": stage,
        "stage_key": stage_key,
        "startup_error": st.startup_error.lock().unwrap().clone(),
        "uptime_sec": uptime,
        "job": crate::jobs::running_note(),
        "db_mtime": db_mtime(&st),
    }))
}

fn body_json(headers: &HeaderMap, body: &[u8]) -> serde_json::Map<String, serde_json::Value> {
    let ct = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    if !is_json_type(ct) {
        return Default::default();
    }
    match serde_json::from_slice(body) {
        Ok(serde_json::Value::Object(m)) => m,
        _ => Default::default(),
    }
}

fn truthy(v: Option<&serde_json::Value>) -> bool {
    use serde_json::Value as V;
    match v {
        None | Some(V::Null) => false,
        Some(V::Bool(b)) => *b,
        Some(V::Number(n)) => n.as_f64() != Some(0.0),
        Some(V::String(s)) => !s.is_empty(),
        Some(V::Array(a)) => !a.is_empty(),
        Some(V::Object(m)) => !m.is_empty(),
    }
}

/// 心拍(Python `alive`)。leaving=閉じた / resumed=戻った / visible=false 裏に回った。画面の番号は本文の screen_id。
async fn alive(headers: HeaderMap, body: axum::body::Bytes) -> Json<serde_json::Value> {
    let b = body_json(&headers, &body);
    let screen = if truthy(b.get("screen_id")) { crate::pyval::str_of(&b["screen_id"]) } else { String::new() };
    // 連携契約 v1: 画面ごとの「保存していない変更」・表か裏か・閉じた(--stop・× の確かめで使う)
    {
        let dirty = match b.get("dirty") {
            Some(serde_json::Value::Bool(d)) => Some(*d),
            _ => None,
        };
        let visible = match b.get("visible") {
            Some(serde_json::Value::Bool(v)) => Some(*v),
            _ => None,
        };
        crate::control::client_report(&screen, dirty, visible, truthy(b.get("leaving")));
    }
    let Some(watch) = crate::idle::get() else { return Json(json!({"ok": true, "watching": false})) };
    if truthy(b.get("leaving")) {
        watch.leaving(&screen);
    } else if truthy(b.get("resumed")) {
        let gap = b.get("gap_ms").and_then(|v| match v {
            serde_json::Value::Number(n) => n.as_f64(),
            serde_json::Value::String(s) => crate::pyval::parse_float(s),
            serde_json::Value::Bool(x) => Some(*x as i32 as f64),
            _ => None,
        }).filter(|f| !f.is_nan()).unwrap_or(0.0).max(0.0);
        watch.resumed(&screen, gap / 1000.0, b.get("visible") != Some(&serde_json::Value::Bool(false)));
    } else if b.get("visible") == Some(&serde_json::Value::Bool(false)) {
        watch.hidden(&screen);
    } else {
        watch.beat(&screen, if truthy(b.get("visible")) { Some(true) } else { None }, false);
    }
    Json(json!({"ok": true, "watching": true}))
}

/// 印刷・プレビューの窓(別のタブ)も心拍を送る。**その窓が開いているあいだは終わらない**ように
/// (一覧のタブを先に閉じても、印刷の途中で止まらない)。最後の合図が裏なら 12 時間まで待つのも同じ。
/// 窓が閉じたら sendBeacon で知らせる。差分試験は印のあいだを取り除いて Python 版と比べる。
pub const KEEP_ALIVE_SCRIPT: &str = concat!(
    "<!--dbviewer:keepalive--><script>(function(){var id='pv-'+Math.random().toString(36).slice(2);",
    "function vis(){return document.visibilityState==='visible';}",
    "function s(b){var p=JSON.stringify(Object.assign({screen_id:id,visible:vis(),dirty:false},b||{}));",
    "if(b&&(b.leaving||b.visible===false)&&navigator.sendBeacon){navigator.sendBeacon('/api/alive',new Blob([p],{type:'application/json'}));return;}",
    "fetch('/api/alive',{method:'POST',cache:'no-store',headers:{'Content-Type':'application/json'},body:p}).then(function(r){return r.text();}).catch(function(){});}",
    "s();setInterval(function(){s();},20000);",
    "document.addEventListener('visibilitychange',function(){s(vis()?{resumed:true}:{visible:false});});",
    "addEventListener('pagehide',function(e){s(e.persisted?{visible:false}:{leaving:true});});",
    "})();</script><!--/dbviewer:keepalive-->"
);

async fn keep_alive_page(req: Request, next: Next) -> Response {
    let res = next.run(req).await;
    let html = res.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map_or(false, |t| t.starts_with("text/html"));
    if !html || !res.status().is_success() {
        return res;
    }
    let (mut parts, body) = res.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, usize::MAX).await else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "").into_response();
    };
    // 文字コードは触らない(バイトのまま、最後の </body> の前に差し込む)
    let at = bytes.windows(7).rposition(|w| w.eq_ignore_ascii_case(b"</body>")).unwrap_or(bytes.len());
    let mut out = Vec::with_capacity(bytes.len() + KEEP_ALIVE_SCRIPT.len());
    out.extend_from_slice(&bytes[..at]);
    out.extend_from_slice(KEEP_ALIVE_SCRIPT.as_bytes());
    out.extend_from_slice(&bytes[at..]);
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, axum::body::Body::from(out))
}

/// 一覧の詳細欄を出すか(R9。前は画面の localStorage `dbviewer.list.detail`。ブラウザ版はポートが毎回
/// 変わり localStorage が残らないので、user_config の `list_detail` に置く)。まだ決めていなければ null
async fn list_detail_get(State(st): State<Shared>) -> Json<serde_json::Value> {
    let v = match st.settings.get(LIST_DETAIL_KEY) {
        Some(serde_json::Value::Bool(b)) => json!(b),
        _ => serde_json::Value::Null,
    };
    Json(json!({"detail": v}))
}

pub const LIST_DETAIL_KEY: &str = "list_detail";

async fn list_detail_set(State(st): State<Shared>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let b = body_json(&headers, &body);
    let Some(serde_json::Value::Bool(on)) = b.get("detail").cloned() else {
        return (StatusCode::BAD_REQUEST, Json(error_json("bad_input", "detail は true か false です"))).into_response();
    };
    let st2 = st.clone();
    let ok = tokio::task::spawn_blocking(move || st2.settings.save(LIST_DETAIL_KEY, json!(on))).await.unwrap_or(false);
    if !ok {
        return (StatusCode::CONFLICT, Json(error_json("write", "設定を書けませんでした"))).into_response();
    }
    Json(json!({"ok": true, "detail": on})).into_response()
}

/// 安全な停止(Python `shutdown`)。
async fn shutdown(State(st): State<Shared>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let force = truthy(body_json(&headers, &body).get("force"));
    // 実行中の長時間処理があるときは、止めずに理由を返す(取り込みの途中で落とすと DB が中途半端に残る)
    let running = crate::jobs::busy_labels();
    if !running.is_empty() && !force {
        return (StatusCode::CONFLICT, Json(json!({"stopped": false, "reason": "busy", "running": running,
            "message": "実行中の処理があります。中断して終了しますか?"}))).into_response();
    }
    // 保存していない変更のある画面(連携契約 v1。Python 版には無い)
    if crate::control::unsaved() && !force {
        return (StatusCode::CONFLICT, Json(json!({"stopped": false, "reason": "unsaved", "running": [],
            "message": "保存していない変更があります。捨てて終了しますか?"}))).into_response();
    }
    crate::logging::info("app.routes.health", &format!("停止要求を受け付けました (force={})", if force { "True" } else { "False" }));
    let busy = !running.is_empty();
    crate::trace::event("app.stop", &format!("終了の操作で終了します{}", if busy { "(実行中の処理を中断)" } else { "" }), if busy { "WARN" } else { "INFO" },
        Some(json!({"force": force, "running": running})), &[]);
    let n = st.shutdown.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        n.notify_waiters();
        n.notify_one();
    });
    Json(json!({"stopped": true, "message": "終了します"})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boot_screen_has_no_leftover_marks() {
        let d = tempfile::tempdir().unwrap();
        let conf = AppConfig::load_from(&d.path().join("none.json"));
        let html = boot_html(&conf, "tok-EN_123", "/list");
        assert!(!html.contains("@@"), "差し込み漏れ");
        assert!(html.contains("token: \"tok-EN_123\""));
        assert!(html.contains("<title>DBビューア — 起動中</title>"));
        assert!(html.contains("href=\"/list\""));
    }

    #[tokio::test]
    async fn preview_pages_get_the_heartbeat_but_other_responses_do_not() {
        use tower::ServiceExt;
        let app = Router::new()
            .route("/h", get(|| async { Html("<html><body><p>x</p></body></html>") }).layer(axum::middleware::from_fn(keep_alive_page)))
            .route("/j", get(|| async { Json(json!({"a": 1})) }).layer(axum::middleware::from_fn(keep_alive_page)))
            .route("/b", get(|| async { (StatusCode::NOT_FOUND, Html("<body>no</body>")) }).layer(axum::middleware::from_fn(keep_alive_page)));
        let body = |r: Response| async move { String::from_utf8(axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap() };
        let h = body(app.clone().oneshot(Request::get("/h").body(axum::body::Body::empty()).unwrap()).await.unwrap()).await;
        assert!(h.contains("<!--dbviewer:keepalive-->") && h.ends_with("<!--/dbviewer:keepalive--></body></html>"), "{h}");
        assert!(h.contains("/api/alive") && h.contains("visibilityState") && h.contains("sendBeacon"));
        let j = body(app.clone().oneshot(Request::get("/j").body(axum::body::Body::empty()).unwrap()).await.unwrap()).await;
        assert_eq!(j, r#"{"a":1}"#);
        let b = body(app.oneshot(Request::get("/b").body(axum::body::Body::empty()).unwrap()).await.unwrap()).await;
        assert!(!b.contains("keepalive"));
    }

    #[test]
    fn token_is_like_python_token_urlsafe_32() {
        let t = new_token();
        assert_eq!(t.len(), 43);
        assert!(t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        assert_ne!(t, new_token());
    }

    #[test]
    fn escape_like_markupsafe() {
        let d = tempfile::tempdir().unwrap();
        let conf = AppConfig::load_from(&d.path().join("none.json"));
        let mut env = templates(conf.version());
        env.add_template("t.html", "{{ v }}").unwrap();
        assert!(!TEMPLATE_DIR.get_file("list.html").unwrap().contents_utf8().unwrap().is_empty());
        let out = env.get_template("t.html").unwrap().render(context! { v => "a/b<c>&\"d'" }).unwrap();
        assert_eq!(out, "a/b&lt;c&gt;&amp;&#34;d&#39;");
    }
}
