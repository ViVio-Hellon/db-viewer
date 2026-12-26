//! 届かない「\\PC名\…」の場所を、この PC の同じフォルダに読み替える(Python 版 `dbviewer/local_paths.py`)。
//!
//! 書いた場所に届くときは何もしない。届かない場所は少しのあいだ覚えて、押すたびに Windows の
//! 「届かない」の待ち(数秒)を繰り返さない。PC 名の頭の抜け(NGY-232010 → NLM-NGY-232010)も候補にし、
//! フォルダ名は 1 段ずつ全角・半角などを問わずに辿る。

use crate::easy::name_key;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const UNREACHABLE_TTL: Duration = Duration::from_secs(60);
static UNREACHABLE: LazyLock<Mutex<HashMap<String, (Instant, String)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

// ------------------------------------------------------------------
// Python の Path と同じ形
// ------------------------------------------------------------------
/// Python `str(Path(p))`: 区切りの重なり・`.`・末尾の区切りを落とす(Windows は `/` を `\` に)。
pub fn norm(p: &Path) -> PathBuf {
    let out: PathBuf = p.components().filter(|c| !matches!(c, Component::CurDir)).collect();
    if out.as_os_str().is_empty() { PathBuf::from(".") } else { out }
}

/// Python `Path(a) / b`(b が絶対ならそれ)。
pub fn join(a: &Path, b: &str) -> PathBuf {
    norm(&a.join(b))
}

/// Python `Path.parts`。
pub fn parts(p: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut head = String::new();
    for c in p.components() {
        match c {
            Component::Prefix(x) => head.push_str(&x.as_os_str().to_string_lossy()),
            Component::RootDir => {
                head.push(std::path::MAIN_SEPARATOR);
                out.push(std::mem::take(&mut head));
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if !head.is_empty() {
                    out.push(std::mem::take(&mut head));
                }
                out.push("..".into())
            }
            Component::Normal(n) => {
                if !head.is_empty() {
                    out.push(std::mem::take(&mut head));
                }
                out.push(n.to_string_lossy().into_owned())
            }
        }
    }
    if !head.is_empty() {
        out.push(head);
    }
    out
}

/// Python `Path.parent`("a" → "."、"/" → "/")。
pub fn parent(p: &Path) -> PathBuf {
    match p.parent() {
        Some(x) if x.as_os_str().is_empty() => PathBuf::from("."),
        Some(x) => x.to_path_buf(),
        None => p.to_path_buf(),
    }
}

/// Python `Path.name`。
pub fn name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Python `Path.relative_to(base).as_posix()`(外なら None)。
pub fn relative(p: &Path, base: &Path) -> Option<String> {
    let rel = p.strip_prefix(base).ok()?;
    let s: Vec<String> = parts(rel);
    Some(if s.is_empty() { ".".into() } else { s.join("/") })
}

/// Python `PureWindowsPath(text).parts`(どの OS でも Windows の書き方で分ける)と drive。
fn win_parts(text: &str) -> (String, Vec<String>) {
    let s = text.replace('/', "\\");
    let (drive, rest, rooted) = if let Some(r) = s.strip_prefix("\\\\") {
        let mut it = r.splitn(3, '\\');
        let host = it.next().unwrap_or("");
        let share = it.next().unwrap_or("");
        let left = it.next();
        (format!("\\\\{host}\\{share}"), left.unwrap_or("").to_string(), true)
    } else if s.len() >= 2 && s.as_bytes()[1] == b':' && s.as_bytes()[0].is_ascii_alphabetic() {
        let rooted = s[2..].starts_with('\\');
        (s[..2].to_string(), s[2..].to_string(), rooted)
    } else {
        (String::new(), s.clone(), s.starts_with('\\'))
    };
    let mut out = Vec::new();
    let head = format!("{drive}{}", if rooted { "\\" } else { "" });
    if !head.is_empty() {
        out.push(head);
    }
    out.extend(rest.split('\\').filter(|x| !x.is_empty() && *x != ".").map(String::from));
    (drive, out)
}

// ------------------------------------------------------------------
// この PC
// ------------------------------------------------------------------
/// この PC のドライブ(C: D: …)。Windows 以外は空。
pub fn local_drives() -> Vec<String> {
    if !cfg!(windows) {
        return vec![];
    }
    (b'A'..=b'Z').map(|c| format!("{}:", c as char)).filter(|d| Path::new(&format!("{d}\\")).exists()).collect()
}

/// この PC の名前(COMPUTERNAME)。
pub fn this_pc() -> String {
    std::env::var("COMPUTERNAME").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(crate::settings_page::host_name).trim().to_string()
}

/// \\PC名\… の PC名。UNC でなければ空。
pub fn host_of(folder: &str) -> String {
    if !(folder.starts_with("\\\\") || folder.starts_with("//")) {
        return String::new();
    }
    let t = folder.trim_start_matches(['\\', '/']);
    t.split(['\\', '/']).next().unwrap_or("").to_string()
}

/// PC 名の頭が抜けた・多い書き間違いの候補。
pub fn host_guesses(host: &str, me: &str) -> Vec<String> {
    let me = if me.is_empty() { this_pc() } else { me.to_string() }.to_uppercase();
    let host = host.to_uppercase();
    if me.is_empty() || host.is_empty() || host == me {
        return vec![];
    }
    let mine: Vec<&str> = me.split('-').collect();
    let theirs: Vec<&str> = host.split('-').collect();
    let mut out = Vec::new();
    if mine.len() > theirs.len() && theirs.len() >= 2 {
        let k = mine.len() - theirs.len();
        if mine[k..mine.len() - 1] == theirs[..theirs.len() - 1] {
            out.push([&mine[..k], &theirs[..]].concat().join("-"));
        }
    }
    if theirs.len() > mine.len() && mine.len() >= 2 {
        let k = theirs.len() - mine.len();
        if theirs[k..theirs.len() - 1] == mine[..mine.len() - 1] {
            out.push(theirs[k..].join("-"));
        }
    }
    out.into_iter().filter(|h| *h != host).collect()
}

/// 届かないフォルダの読み替え先の候補(PC 名の書き間違い・この PC の上の同じフォルダ・デスクトップ)。
pub fn alternatives(folder: &Path) -> Vec<PathBuf> {
    let text = folder.display().to_string();
    let (drive, ps) = win_parts(&text);
    let mut out: Vec<PathBuf> = Vec::new();
    if (text.starts_with("\\\\") || text.starts_with("//")) && !ps.is_empty() {
        let share: Vec<String> = drive.replace('/', "\\").trim_matches('\\').split('\\').map(String::from).collect();
        let rest: Vec<String> = ps[1..].to_vec();
        if share.len() >= 2 {
            for guess in host_guesses(&share[0], "") {
                let mut segs = vec![guess, share[1].clone()];
                segs.extend(rest.iter().cloned());
                out.push(PathBuf::from(format!("\\\\{}", segs.join("\\"))));
            }
        }
        for d in local_drives() {
            if share.len() >= 2 {
                let mut p = PathBuf::from(format!("{d}\\")).join(&share[1]);
                for r in &rest {
                    p.push(r);
                }
                out.push(p);
            }
            let mut p = PathBuf::from(format!("{d}\\"));
            for r in &rest {
                p.push(r);
            }
            out.push(p);
        }
    }
    let lower: Vec<String> = ps.iter().map(|p| crate::vba::casefold(p)).collect();
    for key in ["desktop", "デスクトップ"] {
        if let Some(i) = lower.iter().position(|p| p == key) {
            if let Some(desk) = crate::fs_browse::desktop_dir() {
                let mut p = desk;
                for r in &ps[i + 1..] {
                    p.push(r);
                }
                out.push(norm(&p));
            }
            break;
        }
    }
    let mut seen: Vec<String> = Vec::new();
    let mut uniq = Vec::new();
    for p in out {
        let s = p.display().to_string();
        if !seen.contains(&s) && s != text {
            seen.push(s);
            uniq.push(p);
        }
    }
    uniq
}

// ------------------------------------------------------------------
// 届くか
// ------------------------------------------------------------------
/// Python `exc.strerror`(+ Windows は `(WinError n)`)。
fn why_of(e: &std::io::Error) -> String {
    let text = e.to_string();
    let msg = text.split(" (os error").next().unwrap_or(&text).to_string();
    match e.raw_os_error() {
        Some(n) if cfg!(windows) => format!("{msg}(WinError {n})"),
        _ => msg,
    }
}

/// フォルダか。届かなかった場所(とその理由)は少しのあいだ覚える。
fn is_dir_cached(folder: &Path) -> bool {
    let key = folder.display().to_string();
    {
        let g = UNREACHABLE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, _)) = g.get(&key) {
            if at.elapsed() < UNREACHABLE_TTL {
                return false;
            }
        }
    }
    let (ok, why) = match std::fs::metadata(folder) {
        Ok(m) if m.is_dir() => (true, String::new()),
        Ok(_) => (false, "フォルダではありません".to_string()),
        Err(e) => (false, why_of(&e)),
    };
    if !ok {
        UNREACHABLE.lock().unwrap_or_else(|e| e.into_inner()).insert(key, (Instant::now(), why));
    }
    ok
}

/// 覚えている「届かなかった理由」(無ければ空)。
fn why_not(folder: &Path) -> String {
    UNREACHABLE.lock().unwrap_or_else(|e| e.into_inner()).get(&folder.display().to_string()).map(|x| x.1.clone()).unwrap_or_default()
}

/// いちばん上(\\PC名\共有\ や C:\)。
pub fn anchor(folder: &Path) -> PathBuf {
    parts(folder).first().map(PathBuf::from).unwrap_or_else(|| folder.to_path_buf())
}

/// (フォルダ, ファイル名)。Windows の書き方(\)は、Windows 以外で動くとき(試験)も同じに分ける。
pub fn split(path: &Path) -> (PathBuf, String) {
    let text = path.display().to_string();
    if text.contains('\\') && std::path::MAIN_SEPARATOR != '\\' {
        let cut = text.rfind(['\\', '/']).unwrap_or(0);
        return (norm(Path::new(&text[..cut])), text[cut + 1..].to_string());
    }
    (parent(path), name(path))
}

/// フォルダを先頭から 1 段ずつ辿る → (辿り着いたフォルダ, 辿れた所まで, 次に無かった名前)。
fn walk_dir(folder: &Path) -> (Option<PathBuf>, Option<PathBuf>, String) {
    let ps = parts(folder);
    let Some(first) = ps.first() else { return (None, None, String::new()) };
    let mut cur = PathBuf::from(first);
    if !is_dir_cached(&cur) {
        return (None, None, first.clone());
    }
    for seg in &ps[1..] {
        let nxt = cur.join(seg);
        if nxt.is_dir() {
            cur = nxt;
            continue;
        }
        let key = name_key(seg);
        let mut hits: Vec<String> = match std::fs::read_dir(&cur) {
            Ok(rd) => rd
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir() && name_key(&e.file_name().to_string_lossy()) == key)
                .map(|e| e.path().display().to_string())
                .collect(),
            Err(_) => vec![],
        };
        hits.sort();
        match hits.first() {
            None => return (None, Some(cur), seg.clone()),
            Some(h) => cur = PathBuf::from(h),
        }
    }
    (Some(cur.clone()), Some(cur), String::new())
}

/// フォルダの本当の場所(名前の全角・半角などの違いを許す)。無ければ None。
pub fn find_real_dir(folder: &Path) -> Option<PathBuf> {
    if !is_dir_cached(&anchor(folder)) {
        return None;
    }
    if is_dir_cached(folder) {
        return Some(folder.to_path_buf());
    }
    walk_dir(folder).0
}

/// 届かなかったとき: 書いた場所と読み替えの候補それぞれで、どこまで辿れて何が無かったか。
pub fn diagnose(folder: &Path) -> Vec<Value> {
    const LIMIT: usize = 12;
    const ROWS: usize = 4;
    let mut cands = vec![folder.to_path_buf()];
    cands.extend(alternatives(folder));
    let mut out: Vec<(usize, Value)> = Vec::new();
    for (i, cand) in cands.iter().enumerate() {
        let (got, upto, missing) = walk_dir(cand);
        if i > 0 && upto.is_none() {
            continue;
        }
        let mut children: Vec<String> = Vec::new();
        if got.is_none() {
            if let Some(u) = &upto {
                let mut names: Vec<String> = match std::fs::read_dir(u) {
                    Ok(rd) => rd.filter_map(|e| e.ok()).filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect(),
                    Err(_) => vec![],
                };
                let key = name_key(&missing);
                let mut scored: Vec<(f64, String)> = names.drain(..).map(|n| (crate::difflib::ratio(&key, &name_key(&n), false), n)).collect();
                scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.1.cmp(&b.1)));
                children = scored.into_iter().take(LIMIT).map(|x| x.1).collect();
            }
        }
        let depth = upto.as_ref().map(|u| parts(u).len()).unwrap_or(0);
        out.push((depth, json!({
            "place": cand.display().to_string(),
            "reached": upto.as_ref().map(|u| u.display().to_string()).unwrap_or_default(),
            "missing": missing, "children": children,
            "found": got.as_ref().map(|g| g.display().to_string()).unwrap_or_default(),
        })));
    }
    if out.is_empty() {
        return vec![];
    }
    let head = out.remove(0).1;
    out.sort_by_key(|(d, _)| std::cmp::Reverse(*d));
    let mut res = vec![head];
    res.extend(out.into_iter().take(ROWS - 1).map(|x| x.1));
    res
}

/// ファイルの場所 → (探す場所, 読み替えたときの一言)。
pub fn reroute(path: &Path) -> (PathBuf, String) {
    let (folder, file) = split(path);
    if let Some(got) = find_real_dir(&folder) {
        if got.display().to_string() == folder.display().to_string() {
            return (path.to_path_buf(), String::new());
        }
        let note = format!("「{}」は「{}」として探しました(名前の全角・半角などの違い)", folder.display(), got.display());
        return (join(&got, &file), note);
    }
    for alt in alternatives(&folder) {
        let Some(got) = find_real_dir(&alt) else { continue };
        let (old, new) = (host_of(&folder.display().to_string()), host_of(&alt.display().to_string()));
        if !old.is_empty() && !new.is_empty() && old.to_uppercase() != new.to_uppercase() {
            return (join(&got, &file), format!("PC「{old}」に届かないので、PC 名を「{new}」として探しました"));
        }
        return (join(&got, &file), format!("{} に届かないので、この PC の {} で探しました", folder.display(), got.display()));
    }
    (path.to_path_buf(), String::new())
}

/// フォルダに届くか(先に いちばん上を確かめる)。
pub fn reachable(folder: &Path) -> bool {
    is_dir_cached(&anchor(folder)) && is_dir_cached(folder)
}

/// 届かないときの説明(どこで止まったか・PC 名の書き間違いの心当たり)。
pub fn unreachable_text(folder: &Path) -> String {
    let top = anchor(folder);
    let host = host_of(&folder.display().to_string());
    let paren = |w: String| if w.is_empty() { String::new() } else { format!("({w})") };
    if !is_dir_cached(&top) {
        let why = why_not(&top);
        if !host.is_empty() {
            return format!("PC「{host}」(またはその共有)に届きません{}。この PC は「{}」です。\\\\ のすぐ後ろの PC 名が、エクスプローラで開けるときの名前と同じか確かめてください。", paren(why), this_pc());
        }
        return format!("「{}」に届きません{}。", top.display(), paren(why));
    }
    let (got, upto, missing) = walk_dir(folder);
    if let (None, Some(u)) = (&got, &upto) {
        return format!("「{}」までは有りますが、その中に「{missing}」がありません。", u.display());
    }
    format!("「{}」に届きません{}。", folder.display(), paren(why_not(folder)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guesses_like_python() {
        assert_eq!(host_guesses("NGY-232010", "NLM-NGY-240638"), vec!["NLM-NGY-232010"]);
        assert_eq!(host_guesses("NLM-NGY-232010", "NGY-240638"), vec!["NGY-232010"]);
        assert!(host_guesses("XYZ-1", "NLM-NGY-240638").is_empty());
        assert_eq!(host_of(r"\\pc1\share\a"), "pc1");
        assert_eq!(host_of("/x"), "");
    }

    #[test]
    fn win_parts_like_python() {
        assert_eq!(win_parts(r"\\PC\share\a\b"), (r"\\PC\share".to_string(), vec![r"\\PC\share\".to_string(), "a".into(), "b".into()]));
        assert_eq!(win_parts(r"C:\Users\x"), ("C:".to_string(), vec![r"C:\".to_string(), "Users".into(), "x".into()]));
        assert_eq!(win_parts("/home/u/Desktop/a").1, vec!["\\".to_string(), "home".into(), "u".into(), "Desktop".into(), "a".into()]);
    }

    #[test]
    fn path_shapes_like_python() {
        assert_eq!(norm(Path::new("a//b/./c/")), PathBuf::from("a/b/c"));
        assert_eq!(norm(Path::new("./x")), PathBuf::from("x"));
        assert_eq!(parent(Path::new("a")), PathBuf::from("."));
        if !cfg!(windows) {
            assert_eq!(split(Path::new(r"C:\x\y.pdf")), (PathBuf::from(r"C:\x"), "y.pdf".to_string()));
            assert_eq!(parts(Path::new("/a/b")), vec!["/", "a", "b"]);
        }
    }
}
