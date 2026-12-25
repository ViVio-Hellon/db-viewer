//! 一覧の API(Python 版 `app/routes/list.py` の R1 ぶん: `POST /api/list/data`)。

use crate::auth::{required_level, Auth, EDIT_LEVEL};
use crate::db::{connect, q, user_tables, BROUGHT_REGISTRY};
use crate::settings_file::SettingsFile;
use crate::setup::{load_setup, pick_table, Setup};
use crate::shared::Shared;
use crate::web::{error_json, Shared as St};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use rusqlite::Connection;
use serde_json::{json, Value};

pub const COLUMN_KINDS: [(&str, &str); 3] = [("text", "文字"), ("integer", "整数"), ("number", "数値(小数も)")];

fn refuse(code: &str, msg: &str, status: StatusCode) -> Response {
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
    tokio::task::spawn_blocking(move || data(&st2, &body)).await.unwrap_or_else(|e| {
        crate::logging::error("app", &format!("思わぬエラー POST /api/list/data: {e}"));
        refuse("server", "思わぬエラーが起きました", StatusCode::INTERNAL_SERVER_ERROR)
    })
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
