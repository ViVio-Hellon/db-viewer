//! 設定の文字 → フォルダ(Python `config.resolve_dir` / `is_relative_setting` と同じ決まり)。

use std::path::{Path, PathBuf};

/// `\\server\...` `//server/...` `C:...` でも絶対パスでもなければ相対(アプリのフォルダ基準)。
pub fn is_relative_setting(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return false;
    }
    if t.starts_with("\\\\") || t.starts_with("//") {
        return false;
    }
    let b = t.as_bytes();
    if b.len() >= 2 && t.chars().nth(1) == Some(':') {
        return false;
    }
    !Path::new(t).is_absolute()
}

pub fn resolve_dir(text: &str, base: &Path) -> PathBuf {
    let t = text.trim();
    if t.is_empty() {
        return base.to_path_buf();
    }
    if is_relative_setting(t) {
        let joined = base.join(t);
        return std::fs::canonicalize(&joined).unwrap_or(joined);
    }
    PathBuf::from(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_or_not() {
        assert!(!is_relative_setting(r"\\nlmfangyshrd\共有"));
        assert!(!is_relative_setting("//server/share"));
        assert!(!is_relative_setting(r"C:\Users\x"));
        assert!(!is_relative_setting(""));
        assert!(is_relative_setting("logs"));
        assert!(is_relative_setting(r"sub\dir"));
    }
}
