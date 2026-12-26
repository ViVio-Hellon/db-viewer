//! 一覧の API(Python 版 `app/routes/list.py`): 読む(`data`)・行を直す・足す・消す・列の見せ方・列の追加・表の削除。
//! `/api/list/cell`・`/api/list/value` は VBA 形式の登録の決まり(editing)を通るので R7 で移す。

use crate::auth::{required_level, Auth, EDIT_LEVEL};
use crate::db::{connect, q, user_tables, BROUGHT_REGISTRY};
use crate::settings_file::SettingsFile;
use crate::setup::{load_setup, pick_table, Setup};
use crate::shared::Shared;
use crate::web::{error_json, Shared as St};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rusqlite::Connection;
use serde_json::{json, Value};

pub const COLUMN_KINDS: [(&str, &str); 3] = [("text", "文字"), ("integer", "整数"), ("number", "数値(小数も)")];

pub fn refuse(code: &str, msg: &str, status: StatusCode) -> Response {
    (status, Json(error_json(code, msg))).into_response()
}

fn tables(conn: &Connection) -> Value {
    let brought: Vec<String> = conn
        .prepare(&format!("SELECT 表 FROM {}", q(BROUGHT_REGISTRY)))
        .and_then(|mut st| st.query_map([], |r| r.get_ref(0).map(crate::db::text_of)).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    Value::Array(
        user_tables(conn)
            .into_iter()
            .map(|name| {
                let n: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM {}", q(&name)), [], |r| r.get(0)).unwrap_or(-1);
                json!({"name": name, "rows": n, "brought": brought.contains(&name)})
            })
            .collect(),
    )
}

fn setup_dict(conn: &Connection, setup: &Setup, level: i64) -> Value {
    let main = &setup.general.main_table;
    json!({
        "main_table": main,
        "key_ok": setup.key_ok(),
        "notices": setup.notices,
        "auto_main": setup.auto_main,
        "can_add_column": level >= EDIT_LEVEL,
        "can_drop_table": level >= EDIT_LEVEL && user_tables(conn).contains(main) && *main != setup.general.configured_main,
        "kinds": COLUMN_KINDS.iter().map(|(k, l)| json!([k, l])).collect::<Vec<_>>(),
        "setting_table": "",
        "report_flag": setup.report_flag() && *main == setup.general.configured_main,
        "browse_flag": setup.browse_flag(),
        "column_problems": setup.column_problems,
        "format_ok": setup.format_ok,
    })
}

pub async fn api_data(State(st): State<St>, body: Bytes) -> Response {
    let st2 = st.clone();
    crate::trace::blocking(move || data(&st2, &body)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
}

fn data(st: &crate::web::AppState, body: &[u8]) -> Response {
    let us = &st.settings;
    let sh = Shared::new(us, &st.conf);
    let conn = match connect(&sh.db_path()) {
        Ok(c) => c,
        Err(e) => return refuse("db_not_found", &e.0, StatusCode::CONFLICT),
    };
    // {"table"} があれば、一覧に出す表としてこの PC で覚える(業務の表だけ)
    let req: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    if let Some(t) = req.get("table").and_then(Value::as_str).filter(|t| !t.is_empty()) {
        if user_tables(&conn).iter().any(|u| u == t) {
            pick_table(&conn, us, t);
        }
    }
    let setup = match load_setup(&conn, us) {
        Ok(s) => s,
        Err(msg) => return refuse("setup", &msg, StatusCode::CONFLICT),
    };
    let table = setup.general.main_table.clone();
    let sf = SettingsFile::new(us, &st.conf);
    let settings = crate::simple::load(&conn, &sf, &table);
    let v = match crate::simple::view(&conn, &settings, &table) {
        Ok(v) => v,
        Err(msg) => return refuse("setup", &msg, StatusCode::CONFLICT),
    };
    let lv = Auth::new(us, &st.conf).level();
    let meta = crate::grid::columns_meta(&v.columns, &v.rows);
    let key = crate::grid::view_key(&["list", "4", &table]);
    let mut edit_cols = serde_json::Map::new();
    for c in &v.columns {
        if let Some(s) = settings.iter().find(|s| &s.name == c) {
            edit_cols.insert(c.clone(), crate::simple::edit_spec(&conn, &table, s));
        }
    }
    let count = v.rows.len();
    Json(json!({
        "mode": "simple", "table": table, "tables": tables(&conn),
        "columns": meta, "rows": v.rows, "key_index": v.key_index, "count": count,
        "view": crate::grid::load_view(us, &key, &v.columns),
        "edit": {"allowed": lv >= required_level("修正"), "columns": edit_cols},
        "can": {"add": lv >= required_level("新規"), "delete": lv >= required_level("削除")},
        "print_columns": v.print_columns,
        "actions": crate::simple::actions(&settings, &table),
        "db_mtime": sh.mtime(),
        "setup": setup_dict(&conn, &setup, lv),
    }))
    .into_response()
}


// ------------------------------------------------------------------
// R2: 書く道
// ------------------------------------------------------------------
pub const MSG_NO_LEVEL: &str = "閲覧のみの権限です。直すには、設定ファイルの「アクセス権限」に、この ID・PC で 権限 = 編集可 の行を足してもらってください。";

type St2 = crate::web::AppState;

/// Python `request.get_json(silent=True) or {}`。JSON でない・空なら {}。辞書でない値は Python では .get で落ちる(500)。
pub fn body_obj(headers: &HeaderMap, body: &[u8]) -> Result<serde_json::Map<String, Value>, String> {
    let ct = headers.get(axum::http::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    let mime = ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if !(mime == "application/json" || (mime.starts_with("application/") && mime.ends_with("+json"))) {
        return Ok(Default::default());
    }
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let falsy = match &v {
        Value::Null => true,
        Value::Bool(b) => !b,
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(m) => m.is_empty(),
    };
    match v {
        _ if falsy => Ok(Default::default()),
        Value::Object(m) => Ok(m),
        other => Err(format!("AttributeError: '{}' object has no attribute 'get'", match other { Value::Array(_) => "list", Value::String(_) => "str", Value::Bool(_) => "bool", Value::Number(n) if n.is_f64() => "float", _ => "int" })),
    }
}

pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(m)) => !m.is_empty(),
    }
}

/// Python `str(body.get(k) or default)`。
pub fn str_or(m: &serde_json::Map<String, Value>, k: &str, default: &str) -> String {
    let v = m.get(k);
    if truthy(v) { crate::pyval::str_of(v.unwrap()) } else { default.to_string() }
}

/// Python `_int(v)`: int(v)、だめなら 0。
fn py_int(v: Option<&Value>) -> Result<i64, String> {
    match v {
        None | Some(Value::Null) => Ok(0),
        Some(Value::Number(n)) if n.as_f64().map_or(false, |f| f.is_infinite()) => Err("OverflowError: cannot convert float infinity to integer".into()),
        Some(v) => Ok(crate::pyval::int_of(v).and_then(|i| i64::try_from(i).ok()).unwrap_or(0)),
    }
}

fn dict_items(v: Option<&Value>) -> Vec<(String, Value)> {
    match v {
        Some(Value::Object(m)) => m.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        _ => vec![],
    }
}

/// Python `_open`: DB と設定テーブル。開けなければ断り。
pub fn open(st: &St2) -> Result<(Connection, Setup), Response> {
    let sh = Shared::new(&st.settings, &st.conf);
    let conn = connect(&sh.db_path()).map_err(|e| refuse("db_not_found", &e.0, StatusCode::CONFLICT))?;
    match crate::setup::load_setup_full(&conn, &st.settings) {
        Ok(s) => Ok((conn, s)),
        Err(crate::setup::SetupFail::Setup(m)) => Err(refuse("setup", &m, StatusCode::CONFLICT)),
        Err(crate::setup::SetupFail::Server(m)) => Err(crate::web::server_error(&m)),
    }
}

pub fn level(st: &St2) -> i64 {
    Auth::new(&st.settings, &st.conf).level()
}

fn check_mode(need: &str, lv: i64) -> Result<(), Response> {
    if lv >= required_level(need) { Ok(()) } else { Err(refuse("level", MSG_NO_LEVEL, StatusCode::FORBIDDEN)) }
}

/// Python `_simple_open(need)`。
fn simple_open(st: &St2, headers: &HeaderMap, body: &[u8], need: &str) -> Result<(Connection, String, serde_json::Map<String, Value>), Response> {
    let (conn, setup) = open(st)?;
    let b = body_obj(headers, body).map_err(|e| crate::web::server_error(&e))?;
    let table = str_or(&b, "table", "");
    if table != setup.general.main_table {
        return Err(refuse("table", "一覧の表が替わりました。読み込み直してください。", StatusCode::CONFLICT));
    }
    check_mode(need, level(st))?;
    Ok((conn, table, b))
}

fn shown(conn: &Connection, sf: &SettingsFile, table: &str) -> Vec<String> {
    crate::simple::load(conn, sf, table).into_iter().filter(|c| c.show).map(|c| c.name).collect()
}

pub fn user_of(st: &St2) -> String {
    let _ = st;
    match crate::auth::current_session() {
        Some(s) if !s.user_id.is_empty() => s.user_id,
        _ => crate::auth::network_id(),
    }
}

fn mtime(st: &St2) -> Value {
    json!(Shared::new(&st.settings, &st.conf).mtime())
}

fn write_reply(st: &St2, conn: &Connection, table: &str, r: crate::simple::WriteResult, event: &str, data: Vec<(&str, Value)>) -> Response {
    if let Some(e) = r.server_error {
        return crate::web::server_error(&e);
    }
    if r.reason != "unchanged" {
        let mut d = serde_json::Map::new();
        d.insert("table".into(), json!(table));
        d.insert("rowid".into(), json!(r.rowid));
        d.insert("reason".into(), json!(r.reason));
        for (k, v) in data {
            d.insert(k.into(), v);
        }
        crate::trace::event(event, &r.message, if r.ok { "INFO" } else { "WARN" }, Some(Value::Object(d)), &[]);
    }
    let status = if r.ok { StatusCode::OK } else if r.reason == "conflict" || r.reason == "gone" { StatusCode::CONFLICT } else { StatusCode::UNPROCESSABLE_ENTITY };
    let sf = SettingsFile::new(&st.settings, &st.conf);
    let row = if r.rowid != 0 { crate::simple::row_values(conn, table, r.rowid, &shown(conn, &sf, table)) } else { None };
    (status, Json(json!({"ok": r.ok, "message": r.message, "reason": r.reason, "rowid": r.rowid, "row": row, "db_mtime": mtime(st)}))).into_response()
}

macro_rules! blocking_route {
    ($name:ident, $inner:ident) => {
        pub async fn $name(State(st): State<St>, headers: HeaderMap, body: Bytes) -> Response {
            let st2 = st.clone();
            crate::trace::blocking(move || $inner(&st2, &headers, &body)).await.unwrap_or_else(|e| crate::web::server_error(&e.to_string()))
        }
    };
}

blocking_route!(api_form, form);
blocking_route!(api_row_save, row_save);
blocking_route!(api_row_add, row_add);
blocking_route!(api_row_delete, row_delete);
blocking_route!(api_view, view);
blocking_route!(api_add_column, add_column);
blocking_route!(api_drop_table, drop_table);

fn form(st: &St2, headers: &HeaderMap, body: &[u8]) -> Response {
    let (conn, table, b) = match simple_open(st, headers, body, "参照") {
        Ok(x) => x,
        Err(r) => return r,
    };
    let sf = SettingsFile::new(&st.settings, &st.conf);
    let settings = crate::simple::load(&conn, &sf, &table);
    let rowid = match py_int(b.get("rowid")) {
        Ok(r) => r,
        Err(e) => return crate::web::server_error(&e),
    };
    let names: Vec<String> = settings.iter().map(|c| c.name.clone()).collect();
    let mut values: Vec<(String, String)> = Vec::new();
    if rowid != 0 {
        let Some(row) = crate::simple::row_values(&conn, &table, rowid, &names) else { return refuse("gone", crate::simple::MSG_GONE, StatusCode::NOT_FOUND) };
        values = names.iter().cloned().zip(row).collect();
    }
    let mut fields = Vec::new();
    for c in settings.iter().filter(|c| c.show) {
        let mut f = crate::simple::edit_spec(&conn, &table, c);
        f["name"] = json!(c.name);
        // Python の dict(zip(...)): 同じ名前は後の値
        f["value"] = json!(values.iter().rev().find(|(n, _)| *n == c.name).map(|(_, v)| v.clone()).unwrap_or_default());
        fields.push(f);
    }
    Json(json!({"table": table, "rowid": rowid, "fields": fields})).into_response()
}

fn row_save(st: &St2, headers: &HeaderMap, body: &[u8]) -> Response {
    let (conn, table, b) = match simple_open(st, headers, body, "修正") {
        Ok(x) => x,
        Err(r) => return r,
    };
    let values = dict_items(b.get("values"));
    let seen = dict_items(b.get("seen"));
    let rowid = match py_int(b.get("rowid")) {
        Ok(r) => r,
        Err(e) => return crate::web::server_error(&e),
    };
    let sf = SettingsFile::new(&st.settings, &st.conf);
    let r = crate::simple::update(&conn, &sf, &table, rowid, &values, &seen, &user_of(st));
    let to_obj = |v: &[(String, Value)]| Value::Object(v.iter().cloned().collect());
    write_reply(st, &conn, &table, r, "list.row_save", vec![("before", to_obj(&seen)), ("after", to_obj(&values))])
}

fn row_add(st: &St2, headers: &HeaderMap, body: &[u8]) -> Response {
    let (conn, table, b) = match simple_open(st, headers, body, "新規") {
        Ok(x) => x,
        Err(r) => return r,
    };
    let values = dict_items(b.get("values"));
    let sf = SettingsFile::new(&st.settings, &st.conf);
    let r = crate::simple::insert(&conn, &sf, &table, &values, &user_of(st));
    write_reply(st, &conn, &table, r, "list.row_add", vec![("after", Value::Object(values.iter().cloned().collect()))])
}

fn row_delete(st: &St2, headers: &HeaderMap, body: &[u8]) -> Response {
    let (conn, table, b) = match simple_open(st, headers, body, "削除") {
        Ok(x) => x,
        Err(r) => return r,
    };
    let seen = dict_items(b.get("seen"));
    let rowid = match py_int(b.get("rowid")) {
        Ok(r) => r,
        Err(e) => return crate::web::server_error(&e),
    };
    let r = crate::simple::delete(&conn, &table, rowid, &seen);
    crate::trace::event("list.row_delete", &r.message, if r.ok { "INFO" } else { "WARN" },
        Some(json!({"table": table, "rowid": r.rowid, "reason": r.reason, "before": Value::Object(seen.iter().cloned().collect())})), &[]);
    let status = if r.ok { StatusCode::OK } else if r.reason == "conflict" || r.reason == "gone" { StatusCode::CONFLICT } else { StatusCode::UNPROCESSABLE_ENTITY };
    (status, Json(json!({"ok": r.ok, "message": r.message, "reason": r.reason, "db_mtime": mtime(st)}))).into_response()
}

fn view(st: &St2, headers: &HeaderMap, body: &[u8]) -> Response {
    let (conn, setup) = match open(st) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let sf = SettingsFile::new(&st.settings, &st.conf);
    let table = setup.general.main_table.clone();
    let columns = shown(&conn, &sf, &table);
    let b = match body_obj(headers, body) {
        Ok(b) => b,
        Err(e) => return crate::web::server_error(&e),
    };
    let key = crate::grid::view_key(&["list", "4", &table]);
    if truthy(b.get("reset")) {
        st.settings.delete(&key);
        return Json(json!({"view": crate::grid::clean(None, &columns)})).into_response();
    }
    let v = crate::grid::clean(Some(&Value::Object(b)), &columns);
    st.settings.save(&key, v.clone());
    Json(json!({"view": v})).into_response()
}

fn add_column(st: &St2, headers: &HeaderMap, body: &[u8]) -> Response {
    let (conn, setup) = match open(st) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let b = match body_obj(headers, body) {
        Ok(b) => b,
        Err(e) => return crate::web::server_error(&e),
    };
    let table = setup.general.main_table.clone();
    let name = str_or(&b, "name", "");
    let kind = str_or(&b, "kind", "text");
    let r = crate::admin::add_column(&st.conf, &conn, &setup, &table, &name, &kind, &str_or(&b, "fill", ""), level(st));
    crate::trace::event("list.add_column", &r.message, if r.ok { "INFO" } else { "WARN" },
        Some(json!({"table": table, "name": b.get("name").cloned().unwrap_or(Value::Null), "kind": b.get("kind").cloned().unwrap_or(Value::Null),
                    "reason": r.reason, "setting_table": r.setting_table, "backup": r.backup})), &[]);
    let status = if r.ok { StatusCode::OK } else if r.reason == crate::admin::REFUSE_LEVEL { StatusCode::FORBIDDEN } else { StatusCode::UNPROCESSABLE_ENTITY };
    (status, Json(json!({"ok": r.ok, "message": r.message, "reason": r.reason, "column": r.column,
        "setting_table": r.setting_table, "setting_key": r.setting_key, "backup": r.backup}))).into_response()
}

fn drop_table(st: &St2, headers: &HeaderMap, body: &[u8]) -> Response {
    let (conn, setup) = match open(st) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let b = match body_obj(headers, body) {
        Ok(b) => b,
        Err(e) => return crate::web::server_error(&e),
    };
    let table = setup.general.main_table.clone();
    let r = crate::admin::drop_table(&st.conf, &conn, &setup, &table, &str_or(&b, "confirm", ""), level(st));
    crate::trace::event("list.drop_table", &r.message, "WARN", Some(json!({"table": table, "rows": r.rows, "reason": r.reason, "backup": r.backup})), &[]);
    let status = if r.ok { StatusCode::OK } else if r.reason == crate::admin::REFUSE_LEVEL { StatusCode::FORBIDDEN } else { StatusCode::UNPROCESSABLE_ENTITY };
    (status, Json(json!({"ok": r.ok, "message": r.message, "reason": r.reason, "backup": r.backup}))).into_response()
}
