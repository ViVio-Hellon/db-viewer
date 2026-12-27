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
        return py_resolve(&base.join(t));
    }
    PathBuf::from(t)
}

/// Python `Path.resolve()`(strict ではない): 絶対にして `.`・`..` を畳み、あるところまでは本当の場所
/// (Windows は短い名前 `RUNNER~1` も長い名前に戻る)、無いところはそのまま付ける。
/// Rust の canonicalize が付ける `\\?\` は外す(Python は付けない)。
pub fn py_resolve(p: &Path) -> PathBuf {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut norm = PathBuf::new();
    for c in abs.components() {
        match c {
            std::path::Component::ParentDir => {
                norm.pop();
            }
            std::path::Component::CurDir => {}
            other => norm.push(other.as_os_str()),
        }
    }
    let mut base = norm.clone();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(real) = std::fs::canonicalize(&base) {
            let mut out = strip_verbatim(real);
            for r in rest.iter().rev() {
                out.push(r);
            }
            return out;
        }
        match (base.file_name().map(|n| n.to_os_string()), base.parent().map(Path::to_path_buf)) {
            (Some(n), Some(parent)) => {
                rest.push(n);
                base = parent;
            }
            _ => return norm,
        }
    }
}

/// `\\?\C:\x` → `C:\x`、`\\?\UNC\server\share` → `\\server\share`。
pub fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(rest.to_string());
    }
    p
}

/// Python `Path.mkdir(parents=True, exist_ok=True)`(だめだったフォルダも返す)。
pub fn make_dirs(p: &Path) -> Result<(), (std::io::Error, PathBuf)> {
    match std::fs::create_dir(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && p.is_dir() => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            match p.parent() {
                Some(parent) if parent != p && !parent.as_os_str().is_empty() => make_dirs(parent)?,
                _ => return Err((e, p.to_path_buf())),
            }
            match std::fs::create_dir(p) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && p.is_dir() => Ok(()),
                Err(e) => Err((e, p.to_path_buf())),
            }
        }
        Err(e) => Err((e, p.to_path_buf())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbatim_is_stripped() {
        assert_eq!(strip_verbatim(PathBuf::from(r"\\?\D:\proc\x")), PathBuf::from(r"D:\proc\x"));
        assert_eq!(strip_verbatim(PathBuf::from(r"\\?\UNC\srv\share\a")), PathBuf::from(r"\\srv\share\a"));
        assert_eq!(strip_verbatim(PathBuf::from("/tmp/a")), PathBuf::from("/tmp/a"));
    }

    #[test]
    fn resolve_keeps_missing_tail() {
        let d = std::env::temp_dir();
        let got = py_resolve(&d.join("無い").join("..").join("無い2").join("c"));
        // py_resolve は Windows の \\?\ を外す(Python の Path.resolve と同じ)。比べる側も外す
        assert_eq!(got, strip_verbatim(std::fs::canonicalize(&d).unwrap()).join("無い2").join("c"));
    }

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
