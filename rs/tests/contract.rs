//! 連携契約 v1 の試験(Rust 版。tests/test_contract.py を Python 無しで流せるように移したもの)
//!
//! ブラウザ版を `--launcher-protocol 1` で起こし、ready の形・URL と /api/health・ポート 0・--status・--stop・
//! 処理中(LAUNCHER_CONTRACT_TEST_BUSY)・保存していない変更(表・裏)・2 つ目の起動・標準出力を閉じても動く・
//! 閉じた知らせ・プレビューの窓・--port の逃げ道が無いこと、を確かめる。データは一時フォルダの写し。

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_dbviewer"))
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

struct Env {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    vars: Vec<(String, String)>,
    kids: Vec<Child>,
}

impl Env {
    fn new() -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        std::fs::write(dir.join("user_config.json"), "{}").unwrap();
        let d = |n: &str| dir.join(n).display().to_string();
        let vars = vec![
            ("DBVIEWER_CONFIG_PATH".into(), d("user_config.json")),
            ("DBVIEWER_LOG_DIR".into(), d("logs")),
            ("DBVIEWER_LOCAL_DIR".into(), d("local")),
            ("DBVIEWER_DISTRIBUTION_DIR".into(), d("dist")),
            ("DBVIEWER_APP_ROOT".into(), root().display().to_string()),
            ("DBVIEWER_QUIET".into(), "1".into()),
        ];
        Env { _tmp: tmp, dir, vars, kids: vec![] }
    }

    fn cmd(&self, args: &[&str], extra: &[(&str, &str)]) -> Command {
        let mut c = Command::new(bin());
        c.args(args).current_dir(root());
        for (k, _) in std::env::vars() {
            if k.starts_with("DBVIEWER_") || k.starts_with("LAUNCHER_CONTRACT") {
                c.env_remove(k);
            }
        }
        for (k, v) in &self.vars {
            c.env(k, v);
        }
        for (k, v) in extra {
            c.env(k, v);
        }
        c
    }

    /// 起こして、標準出力の 1 行目(通知)を読む
    fn launch(&mut self, args: &[&str], extra: &[(&str, &str)]) -> (u32, Value, BufReader<std::process::ChildStdout>) {
        let mut child = self.cmd(args, extra).stdout(Stdio::piped()).stderr(Stdio::null()).stdin(Stdio::null()).spawn().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        let pid = child.id();
        self.kids.push(child);
        (pid, serde_json::from_str(line.trim()).unwrap_or(Value::Null), out)
    }

    fn ready(&mut self, extra: &[(&str, &str)]) -> (u32, Value) {
        let (pid, ev, out) = self.launch(&["--browser", "--launcher-protocol", "1"], extra);
        // 残りも読み捨てる(パイプが詰まらないように)
        std::thread::spawn(move || {
            let mut sink = Vec::new();
            let mut o = out;
            let _ = o.read_to_end(&mut sink);
        });
        (pid, ev)
    }

    fn run(&self, args: &[&str]) -> (i32, String) {
        let o = self.cmd(args, &[]).output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).trim().to_string())
    }

    fn state(&self) -> String {
        let (_, out) = self.run(&["--status"]);
        serde_json::from_str::<Value>(&out).unwrap()["state"].as_str().unwrap_or("").to_string()
    }

    fn wait_exit(&mut self, pid: u32, limit: Duration) -> Option<i32> {
        let end = Instant::now() + limit;
        let i = self.kids.iter().position(|c| c.id() == pid)?;
        while Instant::now() < end {
            if let Ok(Some(st)) = self.kids[i].try_wait() {
                return st.code();
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        None
    }

    fn alive(&mut self, pid: u32) -> bool {
        self.kids.iter_mut().find(|c| c.id() == pid).map_or(false, |c| matches!(c.try_wait(), Ok(None)))
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        if self.kids.iter_mut().any(|c| matches!(c.try_wait(), Ok(None))) {
            let _ = self.run(&["--stop", "--force"]);
        }
        for c in &mut self.kids {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// 127.0.0.1 への小さな HTTP(プロキシを通さない)
fn http(url: &str, method: &str, body: Option<&Value>) -> (u16, Value) {
    let rest = url.strip_prefix("http://").unwrap();
    let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/".into()));
    let mut s = TcpStream::connect(host).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let data = body.map(|b| b.to_string()).unwrap_or_default();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",
        data.len()
    );
    s.write_all(req.as_bytes()).unwrap();
    let mut raw = Vec::new();
    let _ = s.read_to_end(&mut raw);
    let text = String::from_utf8_lossy(&raw).to_string();
    let status = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let body = text.split_once("\r\n\r\n").map(|x| x.1).unwrap_or("");
    // chunked のときは中の JSON だけを拾う
    let json_text = body.find('{').map(|i| &body[i..body.rfind('}').map(|j| j + 1).unwrap_or(body.len())]).unwrap_or("");
    (status, serde_json::from_str(json_text).unwrap_or(Value::Null))
}

fn alive_post(url: &str, body: Value) {
    let (st, _) = http(&format!("{url}api/alive"), "POST", Some(&body));
    assert_eq!(st, 200);
}

#[test]
fn ready_url_health_status_and_stop() {
    let mut e = Env::new();
    let (pid, ev) = e.ready(&[]);
    assert_eq!((ev["protocol"].clone(), ev["event"].clone(), ev["app_id"].clone(), ev["mode"].clone()),
               (json!(1), json!("ready"), json!("nlm.db-viewer"), json!("browser")));
    assert_eq!(ev["pid"], json!(pid));
    assert_eq!(ev["reused"], json!(false));
    assert!(ev["version"].as_str().map_or(false, |v| !v.is_empty()));
    let url = ev["url"].as_str().unwrap().to_string();
    let re = regex::Regex::new(r"^http://127\.0\.0\.1:\d+/$").unwrap();
    assert!(re.is_match(&url), "url は入口だけ: {url}");
    let conf: Value = serde_json::from_str(&std::fs::read_to_string(root().join("config/app.json")).unwrap()).unwrap();
    let port: u64 = url.rsplit(':').next().unwrap().trim_end_matches('/').parse().unwrap();
    assert_ne!(json!(port), conf["server"]["roles"]["main"]["port"], "設定のポート番号を使っている");
    let (st, h) = http(&format!("{url}api/health"), "GET", None);
    assert_eq!((st, h["app_id"].clone(), h["pid"].clone(), h["ready"].clone()), (200, json!("nlm.db-viewer"), json!(pid), json!(true)));
    let (code, out) = e.run(&["--status"]);
    let s: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(code, 0);
    assert_eq!((s["state"].clone(), s["mode"].clone(), s["pid"].clone(), s["url"].clone()), (json!("ready"), json!("browser"), json!(pid), json!(url)));
    assert_eq!(e.run(&["--status", "--text"]), (0, format!("ブラウザ版が使えます({url})")));
    assert_eq!(e.run(&["--stop"]), (0, "ブラウザ版を終了しました。".to_string()));
    assert!(e.wait_exit(pid, Duration::from_secs(20)).is_some());
    assert!(!e.dir.join("local/runtime/state.json").exists());
    assert!(!e.dir.join("local/runtime/main.lock").exists());
    let (code, out) = e.run(&["--status"]);
    assert_eq!(code, 1);
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["state"], json!("stopped"));
    assert_eq!(e.run(&["--stop"]), (0, "動いていません(止める必要はありません)。".to_string()));
}

#[test]
fn second_launch_is_reused_and_stdout_can_close() {
    let mut e = Env::new();
    let (pid, ev, out) = e.launch(&["--browser", "--launcher-protocol", "1"], &[]);
    drop(out); // ランチャーが先に終わった(パイプが切れた)
    std::thread::sleep(Duration::from_secs(1));
    assert!(e.alive(pid), "標準出力を閉じたら止まった");
    let url = ev["url"].as_str().unwrap().to_string();
    assert_eq!(http(&format!("{url}api/health"), "GET", None).0, 200);
    let (p2, ev2) = e.ready(&[]);
    assert_eq!(e.wait_exit(p2, Duration::from_secs(30)), Some(0));
    assert_eq!((ev2["reused"].clone(), ev2["pid"].clone(), ev2["url"].clone()), (json!(true), json!(pid), json!(url)));
    assert_eq!(e.run(&["--stop"]).0, 0);
}

#[test]
fn busy_refuses_stop_until_force_and_only_with_launcher() {
    let mut e = Env::new();
    let (pid, _) = e.ready(&[("LAUNCHER_CONTRACT_TEST_BUSY", "1")]);
    assert_eq!(e.state(), "busy");
    let (code, out) = e.run(&["--stop"]);
    assert_eq!(code, 3);
    assert!(out.contains("処理中") && !out.contains('{'));
    assert!(e.alive(pid));
    assert_eq!(e.run(&["--stop", "--force"]).0, 0);
    assert!(e.wait_exit(pid, Duration::from_secs(20)).is_some());
    // ランチャー管理下でなければ、試験の「処理中」は効かない
    let mut c = e.cmd(&["--browser", "--no-browser"], &[("LAUNCHER_CONTRACT_TEST_BUSY", "1")]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(c.stdout.take().unwrap()).read_line(&mut line).unwrap();
    assert!(line.starts_with("起動しました: http://127.0.0.1:"), "{line}");
    e.kids.push(c);
    assert_eq!(e.state(), "ready");
    assert_eq!(e.run(&["--stop"]).0, 0);
}

#[test]
fn unsaved_changes_front_and_back_and_closing_beacon() {
    let mut e = Env::new();
    let (pid, ev) = e.ready(&[]);
    let url = ev["url"].as_str().unwrap().to_string();
    alive_post(&url, json!({"screen_id": "s1", "visible": true, "dirty": false}));
    assert_eq!(e.state(), "ready", "開いただけで未保存になった");
    alive_post(&url, json!({"screen_id": "s1", "visible": true, "dirty": true}));
    let (code, out) = e.run(&["--stop"]);
    assert_eq!(code, 3);
    assert!(out.contains("保存していない変更"));
    assert_eq!(e.state(), "busy");
    alive_post(&url, json!({"screen_id": "s1", "visible": false, "dirty": true}));
    assert_eq!(e.run(&["--stop"]).0, 3, "裏に回っても未保存なら止めない");
    // 閉じた知らせ(sendBeacon)は今のまま: 閉じた画面の未保存は数えず、猶予のあと終わる
    alive_post(&url, json!({"screen_id": "s1", "leaving": true, "dirty": true}));
    assert_eq!(e.wait_exit(pid, Duration::from_secs(40)), Some(0));
}

#[test]
fn preview_window_keeps_running_after_main_closes() {
    let mut e = Env::new();
    let (pid, ev) = e.ready(&[]);
    let url = ev["url"].as_str().unwrap().to_string();
    alive_post(&url, json!({"screen_id": "main", "visible": true}));
    alive_post(&url, json!({"screen_id": "pv-1", "visible": true}));
    alive_post(&url, json!({"screen_id": "main", "leaving": true}));
    let end = Instant::now() + Duration::from_secs(14);
    while Instant::now() < end {
        alive_post(&url, json!({"screen_id": "pv-1", "visible": true}));
        std::thread::sleep(Duration::from_secs(1));
    }
    assert!(e.alive(pid), "プレビューの窓が開いているのに終わった");
    alive_post(&url, json!({"screen_id": "pv-1", "leaving": true}));
    assert_eq!(e.wait_exit(pid, Duration::from_secs(40)), Some(0));
}

#[test]
fn port_option_never_falls_back() {
    let mut e = Env::new();
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    let (pid, ev, _out) = e.launch(&["--browser", "--launcher-protocol", "1", "--port", &port], &[]);
    assert_eq!(e.wait_exit(pid, Duration::from_secs(60)), Some(1));
    assert_eq!((ev["event"].clone(), ev["code"].clone()), (json!("error"), json!("bind_failed")));
}
