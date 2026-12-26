//! VBA 互換の小さな関数(Python 版 `vba_compat.py` のうち R1 で使うもの)。

/// Excel `Application.Clean` + `Trim`: 制御文字(タブ以外)を除き、前後の半角空白を落とす。
pub fn clean(text: &str) -> String {
    let s: String = text.chars().filter(|&ch| ch as u32 >= 32 || ch == '\t').collect();
    s.trim_matches(' ').to_string()
}

fn kana_narrow(ch: char) -> Option<&'static str> {
    Some(match ch {
        'ァ' => "ｧ", 'ア' => "ｱ", 'ィ' => "ｨ", 'イ' => "ｲ", 'ゥ' => "ｩ", 'ウ' => "ｳ", 'ェ' => "ｪ", 'エ' => "ｴ", 'ォ' => "ｫ", 'オ' => "ｵ",
        'カ' => "ｶ", 'ガ' => "ｶﾞ", 'キ' => "ｷ", 'ギ' => "ｷﾞ", 'ク' => "ｸ", 'グ' => "ｸﾞ", 'ケ' => "ｹ", 'ゲ' => "ｹﾞ", 'コ' => "ｺ", 'ゴ' => "ｺﾞ",
        'サ' => "ｻ", 'ザ' => "ｻﾞ", 'シ' => "ｼ", 'ジ' => "ｼﾞ", 'ス' => "ｽ", 'ズ' => "ｽﾞ", 'セ' => "ｾ", 'ゼ' => "ｾﾞ", 'ソ' => "ｿ", 'ゾ' => "ｿﾞ",
        'タ' => "ﾀ", 'ダ' => "ﾀﾞ", 'チ' => "ﾁ", 'ヂ' => "ﾁﾞ", 'ッ' => "ｯ", 'ツ' => "ﾂ", 'ヅ' => "ﾂﾞ", 'テ' => "ﾃ", 'デ' => "ﾃﾞ", 'ト' => "ﾄ", 'ド' => "ﾄﾞ",
        'ナ' => "ﾅ", 'ニ' => "ﾆ", 'ヌ' => "ﾇ", 'ネ' => "ﾈ", 'ノ' => "ﾉ",
        'ハ' => "ﾊ", 'バ' => "ﾊﾞ", 'パ' => "ﾊﾟ", 'ヒ' => "ﾋ", 'ビ' => "ﾋﾞ", 'ピ' => "ﾋﾟ", 'フ' => "ﾌ", 'ブ' => "ﾌﾞ", 'プ' => "ﾌﾟ",
        'ヘ' => "ﾍ", 'ベ' => "ﾍﾞ", 'ペ' => "ﾍﾟ", 'ホ' => "ﾎ", 'ボ' => "ﾎﾞ", 'ポ' => "ﾎﾟ",
        'マ' => "ﾏ", 'ミ' => "ﾐ", 'ム' => "ﾑ", 'メ' => "ﾒ", 'モ' => "ﾓ", 'ャ' => "ｬ", 'ヤ' => "ﾔ", 'ュ' => "ｭ", 'ユ' => "ﾕ", 'ョ' => "ｮ", 'ヨ' => "ﾖ",
        'ラ' => "ﾗ", 'リ' => "ﾘ", 'ル' => "ﾙ", 'レ' => "ﾚ", 'ロ' => "ﾛ", 'ヮ' => "ﾜ", 'ワ' => "ﾜ", 'ヰ' => "ｲ", 'ヱ' => "ｴ", 'ヲ' => "ｦ", 'ン' => "ﾝ",
        'ヴ' => "ｳﾞ", 'ヵ' => "ｶ", 'ヶ' => "ｹ", '・' => "･", 'ー' => "ｰ", '゛' => "ﾞ", '゜' => "ﾟ", '「' => "｢", '」' => "｣", '。' => "｡", '、' => "､",
        '\u{3000}' => " ",
        _ => return None,
    })
}

/// VBA `StrConv(x, vbNarrow)`: 全角の英数記号・カナを半角に。
pub fn to_narrow(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let c = ch as u32;
        if (0xFF01..=0xFF5E).contains(&c) {
            out.push(char::from_u32(c - 0xFEE0).unwrap());
        } else if let Some(n) = kana_narrow(ch) {
            out.push_str(n);
        } else {
            out.push(ch);
        }
    }
    out
}

/// Python の str.upper()(ASCII 以外も大文字にする)。
pub fn py_upper(text: &str) -> String {
    text.chars().flat_map(char::to_uppercase).collect()
}

/// VBA `cv`: 大文字・半角に。
pub fn cv(text: &str) -> String {
    to_narrow(&py_upper(text))
}

/// Python `unicodedata.normalize("NFKC", s).strip().casefold()`(権限の照合など)。
pub fn norm_key(text: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    let n: String = text.nfkc().collect();
    casefold(n.trim())
}

/// Python の casefold に近いもの(小文字化 + ß → ss など主なもの)。
pub fn casefold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            'ß' | 'ẞ' => out.push_str("ss"),
            'ς' => out.push('σ'),
            c => out.extend(c.to_lowercase()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_and_cv() {
        assert_eq!(cv("calender@過去"), "CALENDER@過去");
        assert_eq!(cv("ｓマスタ"), "Sﾏｽﾀ");
        assert_eq!(to_narrow("ガ　Ａ"), "ｶﾞ A");
        assert_eq!(clean(" a\u{1}b\t "), "ab\t");
    }

    #[test]
    fn norm_key_like_python() {
        assert_eq!(norm_key("  ＮＬＭ-ngy "), "nlm-ngy");
        assert_eq!(norm_key("ﾃｽﾄ"), "テスト");
    }
}

// ------------------------------------------------------------------
// 日付・数(Python `vba_compat` の cdate / val / number_text / format_thousands / normalize_date_text)
// ------------------------------------------------------------------
use chrono::{Datelike, NaiveDate, NaiveDateTime, Timelike};
use regex::Regex;
use std::sync::LazyLock;

static DATE1: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(\d{4})[/\-.](\d{1,2})[/\-.](\d{1,2})(?:\s+(\d{1,2}):(\d{1,2})(?::(\d{1,2}))?)?\s*$").unwrap());
static DATE2: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(\d{4})年(\d{1,2})月(\d{1,2})日(?:\s+(\d{1,2}):(\d{1,2})(?::(\d{1,2}))?)?\s*$").unwrap());
static MD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(\d{1,2})[/\-](\d{1,2})\s*$").unwrap());
static YMD2: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(\d{1,2})[/\-](\d{1,2})[/\-](\d{1,2})\s*$").unwrap());
static YM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(\d{4})[/\-](\d{1,2})\s*$").unwrap());
static TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(\d{1,2}):(\d{1,2})(?::(\d{1,2}))?\s*$").unwrap());
static VAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?").unwrap());

/// Python の `int()` が読む数字の並び(半角・全角。ほかの書き方の数字は 0 として読む ── 推測)。
fn digits(s: &str) -> i64 {
    s.chars().fold(0i64, |n, c| {
        let d = c.to_digit(10).or_else(|| ('０'..='９').contains(&c).then(|| c as u32 - '０' as u32)).unwrap_or(0);
        n.saturating_mul(10).saturating_add(d as i64)
    })
}

/// 数字を半角にする(Python の `float()` は全角の数字も読む)。
fn ascii_digits(s: &str) -> String {
    s.chars().map(|c| if ('０'..='９').contains(&c) { char::from_u32('0' as u32 + (c as u32 - '０' as u32)).unwrap() } else { c }).collect()
}

fn build_dt(y: i64, m: i64, d: i64, hh: i64, mm: i64, ss: i64) -> Option<NaiveDateTime> {
    if !(1..=9999).contains(&y) {
        return None;
    }
    NaiveDate::from_ymd_opt(y as i32, u32::try_from(m).ok()?, u32::try_from(d).ok()?)?.and_hms_opt(u32::try_from(hh).ok()?, u32::try_from(mm).ok()?, u32::try_from(ss).ok()?)
}

/// VBA `CDate` 相当。解釈できなければ None。
pub fn cdate(text: &str) -> Option<NaiveDateTime> {
    let s = crate::pyval::strip(text);
    if s.is_empty() {
        return None;
    }
    for pat in [&*DATE1, &*DATE2] {
        if let Some(c) = pat.captures(s) {
            let g = |i: usize| c.get(i).map(|m| digits(m.as_str())).unwrap_or(0);
            return build_dt(g(1), g(2), g(3), g(4), g(5), g(6));
        }
    }
    if let Some(c) = MD.captures(s) {
        return build_dt(chrono::Local::now().year() as i64, digits(&c[1]), digits(&c[2]), 0, 0, 0);
    }
    if let Some(c) = YMD2.captures(s) {
        let y = digits(&c[1]);
        let y = if y < 30 { 2000 + y } else { 1900 + y };
        return build_dt(y, digits(&c[2]), digits(&c[3]), 0, 0, 0);
    }
    if let Some(c) = YM.captures(s) {
        return build_dt(digits(&c[1]), digits(&c[2]), 1, 0, 0, 0);
    }
    if let Some(c) = TIME.captures(s) {
        let g = |i: usize| c.get(i).map(|m| digits(m.as_str())).unwrap_or(0);
        let (hh, mm, ss) = (g(1), g(2), g(3));
        if hh < 24 && mm < 60 && ss < 60 {
            return build_dt(1899, 12, 30, hh, mm, ss);
        }
    }
    None
}

/// 文字列の日付を 'yyyy/mm/dd hh:mm:ss' / 'yyyy/mm/dd' にそろえる(SQL 関数 VBADATE)。
pub fn normalize_date_text(text: &str) -> String {
    match cdate(text) {
        None => text.to_string(),
        Some(d) if d.hour() == 0 && d.minute() == 0 && d.second() == 0 => d.format("%Y/%m/%d").to_string(),
        Some(d) => d.format("%Y/%m/%d %H:%M:%S").to_string(),
    }
}

/// VBA `Val`: 先頭の数値部分だけを読む。読めなければ 0。
pub fn val(text: &str) -> f64 {
    let s: String = crate::pyval::strip(text).replace(' ', "");
    VAL.find(&s).and_then(|m| ascii_digits(m.as_str()).parse::<f64>().ok()).unwrap_or(0.0)
}

/// 数を VBA の `CStr` と同じく有効 15 桁で書く(合計・小計)。
pub fn number_text(x: f64) -> String {
    if x.is_finite() && x == x.trunc() && x.abs() < 1e15 {
        return format!("{}", x as i64);
    }
    let s = crate::office_preview::format_g(x, 15);
    match s.split_once('e') {
        Some((mant, exp)) => {
            let e: i64 = exp.parse().unwrap_or(0);
            format!("{mant}E{}{}", if e >= 0 { '+' } else { '-' }, e.abs())
        }
        None => s,
    }
}

/// VBA `Format(x, '#,##0')`(0.5 は 0 から遠い側へ。10 進のまま丸める)。数でなければそのまま。
pub fn format_thousands(value: &str) -> String {
    let s = crate::pyval::strip(value).replace('_', "");
    let s = ascii_digits(&s);
    let (neg, body) = match s.strip_prefix('-') {
        Some(r) => (true, r.to_string()),
        None => (false, s.strip_prefix('+').unwrap_or(&s).to_string()),
    };
    let (mant, exp) = match body.find(['e', 'E']) {
        Some(i) => (&body[..i], body[i + 1..].parse::<i64>().ok()),
        None => (body.as_str(), Some(0)),
    };
    let Some(exp) = exp else { return value.to_string() };
    let (ip, fp) = mant.split_once('.').unwrap_or((mant, ""));
    if (ip.is_empty() && fp.is_empty()) || !ip.chars().chain(fp.chars()).all(|c| c.is_ascii_digit()) {
        return value.to_string();
    }
    // 数字の並びと小数点の位置(digits × 10^shift)
    let all = format!("{ip}{fp}");
    let shift = exp - fp.len() as i64;
    let (int_part, first_frac) = if shift >= 0 {
        (format!("{all}{}", "0".repeat(shift as usize)), 0u32)
    } else {
        let cut = all.len() as i64 + shift;
        if cut <= 0 {
            let first = if cut == 0 { all.chars().next().and_then(|c| c.to_digit(10)).unwrap_or(0) } else { 0 };
            ("0".to_string(), first)
        } else {
            let cut = cut as usize;
            (all[..cut].to_string(), all[cut..].chars().next().and_then(|c| c.to_digit(10)).unwrap_or(0))
        }
    };
    let mut digits_v: Vec<u8> = int_part.trim_start_matches('0').bytes().map(|b| b - b'0').collect();
    if first_frac >= 5 {
        let mut i = digits_v.len();
        loop {
            if i == 0 {
                digits_v.insert(0, 1);
                break;
            }
            i -= 1;
            if digits_v[i] == 9 {
                digits_v[i] = 0;
            } else {
                digits_v[i] += 1;
                break;
            }
        }
    }
    if digits_v.is_empty() {
        return "0".into();
    }
    let text: String = digits_v.iter().map(|d| (b'0' + d) as char).collect();
    let mut out = String::new();
    for (i, c) in text.chars().enumerate() {
        if i > 0 && (text.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if neg { format!("-{out}") } else { out }
}

#[cfg(test)]
mod date_tests {
    use super::*;

    #[test]
    fn like_python() {
        assert_eq!(normalize_date_text("2026-1-2 3:04"), "2026/01/02 03:04:00");
        assert_eq!(normalize_date_text("1-2-3"), "2001/02/03");
        assert_eq!(normalize_date_text("2026/13/40"), "2026/13/40");
        assert_eq!(normalize_date_text("2024年3月28日"), "2024/03/28");
        assert_eq!(normalize_date_text("12:30"), "1899/12/30 12:30:00");
        assert_eq!(val(" 12.5kg"), 12.5);
        assert_eq!(val("abc"), 0.0);
        assert_eq!(val("-.5e2x"), -50.0);
        assert_eq!(number_text(0.1 + 0.2), "0.3");
        assert_eq!(number_text(12.0), "12");
        assert_eq!(number_text(1e20), "1E+20");
        assert_eq!(format_thousands("1234567"), "1,234,567");
        assert_eq!(format_thousands("2.5"), "3");
        assert_eq!(format_thousands("-2.5"), "-3");
        assert_eq!(format_thousands("0.4"), "0");
        assert_eq!(format_thousands("abc"), "abc");
        assert_eq!(format_thousands("1e3"), "1,000");
        assert_eq!(format_thousands("999.5"), "1,000");
    }
}
