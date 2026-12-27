//! 起動の流れ(Python 版 `start_app.py` を連携契約 v1 に合わせたもの)。
//!
//! ```text
//! DBViewer.exe                          デスクトップ版(窓。ポートを開かない。src-tauri が窓を受け持つ)
//! DBViewer.exe --browser                ブラウザ版: 127.0.0.1 のポート 0 で待ち受けてブラウザで開く
//! … --launcher-protocol 1               ランチャー管理下: 標準出力に通知(JSON Lines)。ブラウザも窓も自分で出さない
//! DBViewer.exe --status [--text]        状態。0 = 使える / 2 = 準備中 / 1 = 動いていない
//! DBViewer.exe --stop [--force]         停止。0 = 止めた / 3 = 処理中・未保存なので止めなかった / 1 = 失敗
//! DBViewer.exe import-accdb <元> <先>   保守用(Python `accdb_bridge.importer` と同じ)
//! ```
//!
//! - `--port N` は試験用だけ(決まった番号に戻る道は無い。空いていなければ起動しない)
//! - `--no-browser` はブラウザを開かない(試験・診断用)
//! - デスクトップ版とブラウザ版、Python 版(R10 まで残す)は、同時起動の錠(runtime\app.lock)で
//!   同時に動かない。同じ DB へ 2 つから書かないため

use crate::*;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// ログに書く URL(「?」以降は書かない)。
pub fn url_for_log(url: &str) -> &str {
    url.split('?').next().unwrap_or(url)
}

pub fn open_browser(url: &str) {
    #[cfg(windows)]
    let r = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
    #[cfg(not(windows))]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    if let Err(e) = r {
        logging::warn("launcher", &format!("ブラウザを開けませんでした: {e}"));
    }
}

/// 起動できない理由を見せる(Windows はメッセージの窓。0.46.6 と同じ)。ランチャー管理下では窓を出さない
pub fn report_failure(message: &str, open: bool) {
    eprintln!("\n[エラー] {message}");
    logging::error("launcher", &format!("起動に失敗: {message}"));
    notice(message, open);
}

/// 窓で知らせる(ランチャー管理下・試験の --no-browser では出さない)
pub fn notice(message: &str, open: bool) {
    if control::launcher() || !open || std::env::var("DBVIEWER_QUIET").map(|v| !v.trim().is_empty()).unwrap_or(false) {
        return;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_TOPMOST};
        let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        unsafe {
            MessageBoxW(std::ptr::null_mut(), w(message).as_ptr(), w("DBビューア").as_ptr(), MB_ICONWARNING | MB_TOPMOST);
        }
    }
    let _ = message;
}

/// 標準出力へ 1 行(書けなくても止まらない)
fn say(text: &str) {
    control::out_line(text);
}

/// 入口。`desktop` = 窓を出せる exe(src-tauri)から呼んだか。窓は呼んだ側が開くので、ここでは
/// デスクトップ版のときは `None` を返して呼んだ側に任せる。
pub fn cli(args: &[String], desktop: bool) -> i32 {
    let has = |f: &str| args.iter().any(|a| a == f);
    control::set_launcher(control::launcher_arg(args));
    if args.first().map(String::as_str) == Some("import-accdb") && args.len() == 3 {
        return import_accdb(&args[1], &args[2]);
    }
    if has("--version") {
        let c = app_config::AppConfig::load();
        say(&format!("{} {}", c.display_name(), c.version()));
        return 0;
    }
    if has("--status") {
        let (line, code) = control::status(has("--text"));
        say(&line);
        return code;
    }
    if has("--stop") {
        let (line, code) = control::stop(has("--force"));
        say(&line);
        return code;
    }
    if desktop && !has("--browser") {
        // 窓は呼んだ側(src-tauri)が開く
        return -1;
    }
    let port = args.iter().position(|a| a == "--port").and_then(|i| args.get(i + 1)).and_then(|p| p.parse::<u16>().ok());
    let open = !has("--no-browser") && !control::launcher();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio");
    rt.block_on(run_browser(port, open, !has("--no-browser")))
}

fn import_accdb(src: &str, dst: &str) -> i32 {
    let (src, dst) = (std::path::PathBuf::from(src), std::path::PathBuf::from(dst));
    let out = |p: i64, m: &str| say(&format!("{p} {m}"));
    let r = if src.is_dir() { accdb::import_tsv_dir(&src, &dst, Some(&out)) } else { accdb::import_accdb(&src, &dst, Some(&out)) };
    match r {
        Ok(res) => {
            say(&res.summary());
            for w in &res.warnings {
                say(&format!("! {w}"));
            }
            0
        }
        Err(e) => {
            eprintln!("{}: {}", e.kind, e.message);
            1
        }
    }
}

/// 記録の準備(Python `_start_records`): 拾う口を付け、古い記録を消し、起動を 1 行残す。
pub fn start_records(state: &web::AppState, log_state: &logging::ApplyState, mode: &str) {
    trace::set_version(&state.conf.version());
    trace::set_log_dir_setting(&state.settings.get_str("log_dir"), &app_config::app_root());
    trace::install_capture();
    let keep = match state.settings.get("log_keep_days") {
        None => 90,
        Some(serde_json::Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(0),
        Some(serde_json::Value::String(t)) => t.trim().parse().unwrap_or(0),
        Some(serde_json::Value::Bool(b)) => b as i64,
        Some(_) => 0,
    };
    let gone = trace::cleanup(keep);
    let sh = shared::Shared::new(&state.settings, &state.conf);
    let db = if sh.is_set() { sh.db_path().display().to_string() } else { String::new() };
    trace::event(
        "app.start",
        &format!("起動しました(版 {})", state.conf.version()),
        if log_state.problem.is_empty() { "INFO" } else { "WARN" },
        Some(serde_json::json!({"app_root": app_config::app_root().display().to_string(), "db": db, "log_dir": log_state.dir,
            "log_dir_problem": log_state.problem, "removed_old_logs": gone, "runtime": "rust", "mode": "main",
            "ui": mode, "launcher": control::launcher()})),
        &[],
    );
}

/// 両方のモードで同じ下ごしらえ(設定・ログ・いまいるフォルダ)。
pub struct Base {
    pub conf: app_config::AppConfig,
    pub settings: user_settings::UserSettings,
    pub log_state: logging::ApplyState,
}

pub fn prepare(mode: &str) -> Base {
    let conf = app_config::AppConfig::load();
    conf.ensure_local_dirs();
    logging::init(conf.local_dir("logs"));
    // いまいるフォルダをアプリの外(ローカル領域の work)へ移す(Python `leave_app_folder`。Windows は
    // どれかのプロセスがいるフォルダを消せないので、起こした子が残っていても版を入れ替えられるように)
    let work = conf.local_dir("work");
    if let Err(e) = std::fs::create_dir_all(&work).and_then(|_| std::env::set_current_dir(&work)) {
        logging::warn("launcher", &format!("いまいるフォルダをアプリの外へ移せませんでした(続けます): {}", admin::io_text(&e)));
    }
    logging::info("launcher", &"=".repeat(60));
    logging::info("launcher", &format!("起動: mode=main ui={mode} pid={} launcher={}", std::process::id(), control::launcher()));
    logging::info("launcher", &format!("実行ファイル: {}", std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default()));
    logging::info("launcher", &format!("アプリ本体: {}", app_config::app_root().display()));
    logging::info("launcher", &format!("ローカル領域: {}", conf.local_root().display()));
    if !conf.load_error.is_empty() {
        logging::warn("app_config", &conf.load_error);
    }
    let settings = user_settings::UserSettings::new(conf.user_config_path());
    let log_state = logging::apply_settings(&settings.get_str("log_dir"), &app_config::app_root());
    if !log_state.problem.is_empty() {
        logging::warn("logging_utils", &format!("記録の置き場所に書けません: {}", log_state.problem));
    }
    Base { conf, settings, log_state }
}

/// 同時起動の錠が取れなかった: どう答えるか(連携契約 v1 §3)
pub enum Other {
    /// 同じモードで動いている(2つ目は reused を出して 0 で終わる)
    Same(control::Seen),
    /// 別のモード・Python 版が動いている
    Different(String),
}

pub fn classify_other(mode: &str, refused: &str) -> Other {
    let s = control::wait_ready(std::time::Duration::from_secs(30));
    match s.mode.as_deref() {
        _ if s.python => Other::Different(format!("DBビューアの Python 版({})が動いています。同時には使えないので、開くのをやめました。",
                                                 control::mode_label(s.mode.as_deref()))),
        Some(m) if m == mode && s.pid.is_some() && s.state != "starting" && s.state != "stopped" => Other::Same(s),
        _ => Other::Different(refused.to_string()),
    }
}

/// 同じモードでもう動いている: 動いている方の ready(reused)を出す
pub fn emit_reused(mode: &str, s: &control::Seen) {
    let mut extra = serde_json::json!({"reused": true});
    if mode == "browser" {
        extra["url"] = serde_json::json!(s.url);
    }
    control::emit("ready", mode, s.pid.unwrap_or(0), extra);
}

/// 重い初期化(Python `_initialize`)。両方のモードで同じ
pub fn initialize(state: &web::AppState) {
    // 前にプレビューで起こした隠れた Excel・Word が残っていれば止める(アプリごと止められたとき)
    office_bridge::cleanup_leftovers("launcher");
    // 配布設定があれば、接続先を見るより先に読む(設定ファイル・開く DB の場所が入っている)
    let loaded = distribution::apply_on_start(state);
    if !loaded.applied.is_empty() {
        logging::info("launcher", &format!("配布設定を読み込みました: {}", loaded.applied.join(", ")));
    }
    let sh = shared::Shared::new(&state.settings, &state.conf);
    let path = sh.db_path();
    let meta = if sh.is_set() && db::file_ok(&path) { std::fs::metadata(&path).ok() } else { None };
    match meta {
        Some(m) => logging::info("launcher", &format!("業務DB: {} ({} バイト)", path.display(), admin::thousands(m.len() as i64))),
        None => logging::warn("launcher", &format!("業務DBが見つかりません: {}", if sh.is_set() { path.display().to_string() } else { String::new() })),
    }
}

/// 終わるときの片付け(両方のモードで同じ)
pub fn tidy() {
    // プレビューで起こして残った隠れた Excel・Word を止める(Python `tidy_children`)
    office_bridge::cleanup_leftovers("launcher");
    // 取り込み元の写し(手元の一時フォルダ)を消す(Python は atexit で消す)
    source_db::remove_copies();
    control::finish();
}

async fn run_browser(port: Option<u16>, open: bool, show: bool) -> i32 {
    let base = prepare("browser");
    let conf = base.conf.clone();
    let guard = launch_guard::Guard::new(conf.clone());

    // --- 同時起動の錠(デスクトップ版・Python 版とも同じ錠) ---
    let _app_lock = match guard.hold_app_lock("browser") {
        Ok(f) => f,
        Err(msg) => {
            return match tokio::task::block_in_place(|| classify_other("browser", &msg)) {
                Other::Same(s) => {
                    logging::info("launcher", &format!("既存のインスタンスに合流します: {}", url_for_log(&s.url)));
                    if control::launcher() {
                        emit_reused("browser", &s);
                    } else {
                        say(&format!("すでに起動しています。ブラウザを開きます: {}", s.url));
                        if open {
                            open_browser(&s.url);
                        }
                    }
                    0
                }
                Other::Different(text) => {
                    logging::warn("launcher", &format!("起動しません: {text}"));
                    control::emit_error("browser", "already_running_other_mode", &text);
                    report_failure(&text, show);
                    2
                }
            };
        }
    };
    control::begin("browser");

    // --- 待ち受けの記録(main.lock。Python 版の多重起動の判定もこれを読む) ---
    while !guard.try_acquire() {
        let g = tokio::task::block_in_place(|| guard.check_existing());
        if !g.should_start {
            // 錠を握っているのに別の本体が答える = 錠を使わない古い版が動いている
            let text = "DBビューアの古い版が動いています。同時には使えないので、開くのをやめました。".to_string();
            control::emit_error("browser", "already_running_other_mode", &text);
            report_failure(&text, show);
            control::finish();
            return 2;
        }
        logging::info("launcher", &format!("多重起動の判定: {}", g.reason));
    }

    // --- 127.0.0.1 のポート 0(OS が割り当てる)。そのリスナーをそのままサーバへ渡す ---
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port.unwrap_or(0))).await {
        Ok(l) => l,
        Err(e) => {
            guard.remove_lock();
            let text = format!("サーバを起動できませんでした: {e}");
            control::emit_error("browser", "bind_failed", &text);
            report_failure(&text, show);
            control::finish();
            return 1;
        }
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);

    let token = web::new_token();
    let notify = Arc::new(tokio::sync::Notify::new());
    let state = web::build_state(conf.clone(), token.clone(), port, base.settings, notify.clone());
    start_records(&state, &base.log_state, "browser");
    let app = web::router(state.clone());
    // 入口だけ(合言葉は付けない。画面に埋め込んである)
    let url = format!("http://127.0.0.1:{port}/");
    logging::info("server", &format!("待ち受け開始: {} (mode=main)", url_for_log(&url)));
    guard.write_lock(port, &token);

    initialize(&state);
    // 画面が居なくなったら終わる(停止は /api/shutdown と同じ道。処理中・未保存のあいだは落とさない)
    {
        let n = notify.clone();
        idle::install(Box::new(move || {
            n.notify_waiters();
            n.notify_one();
        }), Box::new(control::busy));
    }
    {
        let n = notify.clone();
        control::set_exit_hook(move || {
            n.notify_waiters();
            n.notify_one();
        });
    }
    state.ready.store(true, Ordering::SeqCst);
    *state.stage.lock().unwrap() = ("起動完了".into(), "done".into());
    logging::info("server", "準備状態: ready=True stage=起動完了");
    control::ready_browser(&url);

    if open {
        logging::info("launcher", &format!("ブラウザを開きます: {}", url_for_log(&url)));
        open_browser(&url);
    } else if !control::launcher() {
        say(&format!("起動しました: {url}"));
    }

    let stop = notify.clone();
    let served = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = stop.notified() => {},
                _ = tokio::signal::ctrl_c() => {},
            }
        })
        .await;
    tidy();
    guard.release_own_lock();
    match served {
        Ok(()) => {
            logging::info("launcher", "終了しました: mode=main");
            0
        }
        Err(e) => {
            logging::error("launcher", &format!("サーバが止まりました: {e}"));
            1
        }
    }
}

#[cfg(test)]
mod url_tests {
    #[test]
    fn token_is_not_logged() {
        assert_eq!(super::url_for_log("http://127.0.0.1:5000/?t=abc"), "http://127.0.0.1:5000/");
        assert_eq!(super::url_for_log("http://127.0.0.1:5000/"), "http://127.0.0.1:5000/");
    }
}
