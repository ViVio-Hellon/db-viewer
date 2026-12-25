//! 設定テーブル(全般設定 / <表>_設定 / フィルタ)の読み込みと整合性検査。Python 版 `settings_tables.load_setup` と同じ。

use crate::db::*;
use crate::user_settings::UserSettings;
use crate::vba::clean;
use rusqlite::Connection;
use serde_json::Value;
use std::collections::HashMap;

pub const MSG_NO_TABLES: &str = "表示できる表がありません(業務の表が 1 つもありません)。";

fn field_dic(cols: &[String]) -> HashMap<String, usize> {
    let mut m = HashMap::new();
    for (i, c) in cols.iter().enumerate() {
        m.insert(clean(c), i + 1);
    }
    m
}

#[derive(Debug, Clone, Default)]
pub struct General {
    pub main_table: String,
    pub configured_main: String,
    pub init_view: String,
    pub init_filter: String,
    pub report_str: String,
    pub browse_str: String,
}

impl General {
    pub fn conv_table(&self) -> String {
        format!("{}{SETTING_SUFFIX}", self.main_table)
    }
}

pub fn load_general(conn: &Connection) -> General {
    let mut gs = General::default();
    if !table_exists(conn, SET_TABLE) {
        return gs;
    }
    let Ok((cols, rows)) = read_table(conn, SET_TABLE, "", "") else { return gs };
    let fj = field_dic(&cols);
    let (Some(&ni), Some(&pi)) = (fj.get(ITEM_NAME), fj.get(PRESET)) else { return gs };
    for r in rows {
        let (name, value) = (r[ni - 1].clone(), r[pi - 1].clone());
        match name.as_str() {
            "メインテーブル名" => gs.main_table = value,
            "初期表示" => gs.init_view = value,
            "初期フィルタ" => gs.init_filter = value,
            "帳票" => gs.report_str = value,
            "テーブル閲覧" => gs.browse_str = value,
            _ => {}
        }
    }
    gs
}

#[derive(Debug, Clone, Default)]
pub struct ConvRow {
    pub item: String,
    pub input_type: String,
}

pub struct Conv {
    pub rows: Vec<ConvRow>,
    pub format_ok: bool,
}

const CONV_NEED: [&str; 11] = [KEY_ITEM, ITEM_NAME, "文字色設定", "入力形式", "登録条件", "参照形式", "マスタ結合", "履歴", "表示", "追加表示", "ソート"];

pub fn load_conv(conn: &Connection, table: &str) -> Conv {
    let Ok((cols, rows)) = read_table(conn, table, "", "") else { return Conv { rows: vec![], format_ok: false } };
    let fj = field_dic(&cols);
    let g = |r: &Vec<String>, n: &str| fj.get(n).map(|&i| r[i - 1].clone()).unwrap_or_default();
    let out = rows.iter().map(|r| ConvRow { item: g(r, ITEM_NAME), input_type: g(r, "入力形式") }).collect();
    Conv { rows: out, format_ok: CONV_NEED.iter().all(|n| fj.get(*n).copied().unwrap_or(0) != 0) }
}

pub struct Setup {
    pub general: General,
    pub main_columns: Vec<String>,
    pub column_problems: Vec<String>,
    pub notices: Vec<String>,
    pub auto_main: bool,
    pub format_ok: bool,
}

impl Setup {
    pub fn key_ok(&self) -> bool {
        self.main_columns.iter().any(|c| c == KEY_ITEM)
    }
    pub fn report_flag(&self) -> bool {
        !self.general.report_str.is_empty()
    }
    pub fn browse_flag(&self) -> bool {
        !self.general.browse_str.is_empty()
    }
}

pub fn picked_table(conn: &Connection, us: &UserSettings) -> String {
    match us.get("main_table_pick") {
        Some(Value::Object(m)) => m.get(&db_key(conn)).map(crate::settings_file::value_text).unwrap_or_default(),
        _ => String::new(),
    }
}

pub fn pick_table(conn: &Connection, us: &UserSettings, table: &str) {
    let mut m = match us.get("main_table_pick") {
        Some(Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    };
    m.insert(db_key(conn), Value::String(table.into()));
    us.save("main_table_pick", Value::Object(m));
}

pub fn resolve_main(conn: &Connection, us: &UserSettings, general: &General) -> Result<(String, bool), String> {
    let tables = user_tables(conn);
    if tables.is_empty() {
        return Err(MSG_NO_TABLES.into());
    }
    let pick = picked_table(conn, us);
    if tables.contains(&pick) {
        return Ok((pick.clone(), pick != general.main_table));
    }
    if !general.main_table.is_empty() && tables.contains(&general.main_table) {
        return Ok((general.main_table.clone(), false));
    }
    Ok((tables[0].clone(), true))
}

/// VBA `CheckColumns`: 各表の k 列目の名前が表名と同じか。NG があれば案内の行。
pub fn check_columns(conn: &Connection, exclusions: &[String], k: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut ng = false;
    for name in table_names(conn) {
        if exclusions.contains(&name) {
            continue;
        }
        let cols = column_names(conn, &name);
        let col = cols.get(k - 1).cloned().unwrap_or_default();
        if col == name {
            lines.push(format!("OK　ﾃｰﾌﾞﾙ名:{name}, ｶﾗﾑ{k}名称:{col}"));
        } else {
            lines.push(format!("NG　ﾃｰﾌﾞﾙ名:{name}, ｶﾗﾑ{k}名称:{col}"));
            ng = true;
        }
    }
    if !ng {
        return vec![];
    }
    lines.push(format!("ﾃｰﾌﾞﾙ名と同じｶﾗﾑ名を{k}列目に設定してください。想定外の挙動になる可能性があります。"));
    lines
}

pub fn exclusion_set(conn: &Connection, main: &str) -> Vec<String> {
    let mut ex: Vec<String> = ["", ID_TABLE, SET_TABLE, FLT_TABLE, main].iter().map(|s| s.to_string()).collect();
    for n in table_names(conn) {
        if n.ends_with(SETTING_SUFFIX) || n.starts_with(HISTORY_PREFIX) {
            ex.push(n);
        }
    }
    ex
}

pub fn load_setup(conn: &Connection, us: &UserSettings) -> Result<Setup, String> {
    let has_general = table_exists(conn, SET_TABLE);
    let mut general = load_general(conn);
    let (main, auto_main) = resolve_main(conn, us, &general)?;
    general.configured_main = general.main_table.clone();
    general.main_table = main.clone();
    let main_columns = column_names(conn, &main);
    let conv_name = general.conv_table();
    let conv_exists = table_exists(conn, &conv_name);
    let format_ok = if conv_exists {
        let c = load_conv(conn, &conv_name);
        if c.rows.is_empty() { false } else { c.format_ok }
    } else {
        true
    };
    let column_problems = if has_general { check_columns(conn, &exclusion_set(conn, &main), 2) } else { vec![] };
    Ok(Setup { general, main_columns, column_problems, notices: vec![], auto_main, format_ok })
}
