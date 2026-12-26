//! なぜなぜシート(Python 版 `why_sheet.py`): エラーの記録番号ごとに、人が書くなぜ 1〜5・対策・状態を残す。
//! ログの置き場所に `dbviewer_なぜなぜ_<PC名>.jsonl`(1 行 = 1 回の保存。同じ記録番号はいちばん新しい保存が効く)。
//! CSV は、ログの置き場所の `書き出し\dbviewer_エラー一覧_PC名_日時.csv` へ(Shift_JIS)。

use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const PREFIX: &str = "dbviewer_なぜなぜ_";
pub const LEGACY_PREFIX: &str = "なぜなぜ_";
pub const SUFFIX: &str = ".jsonl";
pub const OPEN_DAYS: i64 = 2;
pub const STATUS_DONE: &str = "done";

fn files() -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for folder in crate::trace::read_dirs_pub() {
        let Ok(rd) = std::fs::read_dir(&folder) else { continue };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if (n.starts_with(PREFIX) || n.starts_with(LEGACY_PREFIX)) && n.ends_with(SUFFIX) {
                out.push(e.path());
            }
        }
    }
    out
}

fn text(v: Option<&Value>) -> String {
    match v {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(v) => crate::pyval::str_of(v),
    }
}

/// 記録番号 → いちばん新しいなぜなぜ。
pub fn all_sheets() -> HashMap<String, Map<String, Value>> {
    let mut out: HashMap<String, Map<String, Value>> = HashMap::new();
    for p in files() {
        let Ok(bytes) = std::fs::read(&p) else { continue };
        for line in String::from_utf8_lossy(&bytes).lines() {
            let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line) else { continue };
            let rid = match rec.get("rid") {
                Some(v) if crate::list::truthy(Some(v)) => text(Some(v)),
                _ => continue,
            };
            let newer = match out.get(&rid) {
                None => true,
                Some(old) => text(rec.get("t")) >= text(old.get("t")),
            };
            if newer {
                out.insert(rid, rec);
            }
        }
    }
    out
}

/// この `days` 日の、まだ「対策済」にしていないエラーの数。
pub fn open_errors(days: i64) -> usize {
    let sheets = all_sheets();
    let mut n = 0;
    let mut seen: HashSet<String> = HashSet::new();
    for r in crate::trace::read(days, true, 5000) {
        let rid = match r.get("rid") {
            Some(v) if crate::list::truthy(Some(v)) => text(Some(v)),
            _ => String::new(),
        };
        if r.get("lv").and_then(Value::as_str) != Some("ERROR") || (!rid.is_empty() && seen.contains(&rid)) {
            continue;
        }
        seen.insert(rid.clone());
        if sheets.get(&rid).and_then(|s| s.get("status")).and_then(Value::as_str) != Some(STATUS_DONE) {
            n += 1;
        }
    }
    n
}

static CACHE: Mutex<Option<(Instant, usize)>> = Mutex::new(None);

pub fn forget_cache() {
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub const WHY_COUNT: usize = 5;
pub const STATUS_LABELS: [(&str, &str); 3] = [("open", "未着手"), ("doing", "対策中"), ("done", "対策済")];

pub fn status_label(k: &str) -> &'static str {
    STATUS_LABELS.iter().find(|(s, _)| *s == k).map(|x| x.1).unwrap_or("")
}

static LOCK: Mutex<()> = Mutex::new(());

/// Python `str(v or "").strip()[:400]`。
fn clip(v: Option<&Value>) -> String {
    let t = if crate::list::truthy(v) { text(v) } else { String::new() };
    crate::pyval::strip(&t).chars().take(400).collect()
}

/// なぜなぜを 1 回保存する。戻り値は残した中身。
pub fn save(rid: &str, body: &Map<String, Value>, by: &str) -> Result<Map<String, Value>, String> {
    let whys: Vec<Value> = match body.get("whys") {
        Some(Value::Array(a)) => a.clone(),
        _ => vec![],
    };
    let status = match body.get("status") {
        Some(Value::String(s)) if STATUS_LABELS.iter().any(|(k, _)| k == s) => s.clone(),
        _ => "open".to_string(),
    };
    let mut padded = whys;
    padded.extend(std::iter::repeat(Value::String(String::new())).take(WHY_COUNT));
    let by2 = clip(body.get("by"));
    let mut rec = Map::new();
    rec.insert("t".into(), Value::String(chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()));
    rec.insert("rid".into(), Value::String(rid.chars().take(16).collect()));
    rec.insert("status".into(), Value::String(status.clone()));
    rec.insert("whys".into(), Value::Array(padded.iter().take(WHY_COUNT).map(|w| Value::String(clip(Some(w)))).collect()));
    rec.insert("measure".into(), Value::String(clip(body.get("measure"))));
    rec.insert("by".into(), Value::String(if by2.is_empty() { by.to_string() } else { by2 }));
    rec.insert("pc".into(), Value::String(crate::trace::pc_name()));
    let line = crate::trace::py_json(&Value::Object(rec.clone()));
    let path = crate::logging::current_dir().join(format!("{PREFIX}{}{SUFFIX}", crate::trace::pc_name()));
    {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let r = (|| -> std::io::Result<()> {
            if let Some(p) = path.parent() {
                std::fs::create_dir_all(p)?;
            }
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
            f.write_all(format!("{line}\n").as_bytes())
        })();
        r.map_err(|e| crate::logging::os_error_text(&e, &path))?;
    }
    crate::trace::event("why.save", &format!("なぜなぜを残した({})", status_label(&status)), "INFO",
        Some(serde_json::json!({"rid": rec["rid"], "by": rec["by"]})), &[]);
    Ok(rec)
}

pub fn get(rid: &str) -> Option<Map<String, Value>> {
    all_sheets().remove(rid)
}

/// CSV の見出し。
fn csv_header() -> Vec<String> {
    let mut h: Vec<String> = ["時刻", "記録番号", "重さ", "出来事", "画面", "利用者", "PC", "何と出た", "状態コード", "例外", "例外の場所"].iter().map(|s| s.to_string()).collect();
    h.extend((1..=WHY_COUNT).map(|i| format!("なぜ{i}")));
    h.extend(["対策", "対策の状況", "書いた人"].iter().map(|s| s.to_string()));
    h
}

/// 一覧の行(raw 付き)→ CSV に書く。書いた場所。
pub fn export_csv(rows: &[Map<String, Value>]) -> Result<std::path::PathBuf, String> {
    let folder = crate::logging::current_dir().join("書き出し");
    let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S").to_string();
    let name = format!("{}_エラー一覧_{}_{stamp}", crate::logging::TOOL_LOG_NAME, crate::trace::pc_name());
    crate::paths::make_dirs(&folder).map_err(|(e, p)| crate::logging::os_error_text(&e, &p))?;
    let mut path = folder.join(format!("{name}.csv"));
    let mut n = 2;
    while path.exists() {
        path = folder.join(format!("{name}_{n}.csv"));
        n += 1;
    }
    let sheets = all_sheets();
    let g = |r: &Map<String, Value>, k: &str| text(r.get(k));
    let mut out = crate::export::csv_line(&csv_header(), ',');
    for r in rows {
        let raw = r.get("raw").and_then(Value::as_object).cloned().unwrap_or_default();
        let exc = raw.get("exc").and_then(Value::as_object).filter(|e| !e.is_empty()).cloned();
        let rid = g(r, "rid");
        let sh = sheets.get(&rid).cloned().unwrap_or_default();
        let mut whys: Vec<String> = sh.get("whys").and_then(Value::as_array).map(|a| a.iter().map(|w| text(Some(w))).collect()).unwrap_or_default();
        whys.extend(std::iter::repeat(String::new()).take(WHY_COUNT));
        let st = match r.get("st") {
            Some(v) if crate::list::truthy(Some(v)) => text(Some(v)),
            _ => String::new(),
        };
        let mut line = vec![g(r, "t"), rid.clone(), g(r, "lv"), g(r, "label"), g(r, "screen"), g(r, "user"), g(r, "pc"), g(r, "msg"), st,
                            exc.map(|e| format!("{}: {}", text(e.get("type").or(Some(&Value::String(String::new())))), text(e.get("msg").or(Some(&Value::String(String::new())))))).unwrap_or_default(),
                            String::new()];
        line.extend(whys.into_iter().take(WHY_COUNT));
        line.push(text(sh.get("measure")));
        line.push(if sh.is_empty() { String::new() } else { status_label(&text(sh.get("status"))).to_string() });
        line.push(text(sh.get("by")));
        out.push_str(&crate::export::csv_line(&line, ','));
    }
    std::fs::write(&path, crate::export::encode_cp932(&out)).map_err(|e| crate::logging::os_error_text(&e, &path))?;
    Ok(path)
}

/// 画面を開くたびに数えないよう、30 秒は同じ数を返す。
pub fn open_errors_cached() -> usize {
    let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((t, n)) = *g {
        if t.elapsed() <= Duration::from_secs(30) {
            return n;
        }
    }
    let n = open_errors(OPEN_DAYS);
    *g = Some((Instant::now(), n));
    n
}
