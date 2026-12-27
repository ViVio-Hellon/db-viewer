//! 多重起動の守り。Python 版 `launch_guard.py` と**同じファイル・同じ書式**(どちらの版が書いたロックも互いに読める):
//!   `<ローカル領域>\runtime\main.lock`  … 待ち受けている本体(pid・port・url・token・起動時刻)
//!   `<ローカル領域>\runtime\app.lock`   … ブラウザ版とデスクトップ版を同時に動かさない OS の錠
//!   `<ローカル領域>\runtime\app_owner.json`

use crate::app_config::AppConfig;
use crate::procinfo;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const MODE: &str = "main";
pub const STARTING_PORT: u16 = 0;
pub const STARTING_WAIT_SEC: f64 = 20.0;
pub const OWNER_TOLERANCE_SEC: f64 = 2.0;
pub const UNRESPONSIVE_WAIT_SEC: f64 = 5.0;
pub const HEALTH_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LockInfo {
    pub app_id: String,
    pub mode: String,
    pub pid: u32,
    pub port: u16,
    pub url: String,
    pub started_at: f64,
    #[serde(default)]
    pub python: String,
    #[serde(default)]
    pub app_root: String,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub proc_started: f64,
}

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub struct Guard {
    pub conf: AppConfig,
}

#[derive(Debug)]
pub struct GuardResult {
    pub should_start: bool,
    pub url: String,
    pub reason: String,
    pub stale_version: String,
}

impl GuardResult {
    fn start(reason: &str) -> Self {
        GuardResult { should_start: true, url: String::new(), reason: reason.into(), stale_version: String::new() }
    }
    fn join(url: &str, reason: &str) -> Self {
        GuardResult { should_start: false, url: url.into(), reason: reason.into(), stale_version: String::new() }
    }
}

/// PID と起動時刻が両方合う = 書いた本人が生きている(確か)。
pub fn owner_verified(pid: u32, proc_started: f64) -> bool {
    if proc_started == 0.0 || pid == 0 {
        return false;
    }
    match procinfo::start_epoch(pid) {
        Some(t) => (t - proc_started).abs() <= OWNER_TOLERANCE_SEC,
        None => false,
    }
}

/// ロックを書いたプロセスがまだ居るか(Python `lock_owner_alive` と同じ判断)。
pub fn lock_owner_alive(pid: u32, proc_started: f64, written_at: f64) -> bool {
    if !procinfo::is_alive(pid) {
        return false;
    }
    if proc_started != 0.0 {
        return owner_verified(pid, proc_started);
    }
    if let Some(t) = procinfo::start_epoch(pid) {
        if written_at != 0.0 && t > written_at + OWNER_TOLERANCE_SEC {
            return false;
        }
    }
    true
}

/// `GET /api/health` を 127.0.0.1 へ(プロキシを通さない。標準の TCP だけ)。
pub fn probe_health(port: u16, timeout: Duration) -> Option<serde_json::Value> {
    if port == 0 {
        return None;
    }
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().ok()?;
    let mut s = TcpStream::connect_timeout(&addr, timeout).ok()?;
    s.set_read_timeout(Some(timeout)).ok()?;
    s.set_write_timeout(Some(timeout)).ok()?;
    s.write_all(format!("GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").as_bytes()).ok()?;
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    let body = text.split_once("\r\n\r\n")?.1;
    // chunked で返ってきても JSON の { から } までを拾う
    let start = body.find('{')?;
    let end = body.rfind('}')?;
    serde_json::from_str(&body[start..=end]).ok()
}

pub fn is_port_free(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

impl Guard {
    pub fn new(conf: AppConfig) -> Self {
        Guard { conf }
    }

    pub fn runtime(&self, name: &str) -> PathBuf {
        self.conf.local_dir("runtime").join(name)
    }

    pub fn lock_path(&self) -> PathBuf {
        self.runtime("main.lock")
    }

    fn info(&self, port: u16, token: &str) -> LockInfo {
        LockInfo {
            app_id: self.conf.app_id(),
            mode: MODE.into(),
            pid: std::process::id(),
            port,
            url: if port == 0 { String::new() } else { format!("http://{}:{port}/", self.conf.host()) },
            started_at: now(),
            python: std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default(),
            app_root: crate::app_config::app_root().display().to_string(),
            token: token.into(),
            proc_started: procinfo::own_start_epoch(),
        }
    }

    /// 割り込まれない形でロックを取る(作れたかどうかで決める)。取れたら true。
    pub fn try_acquire(&self) -> bool {
        let path = self.lock_path();
        if let Some(p) = path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                let text = crate::user_settings::to_python_json(&serde_json::to_value(self.info(STARTING_PORT, "")).unwrap());
                let _ = f.write_all(text.as_bytes());
                crate::logging::info("launch_guard", &format!("ロックを取りました: {} (pid={} 起動中)", path.display(), std::process::id()));
                true
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
            Err(e) => {
                crate::logging::warn("launch_guard", &format!("ロックを作れませんでした ({}): {e}", path.display()));
                true
            }
        }
    }

    pub fn write_lock(&self, port: u16, token: &str) -> LockInfo {
        let info = self.info(port, token);
        let path = self.lock_path();
        let text = crate::user_settings::to_python_json(&serde_json::to_value(&info).unwrap());
        let _ = std::fs::write(&path, text);
        crate::logging::info("launch_guard", &format!("ロックを書きました: {} (pid={} port={port})", path.display(), info.pid));
        info
    }

    pub fn read_lock(&self) -> Option<LockInfo> {
        let text = std::fs::read_to_string(self.lock_path()).ok()?;
        match serde_json::from_str::<LockInfo>(&text) {
            Ok(i) => Some(i),
            Err(e) => {
                crate::logging::warn("launch_guard", &format!("ロックを読めませんでした ({}): {e}", self.lock_path().display()));
                None
            }
        }
    }

    pub fn remove_lock(&self) {
        if std::fs::remove_file(self.lock_path()).is_ok() {
            crate::logging::info("launch_guard", &format!("ロックを消しました: {MODE}"));
        }
    }

    /// 自分のロックだけを消す(終わるとき)。
    pub fn release_own_lock(&self) {
        if let Some(i) = self.read_lock() {
            if i.pid == std::process::id() {
                self.remove_lock();
            }
        }
    }

    fn is_our_app(&self, health: &Option<serde_json::Value>) -> bool {
        match health {
            Some(h) => h.get("app_id").and_then(|v| v.as_str()) == Some(&self.conf.app_id()) && h.get("mode").and_then(|v| v.as_str()).unwrap_or(MODE) == MODE,
            None => false,
        }
    }

    /// すでに同じアプリが動いていないか(Python `check_existing` と同じ順序)。
    pub fn check_existing(&self) -> GuardResult {
        let Some(info) = self.read_lock() else { return GuardResult::start("ロックなし") };
        if !lock_owner_alive(info.pid, info.proc_started, info.started_at) {
            crate::logging::info("launch_guard", &format!("死んだロックを掃除します (pid={} は不在、または番号を使い回した別のプロセス)", info.pid));
            self.remove_lock();
            return GuardResult::start(&format!("ロックは残っていたがpid {} は書いた本人ではない", info.pid));
        }
        if info.port == STARTING_PORT {
            return self.wait_for_starting(&info);
        }
        let mut health = probe_health(info.port, HEALTH_TIMEOUT);
        if !self.is_our_app(&health) && owner_verified(info.pid, info.proc_started) {
            health = self.wait_answer(info.port);
            if !self.is_our_app(&health) {
                self.end_owner(&info);
                self.remove_lock();
                crate::logging::warn("launch_guard", &format!("前の DBビューア(pid={})が {UNRESPONSIVE_WAIT_SEC:.0}秒 応答しないので終わらせて起動し直します", info.pid));
                return GuardResult::start("前のプロセスが応答しないので終わらせました");
            }
        }
        if !self.is_our_app(&health) {
            crate::logging::info("launch_guard", &format!("pid={} は生きているが {MODE}:{} は自分ではない", info.pid, info.port));
            self.remove_lock();
            return GuardResult::start("ロックのプロセスは別物だった");
        }
        let running = health.as_ref().and_then(|h| h.get("version")).and_then(|v| v.as_str()).unwrap_or("").to_string();
        if !running.is_empty() && running != self.conf.version() {
            // 別の版: 終わらせてから立て直す(R1 以降で停止要求を足す。いまは合流して知らせる)
            let mut r = GuardResult::join(&info.url, &format!("別の版({running})が動いています"));
            r.stale_version = running;
            return r;
        }
        crate::logging::info("launch_guard", &format!("すでに起動しています: {MODE} (pid={} port={} 版={})", info.pid, info.port, if running.is_empty() { "(不明)" } else { &running }));
        GuardResult::join(&info.url, "同じアプリが起動中")
    }

    fn wait_answer(&self, port: u16) -> Option<serde_json::Value> {
        let deadline = Instant::now() + Duration::from_secs_f64(UNRESPONSIVE_WAIT_SEC);
        while Instant::now() < deadline {
            let h = probe_health(port, Duration::from_millis(500));
            if self.is_our_app(&h) {
                return h;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        None
    }

    fn end_owner(&self, info: &LockInfo) {
        if owner_verified(info.pid, info.proc_started) {
            crate::logging::warn("launch_guard", &format!("応答しない前の DBビューア(pid={})を終わらせます", info.pid));
            procinfo::terminate(info.pid);
        }
    }

    fn wait_for_starting(&self, info: &LockInfo) -> GuardResult {
        crate::logging::info("launch_guard", &format!("1つ目が起動中です (pid={})。ポートが決まるのを待ちます", info.pid));
        let deadline = Instant::now() + Duration::from_secs_f64(STARTING_WAIT_SEC);
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(300));
            let Some(now) = self.read_lock() else { return GuardResult::start("起動中だったロックが消えました") };
            if now.port != STARTING_PORT {
                crate::logging::info("launch_guard", &format!("1つ目が立ち上がりました。合流します: {}", now.url));
                return GuardResult::join(&now.url, "起動中だった1つ目に合流します");
            }
            if !lock_owner_alive(now.pid, now.proc_started, now.started_at) {
                self.remove_lock();
                return GuardResult::start("起動中のプロセスが居なくなりました");
            }
        }
        crate::logging::warn("launch_guard", &format!("1つ目が {STARTING_WAIT_SEC:.0}秒 で立ち上がりませんでした。掃除して起動します"));
        self.end_owner(info);
        self.remove_lock();
        GuardResult::start("起動中のまま応答がないので引き継ぎます")
    }

    pub fn pick_port(&self) -> Option<u16> {
        self.conf.port_candidates().into_iter().find(|p| is_port_free(*p))
    }

    /// ブラウザ版とデスクトップ版を同時に動かさない OS の錠。取れたら握ったままのファイルを返す。
    pub fn hold_app_lock(&self, kind: &str) -> Result<Option<File>, String> {
        let path = self.runtime("app.lock");
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        let f = match OpenOptions::new().create(true).append(true).read(true).open(&path) {
            Ok(f) => f,
            Err(e) => {
                crate::logging::warn("launch_guard", &format!("同時起動の錠を作れませんでした ({}): {e}", path.display()));
                return Ok(None);
            }
        };
        match f.try_lock() {
            Ok(()) => {
                let owner = serde_json::json!({"kind": kind, "pid": std::process::id(), "started_at": now(),
                    "proc_started": procinfo::own_start_epoch(), "app_root": crate::app_config::app_root().display().to_string(), "runtime": "rust"});
                let _ = std::fs::write(self.runtime("app_owner.json"), owner.to_string());
                let label = if kind == "desktop" { "デスクトップ版" } else { "ブラウザ版" };
                crate::logging::info("launch_guard", &format!("同時起動の錠を取りました: {} ({label})", path.display()));
                Ok(Some(f))
            }
            Err(_) => Err(self.other_running_message(kind)),
        }
    }

    fn other_running_message(&self, kind: &str) -> String {
        let owner: serde_json::Value = std::fs::read_to_string(self.runtime("app_owner.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let other = owner.get("kind").and_then(|v| v.as_str()).unwrap_or(if kind == "browser" { "desktop" } else { "browser" });
        let since = owner.get("started_at").and_then(|v| v.as_f64()).map(|t| {
            let dt = chrono::DateTime::from_timestamp(t as i64, 0).map(|d| d.with_timezone(&chrono::Local).format("%H:%M").to_string()).unwrap_or_default();
            format!("({dt} から)")
        }).unwrap_or_default();
        let (other_l, me_l) = if other == "desktop" { ("デスクトップ版", "ブラウザ版") } else { ("ブラウザ版", "デスクトップ版") };
        format!("DBビューアの{other_l}がもう動いています{since}。{me_l}とは同時に使えないので、開くのをやめました。")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard() -> (tempfile::TempDir, Guard) {
        let d = tempfile::tempdir().unwrap();
        std::env::set_var("DBVIEWER_LOCAL_DIR", d.path());
        let conf = AppConfig::load_from(&d.path().join("none.json"));
        (d, Guard::new(conf))
    }

    #[test]
    fn python_lock_file_is_readable() {
        let (_d, g) = guard();
        std::fs::create_dir_all(g.lock_path().parent().unwrap()).unwrap();
        std::fs::write(g.lock_path(), r#"{"app_id": "nlm.db-viewer", "mode": "main", "pid": 1, "port": 8790, "url": "http://127.0.0.1:8790/", "started_at": 1.5, "python": "C:\\py.exe", "app_root": "C:\\x", "token": "t"}"#).unwrap();
        let i = g.read_lock().unwrap();
        assert_eq!((i.pid, i.port, i.proc_started), (1, 8790, 0.0));
    }

    #[test]
    fn reused_pid_lock_is_cleaned() {
        let (_d, g) = guard();
        assert!(g.try_acquire());
        assert!(!g.try_acquire());
        // 自分の PID だが起動時刻が違う = 使い回された番号
        let mut i = g.read_lock().unwrap();
        i.port = 1;
        i.proc_started -= 3600.0;
        std::fs::write(g.lock_path(), serde_json::to_string(&i).unwrap()).unwrap();
        let r = g.check_existing();
        assert!(r.should_start, "{r:?}");
        assert!(g.read_lock().is_none());
    }

    #[test]
    fn legacy_lock_written_before_process_started_is_not_owner() {
        // 起動時刻なしの古いロック: ロックを書いた時刻より後に起動したプロセスは本人ではない
        assert!(!lock_owner_alive(std::process::id(), 0.0, 1.0));
    }
}
