//! Python の値の扱いを同じにする小さな道具(`int()`・`float()`・`str()`・`repr()`)。
//! 画面から来た JSON の値を、Python 版と同じ文字・同じ数にするために使う。

use serde_json::Value;

fn strip_py(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

/// 数字の間にだけ `_` を許す(Python の数の書き方)。だめなら None。
fn drop_underscores(s: &str) -> Option<String> {
    let b: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    for (i, &c) in b.iter().enumerate() {
        if c == '_' {
            let ok = i > 0 && i + 1 < b.len() && b[i - 1].is_ascii_digit() && b[i + 1].is_ascii_digit();
            if !ok {
                return None;
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

/// 全角などの数字(Unicode の 10 進数字)を ASCII に(Python の int()/float() はそれも読む)。
fn ascii_digits(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii() {
                return c;
            }
            let code = c as u32;
            // 主な 10 進数字の並び(0 から 9 が続いている)
            for base in [0xFF10u32, 0x0660, 0x06F0, 0x0966, 0x09E6, 0x0E50, 0x1D7CE] {
                if (base..base + 10).contains(&code) {
                    return char::from_digit(code - base, 10).unwrap();
                }
            }
            c
        })
        .collect()
}

/// Python `float(text)`。読めなければ None。
pub fn parse_float(text: &str) -> Option<f64> {
    let t = ascii_digits(strip_py(text));
    let low = t.to_ascii_lowercase();
    let (sign, body) = match low.strip_prefix('-') {
        Some(r) => (-1.0, r),
        None => (1.0, low.strip_prefix('+').unwrap_or(&low)),
    };
    match body {
        "inf" | "infinity" => return Some(sign * f64::INFINITY),
        "nan" => return Some(f64::NAN),
        _ => {}
    }
    if body.is_empty() || !body.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | '_' | '+' | '-')) {
        return None;
    }
    let body = drop_underscores(body)?;
    // Rust の parse は "1." ".5" "1e5" を読む。Python も同じ。"e5" "." は両方だめ
    if !body.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    let mant = body.split('e').next().unwrap_or("");
    if !mant.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    body.parse::<f64>().ok().map(|f| sign * f)
}

/// Python `int(text)`(10 進)。読めなければ None。i128 に収まらない数も None。
pub fn parse_int(text: &str) -> Option<i128> {
    let t = ascii_digits(strip_py(text));
    let (neg, body) = match t.strip_prefix('-') {
        Some(r) => (true, r.to_string()),
        None => (false, t.strip_prefix('+').unwrap_or(&t).to_string()),
    };
    if body.is_empty() || !body.chars().all(|c| c.is_ascii_digit() || c == '_') {
        return None;
    }
    let body = drop_underscores(&body)?;
    let n: i128 = body.parse().ok()?;
    Some(if neg { -n } else { n })
}

/// Python の `int(v)`(JSON から来た値)。数でなければ None。
pub fn int_of(v: &Value) -> Option<i128> {
    match v {
        Value::Bool(b) => Some(*b as i128),
        Value::Number(n) => n.as_i64().map(|i| i as i128).or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i128)),
        Value::String(s) => parse_int(s),
        _ => None,
    }
}

fn repr_str(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::new();
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

fn num_str(n: &serde_json::Number) -> String {
    if let Some(i) = n.as_i64() {
        i.to_string()
    } else if let Some(u) = n.as_u64() {
        u.to_string()
    } else {
        crate::db::py_float(n.as_f64().unwrap_or(0.0))
    }
}

/// Python `repr(v)`。
pub fn repr(v: &Value) -> String {
    match v {
        Value::String(s) => repr_str(s),
        Value::Array(a) => format!("[{}]", a.iter().map(repr).collect::<Vec<_>>().join(", ")),
        Value::Object(m) => format!("{{{}}}", m.iter().map(|(k, x)| format!("{}: {}", repr_str(k), repr(x))).collect::<Vec<_>>().join(", ")),
        other => str_of(other),
    }
}

/// Python `str(v)`。
pub fn str_of(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => num_str(n),
        Value::String(s) => s.clone(),
        other => repr(other),
    }
}

/// `"" if v is None else str(v)`。
pub fn text_or_empty(v: &Value) -> String {
    if v.is_null() { String::new() } else { str_of(v) }
}

/// Python `str(v or "")`。
pub fn str_or_empty(v: &Value) -> String {
    if crate::list::truthy(Some(v)) { str_of(v) } else { String::new() }
}

/// Python `str.isspace()` の 1 文字(Rust の空白に、0x1C〜0x1F を足したもの)。
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python `str.strip()`。
pub fn strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// sqlite の値の Python `str()`(NULL は "")。
pub fn sql_str(v: rusqlite::types::ValueRef<'_>) -> String {
    use rusqlite::types::ValueRef as V;
    match v {
        V::Null => String::new(),
        V::Integer(i) => i.to_string(),
        V::Real(f) => crate::db::py_float(f),
        V::Text(t) => String::from_utf8_lossy(t).into_owned(),
        V::Blob(b) => crate::db::text_of(V::Blob(b)),
    }
}

/// DB に書く値(Python の None / int / float / str)。
#[derive(Debug, Clone, PartialEq)]
pub enum PyVal {
    None,
    Int(i128),
    Float(f64),
    Str(String),
}

impl PyVal {
    /// `simple_table.text_of`。
    pub fn text(&self) -> String {
        match self {
            PyVal::None => String::new(),
            PyVal::Int(i) => i.to_string(),
            PyVal::Float(f) if f.is_finite() && f.fract() == 0.0 => format!("{:.0}", if *f == 0.0 { 0.0 } else { *f }),
            PyVal::Float(f) => crate::db::py_float(*f),
            PyVal::Str(s) => s.clone(),
        }
    }

    /// SQLite に渡す形。Python の int が 64 ビットに入らなければ OverflowError(同じ文言)。
    pub fn to_sql(&self) -> Result<rusqlite::types::Value, String> {
        use rusqlite::types::Value as S;
        Ok(match self {
            PyVal::None => S::Null,
            PyVal::Int(i) => S::Integer(i64::try_from(*i).map_err(|_| "OverflowError: Python int too large to convert to SQLite INTEGER".to_string())?),
            PyVal::Float(f) => S::Real(*f),
            PyVal::Str(s) => S::Text(s.clone()),
        })
    }
}

/// Python の `int(f)`(f は整数の小数)。
pub fn int_from_float(f: f64) -> PyVal {
    if f.abs() < 1.0e38 { PyVal::Int(f as i128) } else { PyVal::Int(if f > 0.0 { i128::MAX } else { i128::MIN }) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn float_like_python() {
        assert_eq!(parse_float(" 1_000.5 "), Some(1000.5));
        assert_eq!(parse_float("１２"), Some(12.0));
        assert_eq!(parse_float("1e3"), Some(1000.0));
        assert_eq!(parse_float(".5"), Some(0.5));
        assert_eq!(parse_float("5."), Some(5.0));
        assert_eq!(parse_float("_1"), None);
        assert_eq!(parse_float("1__0"), None);
        assert_eq!(parse_float("abc"), None);
        assert_eq!(parse_float("e5"), None);
        assert!(parse_float("-Infinity").unwrap().is_infinite());
    }

    #[test]
    fn int_and_str_like_python() {
        assert_eq!(parse_int(" -1_2 "), Some(-12));
        assert_eq!(parse_int("3.0"), None);
        assert_eq!(int_of(&json!(3.9)), Some(3));
        assert_eq!(int_of(&json!(true)), Some(1));
        assert_eq!(str_of(&json!([1, "a'b", {"k": null}])), r#"[1, "a'b", {'k': None}]"#);
        assert_eq!(str_of(&json!(2.0)), "2.0");
        assert_eq!(PyVal::Float(3.0).text(), "3");
    }
}
