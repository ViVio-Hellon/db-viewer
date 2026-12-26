//! DBビューア(Rust 版)の入口。Python 版 `start_app.py` の起動の流れ(R0 ぶん):
//!   1. ロックを取る(取れなければ、動いている 1 つ目に合流するか掃除して取り直す)
//!   2. ブラウザ版とデスクトップ版の同時起動の錠
//!   3. ポートを選んで待ち受け → ロックを書く → ブラウザを開く(`--no-browser` なら URL を出すだけ)
//!   4. `/api/shutdown` か Ctrl+C で終わる。終わるときに自分のロックを消す

mod access;
mod db_files;
mod accdb;
mod difflib;
mod import_diag;
mod jobs;
mod source_db;
mod table_bring;
mod export;
mod printing;
mod record;
mod reports;
mod sql_builder;
mod files;
mod local_paths;
mod office_bridge;
mod office_preview;
mod distribution;
mod fs_browse;
mod settings_page;
mod why_sheet;
mod admin;
mod app_config;
mod auth;
mod db;
mod easy;
mod grid;
mod idle;
mod list;
mod settings_file;
mod setup;
mod shared;
mod trace;
mod simple;
mod vba;
mod launch_guard;
mod log_api;
mod logging;
mod pyval;
mod paths;
mod procinfo;
mod user_settings;
mod web;

use std::sync::atomic::Ordering;
use std::sync::Arc;

/// ログに書く URL(「?」以降の合言葉は書かない)。
fn url_for_log(url: &str) -> &str {
    url.split('?').next().unwrap_or(url)
}

fn open_browser(url: &str) {
    #[cfg(windows)]
    let r = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
    #[cfg(not(windows))]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    if let Err(e) = r {
        logging::warn("launcher", &format!("ブラウザを開けませんでした: {e}"));
    }
}

/// 起動できない理由を必ず見せる(Windows はメッセージの窓。0.46.6 と同じ)。
fn report_failure(message: &str, open: bool) {
    eprintln!("\n[エラー] {message}");
    logging::error("launcher", &format!("起動に失敗: {message}"));
    #[cfg(windows)]
    if open {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_TOPMOST};
        let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        unsafe {
            MessageBoxW(std::ptr::null_mut(), w(message).as_ptr(), w("DBビューア - 起動できませんでした").as_ptr(), MB_ICONERROR | MB_TOPMOST);
        }
    }
    let _ = open;
}

#[cfg(test)]
mod url_tests {
    #[test]
    fn token_is_not_logged() {
        assert_eq!(super::url_for_log("http://127.0.0.1:5000/?t=abc"), "http://127.0.0.1:5000/");
        assert_eq!(super::url_for_log("http://127.0.0.1:5000/"), "http://127.0.0.1:5000/");
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // dbviewer import-accdb <元(.accdb か TSV のフォルダ)> <先(.sqlite3)>
    // (Python `python -m dbviewer.accdb_bridge.importer <src> <target>` と同じ。保守用)
    if args.first().map(String::as_str) == Some("import-accdb") && args.len() == 3 {
        let (src, dst) = (std::path::PathBuf::from(&args[1]), std::path::PathBuf::from(&args[2]));
        let say = |p: i64, m: &str| println!("{p} {m}");
        let r = if src.is_dir() { accdb::import_tsv_dir(&src, &dst, Some(&say)) } else { accdb::import_accdb(&src, &dst, Some(&say)) };
        match r {
            Ok(res) => {
                println!("{}", res.summary());
                for w in &res.warnings {
                    println!("! {w}");
                }
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("{}: {}", e.kind, e.message);
                std::process::exit(1);
            }
        }
    }
    let open = !args.iter().any(|a| a == "--no-browser");
    std::process::exit(run(open).await);
}

/// 記録の準備(Python `_start_records`): 拾う口を付け、古い記録を消し、起動を 1 行残す。
fn start_records(state: &web::AppState, log_state: &logging::ApplyState) {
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
            "log_dir_problem": log_state.problem, "removed_old_logs": gone, "runtime": "rust", "mode": "main"})),
        &[],
    );
}

async fn run(open: bool) -> i32 {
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
    logging::info("launcher", &format!("起動: mode=main pid={}", std::process::id()));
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

    // --- 多重起動の判定 ---
    let guard = launch_guard::Guard::new(conf.clone());
    while !guard.try_acquire() {
        let g = tokio::task::block_in_place(|| guard.check_existing());
        if !g.should_start {
            logging::info("launcher", &format!("既存のインスタンスに合流します: {}", url_for_log(&g.url)));
            println!("すでに起動しています。ブラウザを開きます: {}", g.url);
            if open {
                open_browser(&g.url);
            }
            return 0;
        }
        logging::info("launcher", &format!("多重起動の判定: {}", g.reason));
    }

    let _app_lock = match guard.hold_app_lock("browser") {
        Ok(f) => f,
        Err(msg) => {
            guard.remove_lock();
            report_failure(&msg, open);
            return 1;
        }
    };

    let Some(port) = guard.pick_port() else {
        guard.remove_lock();
        report_failure(&format!("使えるポートがありません(試した番号: {:?})", conf.port_candidates()), open);
        return 1;
    };
    let listener = match tokio::net::TcpListener::bind((conf.host().as_str(), port)).await {
        Ok(l) => l,
        Err(e) => {
            guard.remove_lock();
            report_failure(&format!("サーバを起動できませんでした: {e}"), open);
            return 1;
        }
    };

    let token = web::new_token();
    let notify = Arc::new(tokio::sync::Notify::new());
    let state = web::build_state(conf.clone(), token.clone(), port, settings, notify.clone());
    start_records(&state, &log_state);
    let app = web::router(state.clone());
    let url = format!("http://{}:{port}/?t={token}", conf.host());
    logging::info("server", &format!("待ち受け開始: {} (mode=main)", url_for_log(&url)));
    guard.write_lock(port, &token);

    // 重い初期化(Python `_initialize`)
    {
        // 前にプレビューで起こした隠れた Excel・Word が残っていれば止める(アプリごと止められたとき)
        office_bridge::cleanup_leftovers("launcher");
        // 配布設定があれば、接続先を見るより先に読む(設定ファイル・開く DB の場所が入っている)
        let loaded = distribution::apply_on_start(&state);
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
    // 画面が居なくなったら終わる(停止は /api/shutdown と同じ道。長時間処理が走っているあいだは落とさない)
    {
        let n = notify.clone();
        idle::install(Box::new(move || {
            n.notify_waiters();
            n.notify_one();
        }), Box::new(|| !jobs::busy_labels().is_empty()));
    }
    state.ready.store(true, Ordering::SeqCst);
    *state.stage.lock().unwrap() = ("起動完了".into(), "done".into());
    logging::info("server", "準備状態: ready=True stage=起動完了");

    if open {
        logging::info("launcher", &format!("ブラウザを開きます: {}", url_for_log(&url)));
        open_browser(&url);
    } else {
        println!("起動しました: {url}");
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
    // 終わるときの片付け: プレビューで起こして残った隠れた Excel・Word を止める(Python `tidy_children`)
    office_bridge::cleanup_leftovers("launcher");
    // 取り込み元の写し(手元の一時フォルダ)を消す(Python は atexit で消す)
    source_db::remove_copies();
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
