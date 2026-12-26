//! なぜなぜシート(Python 版 `why_sheet.py`)の数える側: まだ「対策済」にしていないエラーの数。
//! 書く・読む画面(設定 →「ログ」)は R8。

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
