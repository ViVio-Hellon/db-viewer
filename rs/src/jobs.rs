//! 長時間処理の受け付けと見張り(Python 版 `dbviewer/jobs.py`・`presenters/settings.py` の job_dict / jobs_dict)。
//!
//! ブラウザを閉じても処理は続く。進捗はプロセス側が持ち、画面はそれを見に行くだけ。
//! - いま走っているものと、最近終わったもの(20 件)を覚える
//! - 同時に 2 つ走らせない(どちらも DB を書くので、混ぜると壊れる)
//! - 状態をファイルに残す(`cache/jobs.json`)。落ちる前に「実行中」だった記録は、読み直したときに「中断」に倒す

use regex::Regex;
use serde_json::{json, Value};
use std::sync::{LazyLock, Mutex};

pub const STATE_RUNNING: &str = "running";
pub const STATE_DONE: &str = "done";
pub const STATE_FAILED: &str = "failed";
pub const STATE_INTERRUPTED: &str = "interrupted";
const MAX_RECENT: usize = 20;
const LANE_LIMIT: usize = 6;
const LOGGER: &str = "jobs";

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

#[derive(Clone, Debug)]
pub struct Step {
    pub label: String,
    pub started_at: f64,
    pub finished_at: f64,
    pub ok: bool,
}

impl Step {
    fn running(&self) -> bool {
        self.finished_at == 0.0
    }
    fn elapsed(&self) -> f64 {
        let end = if self.finished_at != 0.0 { self.finished_at } else { now() };
        (end - self.started_at).max(0.0)
    }
}

#[derive(Clone, Debug)]
pub struct Job {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub state: String,
    pub pct: i64,
    pub message: String,
    pub started_at: f64,
    pub finished_at: f64,
    pub ok: bool,
    pub summary: String,
    pub error: String,
    pub steps: Vec<Step>,
}

impl Job {
    fn running(&self) -> bool {
        self.state == STATE_RUNNING
    }
    fn elapsed(&self) -> f64 {
        let end = if self.finished_at != 0.0 { self.finished_at } else { now() };
        (end - self.started_at).max(0.0)
    }

    /// Python `asdict(job)`(jobs.json に書く形)。
    fn to_store(&self) -> Value {
        json!({"id": self.id, "kind": self.kind, "label": self.label, "state": self.state, "pct": self.pct,
               "message": self.message, "started_at": self.started_at, "finished_at": self.finished_at, "ok": self.ok,
               "summary": self.summary, "error": self.error,
               "steps": self.steps.iter().map(|s| json!({"label": s.label, "started_at": s.started_at, "finished_at": s.finished_at, "ok": s.ok})).collect::<Vec<_>>()})
    }

    fn from_store(v: &Value) -> Option<Job> {
        let m = v.as_object()?;
        let s = |k: &str| m.get(k).and_then(Value::as_str).map(String::from);
        let f = |k: &str| m.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let steps = m.get("steps").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| {
            let o = x.as_object()?;
            Some(Step { label: o.get("label").and_then(Value::as_str).unwrap_or("").into(), started_at: o.get("started_at").and_then(Value::as_f64).unwrap_or(0.0),
                        finished_at: o.get("finished_at").and_then(Value::as_f64).unwrap_or(0.0), ok: o.get("ok").and_then(Value::as_bool).unwrap_or(true) })
        }).collect()).unwrap_or_default();
        Some(Job { id: s("id")?, kind: s("kind")?, label: s("label")?, state: s("state").unwrap_or_else(|| STATE_RUNNING.into()),
                   pct: m.get("pct").and_then(Value::as_i64).unwrap_or(0), message: s("message").unwrap_or_default(),
                   started_at: f("started_at"), finished_at: f("finished_at"), ok: m.get("ok").and_then(Value::as_bool).unwrap_or(false),
                   summary: s("summary").unwrap_or_default(), error: s("error").unwrap_or_default(), steps })
    }
}

struct Registry {
    running: Option<Job>,
    recent: Vec<Job>,
}

fn store_path() -> std::path::PathBuf {
    crate::app_config::AppConfig::load().local_dir("cache").join("jobs.json")
}

static REG: LazyLock<Mutex<Registry>> = LazyLock::new(|| {
    let mut r = Registry { running: None, recent: vec![] };
    restore(&mut r);
    Mutex::new(r)
});

fn restore(r: &mut Registry) {
    let path = store_path();
    if !path.exists() {
        return;
    }
    let payload: Value = match std::fs::read_to_string(&path).map_err(|e| crate::logging::os_error_text(&e, &path)).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) {
        Ok(v) => v,
        Err(e) => {
            crate::logging::warn_fmt(LOGGER, "進捗の読み直しに失敗: %s", &format!("進捗の読み直しに失敗: {e}"));
            return;
        }
    };
    r.recent = payload.get("recent").and_then(Value::as_array).map(|a| a.iter().filter_map(Job::from_store).take(MAX_RECENT).collect()).unwrap_or_default();
    if let Some(mut stale) = payload.get("running").and_then(Job::from_store) {
        stale.state = STATE_INTERRUPTED.into();
        stale.message = String::new();
        stale.error = "アプリが終了したため、途中で止まっています".into();
        crate::logging::warn_fmt(LOGGER, "前回の %s は中断扱いにしました id=%s", &format!("前回の {} は中断扱いにしました id={}", stale.label, stale.id));
        r.recent.insert(0, stale);
        r.recent.truncate(MAX_RECENT);
    }
    r.running = None;
}

/// 書きかけを読ませないよう、別名で書いてから置き換える。保存できなくても処理は続ける。
fn persist(r: &Registry) {
    let path = store_path();
    let payload = json!({"running": r.running.as_ref().map(Job::to_store), "recent": r.recent.iter().map(Job::to_store).collect::<Vec<_>>()});
    let tmp = path.with_extension("json.tmp");
    let res = (|| -> std::io::Result<()> {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::write(&tmp, crate::trace::py_json_indent(&payload, 1))?;
        std::fs::rename(&tmp, &path)
    })();
    if let Err(e) = res {
        crate::logging::warn_fmt(LOGGER, "進捗の保存に失敗: %s", &format!("進捗の保存に失敗: {}", crate::logging::os_error_text(&e, &path)));
    }
}

pub fn running() -> Option<Job> {
    REG.lock().unwrap_or_else(|e| e.into_inner()).running.clone()
}

/// 停止してよいかの判断に使う(`/api/shutdown`・自動終了)。
pub fn busy_labels() -> Vec<String> {
    running().map(|j| vec![j.label]).unwrap_or_default()
}

/// 同じ。ただし一覧をまだ読んでいなければ読まない(連携の見回りから呼ぶ。読むのは最初の要求のとき ──
/// 前回の中断の記録が、Python 版と同じく要求の中で残るように)。読んでいなければ処理も無い
pub fn busy_labels_if_loaded() -> Vec<String> {
    if LazyLock::get(&REG).is_none() {
        return vec![];
    }
    busy_labels()
}

/// 処理が失敗したときの例外(Python の型の名前と文)。
pub struct Failure {
    pub kind: String,
    pub message: String,
}

/// 処理の結果(Python の `result.summary()`・`result.ok`)。
pub struct Outcome {
    pub summary: String,
    pub ok: bool,
}

pub type Work = Box<dyn FnOnce(&dyn Fn(i64, &str, bool)) -> Result<Outcome, Failure> + Send>;

/// 別スレッドで走らせて、Job をすぐ返す。すでに何か走っていれば Err(走っているもの)。
pub fn start(kind: &str, label: &str, work: Work) -> Result<Job, Job> {
    let job = {
        let mut r = REG.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(j) = &r.running {
            return Err(j.clone());
        }
        let job = Job { id: uuid::Uuid::new_v4().simple().to_string()[..12].to_string(), kind: kind.into(), label: label.into(), state: STATE_RUNNING.into(),
                        pct: 0, message: format!("{label}を準備しています"), started_at: now(), finished_at: 0.0, ok: false, summary: String::new(),
                        error: String::new(), steps: vec![] };
        r.running = Some(job.clone());
        persist(&r);
        job
    };
    crate::logging::info(LOGGER, &format!("開始: {label} ({kind}) id={}", job.id));
    let (id, label2, kind2) = (job.id.clone(), job.label.clone(), job.kind.clone());
    let _ = std::thread::Builder::new().name(format!("job-{kind}")).spawn(move || {
        let progress = |pct: i64, message: &str, ok: bool| progress(&id, pct, message, ok);
        match work(&progress) {
            Err(f) => {
                crate::logging::error_exc("jobs", "失敗: %s id=%s", &format!("失敗: {label2} id={id}"), &f.kind, &f.message);
                crate::trace::event_exc_msg("job.failed", &format!("{label2}: {}", f.message), "ERROR", Some(json!({"kind": kind2, "job": id})), &[], &f.kind, &f.message);
                finish(&id, STATE_FAILED, false, "", &f.message, true);
            }
            Ok(o) => {
                crate::trace::event(if o.ok { "job.done" } else { "job.failed" }, &format!("{label2}: {}", o.summary), if o.ok { "INFO" } else { "ERROR" }, Some(json!({"kind": kind2, "job": id})), &[]);
                finish(&id, if o.ok { STATE_DONE } else { STATE_FAILED }, o.ok, &o.summary, "", false);
            }
        }
    });
    Ok(job)
}

/// 作業スレッドから呼ばれる。文言が変わったら段が変わった。文言が空ならバーだけ進める。
fn progress(id: &str, pct: i64, message: &str, ok: bool) {
    let mut r = REG.lock().unwrap_or_else(|e| e.into_inner());
    let Some(job) = r.running.as_mut().filter(|j| j.id == id) else { return };
    job.pct = pct.clamp(0, 100);
    if !message.is_empty() && message != job.message {
        let t = now();
        if let Some(last) = job.steps.last_mut().filter(|s| s.running()) {
            last.finished_at = t;
        }
        job.steps.push(Step { label: message.into(), started_at: t, finished_at: 0.0, ok: true });
    } else if !ok {
        if let Some(last) = job.steps.last_mut().filter(|s| s.running()) {
            last.ok = false;
        }
    }
    if !message.is_empty() {
        job.message = message.into();
    }
    if job.pct % 10 == 0 {
        persist(&r);
    }
}

fn finish(id: &str, state: &str, ok: bool, summary: &str, error: &str, mark_last_failed: bool) {
    let mut r = REG.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut job) = r.running.take().filter(|j| j.id == id) else { return };
    job.state = state.into();
    job.ok = ok;
    job.summary = summary.into();
    job.error = error.into();
    job.finished_at = now();
    if ok {
        job.pct = 100;
    }
    job.message = String::new();
    let fin = job.finished_at;
    if let Some(last) = job.steps.last_mut().filter(|s| s.running()) {
        last.finished_at = fin;
        if mark_last_failed {
            last.ok = false;
        }
    }
    let line = format!("終了: {} id={} state={state} {:.1}秒", job.label, job.id, job.elapsed());
    r.recent.insert(0, job);
    r.recent.truncate(MAX_RECENT);
    persist(&r);
    drop(r);
    crate::logging::info(LOGGER, &line);
}

// ------------------------------------------------------------------
// 画面へ渡す形(Python `presenters/settings.job_dict` / `jobs_dict`)
// ------------------------------------------------------------------
static STEP_TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*を?[^\sを]{0,8}?(?:中|しています)[.。…]*\s*$").unwrap());

fn step_title(message: &str) -> String {
    let t = STEP_TAIL.replace(message, "");
    let t = crate::pyval::strip(&t);
    if t.is_empty() { crate::pyval::strip(message).to_string() } else { t.to_string() }
}

fn round1(x: f64) -> f64 {
    format!("{x:.1}").parse().unwrap_or(x)
}

fn step_dict(s: &Step, no: usize, total: usize) -> Value {
    let state = if s.running() { "run" } else if s.ok { "done" } else { "ng" };
    json!({"no": no, "total": total, "label": step_title(&s.label), "state": state,
           "state_label": match state { "run" => "実行中", "done" => "完了", _ => "失敗" }, "elapsed_sec": round1(s.elapsed())})
}

fn lane_steps(steps: &[Step]) -> Vec<Value> {
    let total = steps.len();
    if total < 2 {
        return vec![];
    }
    let mut order: Vec<usize> = (0..total).filter(|&i| !steps[i].running() && !steps[i].ok).collect();
    order.extend((0..total).filter(|&i| steps[i].running()));
    order.extend((0..total).rev());
    let mut keep: Vec<usize> = Vec::new();
    for i in order {
        if keep.contains(&i) {
            continue;
        }
        keep.push(i);
        if keep.len() >= LANE_LIMIT {
            break;
        }
    }
    keep.sort();
    keep.into_iter().map(|i| step_dict(&steps[i], i + 1, total)).collect()
}

pub fn job_dict(j: &Job) -> Value {
    let (label, kind) = match j.state.as_str() {
        STATE_RUNNING => ("実行中", "run"),
        STATE_DONE => ("完了", "ok"),
        STATE_FAILED => ("失敗", "ng"),
        STATE_INTERRUPTED => ("中断", "warn"),
        other => (other, "run"),
    };
    json!({"id": j.id, "kind": j.kind, "label": j.label, "state": j.state, "state_label": label, "state_kind": kind,
           "pct": j.pct, "message": j.message, "ok": j.ok, "summary": j.summary, "error": j.error,
           "elapsed_sec": round1(j.elapsed()), "running": j.running(), "steps": lane_steps(&j.steps), "steps_total": j.steps.len()})
}

pub fn jobs_dict() -> Value {
    let r = REG.lock().unwrap_or_else(|e| e.into_inner());
    json!({"running": r.running.iter().map(job_dict).collect::<Vec<_>>(), "recent": r.recent.iter().map(job_dict).collect::<Vec<_>>(), "busy": r.running.is_some()})
}

/// 待機画面・health に出すぶんだけ。
pub fn running_note() -> Value {
    match running() {
        Some(j) => json!({"label": j.label, "pct": j.pct, "message": j.message}),
        None => Value::Null,
    }
}

pub async fn api_jobs() -> axum::response::Response {
    use axum::response::IntoResponse;
    axum::Json(jobs_dict()).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("DBVIEWER_LOCAL_DIR", dir.path());
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let rx = std::sync::Mutex::new(rx);
        let first = start("t", "一つめ", Box::new(move |p| {
            p(50, "途中", true);
            let _ = rx.lock().unwrap().recv();
            Ok(Outcome { summary: "済".into(), ok: true })
        })).expect("始まる");
        assert_eq!(busy_labels(), vec!["一つめ".to_string()]);
        let second = start("t", "二つめ", Box::new(|_| Ok(Outcome { summary: String::new(), ok: true })));
        assert_eq!(second.err().map(|j| j.label), Some("一つめ".to_string()));
        tx.send(()).unwrap();
        for _ in 0..100 {
            if busy_labels().is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let d = jobs_dict();
        assert_eq!(d["busy"], json!(false));
        assert_eq!(d["recent"][0]["id"], json!(first.id));
        assert_eq!(d["recent"][0]["state"], json!("done"));
        assert_eq!(d["recent"][0]["summary"], json!("済"));
        assert!(dir.path().join("cache").join("jobs.json").is_file());
        std::env::remove_var("DBVIEWER_LOCAL_DIR");
    }

    #[test]
    fn titles_like_python() {
        assert_eq!(step_title("表A を書き込み中"), "表A");
        assert_eq!(step_title("Access を読み取り中(cscript)"), "Access を読み取り中(cscript)");
        assert_eq!(step_title("本体ファイルを差し替え中"), "本体ファイル");
        assert_eq!(step_title("TSV を読み込み中"), "TSV");
    }
}
