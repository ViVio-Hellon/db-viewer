//! Excel・Word を PDF にしてプレビューする(Python 版 `dbviewer/office_bridge/`)。
//!
//!     Rust ── cscript ──▶ office_pdf.vbs ── COM ──▶ 隠れた Excel / Word
//!          ◀── 標準出力(PDF を base64 で)──
//!
//! VBScript(`dbviewer/office_bridge/office_pdf.vbs`)は Python 版と同じものをそのまま使う。
//! - ファイルは受け渡さない。PDF は VBScript が自分の TEMP に書き、読んで標準出力へ送り、すぐ消す
//! - 起こした Excel・Word の PID と作成時刻を覚え、終わらなければ**その PID だけ**を止める。
//!   利用者がもともと開いていた Word が返ってきたとき(WORDSHARED)は決して止めない
//! - 一度に 1 つだけ。同じファイル(場所・更新時刻・大きさ)は覚えておく
//! - 覚えた PID は `runtime/office_processes.json` にも書き、次の起動・終わるときに残っていれば片付ける

use base64::Engine;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(90);
const MAX_PAGES: usize = 30;
const MAX_SHEETS: usize = 30;
const DUMMY_PASSWORD: &str = "__dbv_no_password__";
const CACHE_ITEMS: usize = 6;
const CACHE_MAX_BYTES: usize = 30 * 1024 * 1024;
const QUIT_WAIT: Duration = Duration::from_secs(10);
const LOGGER: &str = "office_bridge";

fn stage_label(s: &str) -> Option<&'static str> {
    Some(match s {
        "excel.create" => "Excel を起こす所",
        "excel.setup" => "Excel の準備",
        "excel.open" => "ブックを開く所",
        "excel.pdf" => "ブックを PDF にする所",
        "excel.xlsx" => "ブックを .xlsx にする所",
        "excel.quit" => "Excel を終える所",
        "word.pid" => "Word を見つける所",
        "word.create" => "Word を起こす所",
        "word.setup" => "Word の準備",
        "word.open" => "文書を開く所",
        "word.pdf" => "文書を PDF にする所",
        "word.docx" => "文書を .docx にする所",
        "word.quit" => "Word を終える所",
        "send" => "PDF を送る所",
        _ => return None,
    })
}

fn message_of(code: &str) -> Option<&'static str> {
    Some(match code {
        "EXCEL_CREATE_FAILED" => "Excel を起こせませんでした(この PC に Excel が入っていないかもしれません)。",
        "WORD_CREATE_FAILED" => "Word を起こせませんでした(この PC に Word が入っていないかもしれません)。",
        "OPEN_FAILED" => "ファイルを開けませんでした(パスワード付き・壊れている・形式が違う、のどれか)。",
        "EXPORT_FAILED" => "PDF にできませんでした。",
        "WORD_GONE" => "Word が途中で終わりました。",
        "FILE_NOT_FOUND" => "ファイルが見つかりません。",
        "BAD_JOB" => "変換の指示が正しくありません。",
        _ => return None,
    })
}

#[derive(Debug)]
pub struct ConvertError {
    pub message: String,
    pub code: String,
    pub detail: String,
}

impl std::fmt::Display for ConvertError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

fn cerr(message: String, code: &str, detail: &str) -> ConvertError {
    ConvertError { message, code: code.into(), detail: detail.into() }
}

/// Excel の 1 シート。PDF にできなかったシート(空など)は data が空で、note に理由。
#[derive(Clone)]
pub struct Sheet {
    pub name: String,
    pub data: Vec<u8>,
    pub note: String,
}

#[derive(Clone)]
pub struct Converted {
    /// "pdf"(Word) | "sheets"(Excel。シートごとの PDF) | "xlsx" | "docx"
    pub kind: String,
    pub data: Vec<u8>,
    pub app: String,
    pub notes: Vec<String>,
    pub sheets: Vec<Sheet>,
    pub hidden_sheets: usize,
}

impl Converted {
    fn size(&self) -> usize {
        self.data.len() + self.sheets.iter().map(|s| s.data.len()).sum::<usize>()
    }
}

/// "excel" / "word" / ""(Python `kind_of`)。
pub fn kind_of(p: &Path) -> &'static str {
    match crate::files::py_suffix(&crate::local_paths::name(p)).to_lowercase().as_str() {
        ".xls" | ".xlsx" | ".xlsm" => "excel",
        ".doc" | ".docx" | ".docm" => "word",
        _ => "",
    }
}

pub fn app_label(kind: &str) -> &'static str {
    if kind == "word" { "Word" } else { "Excel" }
}

/// UTF-16 の 1 単位を 4 桁の 16 進に(VBScript の UnHexW で戻す)。
fn hex(text: &str) -> String {
    text.encode_utf16().map(|u| format!("{u:04X}")).collect()
}

fn unhex(text: &str) -> String {
    let t: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if t.len() % 2 != 0 || !t.chars().all(|c| c.is_ascii_hexdigit()) {
        return text.to_string();
    }
    let bytes: Vec<u8> = (0..t.len()).step_by(2).map(|i| u8::from_str_radix(&t[i..i + 2], 16).unwrap()).collect();
    let units: Vec<u16> = bytes.chunks(2).map(|c| if c.len() == 2 { u16::from_be_bytes([c[0], c[1]]) } else { 0xFFFD }).collect();
    String::from_utf16_lossy(&units)
}

fn b64(text: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(text).unwrap_or_default()
}

// ------------------------------------------------------------------
// 起こした Excel・Word(Python `procs`)
// ------------------------------------------------------------------
#[derive(Clone, Debug, PartialEq)]
pub struct Identity {
    pub pid: u32,
    pub create_time: Option<u64>,
    pub exe: String,
}

#[cfg(windows)]
mod sys {
    use super::Identity;
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    };

    pub fn identity(pid: u32) -> Option<Identity> {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                return None;
            }
            if WaitForSingleObject(h, 0) == WAIT_OBJECT_0 {
                CloseHandle(h);
                return None; // もう終わっている
            }
            let mut c = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let (mut e, mut k, mut u) = (c, c, c);
            let created = if GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0 { Some(((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64) } else { None };
            let mut buf = [0u16; 1024];
            let mut size: u32 = buf.len() as u32;
            let exe = if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut size) != 0 { String::from_utf16_lossy(&buf[..size as usize]) } else { String::new() };
            CloseHandle(h);
            Some(Identity { pid, create_time: created, exe })
        }
    }

    pub fn terminate(pid: u32) {
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
            if !h.is_null() {
                TerminateProcess(h, 1);
                CloseHandle(h);
            }
        }
    }

    /// 窓の番号から PID(Excel の Application.Hwnd 用)。
    pub fn pid_from_hwnd(hwnd: i64) -> Option<u32> {
        let mut pid: u32 = 0;
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd as isize as *mut core::ffi::c_void, &mut pid);
        }
        if pid == 0 { None } else { Some(pid) }
    }
}

#[cfg(not(windows))]
mod sys {
    use super::Identity;

    pub fn identity(pid: u32) -> Option<Identity> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let fields: Vec<&str> = stat[stat.rfind(')')? + 2..].split_whitespace().collect();
        if fields.first().map_or(true, |f| *f == "Z") {
            return None;
        }
        let exe = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?.trim().to_string();
        Some(Identity { pid, create_time: Some(fields.get(19)?.parse().ok()?), exe })
    }

    pub fn terminate(pid: u32) {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        unsafe {
            kill(pid as i32, 15);
        }
    }

    pub fn pid_from_hwnd(_hwnd: i64) -> Option<u32> {
        None
    }
}

fn wait_gone(id: &Identity, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match sys::identity(id.pid) {
            None => return true,
            Some(now) if now.create_time != id.create_time => return true,
            _ => {}
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// PID・作成時刻・実行ファイル名がすべて合うときだけ止める。消えていれば true。
fn terminate_verified(id: &Identity) -> bool {
    let Some(now) = sys::identity(id.pid) else { return true };
    if id.create_time.is_none() || now.create_time != id.create_time {
        return true; // 終わった・別のプロセス(PID の使い回し)
    }
    if cfg!(windows) {
        let base = now.exe.replace('\\', "/").rsplit('/').next().unwrap_or("").to_lowercase();
        if base != "excel.exe" && base != "winword.exe" {
            return true; // Excel・Word でなければ触らない
        }
    }
    sys::terminate(id.pid);
    wait_gone(id, Duration::from_secs(5))
}

static PROCS_LOCK: Mutex<()> = Mutex::new(());

fn procs_file() -> PathBuf {
    crate::app_config::AppConfig::load().local_dir("runtime").join("office_processes.json")
}

fn load_rows() -> Vec<Value> {
    std::fs::read_to_string(procs_file()).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.as_array().cloned()).unwrap_or_default()
}

fn save_rows(rows: &[Value]) {
    let p = procs_file();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if !rows.is_empty() {
        let _ = std::fs::write(&p, crate::trace::py_json(&Value::Array(rows.to_vec())));
    } else if p.exists() {
        let _ = std::fs::remove_file(&p);
    }
}

fn now_epoch() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn track(id: &Identity, what: &str) {
    let _g = PROCS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut rows: Vec<Value> = load_rows().into_iter().filter(|r| r.get("pid") != Some(&json!(id.pid))).collect();
    rows.push(json!({"pid": id.pid, "create_time": id.create_time, "exe": id.exe, "what": what, "at": now_epoch()}));
    save_rows(&rows);
}

fn untrack(id: &Identity) {
    let _g = PROCS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let rows: Vec<Value> = load_rows().into_iter().filter(|r| r.get("pid") != Some(&json!(id.pid))).collect();
    save_rows(&rows);
}

/// 前に起こして残っている隠れた Excel・Word を止める(起動時・終わるとき)。止めた数。
pub fn cleanup_leftovers(logger: &str) -> usize {
    let _g = PROCS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut stopped = 0;
    for r in load_rows() {
        let Some(pid) = r.get("pid").and_then(Value::as_u64) else { continue };
        let id = Identity { pid: pid as u32, create_time: r.get("create_time").and_then(Value::as_u64), exe: r.get("exe").and_then(Value::as_str).unwrap_or("").to_string() };
        match sys::identity(id.pid) {
            Some(now) if now.create_time == id.create_time => {}
            _ => continue,
        }
        if terminate_verified(&id) {
            stopped += 1;
            let what = r.get("what").map(crate::pyval::str_of).unwrap_or_else(|| "None".into());
            crate::logging::warn_fmt(logger, "プレビューで起こした %s が残っていたので止めました(pid=%s)", &format!("プレビューで起こした {what} が残っていたので止めました(pid={})", id.pid));
        }
    }
    save_rows(&[]);
    stopped
}

// ------------------------------------------------------------------
// 変換
// ------------------------------------------------------------------
static RUN_LOCK: Mutex<()> = Mutex::new(());
type Key = (String, u128, u64);
static CACHE: LazyLock<Mutex<Vec<(Key, Converted)>>> = LazyLock::new(|| Mutex::new(Vec::new()));

/// Excel・Word のファイル → PDF(できなければ .xlsx / .docx)。
pub fn convert(path: &Path) -> Result<Converted, ConvertError> {
    let kind = kind_of(path);
    if kind.is_empty() {
        return Err(cerr(format!("Excel・Word のファイルではありません: {}", crate::local_paths::name(path)), "BAD_JOB", ""));
    }
    let meta = std::fs::metadata(path).map_err(|e| cerr(format!("ファイルを読めません: {}", crate::logging::os_error_text(&e, path)), "FILE_NOT_FOUND", ""))?;
    let ns = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
    let key: Key = (path.display().to_string(), ns, meta.len());
    let _run = RUN_LOCK.lock().unwrap_or_else(|e| e.into_inner()); // 一度に 1 つ(Excel・Word を何個も起こさない)
    {
        let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = c.iter().position(|(k, _)| *k == key) {
            let hit = c.remove(i);
            let out = hit.1.clone();
            c.push(hit);
            return Ok(out);
        }
    }
    let result = run(path, kind, TIMEOUT)?;
    if result.size() <= CACHE_MAX_BYTES {
        let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        c.push((key, result.clone()));
        while c.len() > CACHE_ITEMS {
            c.remove(0);
        }
    }
    Ok(result)
}

fn run(path: &Path, kind: &str, timeout: Duration) -> Result<Converted, ConvertError> {
    let app = app_label(kind);
    let mut cmd = std::process::Command::new(crate::files::cscript());
    cmd.args(["//nologo", "//E:vbscript"]).arg(crate::files::worker_vbs());
    cmd.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut proc = cmd.spawn().map_err(|e| cerr(format!("cscript を起こせませんでした: {}", crate::logging::os_error_text(&e, Path::new(&crate::files::cscript()))), "WORKER_FAILED", ""))?;
    let job = [("path", path.display().to_string()), ("kind", kind.to_string()), ("max_pages", MAX_PAGES.to_string()), ("max_sheets", MAX_SHEETS.to_string()), ("password", DUMMY_PASSWORD.to_string())];
    if let Some(mut stdin) = proc.stdin.take() {
        let mut text: String = job.iter().map(|(k, v)| format!("SET {k} {}\n", hex(v))).collect();
        text.push_str("ENDJOB\n");
        let _ = stdin.write_all(text.as_bytes());
    }
    let (tx, rx) = mpsc::channel::<Option<String>>();
    if let Some(out) = proc.stdout.take() {
        std::thread::Builder::new().name("office-pdf".into()).spawn(move || {
            let mut r = std::io::BufReader::new(out);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match r.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&buf).trim_end_matches(['\r', '\n']).to_string();
                        if tx.send(Some(line)).is_err() {
                            return;
                        }
                    }
                }
            }
            let _ = tx.send(None);
        }).ok();
    }
    let mut office: Option<Identity> = None;
    let mut shared = false;
    let mut stage = String::new();
    let mut chunks: std::collections::HashMap<String, Vec<String>> = Default::default();
    let mut sheets: Vec<Sheet> = Vec::new();
    let mut sheet_chunks: Vec<String> = Vec::new();
    let mut done = String::new();
    let mut results: std::collections::HashMap<String, String> = Default::default();
    let mut notes: Vec<String> = Vec::new();
    let mut finished = false;
    let deadline = Instant::now() + timeout;
    let keep = |id: Option<Identity>, what: &str| {
        if let Some(i) = &id {
            track(i, what);
        }
        id
    };
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let line = match rx.recv_timeout(left.min(Duration::from_secs(1))) {
            Ok(Some(l)) => l,
            Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
        };
        let (head, rest) = line.split_once(' ').unwrap_or((&line, ""));
        let rest_t = rest.trim();
        match head {
            "STAGE" => stage = rest_t.to_string(),
            "EXCEL" => {
                let pid = rest_t.parse::<i64>().ok().filter(|n| *n != 0 && rest_t.chars().all(|c| c.is_ascii_digit())).and_then(sys::pid_from_hwnd);
                office = keep(pid.and_then(sys::identity), "Excel");
            }
            "WORDPID" => office = keep(if rest_t.chars().all(|c| c.is_ascii_digit()) && !rest_t.is_empty() { rest_t.parse().ok().and_then(sys::identity) } else { None }, "Word"),
            "WORDSHARED" => {
                shared = true; // 利用者の Word: 決して止めない
                if let Some(i) = &office {
                    untrack(i);
                }
                office = None;
            }
            "SHEET" => {
                let name = rest.split_once(' ').map(|x| x.1).unwrap_or("");
                sheets.push(Sheet { name: unhex(name.trim()), data: vec![], note: String::new() });
                sheet_chunks.clear();
            }
            "SHEETDONE" if !sheets.is_empty() => {
                let last = sheets.last_mut().unwrap();
                last.data = b64(&sheet_chunks.concat());
                if last.data.is_empty() {
                    last.note = "PDF を受け取れませんでした".into();
                }
                sheet_chunks.clear();
            }
            "SHEETFAIL" if !sheets.is_empty() => {
                let why = unhex(rest_t);
                let last = sheets.last_mut().unwrap();
                last.note = "空のシート(印刷する物がありません)か、PDF にできませんでした".into();
                notes.push(format!("{}: {why}", last.name));
                sheet_chunks.clear();
            }
            "PDFDATA" if !sheets.is_empty() && done.is_empty() => sheet_chunks.push(rest_t.to_string()),
            "PDFDATA" | "XLSXDATA" | "DOCXDATA" => chunks.entry(head.to_string()).or_default().push(rest_t.to_string()),
            "DONE" => done = rest_t.to_string(),
            "RESULT" => {
                let (k, v) = rest.split_once(' ').unwrap_or((rest, ""));
                let text = unhex(v.trim());
                if k == "log" {
                    notes.push(text);
                } else {
                    results.insert(k.to_string(), text);
                }
            }
            "FINISH" => {
                finished = true;
                break;
            }
            _ => {}
        }
    }
    clean_up(&mut proc, office.as_ref(), finished, app);
    let secs = timeout.as_secs_f64();
    if !finished {
        let where_ = stage_label(&stage).map(String::from).unwrap_or_else(|| if stage.is_empty() { "始める所".into() } else { stage.clone() });
        crate::logging::warn_fmt(LOGGER, "%s の変換が %.0f 秒で終わりませんでした(%s): %s", &format!("{app} の変換が {secs:.0} 秒で終わりませんでした({where_}): {}", path.display()));
        return Err(cerr(format!("{app} が {secs:.0} 秒で応答しませんでした(止まった所: {where_})。隠れた {app} は止めました。「現物を開く」で見てください。"), "TIMEOUT", &where_));
    }
    if done == "sheets" && sheets.iter().any(|s| !s.data.is_empty()) {
        let hs = results.get("hidden_sheets").cloned().unwrap_or_default();
        let hidden = if hs.is_empty() || hs.chars().all(|c| c.is_ascii_digit()) { hs.parse().unwrap_or(0) } else { 0 };
        return Ok(Converted { kind: "sheets".into(), data: vec![], app: app.into(), notes, sheets, hidden_sheets: hidden });
    }
    if !done.is_empty() {
        let prefix = match done.as_str() {
            "pdf" => "PDFDATA",
            "xlsx" => "XLSXDATA",
            "docx" => "DOCXDATA",
            _ => "",
        };
        let data = b64(&chunks.get(prefix).map(|v| v.concat()).unwrap_or_default());
        if !data.is_empty() {
            if shared {
                notes.push("もともと開いていた Word を使いました(終えていません)".into());
            }
            return Ok(Converted { kind: done, data, app: app.into(), notes, sheets: vec![], hidden_sheets: 0 });
        }
    }
    let code = results.get("code").cloned().unwrap_or_else(|| "EXPORT_FAILED".into());
    let detail = [results.get("errno"), results.get("message")].into_iter().flatten().filter(|x| !x.is_empty()).cloned().collect::<Vec<_>>().join(" ");
    let step = results.get("step").cloned().unwrap_or_default();
    let where_ = stage_label(&step).map(String::from).unwrap_or(step);
    let message = message_of(&code).map(String::from).unwrap_or_else(|| format!("{app} で変換できませんでした。"));
    let tail: Vec<String> = notes.iter().rev().take(3).rev().cloned().collect();
    crate::logging::warn_fmt(LOGGER, "%s の変換に失敗: %s %s (%s) %s / %s", &format!("{app} の変換に失敗: {code} {detail} ({where_}) {} / {}", path.display(), tail.join(" | ")));
    let extra = if !detail.is_empty() || !where_.is_empty() { format!("({where_}: {detail})") } else { String::new() };
    Err(cerr(format!("{message}{extra}「現物を開く」で見てください。"), &code, &detail))
}

/// cscript と、起こした Excel・Word を**必ず**片付ける。
fn clean_up(proc: &mut std::process::Child, office: Option<&Identity>, finished: bool, app: &str) {
    let wait = |p: &mut std::process::Child, d: Duration| -> bool {
        let until = Instant::now() + d;
        loop {
            if matches!(p.try_wait(), Ok(Some(_))) {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    if !matches!(proc.try_wait(), Ok(Some(_))) && !wait(proc, if finished { Duration::from_secs(5) } else { Duration::from_millis(100) }) {
        let _ = proc.kill();
        let _ = wait(proc, Duration::from_secs(5));
    }
    let Some(id) = office else { return };
    // 終えるよう頼んだ(Quit)なら、まず待つ。終わらなければ、その PID だけ止める
    if finished && wait_gone(id, QUIT_WAIT) {
        untrack(id);
        return;
    }
    if terminate_verified(id) {
        crate::logging::warn_fmt(LOGGER, "隠れた %s(pid=%s)が残ったので止めました", &format!("隠れた {app}(pid={})が残ったので止めました", id.pid));
        untrack(id);
    } else {
        crate::logging::warn_fmt(LOGGER, "隠れた %s(pid=%s)を止められませんでした。次に起動したときにもう一度止めます", &format!("隠れた {app}(pid={})を止められませんでした。次に起動したときにもう一度止めます", id.pid));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_like_python() {
        assert_eq!(hex("aあ"), "00613042");
        assert_eq!(unhex("00613042"), "aあ");
        assert_eq!(unhex("zz"), "zz");
        assert_eq!(kind_of(Path::new("x.XLS")), "excel");
        assert_eq!(kind_of(Path::new("x.docm")), "word");
        assert_eq!(kind_of(Path::new("x.pdf")), "");
    }

    #[test]
    fn identity_of_self() {
        let me = sys::identity(std::process::id()).expect("自分のプロセス");
        assert!(me.create_time.is_some());
    }
}
