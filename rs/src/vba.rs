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
