//! 表をグリッドで見せる下ごしらえ(Python 版 `grid_data.py`): 列の種類・列の見せ方の保存。

use crate::user_settings::UserSettings;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

pub const SAMPLE_ROWS: usize = 2000;

fn num_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^-?(?:\d+|\d+\.\d+|\.\d+)$").unwrap())
}
fn date_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^\d{4}[/-]\d{1,2}[/-]\d{1,2}(?:[ T]\d{1,2}:\d{2}(?::\d{2})?)?$").unwrap())
}

/// Python の str.strip()(Unicode の空白を落とす)。
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{1c}' || c == '\u{1d}' || c == '\u{1e}' || c == '\u{1f}')
}

fn is_num(text: &str) -> bool {
    let s = py_strip(text).replace(',', "");
    let b: Vec<char> = s.chars().collect();
    if b.len() > 1 && b[0] == '0' && b[1] != '.' {
        return false;
    }
    // Python の \d は Unicode の数字も含む
    num_re_unicode(&s)
}

fn num_re_unicode(s: &str) -> bool {
    num_re().is_match(s)
}

pub fn column_kind<'a>(values: impl Iterator<Item = &'a str>) -> &'static str {
    let (mut seen, mut num, mut date) = (0, true, true);
    for v in values {
        let s = py_strip(v);
        if s.is_empty() {
            continue;
        }
        seen += 1;
        num = num && is_num(s);
        date = date && date_re().is_match(s);
        if !num && !date {
            return "text";
        }
    }
    if seen == 0 {
        return "text";
    }
    if num { "num" } else if date { "date" } else { "text" }
}

pub fn columns_meta(columns: &[String], rows: &[Vec<String>]) -> Value {
    let sample = &rows[..rows.len().min(SAMPLE_ROWS)];
    Value::Array(
        columns
            .iter()
            .enumerate()
            .map(|(j, c)| json!({"name": c, "kind": column_kind(sample.iter().map(|r| r.get(j).map(String::as_str).unwrap_or("")))}))
            .collect(),
    )
}

pub fn view_key(parts: &[&str]) -> String {
    format!("grid_view::{}", parts.join("::"))
}

fn py_str_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.as_i64().map(|i| i.to_string()).unwrap_or_else(|| crate::db::py_float(n.as_f64().unwrap_or(0.0))),
        Value::Bool(b) => if *b { "True".into() } else { "False".into() },
        Value::Null => "None".into(),
        o => o.to_string(),
    }
}

/// 保存してあった見せ方を、いまの列に合わせる(Python `_clean`)。
pub fn clean(raw: Option<&Value>, columns: &[String]) -> Value {
    let empty = Map::new();
    let raw = match raw {
        Some(Value::Object(m)) => m,
        _ => &empty,
    };
    let list = |k: &str| -> Vec<String> {
        match raw.get(k) {
            Some(Value::Array(a)) => {
                let mut out: Vec<String> = Vec::new();
                for x in a.iter().map(py_str_of) {
                    if !out.contains(&x) {
                        out.push(x);
                    }
                }
                out
            }
            _ => vec![],
        }
    };
    let mut order: Vec<String> = list("order").into_iter().filter(|c| columns.contains(c)).collect();
    for c in columns {
        if !order.contains(c) {
            order.push(c.clone());
        }
    }
    let mut hidden: Vec<String> = list("hidden").into_iter().filter(|c| columns.contains(c)).collect();
    if hidden.len() >= columns.len() {
        hidden.clear();
    }
    let mut widths = Map::new();
    if let Some(Value::Object(w)) = raw.get("widths") {
        for (k, v) in w {
            if !columns.contains(k) {
                continue;
            }
            let f = match v {
                Value::Number(n) => n.as_f64(),
                Value::String(s) => s.trim().parse::<f64>().ok(),
                Value::Bool(b) => Some(*b as i32 as f64),
                _ => None,
            };
            if let Some(f) = f.filter(|f| f.is_finite()) {
                widths.insert(k.clone(), json!((f.trunc() as i64).clamp(40, 800)));
            }
        }
    }
    json!({"order": order, "hidden": hidden, "widths": widths})
}

pub fn load_view(us: &UserSettings, key: &str, columns: &[String]) -> Value {
    clean(us.get(key).as_ref(), columns)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_like_python() {
        assert_eq!(column_kind(["1", "2.5", " -3 ", ""].into_iter()), "num");
        assert_eq!(column_kind(["007"].into_iter()), "text");
        assert_eq!(column_kind(["2026/10/15", "2026-1-2 3:04"].into_iter()), "date");
        assert_eq!(column_kind(["1,234"].into_iter()), "num");
        assert_eq!(column_kind(["".as_ref()].into_iter()), "text");
    }

    #[test]
    fn clean_view() {
        let cols: Vec<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        let raw = json!({"order": ["c", "x", "c"], "hidden": ["b"], "widths": {"a": 10, "b": "900.7", "x": 5}});
        assert_eq!(clean(Some(&raw), &cols), json!({"order": ["c", "a", "b"], "hidden": ["b"], "widths": {"a": 40, "b": 800}}));
    }
}
