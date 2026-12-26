//! 一覧の SELECT 文を組み立てる(Python 版 `dbviewer/sql_builder.py`。VBA `CODESQL` / `GetStrMidArr` の移植)。
//!
//! VBA と同じ文字列を作る(`vba_sql`)。SQLite で実行する文(`sql`)は、Access 方言の日付リテラル
//! `#yyyy/mm/dd#` だけを `VBADATE([col]) >= 'yyyy/mm/dd'` に直したもの(`FORMAT(...)` は `db::register_functions`)。
//! 決まり(VBA のまま。癖も含めて): 金額の列は `FORMAT(A.[列], '#,##0') AS 列`、マスタ結合は `LEFT JOIN`
//! と表示列を右隣に、追加表示は `[挿入位置]` の形でしか挿入されない、ソートは最後に指定のあった列、
//! 初期フィルタ `列/演算子/値` は `[列] 演算子 '値'`、WHERE の `[列]` には表の別名を補う。

use crate::setup::ConvRow;
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

pub struct BuiltSql {
    pub vba_sql: String,
    pub sql: String,
}

const BE_ADD: &str = "FORMAT(";
const AF_ADD: &str = ", '#,##0')";

/// VBA `GetStrMidArr`: `[..]` の中身を順に。先頭に空要素が入る癖ごと。
pub fn get_str_mid_arr(text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    if text.contains('[') {
        for part in text.split('[').skip(1) {
            if let Some(i) = part.find(']') {
                out.push(part[..i].to_string());
            }
        }
    }
    out
}

/// Python `str.split("/")`(区切りが無ければ 1 つ)。
fn split(s: &str) -> Vec<String> {
    s.split('/').map(String::from).collect()
}

pub fn build(rows: &[ConvRow], main_table: &str, sql_filter: &str, init_filter: &str, sort_spec: &str, key_item: &str) -> BuiltSql {
    let loopcnt = rows.len();
    let size = loopcnt * 2 + 1;
    let mut item_str = vec![String::new(); size];
    let mut item_arr = vec![String::new(); size];
    let mut add_arr = vec![vec![String::new(); 5]; size];
    let mut item_dic: HashMap<String, usize> = HashMap::new();
    let mut table_dic: HashMap<String, String> = HashMap::new();
    let mut join_code = String::new();
    let (mut cnt, mut n) = (0usize, 0usize);

    // 1. マスタ結合
    for i in 1..=loopcnt {
        let r = &rows[i - 1];
        item_str[i] = r.item.clone();
        item_dic.insert(format!("[{}]", r.item), i);
        if r.ms_join.contains('/') {
            cnt += 1;
            n += 1;
            let ms = split(&r.ms_join);
            let bx = format!("B{i}");
            join_code.push_str(&format!("LEFT JOIN [{}] AS {bx} ON A.[{m1}] = {bx}.[{m1}] ) ", ms[0], m1 = ms[1]));
            table_dic.insert(ms[1].clone(), bx.clone());
            add_arr[cnt][1] = format!("[{}]", r.item);
            add_arr[cnt][2] = format!("{bx}.[{}]", ms.get(2).cloned().unwrap_or_default());
            table_dic.insert(ms.get(2).cloned().unwrap_or_default(), bx.clone());
            if ms.len() > 3 && ms[3] == "金額" {
                add_arr[cnt][2] = format!("{BE_ADD}{}{AF_ADD}", add_arr[cnt][2]);
            }
            add_arr[cnt][2] = format!("{} AS {}", add_arr[cnt][2], ms.get(2).cloned().unwrap_or_default());
        }
    }

    // 2. 表示・ソート・追加表示(既定の並びは 管理番号。その列が無い表は 1 列目)
    let mut sort_str = if rows.iter().any(|r| r.item == key_item) || rows.is_empty() { key_item.to_string() } else { rows[0].item.clone() };
    let mut sort_mode = "ASC".to_string();
    for i in 1..=loopcnt {
        let r = &rows[i - 1];
        item_arr[i] = format!("A.[{}]", r.item);
        table_dic.insert(item_arr[i].clone(), "A".into());
        if r.ind_type == "金額" {
            item_arr[i] = format!("{BE_ADD}{}{AF_ADD} AS {}", item_arr[i], item_str[i]);
        }
        if !r.sort.is_empty() {
            sort_str = r.item.clone();
            sort_mode = if r.sort == "DESC" { "DESC".into() } else { "ASC".into() };
        }
        let ind = &r.add_ind;
        if !ind.is_empty() {
            cnt += 1;
            if ind.contains('/') {
                let a = split(ind);
                add_arr[cnt][1] = a[0].clone();
                add_arr[cnt][2] = a[1].clone();
                add_arr[cnt][3] = a.get(3).cloned().unwrap_or_default();
                add_arr[cnt][4] = a.get(2).cloned().unwrap_or_default();
            } else {
                add_arr[cnt][1] = r.item.clone();
                add_arr[cnt][2] = ind.clone();
                add_arr[cnt][3] = String::new();
                add_arr[cnt][4] = String::new();
            }
            add_arr[cnt][2] = add_arr[cnt][2].replace('[', "A.[");
            if add_arr[cnt][3] == "金額" {
                add_arr[cnt][2] = format!("{BE_ADD}{}{AF_ADD}", add_arr[cnt][2]);
            }
            if !add_arr[cnt][4].is_empty() {
                add_arr[cnt][2] = format!("{} AS {}", add_arr[cnt][2], add_arr[cnt][4]);
            }
        }
    }

    // 3. 追加列を挿入位置の右隣へ
    let mut x = 0;
    for i in 1..=(loopcnt + cnt) {
        if i > loopcnt {
            x += 1;
            if let Some(&f) = item_dic.get(&add_arr[x][1]) {
                item_arr[f] = format!("{},{}", item_arr[f], add_arr[x][2]);
            }
        }
    }
    let select_items: Vec<&String> = (1..=(loopcnt + cnt)).map(|i| &item_arr[i]).filter(|s| !s.is_empty()).collect();
    let sql_fld_item = select_items.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(",");

    // 4. 初期フィルタと WHERE
    let flt_default = init_filter;
    let defo_str = if !flt_default.is_empty() && flt_default.contains('/') {
        let d = split(flt_default);
        format!("[{}] {} '{}'", d[0], d.get(1).cloned().unwrap_or_default(), d.get(2).cloned().unwrap_or_default())
    } else {
        flt_default.to_string()
    };
    let mut sql_filter = sql_filter.to_string();
    if sql_filter.is_empty() && !flt_default.is_empty() {
        sql_filter = defo_str;
    } else if !sql_filter.is_empty() && !flt_default.is_empty() {
        sql_filter = format!("{defo_str} AND {sql_filter}");
    }
    let mut where_code = String::new();
    if !(sql_filter.is_empty() && flt_default.is_empty()) {
        let tmp = get_str_mid_arr(&sql_filter);
        for name in &tmp[1..] {
            let field = format!("[{name}]");
            let x_table = table_dic.get(name).map(|t| format!("{t}.")).unwrap_or_else(|| "A.".into());
            sql_filter = sql_filter.replace(&field, &format!("{x_table}{field}"));
        }
        for _ in &tmp[1..] {
            sql_filter = sql_filter.replace("A.A.", "A.");
            for j in 1..=loopcnt {
                let del = format!("B.{j}");
                sql_filter = sql_filter.replace(&format!("{del}{del}"), &del);
            }
        }
        where_code = format!("WHERE {sql_filter} ");
    }
    let select_code = format!("SELECT {sql_fld_item}");
    let from_code = format!("FROM {} [{main_table}]  AS A ", "(".repeat(n));
    if !sort_spec.is_empty() {
        sort_mode = sort_spec.to_string();
    }
    let order_by = format!("ORDER BY A.[{sort_str}] {sort_mode} ");
    let vba_sql = format!("{select_code} {from_code}{join_code} {where_code}{order_by}");
    let sql = format!("{select_code} {from_code}{join_code} {}{order_by}", to_sqlite(&where_code));
    BuiltSql { vba_sql, sql }
}

static DATE_LIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"((?:[A-Za-z]\w*\.)?\[[^\]]+\])\s*(>=|<=|<>|=|<|>)\s*#([^#]*)#").unwrap());

/// Access の日付リテラルを SQLite 向けに直す。それ以外は触らない。
pub fn to_sqlite(where_code: &str) -> String {
    DATE_LIT.replace_all(where_code, |c: &regex::Captures| format!("VBADATE({}){}'{}'", &c[1], &c[2], crate::vba::normalize_date_text(&c[3]))).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(item: &str) -> ConvRow {
        ConvRow { item: item.into(), ..Default::default() }
    }

    #[test]
    fn like_vba() {
        let mut rows = vec![row("管理番号"), row("区分"), row("金額"), row("日付")];
        rows[1].ms_join = "区分マスタ/区分/区分名".into();
        rows[2].ind_type = "金額".into();
        rows[3].sort = "DESC".into();
        rows[0].add_ind = "[区分]/[金額]*2/倍/金額".into();
        let b = build(&rows, "本体", "[日付] >= #2024/1/5#", "区分/=/A", "", "管理番号");
        assert_eq!(b.vba_sql, "SELECT A.[管理番号],A.[区分],B2.[区分名] AS 区分名,FORMAT(A.[金額]*2, '#,##0') AS 倍,FORMAT(A.[金額], '#,##0') AS 金額,A.[日付] FROM ( [本体]  AS A LEFT JOIN [区分マスタ] AS B2 ON A.[区分] = B2.[区分] )  WHERE B2.[区分] = 'A' AND A.[日付] >= #2024/1/5# ORDER BY A.[日付] DESC ");
        assert!(b.sql.contains("VBADATE(A.[日付])>='2024/01/05'"));
        assert_eq!(get_str_mid_arr("a[b]c[d"), vec!["", "b"]);
    }
}
