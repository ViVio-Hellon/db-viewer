//! 記録(ログ)。Python 版 `logging_utils.py` と同じ書式・同じ場所・同じ名前:
//!   `<置き場所>\dbviewer\dbviewer_<PC名>_YYYYMMDD.log`
//!   1 行: `YYYY/MM/DD HH:MM:SS | dbviewer.<名前> | LEVEL | 本文`
//! 日付が変わったら次の 1 行から新しいファイルへ。コンソールがあればそこにも出す。

use chrono::Local;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const TOOL_LOG_NAME: &str = "dbviewer";

struct State {
    dir: Option<PathBuf>,
    default_dir: Option<PathBuf>,
}

static STATE: Mutex<State> = Mutex::new(State { dir: None, default_dir: None });

/// 置き場所 → その中のツール名のフォルダ(直下には置かない。0.34.0)。
pub fn tool_log_dir(base: &Path) -> PathBuf {
    base.join(TOOL_LOG_NAME)
}

pub fn pc_name() -> String {
    let name = std::env::var("COMPUTERNAME")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(hostname)
        .unwrap_or_else(|| "PC".into());
    let mut out = String::new();
    let mut in_bad = false;
    for ch in name.chars() {
        let bad = matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || ch.is_whitespace();
        if bad {
            if !in_bad {
                out.push('_');
            }
            in_bad = true;
        } else {
            out.push(ch);
            in_bad = false;
        }
    }
    out.chars().take(40).collect()
}

fn hostname() -> Option<String> {
    if let Ok(h) = std::env::var("HOSTNAME") {
        if !h.is_empty() {
            return Some(h);
        }
    }
    std::fs::read_to_string("/etc/hostname").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// 既定の置き場所を決める(`DBVIEWER_LOG_DIR` → ローカル領域 logs)。起動のはじめに 1 回。
pub fn init(default_base: PathBuf) {
    let base = match std::env::var("DBVIEWER_LOG_DIR") {
        Ok(v) if !v.trim().is_empty() => PathBuf::from(v.trim()),
        _ => default_base,
    };
    let dir = tool_log_dir(&base);
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.default_dir = Some(dir.clone());
    st.dir = Some(dir);
}

/// 置き場所が決まったか(init のあと)。
pub fn is_ready() -> bool {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).dir.is_some()
}

pub fn current_dir() -> PathBuf {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).dir.clone().unwrap_or_else(|| PathBuf::from("logs").join(TOOL_LOG_NAME))
}

pub fn default_dir() -> PathBuf {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).default_dir.clone().unwrap_or_else(current_dir)
}

pub fn probe_writable(folder: &Path) -> String {
    let r = (|| -> Result<(), (std::io::Error, PathBuf)> {
        make_dirs(folder)?;
        let probe = folder.join(format!(".dbviewer_probe_{}", std::process::id()));
        std::fs::write(&probe, "x").map_err(|e| (e, probe.clone()))?;
        std::fs::remove_file(&probe).map_err(|e| (e, probe.clone()))
    })();
    match r {
        Ok(()) => String::new(),
        Err((e, p)) => os_error_text(&e, &p),
    }
}

/// Python `Path.mkdir(parents=True, exist_ok=True)`(だめだったフォルダも返す)。
fn make_dirs(p: &Path) -> Result<(), (std::io::Error, PathBuf)> {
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

/// Python の `str(OSError)`(`[Errno n] 文: 'ファイル'`。Windows は `[WinError n]`)。
pub fn os_error_text(e: &std::io::Error, path: &Path) -> String {
    let text = e.to_string();
    let msg = text.split(" (os error").next().unwrap_or(&text).to_string();
    let name = crate::pyval::repr(&serde_json::Value::String(path.display().to_string()));
    match e.raw_os_error() {
        Some(n) if cfg!(windows) => format!("[WinError {n}] {msg}: {name}"),
        Some(n) => format!("[Errno {n}] {msg}: {name}"),
        None => text,
    }
}

/// 置き場所を変える。書けなければ変えずに理由を返す。
pub fn set_dir(folder: &Path) -> String {
    let why = probe_writable(folder);
    if why.is_empty() {
        STATE.lock().unwrap_or_else(|e| e.into_inner()).dir = Some(folder.to_path_buf());
    }
    why
}

pub struct ApplyState {
    pub dir: String,
    pub requested: String,
    pub problem: String,
}

/// 利用者設定の「記録の置き場所」を当てる(Python `apply_settings`)。
pub fn apply_settings(requested: &str, app_root: &Path) -> ApplyState {
    let text = requested.trim().to_string();
    let target = if text.is_empty() { default_dir() } else { tool_log_dir(&crate::paths::resolve_dir(&text, app_root)) };
    let problem = set_dir(&target);
    if !problem.is_empty() && target != default_dir() {
        set_dir(&default_dir());
        warn("logging_utils", &format!("記録の置き場所に書けないので既定の場所にします: {} ({problem})", target.display()));
    }
    ApplyState { dir: current_dir().display().to_string(), requested: text, problem }
}

pub fn log_path_for_today() -> PathBuf {
    current_dir().join(format!("{TOOL_LOG_NAME}_{}_{}.log", pc_name(), Local::now().format("%Y%m%d")))
}

fn write(name: &str, level: &str, msg: &str) {
    let logger = logger_name(name);
    let line = format!("{} | {} | {} | {}\n", Local::now().format("%Y/%m/%d %H:%M:%S"), logger, level, msg);
    let _ = std::io::stderr().write_all(line.as_bytes());
    // 置き場所が決まる前(init の前)はファイルに書かない(今いるフォルダに logs/ を作らない)
    if STATE.lock().unwrap_or_else(|e| e.into_inner()).dir.is_none() {
        return;
    }
    let path = log_path_for_today();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

fn logger_name(name: &str) -> String {
    if name == TOOL_LOG_NAME || name.starts_with("dbviewer.") { name.to_string() } else { format!("dbviewer.{name}") }
}

pub fn info(name: &str, msg: &str) {
    write(name, "INFO", msg)
}
/// 記録(jsonl)には拾わない INFO(記録そのものの知らせ)。
pub fn info_no_trace(name: &str, msg: &str) {
    write(name, "INFO", msg)
}
/// WARNING。Python の CaptureHandler と同じく、記録(jsonl)にも 1 行残す。
pub fn warn(name: &str, msg: &str) {
    write(name, "WARNING", msg);
    crate::trace::capture(&logger_name(name), "WARN", msg, name);
}

/// WARNING(記録に拾うとき、間引く鍵は文の型 `template`。Python の `log.warning("…%s…", 値)` と同じ)。
pub fn warn_fmt(name: &str, template: &str, msg: &str) {
    write(name, "WARNING", msg);
    crate::trace::capture_keyed(&logger_name(name), "WARN", msg, name, template);
}
pub fn error(name: &str, msg: &str) {
    write(name, "ERROR", msg);
    crate::trace::capture(&logger_name(name), "ERROR", msg, name);
}
/// 記録(jsonl)には別に残すときの ERROR(Python の extra={"no_trace": True})。
pub fn error_no_trace(name: &str, msg: &str) {
    write(name, "ERROR", msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pc_name_replaces_bad_characters() {
        std::env::set_var("COMPUTERNAME", "NLM NGY:240638");
        assert_eq!(pc_name(), "NLM_NGY_240638");
        std::env::set_var("COMPUTERNAME", "NLM-NGY-240638");
    }

    #[test]
    fn line_format_and_place() {
        let d = tempfile::tempdir().unwrap();
        init(d.path().to_path_buf());
        info("launcher", "起動: mode=main");
        let p = log_path_for_today();
        assert!(p.starts_with(d.path().join("dbviewer")), "{}", p.display());
        assert!(p.file_name().unwrap().to_string_lossy().starts_with("dbviewer_"));
        let text = std::fs::read_to_string(&p).unwrap();
        let line = text.lines().last().unwrap();
        let parts: Vec<&str> = line.splitn(4, " | ").collect();
        assert_eq!(parts[1], "dbviewer.launcher");
        assert_eq!(parts[2], "INFO");
        assert_eq!(parts[3], "起動: mode=main");
        assert_eq!(parts[0].len(), 19); // YYYY/MM/DD HH:MM:SS
    }
}
