//! 連携契約 v1(ランチャー ⇔ 業務ツール)の、ツール側の仕組み。見本(all-lines-graph-analysis の
//! `core/src/control.rs`)と同じ形。
//!
//! ```text
//! 動いている exe(デスクトップ版・ブラウザ版のどちらか1つ)
//!   runtime\state.json      pid・起動時刻・モード・URL・状態(starting / ready / busy)を書く
//!   runtime\stop_request.json を 0.3 秒ごとに見る → runtime\stop_reply.json に 0 / 3 を書く
//!   画面からの知らせ(/api/alive): 画面ごとの「保存していない変更」・表か裏か・閉じた
//!
//! 別に起こした exe
//!   --status   state.json と同時起動の錠の持ち主と pid(起動時刻つき)で答える
//!   --stop     stop_request.json を置いて答えを待つ(--force は答えが無ければ pid を落とす)
//! ```
//!
//! - デスクトップ版はポートを開かないので、停止の頼みは HTTP ではなくファイルで受ける
//!   (この端末の利用者のフォルダの中だけ。外からは頼めない)。両モードで同じ通り道
//! - 標準出力には通知だけを書き、書けなくても止まらない(`println!` は使わない)
//! - 見回りの間隔が大きく空いたらスリープとみなし、そのぶんを無操作の時間に数えない
//! - ブラウザ版の「画面が閉じたら終わる」は `idle.rs`(前からの見張り)が受け持つ。ここは止めてよいかの判断を出す
//! - Python 版(R10 まで残す)が動いているときは、同時起動の錠の持ち主から分かる。止めるのは Python 版の stop.bat

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use serde_json::{json, Map, Value};

use crate::app_config::AppConfig;

pub const PROTOCOL: i64 = 1;
/// 表の画面の合図がこれだけ途切れたら、その画面は無いとみなす(idle.rs と同じ)
const FRONT_LAPSE: Duration = Duration::from_secs(180);
/// 裏の画面(ブラウザが休ませたタブ)は 12 時間まで待つ
const BACK_LAPSE: Duration = Duration::from_secs(12 * 3600);
/// 見回りの間がこれより空いたらスリープとみなす
const SLEEP_GAP: Duration = Duration::from_secs(10);
/// デスクトップ版: 画面から知らせが来なくても、これだけ経てば ready を出す
const DESKTOP_READY_FALLBACK: Duration = Duration::from_secs(20);

static CONF: OnceLock<AppConfig> = OnceLock::new();

fn conf() -> &'static AppConfig {
    CONF.get_or_init(AppConfig::load)
}

fn app_id() -> String {
    conf().app_id()
}

fn version() -> String {
    conf().version()
}

// ----------------------------------------------------------------------
// 標準出力(通知・--status・--stop の答え)。書けなくても止まらない
// ----------------------------------------------------------------------
pub fn out_line(text: &str) {
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let _ = lock.write_all(text.as_bytes());
    let _ = lock.write_all(b"\n");
    let _ = lock.flush();
}

static LAUNCHER: AtomicBool = AtomicBool::new(false);

/// --launcher-protocol 1 で起こされたか(ブラウザ・エラーの窓を自分で出さない)
pub fn launcher() -> bool {
    LAUNCHER.load(Ordering::SeqCst)
}

pub fn set_launcher(on: bool) {
    LAUNCHER.store(on, Ordering::SeqCst);
}

/// 引数から --launcher-protocol 1 を読む
pub fn launcher_arg(args: &[String]) -> bool {
    args.iter().position(|a| a == "--launcher-protocol").and_then(|i| args.get(i + 1)).map(|v| v == "1").unwrap_or(false)
}

/// ランチャーへの通知(JSON Lines)。ランチャー管理下のときだけ書く
pub fn emit(event: &str, mode: &str, pid: u32, extra: Value) {
    if !launcher() {
        return;
    }
    let mut m = Map::new();
    m.insert("protocol".into(), json!(PROTOCOL));
    m.insert("event".into(), json!(event));
    m.insert("app_id".into(), json!(app_id()));
    m.insert("mode".into(), json!(mode));
    m.insert("pid".into(), json!(pid));
    m.insert("version".into(), json!(version()));
    if let Value::Object(x) = extra {
        for (k, v) in x {
            m.insert(k, v);
        }
    }
    out_line(&serde_json::to_string(&Value::Object(m)).unwrap_or_default());
}

pub fn emit_error(mode: &str, code: &str, message: &str) {
    emit("error", mode, std::process::id(), json!({"code": code, "message": message}));
}

// ----------------------------------------------------------------------
// 置き場所(いまのローカル領域の runtime。main.lock・app.lock と同じ所)
// ----------------------------------------------------------------------
fn runtime_dir() -> PathBuf {
    let d = conf().local_dir("runtime");
    let _ = std::fs::create_dir_all(&d);
    d
}

pub fn state_file() -> PathBuf {
    runtime_dir().join("state.json")
}
fn request_file() -> PathBuf {
    runtime_dir().join("stop_request.json")
}
fn reply_file() -> PathBuf {
    runtime_dir().join("stop_reply.json")
}
fn owner_file() -> PathBuf {
    runtime_dir().join("app_owner.json")
}

fn write_json(path: &PathBuf, v: &Value) {
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, serde_json::to_vec(v).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

fn read_json(path: &PathBuf) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn random_id() -> String {
    let mut b = [0u8; 12];
    let _ = getrandom::getrandom(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

// ----------------------------------------------------------------------
// プロセス(pid は起動時刻と組で確かめる)
// ----------------------------------------------------------------------
pub mod process {
    /// 起動時刻(OS の値そのまま)。動いていなければ None
    #[cfg(windows)]
    pub fn started(pid: u32) -> Option<u64> {
        use std::ffi::c_void;
        #[link(name = "kernel32")]
        extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
            fn GetProcessTimes(h: *mut c_void, c: *mut u64, e: *mut u64, k: *mut u64, u: *mut u64) -> i32;
            fn GetExitCodeProcess(h: *mut c_void, code: *mut u32) -> i32;
            fn CloseHandle(h: *mut c_void) -> i32;
        }
        unsafe {
            let h = OpenProcess(0x1000, 0, pid); // PROCESS_QUERY_LIMITED_INFORMATION
            if h.is_null() {
                return None;
            }
            let (mut c, mut e, mut k, mut u, mut code) = (0u64, 0u64, 0u64, 0u64, 0u32);
            let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0;
            let alive = GetExitCodeProcess(h, &mut code) != 0 && code == 259; // STILL_ACTIVE
            CloseHandle(h);
            if ok && alive { Some(c) } else { None }
        }
    }

    #[cfg(not(windows))]
    pub fn started(pid: u32) -> Option<u64> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let rest = stat.rsplit_once(')')?.1;
        let fields: Vec<&str> = rest.split_whitespace().collect();
        if fields.first() == Some(&"Z") {
            return None; // 終わったが親が片付けていない
        }
        fields.get(19)?.parse().ok()
    }

    /// 確かめた pid を落とす(--stop --force)
    #[cfg(windows)]
    pub fn kill(pid: u32) -> bool {
        use std::ffi::c_void;
        #[link(name = "kernel32")]
        extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
            fn TerminateProcess(h: *mut c_void, code: u32) -> i32;
            fn CloseHandle(h: *mut c_void) -> i32;
        }
        unsafe {
            let h = OpenProcess(0x0001, 0, pid); // PROCESS_TERMINATE
            if h.is_null() {
                return false;
            }
            let ok = TerminateProcess(h, 1) != 0;
            CloseHandle(h);
            ok
        }
    }

    #[cfg(not(windows))]
    pub fn kill(pid: u32) -> bool {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        unsafe { kill(pid as i32, 9) == 0 }
    }
}

// ----------------------------------------------------------------------
// 動いている側
// ----------------------------------------------------------------------
struct Page {
    last_seen: SystemTime,
    dirty: bool,
    closed: bool,
    hidden: bool,
}

struct Live {
    mode: String,
    url: String,
    nonce: String,
    started: u64,
    ready: bool,
    started_at: SystemTime,
    pages: HashMap<String, Page>,
    test_busy: bool,
    stopping: bool,
    last_written: String,
}

static LIVE: OnceLock<Mutex<Live>> = OnceLock::new();
static INFLIGHT: AtomicUsize = AtomicUsize::new(0);
type ExitHook = Box<dyn Fn() + Send + Sync>;
static EXIT_HOOK: OnceLock<Mutex<Option<ExitHook>>> = OnceLock::new();

fn live() -> Option<std::sync::MutexGuard<'static, Live>> {
    LIVE.get().map(|m| m.lock().unwrap_or_else(|e| e.into_inner()))
}

/// 止めてはいけない処理の間だけ持つ
pub struct Busy;
impl Busy {
    pub fn start() -> Busy {
        INFLIGHT.fetch_add(1, Ordering::SeqCst);
        Busy
    }
}
impl Drop for Busy {
    fn drop(&mut self) {
        INFLIGHT.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 終わり方(窓を閉じる・待ち受けを止める)を登録する
pub fn set_exit_hook(f: impl Fn() + Send + Sync + 'static) {
    let cell = EXIT_HOOK.get_or_init(|| Mutex::new(None));
    *cell.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(f));
}

fn run_exit_hook() {
    if let Some(cell) = EXIT_HOOK.get() {
        if let Some(f) = cell.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            f();
            return;
        }
    }
    std::process::exit(0);
}

/// 試験のときだけ処理中にする(LAUNCHER_CONTRACT_TEST_BUSY=1 と --launcher-protocol 1 の両方)
fn test_busy_wanted() -> bool {
    launcher() && std::env::var("LAUNCHER_CONTRACT_TEST_BUSY").map(|v| v.trim() == "1").unwrap_or(false)
}

/// 起動を始めた(同時起動の錠を握ったあと)。見回りを始める
pub fn begin(mode: &str) {
    let pid = std::process::id();
    let test_busy = test_busy_wanted();
    let l = Live {
        mode: mode.into(),
        url: String::new(),
        nonce: random_id(),
        started: process::started(pid).unwrap_or(0),
        ready: false,
        started_at: SystemTime::now(),
        pages: HashMap::new(),
        test_busy,
        stopping: false,
        last_written: String::new(),
    };
    if LIVE.set(Mutex::new(l)).is_err() {
        return;
    }
    let _ = std::fs::remove_file(request_file());
    let _ = std::fs::remove_file(reply_file());
    if test_busy {
        crate::logging::info("連携", "試験のため、起動直後から処理中として振る舞います(LAUNCHER_CONTRACT_TEST_BUSY)");
    }
    write_state();
    std::thread::Builder::new().name("contract-watch".into()).spawn(watch).ok();
}

/// ブラウザ版: 待ち受けを始めて準備ができた → ready
pub fn ready_browser(url: &str) {
    if let Some(mut l) = live() {
        l.url = url.into();
        l.ready = true;
    }
    write_state();
    emit("ready", "browser", std::process::id(), json!({"url": url, "reused": false}));
}

fn ready_desktop_once() {
    let fire = match live() {
        Some(mut l) if !l.ready && l.mode == "desktop" => {
            l.ready = true;
            true
        }
        _ => false,
    };
    if fire {
        write_state();
        emit("ready", "desktop", std::process::id(), json!({"reused": false}));
    }
}

/// 画面からの知らせ(/api/alive)。`visible` は Some(false) = 裏・Some(true) = 表・None = 前のまま
pub fn client_report(page: &str, dirty: Option<bool>, visible: Option<bool>, closed: bool) {
    if page.is_empty() {
        return;
    }
    let desktop = {
        let Some(mut l) = live() else { return };
        let old = l.pages.get(page);
        let p = Page {
            last_seen: SystemTime::now(),
            dirty: dirty.unwrap_or_else(|| old.map_or(false, |o| o.dirty)),
            closed,
            hidden: visible.map(|v| !v).unwrap_or_else(|| old.map_or(false, |o| o.hidden)),
        };
        l.pages.insert(page.into(), p);
        l.mode == "desktop"
    };
    if desktop && !closed {
        ready_desktop_once();
    }
    write_state();
}

fn age(now: SystemTime, then: SystemTime) -> Duration {
    now.duration_since(then).unwrap_or_default()
}

fn page_alive(p: &Page, now: SystemTime) -> bool {
    !p.closed && age(now, p.last_seen) < if p.hidden { BACK_LAPSE } else { FRONT_LAPSE }
}

/// (止めてよいか, 理由)。分からないときも止めてよくない
fn assess(l: &Live, now: SystemTime) -> (bool, String) {
    if l.test_busy {
        return (false, "処理中です(契約確認の試験)。終わってから止めてください。".into());
    }
    let running = crate::jobs::busy_labels_if_loaded();
    if !running.is_empty() {
        return (false, format!("処理中です({})。終わってから止めてください。", running.join("・")));
    }
    if INFLIGHT.load(Ordering::SeqCst) > 0 {
        return (false, "処理中です(書き出し・読み込み)。終わってから止めてください。".into());
    }
    let live_pages: Vec<&Page> = l.pages.values().filter(|p| page_alive(p, now)).collect();
    if live_pages.iter().any(|p| p.dirty) {
        return (false, "保存していない変更があります。画面で保存するか、変更を捨ててから止めてください。".into());
    }
    if l.mode == "desktop" && live_pages.is_empty() {
        return (false, "画面が答えないため、保存していない変更があるか分かりません。窓を確かめてください。".into());
    }
    (true, String::new())
}

fn busy_now(l: &Live, now: SystemTime) -> bool {
    if l.test_busy || INFLIGHT.load(Ordering::SeqCst) > 0 || !crate::jobs::busy_labels_if_loaded().is_empty() {
        return true;
    }
    l.pages.values().any(|p| p.dirty && page_alive(p, now))
}

/// 処理中か、保存していない変更があるか(自動終了・× の確かめ・/api/shutdown で使う)
pub fn busy() -> bool {
    match live() {
        Some(l) => busy_now(&l, SystemTime::now()),
        None => !crate::jobs::busy_labels_if_loaded().is_empty(),
    }
}

/// 保存していない変更のある画面があるか
pub fn unsaved() -> bool {
    let now = SystemTime::now();
    live().map_or(false, |l| l.pages.values().any(|p| p.dirty && page_alive(p, now)))
}

/// 試験の「処理中」(LAUNCHER_CONTRACT_TEST_BUSY)か
pub fn test_busy() -> bool {
    live().map_or(false, |l| l.test_busy)
}

fn write_state() {
    let Some(mut l) = live() else { return };
    let now = SystemTime::now();
    let state = if !l.ready { "starting" } else if busy_now(&l, now) { "busy" } else { "ready" };
    let v = json!({
        "app_id": app_id(), "pid": std::process::id(), "started": l.started, "mode": l.mode,
        "url": l.url, "state": state, "nonce": l.nonce, "version": version(), "runtime": "rust",
    });
    let text = v.to_string();
    if text != l.last_written {
        write_json(&state_file(), &v);
        l.last_written = text;
    }
}

/// 終わるときに状態を片付ける(この exe が書いたものだけ)
pub fn finish() {
    if let Some(v) = read_json(&state_file()) {
        if v["pid"].as_u64() == Some(std::process::id() as u64) {
            let _ = std::fs::remove_file(state_file());
        }
    }
}

fn watch() {
    let mut last_tick = SystemTime::now();
    loop {
        std::thread::sleep(Duration::from_millis(300));
        let now = SystemTime::now();
        let gap = age(now, last_tick);
        last_tick = now;
        let fallback = {
            let Some(mut l) = live() else { return };
            if l.stopping {
                continue;
            }
            if gap > SLEEP_GAP {
                // スリープから戻った: 眠っていた時間を無操作に数えない
                for p in l.pages.values_mut() {
                    p.last_seen += gap;
                }
                crate::logging::info("連携", &format!("スリープから戻ったとみなしました({} 秒)", gap.as_secs()));
            }
            l.mode == "desktop" && !l.ready && age(now, l.started_at) > DESKTOP_READY_FALLBACK
        };
        if fallback {
            ready_desktop_once();
        }
        handle_request();
        write_state();
    }
}

fn handle_request() {
    let Some(req) = read_json(&request_file()) else { return };
    let _ = std::fs::remove_file(request_file());
    let id = req["id"].as_str().unwrap_or("").to_string();
    let force = req["force"].as_bool().unwrap_or(false);
    let (ok, nonce_ok, why) = {
        let Some(l) = live() else { return };
        let (ok, why) = assess(&l, SystemTime::now());
        (ok, req["nonce"].as_str() == Some(l.nonce.as_str()), why)
    };
    if !nonce_ok {
        write_json(&reply_file(), &json!({"id": id, "code": 1, "message": "停止の頼みが、いま動いている版のものではありません。"}));
        return;
    }
    if force || ok {
        let msg = if force { "強制終了の頼みを受けて終わります" } else { "停止の頼みを受けて終わります" };
        crate::logging::info("連携", msg);
        crate::trace::event("app.stop", msg, if force && !ok { "WARN" } else { "INFO" }, Some(json!({"force": force, "by": "--stop"})), &[]);
        write_json(&reply_file(), &json!({"id": id, "code": 0, "message": "終了します。"}));
        if let Some(mut l) = live() {
            l.stopping = true;
        }
        finish();
        if force {
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_secs(5));
                std::process::exit(0);
            });
        }
        run_exit_hook();
    } else {
        crate::logging::info("連携", &format!("停止の頼みを断りました: {why}"));
        write_json(&reply_file(), &json!({"id": id, "code": 3, "message": why}));
    }
}

// ----------------------------------------------------------------------
// 別に起こした exe の側(--status / --stop / 2つ目の起動)
// ----------------------------------------------------------------------
#[derive(Debug, Clone)]
pub struct Seen {
    /// stopped / starting / ready / busy
    pub state: String,
    pub mode: Option<String>,
    pub pid: Option<u32>,
    pub url: String,
    /// Python 版(R10 まで残す)が動いている
    pub python: bool,
    nonce: String,
}

/// 同時起動の錠の持ち主(app_owner.json)。持ち主が生きていれば (pid, kind, runtime)
fn owner() -> Option<(u32, String, String)> {
    let v = read_json(&owner_file())?;
    let pid = v["pid"].as_u64()? as u32;
    let started = v["proc_started"].as_f64().unwrap_or(0.0);
    if !crate::launch_guard::owner_verified(pid, started) {
        return None;
    }
    Some((pid, v["kind"].as_str().unwrap_or("").to_string(), v["runtime"].as_str().unwrap_or("python").to_string()))
}

/// いま動いているもの(state.json・錠の持ち主・pid と起動時刻で確かめる)
pub fn seen() -> Seen {
    let stopped = Seen { state: "stopped".into(), mode: None, pid: None, url: String::new(), python: false, nonce: String::new() };
    let file = read_json(&state_file());
    let valid = file.as_ref().and_then(|v| {
        let pid = v["pid"].as_u64()? as u32;
        let started = v["started"].as_u64()?;
        (process::started(pid) == Some(started)).then_some((pid, v))
    });
    if let Some((pid, v)) = valid {
        return Seen {
            state: v["state"].as_str().unwrap_or("starting").into(),
            mode: v["mode"].as_str().map(str::to_string),
            pid: Some(pid),
            url: v["url"].as_str().unwrap_or("").into(),
            python: false,
            nonce: v["nonce"].as_str().unwrap_or("").into(),
        };
    }
    if file.is_some() {
        // 前に落ちた残り。確かめて片付ける
        let _ = std::fs::remove_file(state_file());
        crate::logging::info("連携", "前の起動の状態ファイルが残っていたので片付けました(異常終了の後始末)");
    }
    match owner() {
        Some((pid, kind, runtime)) if runtime == "python" => {
            let url = if kind == "browser" { python_url() } else { String::new() };
            Seen { state: "ready".into(), mode: Some(kind), pid: Some(pid), url, python: true, ..stopped }
        }
        // Rust 版が錠を握ったが、まだ state.json を書いていない(起動の途中)
        Some((pid, kind, _)) => Seen { state: "starting".into(), mode: Some(kind), pid: Some(pid), ..stopped },
        None => stopped,
    }
}

/// Python 版のブラウザ版の URL(main.lock から。合言葉は付けない)
fn python_url() -> String {
    read_json(&runtime_dir().join("main.lock")).and_then(|v| v["url"].as_str().map(str::to_string)).unwrap_or_default()
}

/// 準備ができるまで待つ(2つ目の起動・--stop)
pub fn wait_ready(limit: Duration) -> Seen {
    let end = SystemTime::now() + limit;
    loop {
        let s = seen();
        if s.state != "starting" || SystemTime::now() > end {
            return s;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

pub fn mode_label(mode: Option<&str>) -> &'static str {
    match mode {
        Some("browser") => "ブラウザ版",
        Some("desktop") => "デスクトップ版",
        _ => "",
    }
}

/// --status。(標準出力の1行, 終了コード)
pub fn status(text: bool) -> (String, i32) {
    let s = seen();
    let label = mode_label(s.mode.as_deref());
    let browser = s.mode.as_deref() == Some("browser");
    let (message, code) = match s.state.as_str() {
        _ if s.python => (format!("Python 版の{label}が動いています{}", if browser && !s.url.is_empty() { format!("({})", s.url) } else { String::new() }), 0),
        "ready" if browser => (format!("ブラウザ版が使えます({})", s.url), 0),
        "ready" => (format!("{label}が使えます"), 0),
        "busy" if browser => (format!("ブラウザ版が使えます(処理中か、保存していない変更があります)({})", s.url), 0),
        "busy" => (format!("{label}が使えます(処理中か、保存していない変更があります)"), 0),
        "starting" => (format!("{}準備中です", if label.is_empty() { String::new() } else { format!("{label}の") }), 2),
        _ => ("動いていません".to_string(), 1),
    };
    if text {
        return (message, code);
    }
    let mut m = Map::new();
    m.insert("protocol".into(), json!(PROTOCOL));
    m.insert("app_id".into(), json!(app_id()));
    m.insert("state".into(), json!(s.state));
    m.insert("mode".into(), json!(s.mode));
    m.insert("pid".into(), json!(s.pid));
    if browser && !s.url.is_empty() {
        m.insert("url".into(), json!(s.url));
    }
    m.insert("message".into(), json!(message));
    (serde_json::to_string(&Value::Object(m)).unwrap_or_default(), code)
}

fn wait_gone(pid: u32, started: Option<u64>, limit: Duration) -> bool {
    let end = SystemTime::now() + limit;
    while SystemTime::now() < end {
        let now = process::started(pid);
        if now.is_none() || (started.is_some() && now != started) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    false
}

/// --stop。(標準出力の1行, 終了コード 0 / 3 / 1)
pub fn stop(force: bool) -> (String, i32) {
    let s = wait_ready(Duration::from_secs(if force { 3 } else { 10 }));
    if s.state == "stopped" {
        return ("動いていません(止める必要はありません)。".into(), 0);
    }
    if s.python {
        return (format!("Python 版の{}が動いています。Python 版の stop.bat で止めてください。", mode_label(s.mode.as_deref())), 1);
    }
    let Some(pid) = s.pid else {
        return ("起動の途中で、止める相手を確かめられませんでした。少し待ってからもう一度止めてください。".into(), 1);
    };
    let started = process::started(pid);
    let label = mode_label(s.mode.as_deref());
    let id = random_id();
    let _ = std::fs::remove_file(reply_file());
    write_json(&request_file(), &json!({"id": id, "force": force, "nonce": s.nonce, "by": std::process::id()}));
    let end = SystemTime::now() + Duration::from_secs(if force { 5 } else { 10 });
    let mut reply = None;
    while SystemTime::now() < end {
        if let Some(r) = read_json(&reply_file()) {
            if r["id"].as_str() == Some(id.as_str()) {
                let _ = std::fs::remove_file(reply_file());
                reply = Some(r);
                break;
            }
        }
        if process::started(pid).is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = std::fs::remove_file(request_file());
    match reply.as_ref().and_then(|r| r["code"].as_i64()) {
        Some(3) => (reply.unwrap()["message"].as_str().unwrap_or("処理中のため止めませんでした。").to_string(), 3),
        Some(0) | None => {
            if wait_gone(pid, started, Duration::from_secs(20)) {
                crate::logging::info("連携", &format!("{label}を止めました(pid {pid}{})", if force { "・強制" } else { "" }));
                return (format!("{label}を終了しました。"), 0);
            }
            if force && process::kill(pid) && wait_gone(pid, started, Duration::from_secs(10)) {
                crate::logging::warn("連携", &format!("{label}が答えないので落としました(pid {pid})"));
                return (format!("{label}が答えないので強制終了しました。"), 0);
            }
            if reply.is_some() {
                (format!("{label}は終了の手続きをしましたが、まだ動いています。"), 1)
            } else {
                (format!("{label}が答えません(固まっているかもしれません)。強制終了するときは --stop --force で止めてください。"), 1)
            }
        }
        Some(_) => (reply.unwrap()["message"].as_str().unwrap_or("止められませんでした。").to_string(), 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(age_s: u64, hidden: bool, dirty: bool) -> Page {
        Page { last_seen: SystemTime::now() - Duration::from_secs(age_s), dirty, closed: false, hidden }
    }

    #[test]
    fn front_page_lapses_in_3_minutes_back_page_waits_12_hours() {
        let now = SystemTime::now();
        assert!(page_alive(&page(170, false, false), now));
        assert!(!page_alive(&page(190, false, false), now));
        assert!(page_alive(&page(190, true, false), now));
        assert!(page_alive(&page(11 * 3600, true, false), now));
        assert!(!page_alive(&page(12 * 3600 + 5, true, false), now));
    }

    #[test]
    fn dirty_page_refuses_stop_only_while_alive() {
        let mut l = Live { mode: "browser".into(), url: String::new(), nonce: String::new(), started: 0, ready: true, started_at: SystemTime::now(),
                           pages: HashMap::new(), test_busy: false, stopping: false, last_written: String::new() };
        assert!(assess(&l, SystemTime::now()).0);
        l.pages.insert("a".into(), page(10, true, true));
        let (ok, why) = assess(&l, SystemTime::now());
        assert!(!ok && why.contains("保存していない"));
        l.pages.insert("a".into(), page(13 * 3600, true, true));
        assert!(assess(&l, SystemTime::now()).0, "12 時間を過ぎた裏の画面は数えない");
        l.test_busy = true;
        assert!(!assess(&l, SystemTime::now()).0);
        l.test_busy = false;
        l.mode = "desktop".into();
        assert!(!assess(&l, SystemTime::now()).0, "デスクトップ版で画面が答えないときは止めない");
    }

    #[test]
    fn launcher_arg_needs_1() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(launcher_arg(&a(&["--browser", "--launcher-protocol", "1"])));
        assert!(!launcher_arg(&a(&["--launcher-protocol", "2"])));
        assert!(!launcher_arg(&a(&["--launcher-protocol"])));
    }
}
