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
    env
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
        .fallback(not_found)
        .layer(middleware::from_fn_with_state(state.clone(), security))
        .with_state(state)
}

// ------------------------------------------------------------------
// 守り
// ------------------------------------------------------------------
fn query_param(q: Option<&str>, key: &str) -> String {
    for pair in q.unwrap_or("").split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == key {
            return percent_decode(v);
        }
    }
    String::new()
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
    matches!(path, "/" | "/list" | "/favicon.ico" | "/api/health" | "/api/alive" | "/api/shutdown" | "/api/list/data") || path.starts_with("/static/")
}

async fn security(State(st): State<Shared>, req: Request, next: Next) -> Response {
    let headers = req.headers().clone();
    let path = req.uri().path().to_string();
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("").split(':').next().unwrap_or("").to_string();
    if host != "127.0.0.1" && host != "localhost" {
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
    let nav = vec![
        context! { key => "list", label => "一覧", url => "/list", note => "表を選んで見る・直す・印刷・出力", badge => "", badge_kind => "todo", ready => true },
        context! { key => "settings", label => "設定", url => "/settings", note => "接続先・パス・この端末", badge => "", badge_kind => "todo", ready => true },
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

fn render(st: &AppState, name: &str, ctx: JValue) -> Response {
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

async fn static_file(AxPath(path): AxPath<String>) -> Response {
    if path.contains("..") {
        return not_found_response("/static/");
    }
    match STATIC_DIR.get_file(&path) {
        Some(f) => {
            let mut res = Response::new(Body::from(f.contents()));
            res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type(&path)));
            res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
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
        "job": null,
        "db_mtime": db_mtime(&st),
    }))
}

async fn alive() -> Json<serde_json::Value> {
    // 自動終了の見張りは R1 以降で Python と同じに(いまは受け取るだけ)
    Json(json!({"ok": true, "watching": false}))
}

async fn shutdown(State(st): State<Shared>) -> Json<serde_json::Value> {
    crate::logging::info("app.routes.health", "停止要求を受け付けました (force=False)");
    let n = st.shutdown.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        n.notify_waiters();
        n.notify_one();
    });
    Json(json!({"stopped": true, "message": "終了します"}))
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
