//! 記録(なぜなぜ分析のため)── 設定「ログ」の中身(Python 版 `app/routes/log.py`・`presenters/log_view.py`)。
//!
//! - `POST /api/log/client` … ブラウザの中で起きたエラー(JavaScript)を残す
//! - `GET  /api/log/events` … 最近の記録(`?days=7&only=errors|problems|all&q=&limit=300&pc=`)
//! - `GET  /api/log/chain`  … 記録番号の前後となぜなぜの下書き
//! - `POST /api/log/open`   … ログのフォルダをエクスプローラーで開く
//! - `GET/POST /api/log/sheet` … なぜなぜシート
//! - `POST /api/log/export` … いまの絞り込みのまま CSV(ダウンロードしない)
//! - `GET  /api/log/summary`… まだ対策済にしていないエラーの数
//! ログイン無しでも通す(ログインできないこと自体を追うため)。起動の合言葉は要る。

use crate::list::{body_obj, truthy};
use crate::why_sheet;
use crate::web::AppState;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Map, Value};
use std::sync::Arc;

type St = Arc<AppState>;

const DEFAULT_DAYS: i64 = 7;
const CLIENT_KEYS: [&str; 9] = ["kind", "message", "source", "line", "col", "stack", "page", "where", "crumbs"];

fn ev_label(ev: &str) -> Option<&'static str> {
    Some(match ev {
        "screen" => "画面を開いた",
        "request" => "操作",
        "error.server" => "思わぬエラー(サーバ)",
        "error.client" => "画面の中のエラー",
        "login.ok" => "ログイン",
        "login.ng" => "ログインできなかった",
        "cell.save" => "一覧で直した",
        "record.save" => "レコードを保存",
        "master.save" => "マスタを保存",
        "master.delete" => "マスタを削除",
        "master.add_column" => "列を追加",
        "settings.save" => "設定を保存",
        "settings.reset_mode" => "起動モードを初期化",
        "db.open" => "接続先を開いた",
        "accdb.convert" => "Access を変換",
        "table.bring" => "表を持ってきた",
        "table.refresh" => "表を入れ替えた",
        "export" => "ファイルに保存",
        "print" => "印刷",
        "report" => "帳票",
        "job.done" => "長い処理が終わった",
        "job.failed" => "長い処理が失敗",
        "log.moved" => "ログの出力先を変えた",
        "log.warning" => "警告(コードの中)",
        "log.error" => "エラー(コードの中)",
        "why.save" => "なぜなぜを残した",
        "log.export" => "エラー一覧を書き出した",
        "list.row_save" => "一覧で直した",
        "list.row_add" => "一覧で行を足した",
        "list.row_delete" => "一覧で行を消した",
        "list.add_column" => "列を追加",
        "browse.add_column" => "列を追加",
        "easy.columns" => "列の設定を保存",
        "easy.start" => "ログインを使い始めた",
        "easy.retire_vba" => "VBA 版の設定を消した",
        "file.preview" => "ファイルをプレビュー",
        "file.open" => "ファイルを現物で開いた",
        "file.preview_failed" => "プレビューできなかった(Excel・Word で変換)",
        "access.unlock" => "アクセス権限の鍵(管理者パスワード)",
        "access.save" => "アクセス権限の行を足した・直した",
        "access.delete" => "アクセス権限の行を消した",
        "access.password" => "管理者パスワードを変えた",
        "settings.access_db" => "アクセス権限マスタの場所",
        "settings.file" => "設定ファイルを決めた",
        "app.start" => "起動",
        "app.stop" => "終了",
        _ => return None,
    })
}

const SCREENS: [(&str, &str); 22] = [
    ("/api/list/cell", "一覧(その場で直す)"), ("/api/list", "一覧"), ("/list", "一覧"), ("/api/record", "レコード"), ("/record", "レコード"),
    ("/api/master", "マスタ管理"), ("/master", "マスタ管理"), ("/api/browse", "テーブル閲覧"), ("/api/export", "出力"), ("/browse", "テーブル閲覧"),
    ("/api/report", "帳票"), ("/api/print", "印刷"), ("/report", "帳票"), ("/api/settings", "設定"), ("/api/fs", "設定(参照)"),
    ("/api/log", "設定(記録)"), ("/settings", "設定"), ("/api/login", "ログイン"), ("/api/logout", "ログアウト"), ("/login", "ログイン"),
    ("/api/shutdown", "終了"), ("/pending", "未処理"),
];

fn screen_of(path: &str) -> String {
    let p = path.split('?').next().unwrap_or("");
    if p.is_empty() || p == "/" {
        return if p == "/" { "はじめ".into() } else { String::new() };
    }
    for (head, name) in SCREENS {
        if p == head || p.starts_with(&format!("{head}/")) || p.starts_with(&format!("{head}?")) {
            return name.into();
        }
    }
    p.into()
}

/// Python `str(v)`。
fn s(v: Option<&Value>) -> String {
    match v {
        None => "None".into(),
        Some(Value::String(t)) => t.clone(),
        Some(v) => crate::pyval::str_of(v),
    }
}

/// Python `rec.get(k, "") or ""`。
fn s_or_empty(r: &Map<String, Value>, k: &str) -> Value {
    match r.get(k) {
        Some(v) if truthy(Some(v)) => v.clone(),
        _ => json!(""),
    }
}

fn time_of(v: Option<&Value>) -> String {
    match crate::trace::parse_iso(v) {
        Some(t) => t.format("%m/%d %H:%M:%S").to_string(),
        None => if truthy(v) { s(v) } else { String::new() },
    }
}

/// 一覧の 1 行(元の記録 `raw` もそのまま付ける)。
pub fn row(rec: &Map<String, Value>) -> Map<String, Value> {
    let ev = rec.get("ev").map(|v| s(Some(v))).unwrap_or_default();
    let mut label = ev_label(&ev).map(String::from).unwrap_or_else(|| ev.clone());
    let st = rec.get("st").cloned().unwrap_or(Value::Null);
    if ev == "request" {
        if let Some(n) = st.as_i64().filter(|_| st.is_i64() || st.is_u64()).or_else(|| st.as_bool().map(i64::from)) {
            label = (if (400..500).contains(&n) { "断られた" } else if n >= 500 { "エラー" } else { "操作" }).into();
        }
    }
    let mut msg = if truthy(rec.get("msg")) { s(rec.get("msg")) } else { String::new() };
    let data = rec.get("data");
    if msg.is_empty() {
        if let Some(Value::Object(d)) = data {
            if truthy(d.get("reason")) {
                msg = format!("理由: {}", s(d.get("reason")));
            }
        }
    }
    if msg.is_empty() && ev == "request" {
        let m = format!("{} {}", rec.get("method").map(|v| s(Some(v))).unwrap_or_default(), rec.get("path").map(|v| s(Some(v))).unwrap_or_default());
        let ms = rec.get("ms").filter(|v| !v.is_null()).map(|v| format!("({} ms)", s(Some(v)))).unwrap_or_default();
        msg = format!("{}{ms}", crate::pyval::strip(&m));
    }
    let mut out = Map::new();
    out.insert("t".into(), json!(rec.get("t").map(|v| s(Some(v))).unwrap_or_default()));
    out.insert("time".into(), json!(time_of(rec.get("t"))));
    out.insert("lv".into(), rec.get("lv").cloned().unwrap_or(json!("INFO")));
    out.insert("ev".into(), json!(ev));
    out.insert("label".into(), json!(label));
    out.insert("rid".into(), s_or_empty(rec, "rid"));
    out.insert("user".into(), s_or_empty(rec, "user"));
    out.insert("pc".into(), s_or_empty(rec, "pc"));
    out.insert("screen".into(), json!(screen_of(&s(Some(&s_or_empty(rec, "path"))))));
    out.insert("path".into(), s_or_empty(rec, "path"));
    out.insert("method".into(), s_or_empty(rec, "method"));
    out.insert("st".into(), st);
    out.insert("ms".into(), rec.get("ms").cloned().unwrap_or(Value::Null));
    out.insert("msg".into(), json!(msg));
    out.insert("raw".into(), Value::Object(rec.clone()));
    out
}

const ONLY: [&str; 3] = ["errors", "problems", "all"];

fn only_of(o: &str) -> &str {
    if ONLY.contains(&o) { o } else { "problems" }
}

fn pick(days: i64, only: &str, q: &str, pc: &str, limit: usize) -> Vec<Map<String, Value>> {
    let only = only_of(only);
    let lim = if !pc.is_empty() || only == "errors" { limit.max(2000) } else { limit };
    let mut recs = crate::trace::read_q(days, only != "all", q, lim);
    if only == "errors" {
        recs.retain(|r| r.get("lv").and_then(Value::as_str) == Some("ERROR"));
    }
    if !pc.is_empty() {
        recs.retain(|r| r.get("pc") == Some(&json!(pc)));
    }
    recs.truncate(limit);
    recs
}

fn events(days: i64, only: &str, q: &str, limit: usize, pc: &str) -> Value {
    let only = only_of(only).to_string();
    let found = crate::trace::files(days);
    let sheets = why_sheet::all_sheets();
    let rows: Vec<Value> = pick(days, &only, q, pc, limit).iter().map(|r| {
        let mut x = row(r);
        let rid = x.get("rid").map(|v| s(Some(v))).unwrap_or_default();
        let sh = if rid.is_empty() { None } else { sheets.get(&rid) };
        let status = sh.and_then(|h| h.get("status")).map(|v| s(Some(v))).unwrap_or_default();
        x.insert("sheet".into(), json!(if sh.is_some() { why_sheet::status_label(&status) } else { "" }));
        x.insert("sheet_status".into(), json!(if sh.is_some() { status } else { String::new() }));
        x.insert("is_error".into(), json!(x.get("lv") == Some(&json!("ERROR"))));
        Value::Object(x)
    }).collect();
    let mut pcs: Vec<String> = found.iter().map(|p| crate::trace::pc_of(p)).collect();
    pcs.sort();
    pcs.dedup();
    json!({"dir": crate::logging::current_dir().display().to_string(), "days": days, "only": only, "q": q, "pc": pc,
           "files": found.len(), "pcs": pcs, "rows": rows, "limit": limit, "open_errors": why_sheet::open_errors(why_sheet::OPEN_DAYS),
           "open_days": why_sheet::OPEN_DAYS})
}

fn line_of(r: &Map<String, Value>) -> String {
    let g = |k: &str| r.get(k).map(|v| s(Some(v))).unwrap_or_default();
    let mut bits = vec![g("time"), g("label")];
    if !g("screen").is_empty() {
        bits.push(format!("[{}]", g("screen")));
    }
    let st = r.get("st").cloned().unwrap_or(Value::Null);
    if !(st.is_null() || st == json!("") || st == json!(200)) {
        bits.push(format!("状態 {}", s(Some(&st))));
    }
    if !g("msg").is_empty() {
        bits.push(g("msg"));
    }
    bits.join(" ")
}

/// なぜなぜ分析の下書き(事実だけ。なぜの欄は空ける)。
fn why_draft(rid: &str, rows: &[Map<String, Value>]) -> String {
    let Some(center) = rows.iter().find(|r| r.get("center") == Some(&json!(true))) else { return String::new() };
    let raw = center.get("raw").and_then(Value::as_object).cloned().unwrap_or_default();
    let done = rows.iter().find(|r| r.get("center") == Some(&json!(true)) && r.get("ev") == Some(&json!("request"))).and_then(|r| r.get("raw")).and_then(Value::as_object).cloned().unwrap_or_else(|| raw.clone());
    let ct = center.get("t").map(|v| s(Some(v))).unwrap_or_default();
    let tt = |r: &Map<String, Value>| r.get("t").map(|v| s(Some(v))).unwrap_or_default();
    let before: Vec<&Map<String, Value>> = rows.iter().filter(|r| tt(r) < ct).collect();
    let before: Vec<&Map<String, Value>> = before[before.len().saturating_sub(8)..].to_vec();
    let after: Vec<&Map<String, Value>> = rows.iter().filter(|r| !std::ptr::eq(*r, center) && tt(r) >= ct).take(5).collect();
    let rg = |k: &str, d: &str| raw.get(k).map(|v| s(Some(v))).unwrap_or_else(|| d.to_string());
    let exc = raw.get("exc").and_then(Value::as_object).filter(|e| !e.is_empty()).cloned();
    let cg = |k: &str| center.get(k).map(|v| s(Some(v))).unwrap_or_default();
    let user = if truthy(raw.get("user")) { s(raw.get("user")) } else { "(ログイン前)".into() };
    let mut lines = vec![
        format!("■ なぜなぜ分析(記録番号 {rid})"), String::new(), "【起きたこと(事実)】".into(),
        format!("  いつ   : {}", rg("t", "")),
        format!("  誰が   : {user}(Level {})/ PC {}", rg("lvl", "-"), rg("pc", "")),
        format!("  どこで : {}  {} {}", if cg("screen").is_empty() { "-".to_string() } else { cg("screen") }, rg("method", ""), rg("path", "")),
        format!("  何が   : {}  {}", cg("label"), cg("msg")),
    ];
    if done.get("st").map_or(false, |v| !v.is_null()) {
        lines.push(format!("  状態   : {}(かかった時間 {} ms)", s(done.get("st")), done.get("ms").map(|v| s(Some(v))).unwrap_or_else(|| "-".into())));
    }
    if let Some(e) = &exc {
        lines.push(format!("  例外   : {}: {}", e.get("type").map(|v| s(Some(v))).unwrap_or_default(), e.get("msg").map(|v| s(Some(v))).unwrap_or_default()));
        let tb: Vec<String> = e.get("tb").and_then(Value::as_array).map(|a| a.iter().map(|t| s(Some(t))).filter(|t| t.contains("File \"")).collect()).unwrap_or_default();
        if let Some(last) = tb.last() {
            lines.push(format!("  場所   : {}", crate::pyval::strip(last).lines().next().unwrap_or("")));
        }
    }
    match raw.get("data") {
        None | Some(Value::Null) => {}
        Some(Value::Object(m)) if m.is_empty() => {}
        Some(Value::String(t)) if t.is_empty() => {}
        Some(d) => lines.push(format!("  中身   : {}", crate::trace::py_json(d).chars().take(600).collect::<String>())),
    }
    lines.push(format!("  版     : {}", rg("ver", "")));
    lines.extend([String::new(), "【その前に起きていたこと】".into()]);
    if before.is_empty() {
        lines.push("  (同じ画面の記録はありません)".into());
    } else {
        lines.extend(before.iter().map(|r| format!("  {}", line_of(r))));
    }
    if !after.is_empty() {
        lines.extend([String::new(), "【その後】".into()]);
        lines.extend(after.iter().map(|r| format!("  {}", line_of(r))));
    }
    for l in ["", "【なぜ?】(事実から一段ずつ。推測には「?」を付ける)", "  なぜ1: ", "  なぜ2: ", "  なぜ3: ", "  なぜ4: ", "  なぜ5: ",
              "", "【真因】", "  ", "", "【対策】(誰が・いつまでに)", "  ", "", "【歯止め】(同じことが起きないように)", "  "] {
        lines.push(l.into());
    }
    lines.join("\n")
}

fn statuses() -> Value {
    json!(why_sheet::STATUS_LABELS.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>())
}

fn chain(rid: &str) -> Result<Value, String> {
    let Some(recs) = crate::trace::chain(rid)? else {
        return Ok(json!({"rid": rid, "found": false, "rows": [],
            "message": format!("記録番号 {rid} は見つかりません(置き場所: {}、直近 30 日)。置き場所を変える前の記録は、前の置き場所にあります。", crate::logging::current_dir().display())}));
    };
    let rows: Vec<Map<String, Value>> = recs.iter().map(|r| {
        let mut x = row(r);
        let c = x.get("rid") == Some(&json!(rid));
        x.insert("center".into(), json!(c));
        x
    }).collect();
    let draft = why_draft(rid, &rows);
    Ok(json!({"rid": rid, "found": true, "rows": rows, "draft": draft, "sheet": why_sheet::get(rid), "statuses": statuses(), "why_count": why_sheet::WHY_COUNT}))
}

// ------------------------------------------------------------------
// 道
// ------------------------------------------------------------------
fn arg(uri: &Uri, k: &str) -> Option<String> {
    crate::web::query_get(uri.query(), k)
}

/// Python `min(hi, max(lo, int(request.args.get(name, default))))`(読めなければ既定)。
fn int_arg(uri: &Uri, k: &str, d: i64, lo: i64, hi: i64) -> i64 {
    match arg(uri, k) {
        None => d.clamp(lo, hi),
        Some(t) => crate::pyval::parse_int(&t).and_then(|n| i64::try_from(n).ok()).map(|n| n.clamp(lo, hi)).unwrap_or(d),
    }
}

fn clip(t: &str, n: usize) -> String {
    t.chars().take(n).collect()
}

fn err(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({"error": {"code": code, "message": message}}))).into_response()
}

pub async fn api_client(headers: HeaderMap, b: Bytes) -> Response {
    let body = body_obj(&headers, &b).unwrap_or_default();
    let mut data = Map::new();
    for k in CLIENT_KEYS {
        if let Some(v) = body.get(k) {
            if !v.is_null() && v != &json!("") {
                data.insert(k.into(), v.clone());
            }
        }
    }
    let page_text = if truthy(body.get("page")) { s(body.get("page")) } else { String::new() };
    let page = crate::trace::clean_path(&clip(&page_text, 200));
    data.remove("page");
    let msg = if truthy(body.get("message")) { s(body.get("message")) } else { "(文言なし)".into() };
    crate::trace::event("error.client", &clip(&msg, 400), "ERROR", Some(Value::Object(data)),
        &[("path", if page.is_empty() { Value::Null } else { json!(page) }), ("method", json!(""))]);
    let rid = crate::trace::current_ctx().map(|c| c.rid).unwrap_or_default();
    Json(json!({"ok": true, "rid": rid})).into_response()
}

pub async fn api_events(uri: Uri) -> Response {
    crate::trace::blocking(move || {
        let days = int_arg(&uri, "days", DEFAULT_DAYS, 1, 366);
        let limit = int_arg(&uri, "limit", 300, 1, 2000) as usize;
        let only = arg(&uri, "only").unwrap_or_else(|| "problems".into());
        let q = clip(crate::pyval::strip(&arg(&uri, "q").unwrap_or_default()), 100);
        let pc = clip(crate::pyval::strip(&arg(&uri, "pc").unwrap_or_default()), 60);
        Json(events(days, &only, &q, limit, &pc)).into_response()
    }).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

pub async fn api_chain(uri: Uri) -> Response {
    crate::trace::blocking(move || {
        let rid = clip(crate::pyval::strip(&arg(&uri, "rid").unwrap_or_default()), 16);
        if rid.is_empty() {
            return err(StatusCode::BAD_REQUEST, "bad_input", "記録番号を入れてください。");
        }
        match chain(&rid) {
            Ok(v) => Json(v).into_response(),
            Err(e) => crate::web::server_error_typed("ValueError", &e),
        }
    }).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

pub async fn api_open() -> Response {
    let folder = crate::logging::current_dir();
    if !cfg!(windows) {
        return err(StatusCode::NOT_IMPLEMENTED, "not_windows", &format!("この PC ではフォルダを開けません。場所: {}", folder.display()));
    }
    if let Err((e, p)) = crate::paths::make_dirs(&folder) {
        return err(StatusCode::BAD_REQUEST, "open", &format!("フォルダを開けませんでした: {}", crate::logging::os_error_text(&e, &p)));
    }
    if let Err(e) = crate::files::launch(&folder) {
        return err(StatusCode::BAD_REQUEST, "open", &format!("フォルダを開けませんでした: {e}"));
    }
    Json(json!({"ok": true, "dir": folder.display().to_string()})).into_response()
}

pub async fn api_sheet(uri: Uri) -> Response {
    crate::trace::blocking(move || {
        let rid = clip(crate::pyval::strip(&arg(&uri, "rid").unwrap_or_default()), 16);
        let sheet = if rid.is_empty() { None } else { why_sheet::get(&rid) };
        Json(json!({"rid": rid, "sheet": sheet, "statuses": statuses()})).into_response()
    }).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

fn save_sheet_inner(hd: &HeaderMap, raw: &[u8]) -> Response {
    let b = match body_obj(hd, raw) {
        Ok(b) => b,
        Err(e) => return crate::web::server_error(&e),
    };
    let rid_text = if truthy(b.get("rid")) { s(b.get("rid")) } else { String::new() };
    let rid = clip(crate::pyval::strip(&rid_text), 16);
    if rid.is_empty() {
        return err(StatusCode::BAD_REQUEST, "bad_input", "記録番号がありません。");
    }
    let by = crate::auth::current_session().map(|s| s.user_id).unwrap_or_else(crate::auth::network_id);
    let rec = match why_sheet::save(&rid, &b, &by) {
        Ok(r) => r,
        Err(e) => return err(StatusCode::CONFLICT, "write", &format!("なぜなぜを残せませんでした: {e}")),
    };
    why_sheet::forget_cache();
    let label = why_sheet::status_label(rec.get("status").and_then(Value::as_str).unwrap_or(""));
    Json(json!({"ok": true, "sheet": rec, "status_label": label, "open_errors": why_sheet::open_errors(why_sheet::OPEN_DAYS)})).into_response()
}

pub async fn api_save_sheet(headers: HeaderMap, b: Bytes) -> Response {
    crate::trace::blocking(move || save_sheet_inner(&headers, &b)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

fn export_inner(hd: &HeaderMap, raw: &[u8]) -> Response {
    let b = match body_obj(hd, raw) {
        Ok(b) => b,
        Err(e) => return crate::web::server_error(&e),
    };
    let days = if truthy(b.get("days")) {
        match b.get("days").and_then(|v| crate::pyval::int_of(v)) {
            Some(n) => (n as i64).clamp(1, 366),
            None => DEFAULT_DAYS,
        }
    } else {
        DEFAULT_DAYS
    };
    let g = |k: &str, d: &str| if truthy(b.get(k)) { s(b.get(k)) } else { d.to_string() };
    let only = g("only", "problems");
    let q = clip(crate::pyval::strip(&g("q", "")), 100);
    let pc = clip(crate::pyval::strip(&g("pc", "")), 60);
    let rows: Vec<Map<String, Value>> = pick(days, &only, &q, &pc, 20000).iter().map(row).collect();
    let path = match why_sheet::export_csv(&rows) {
        Ok(p) => p,
        Err(e) => return err(StatusCode::CONFLICT, "write", &format!("CSV を書けませんでした: {e}")),
    };
    let out = json!({"path": path.display().to_string(), "rows": rows.len()});
    crate::trace::event("log.export", &format!("エラー一覧を書き出した({} 行)", rows.len()), "INFO", Some(out.clone()), &[]);
    Json(json!({"ok": true, "path": out["path"], "rows": out["rows"], "can_open": cfg!(windows)})).into_response()
}

pub async fn api_export(headers: HeaderMap, b: Bytes) -> Response {
    crate::trace::blocking(move || export_inner(&headers, &b)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

pub async fn api_summary(State(_st): State<St>) -> Response {
    crate::trace::blocking(move || Json(json!({"open_errors": why_sheet::open_errors_cached(), "days": why_sheet::OPEN_DAYS})).into_response())
        .await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screens_like_python() {
        assert_eq!(screen_of("/api/list/cell"), "一覧(その場で直す)");
        assert_eq!(screen_of("/api/list/data?x"), "一覧");
        assert_eq!(screen_of("/"), "はじめ");
        assert_eq!(screen_of(""), "");
        assert_eq!(screen_of("/nai"), "/nai");
    }
}
