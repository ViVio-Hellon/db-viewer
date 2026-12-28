//! DBビューア(exe は 1 つ。業務の処理は Rust の本体 `rs/`(dbviewer)。Python は使わない)
//!
//! ```text
//! DBViewer.exe                         デスクトップ版: 窓(WebView) ──app://localhost/…──▶ dbviewer の振り分け
//!                                      ポートを開かない。2つ目の exe は開かず、開いている窓を前に出す
//! DBViewer.exe --browser               ブラウザ版: 127.0.0.1 のポート 0 で待ち受けてブラウザで開く
//! DBViewer.exe --status [--text]       状態(連携契約 v1 §5)。0 = 使える / 2 = 準備中 / 1 = 動いていない
//! DBViewer.exe --stop [--force]        停止(§6)。0 = 止めた / 3 = 処理中・未保存なので止めなかった / 1 = 失敗
//! … --launcher-protocol 1              ランチャー管理下(§2・§3)。標準出力に通知(JSON Lines)を書き、窓・ブラウザを自分で出さない
//! DBViewer.exe import-accdb <元> <先>  保守用
//! ```
//!
//! - **同時に動かさない**: デスクトップ版・ブラウザ版・Python 版(R10 まで残す)は同時起動の錠で 1 つだけ
//! - 画面(HTML/CSS/JS)は `app/` を本体に埋め込んだもの
//! - **閉じるとき**: 実行中の処理・保存していない変更があれば訊く(画面の「終了」と同じ確かめ)

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod pages;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use dbviewer::{control, desktop};
use tauri::http::{Request, Response};
use tauri::{AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult};
use tauri_plugin_opener::OpenerExt;

/// 画面の宛先の名前。本体の `web::BRIDGE_HOSTS`(Python 版の `app_config.BRIDGE_HOSTS`)と揃える
const SCHEME: &str = "app";
const TITLE: &str = "DBビューア";
/// 別のモード(ブラウザ版・Python 版)が動いていて止まるときの符号(Python 版 start_app.CODE_OTHER_RUNNING と同じ)
const CODE_OTHER_RUNNING: &str = "other_running";

/// 画面の宛先の頭。Windows(WebView2)は `http://<名前>.localhost`、ほかは `<名前>://localhost`
fn origin() -> String {
    if cfg!(windows) {
        format!("http://{SCHEME}.localhost")
    } else {
        format!("{SCHEME}://localhost")
    }
}

fn app_url(path: &str) -> tauri::Url {
    format!("{}{}", origin(), path).parse().expect("app url")
}

fn is_app_url(url: &tauri::Url) -> bool {
    url.as_str().starts_with(&origin())
}

/// 標準出力がどこにもつながっていないか(GUI の exe をコンソールから素で起こしたとき)。
/// パイプ・ファイルにつながっているとき(ランチャー・bat の取り込み)は、それをそのまま使う
#[cfg(windows)]
fn stdout_missing() -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(n: u32) -> *mut std::ffi::c_void;
    }
    let h = unsafe { GetStdHandle(-11i32 as u32) }; // STD_OUTPUT_HANDLE
    h.is_null() || h as isize == -1
}

/// コンソールから起こされたとき(--status・--stop・--browser を手で)は、そのコンソールへ書けるようにする。
/// 標準出力がパイプのとき(ランチャーが読むとき)は付け替えない
fn attach_console() {
    #[cfg(windows)]
    unsafe {
        #[link(name = "kernel32")]
        extern "system" {
            fn AttachConsole(pid: u32) -> i32;
        }
        if stdout_missing() {
            AttachConsole(u32::MAX); // ATTACH_PARENT_PROCESS
        }
    }
}

fn html(status: u16, body: String) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header("Content-Type", "text/html; charset=utf-8")
        .header("Cache-Control", "no-store")
        .body(body.into_bytes())
        .unwrap()
}

/// 画面からの要求1件を本体へ渡す。
fn handle(core: &desktop::Core, request: Request<Vec<u8>>) -> Response<Vec<u8>> {
    let uri = request.uri().clone();
    let path = uri.path().to_string();
    let target = uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| "/".into());
    let wants_page = request.method() == "GET" && !path.starts_with("/api/") && !path.starts_with("/static/");
    let host = uri.host().unwrap_or("app.localhost").to_string();
    let mut headers: Vec<(String, String)> = request
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .filter(|(k, _)| !k.eq_ignore_ascii_case("host"))
        .collect();
    headers.push(("Host".into(), host));
    let method = request.method().as_str().to_string();
    let reply = core.handle(&method, &target, &headers, request.into_body());
    if wants_page && (300..400).contains(&reply.status) {
        // **画面の移り先(302 など)は、WebView が独自の宛先ではたどらない**
        // (「Redirecting...」のまま止まった)。移り先へ自分で移るページに替える
        let to = reply.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("location")).map(|(_, v)| v.clone()).unwrap_or_else(|| "/".into());
        return html(200, pages::moving_to(&to));
    }
    let mut builder = Response::builder().status(reply.status);
    for (k, v) in &reply.headers {
        // 長さと転送の方法は WebView が自分で決める
        if k.eq_ignore_ascii_case("content-length") || k.eq_ignore_ascii_case("transfer-encoding") {
            continue;
        }
        builder = builder.header(k.as_str(), v.as_str());
    }
    builder.body(reply.body).unwrap_or_else(|_| html(500, "応答を組み立てられませんでした".into()))
}

// ------------------------------------------------------------------
// 画面から呼ぶもの(`app/static/js/desktop.js`)
// ------------------------------------------------------------------
static WINDOWS: AtomicU64 = AtomicU64::new(1);

/// 試験のときだけ(環境変数 DBVIEWER_WEBVIEW_DEBUG_PORT)、窓(WebView2)に外から Playwright でつなぐ口を開ける
/// (scripts/desktop_ui_check.py が窓のボタンを押すため)。ふだんは何も足さない。
/// 同じ WebView2 の窓どうしは同じ引数でないと開けないので、帳票の窓にも同じものを付ける
fn webview_args() -> Option<String> {
    let port: u16 = std::env::var("DBVIEWER_WEBVIEW_DEBUG_PORT").ok()?.trim().parse().ok()?;
    Some(format!("--remote-debugging-port={port} --disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection"))
}

fn with_args<'a, R: tauri::Runtime, M: Manager<R>>(b: WebviewWindowBuilder<'a, R, M>) -> WebviewWindowBuilder<'a, R, M> {
    match webview_args() {
        Some(a) => b.additional_browser_args(&a),
        None => b,
    }
}

/// 帳票・印刷を別の窓で開く。`url` はアプリの中の経路(`/report/preview` など)だけ受ける。
#[tauri::command]
async fn open_window(app: AppHandle, url: String, title: Option<String>) -> Result<(), String> {
    if !url.starts_with('/') || url.starts_with("//") {
        return Err("アプリの中の経路だけ開けます".into());
    }
    let label = format!("report-{}", WINDOWS.fetch_add(1, Ordering::SeqCst));
    with_args(WebviewWindowBuilder::new(&app, label, WebviewUrl::External(app_url(&url))))
        .title(title.unwrap_or_else(|| TITLE.to_string()))
        .inner_size(1100.0, 900.0)
        .disable_drag_drop_handler()
        .build()
        .map(|_| ())
        .map_err(|e| format!("窓を開けませんでした: {e}"))
}

/// その窓を閉じる(帳票の「閉じる」)。いちばん大きい窓なら、ふだんの閉じ方(確認つき)を通る
#[tauri::command]
fn close_window(window: WebviewWindow) {
    let _ = window.close();
}

/// アプリの外のページを既定のブラウザで開く
#[tauri::command]
fn open_external(app: AppHandle, url: String) -> Result<(), String> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("http(s) のアドレスだけ開けます".into());
    }
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

// ------------------------------------------------------------------
// 終わり方
// ------------------------------------------------------------------
/// いちばん大きい窓の × を押した。**画面の「終了」と同じ確認を通る**
/// (Access の変換など実行中の処理・保存していない変更があれば訊く)。
fn confirm_close(app: AppHandle, core: Arc<desktop::Core>) {
    thread::spawn(move || {
        // /api/shutdown は合言葉が要る(画面と同じ合言葉を付ける。無いと 401 で、確かめを通らずに閉じていた)
        let json = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("Host".to_string(), "app.localhost".to_string()),
            ("X-Tool-Token".to_string(), core.token().to_string()),
        ];
        let ask = core.handle("POST", "/api/shutdown", &json, b"{}".to_vec());
        if ask.status == 409 {
            let message = serde_json::from_slice::<serde_json::Value>(&ask.body)
                .ok()
                .and_then(|v| v.get("message").and_then(|m| m.as_str()).map(str::to_string))
                .unwrap_or_else(|| "実行中の処理があります。終了しますか?".into());
            let answer = app
                .dialog()
                .message(message)
                .title(TITLE)
                .kind(MessageDialogKind::Warning)
                .buttons(MessageDialogButtons::OkCancelCustom(QUIT_YES.into(), QUIT_NO.into()))
                .blocking_show_with_result();
            if chose_quit(&answer) {
                let _ = core.handle("POST", "/api/shutdown", &json, br#"{"force": true}"#.to_vec());
                exit_soon(app);
            }
            return;
        }
        // 200: 本体が「終わってよい」を知らせてくる(on_shutdown)。来なくても少し待って終える
        exit_soon(app);
    });
}

/// × の確かめの窓のボタン。
const QUIT_YES: &str = "終了する";
const QUIT_NO: &str = "やめる";

/// × の確かめの窓で「終了する」を押したか。**はっきり「終了する」のときだけ真。**
///
/// 窓の答えの読み方は部品(tauri-plugin-dialog)まかせにしない ── 窓が出せなかった・
/// 窓の × で閉じた・知らない答え は、どれも「やめる」(終わらない)。確かめが黙って
/// 「はい」になると、途中の変換が中断される。
fn chose_quit(answer: &MessageDialogResult) -> bool {
    match answer {
        MessageDialogResult::Custom(label) => label == QUIT_YES,
        // ボタンの名前を出せない環境(Windows の古い窓など)では OK / キャンセルで返る
        MessageDialogResult::Ok => true,
        _ => false,
    }
}

fn exit_soon(app: AppHandle) {
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(1500));
        app.exit(0);
    });
}

/// 窓がまだ無いときの知らせ(OS の窓で)。ランチャー管理下では出さない(通知の error で伝える)
fn notice(text: &str) {
    dbviewer::app_main::notice(text, true);
}

/// ブラウザ版・Python 版が先に動いていた: 理由を出して、何もせずに終わる(後から開いたほうが止まる)
fn refuse(text: &str) -> ! {
    dbviewer::logging::warn("launcher", &format!("起動しません({CODE_OTHER_RUNNING}): {text}"));
    control::emit_error("desktop", "already_running_other_mode", text);
    notice(text);
    std::process::exit(2);
}

fn run_desktop() {
    let core = match desktop::start() {
        desktop::Start::Go(core) => Arc::new(core),
        desktop::Start::Other(text) => refuse(&text),
        desktop::Start::Same(seen) => {
            if control::launcher() {
                dbviewer::app_main::emit_reused("desktop", &seen);
                std::process::exit(0);
            }
            // 2つ目の exe: single-instance が開いている窓を前に出して、この exe は終わる
            run_second();
            return;
        }
    };

    let for_protocol = core.clone();
    let for_close = core.clone();
    let for_setup = core.clone();
    let for_exit = core.clone();

    let app = tauri::Builder::default()
        // 2つ目を開こうとしたら、開いている窓を前に出すだけ(多重起動の防止)
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .register_asynchronous_uri_scheme_protocol(SCHEME, move |_ctx, request, responder| {
            let core = for_protocol.clone();
            // 要求ごとに別のスレッドで答える(画面は見張り・心拍・操作を同時に出す)
            thread::spawn(move || responder.respond(handle(&core, request)));
        })
        .invoke_handler(tauri::generate_handler![open_window, close_window, open_external])
        .on_window_event(move |window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    confirm_close(window.app_handle().clone(), for_close.clone());
                }
            }
        })
        .setup(move |app| {
            // 画面の「終了」・--stop(処理中・未保存が無いと確かめたあと)で終わる
            let handle = app.handle().clone();
            for_setup.on_shutdown(move || handle.exit(0));
            let handle = app.handle().clone();
            control::set_exit_hook(move || handle.exit(0));
            with_args(WebviewWindowBuilder::new(app, "main", WebviewUrl::External(app_url("/"))))
                .title(TITLE)
                .inner_size(1440.0, 900.0)
                .min_inner_size(1024.0, 680.0)
                .center()
                // 設定の「表を持ってくる」のドラッグ&ドロップを画面(HTML)で受けるため、
                // Tauri がファイルの落下を横取りしないようにする
                .disable_drag_drop_handler()
                .on_navigation(|url| {
                    // アプリの外のページは窓の中で開かない(既定のブラウザへ)
                    is_app_url(url)
                })
                .build()?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("アプリを組み立てられませんでした");

    app.run(move |_app, event| {
        if let RunEvent::Exit = event {
            for_exit.finish();
        }
    });
}

/// 2つ目のデスクトップ版: single-instance に開いている窓を前に出してもらい、窓を作らずに終わる
fn run_second() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|_app, _args, _cwd| {}))
        .setup(|app| {
            // single-instance が前に出せなかった環境でも、2つ目の窓は開かない
            app.handle().exit(0);
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("アプリを組み立てられませんでした");
    app.run(|_, _| {});
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    if has("--status") || has("--stop") || has("--browser") || has("--version") || args.first().map(String::as_str) == Some("import-accdb") {
        attach_console();
    }
    let code = dbviewer::app_main::cli(&args, true);
    if code >= 0 {
        std::process::exit(code);
    }
    run_desktop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 画面の宛先はosで決まる() {
        let url = app_url("/report/preview?t=x");
        assert!(is_app_url(&url));
        assert!(url.as_str().ends_with("/report/preview?t=x"));
        assert!(!is_app_url(&"http://example.com/".parse().unwrap()));
    }

    #[test]
    fn 終了の確かめは終了するを押したときだけ終わる() {
        assert!(chose_quit(&MessageDialogResult::Custom(QUIT_YES.into())));
        assert!(chose_quit(&MessageDialogResult::Ok));
        // やめる・窓の × で閉じた・知らない答え は、どれも終わらない
        assert!(!chose_quit(&MessageDialogResult::Custom(QUIT_NO.into())));
        assert!(!chose_quit(&MessageDialogResult::Cancel));
        assert!(!chose_quit(&MessageDialogResult::No));
        assert!(!chose_quit(&MessageDialogResult::Custom("".into())));
        assert!(!chose_quit(&MessageDialogResult::Custom("OK".into())));
    }

    #[test]
    fn 止まる理由の符号はpythonと同じ() {
        assert_eq!(CODE_OTHER_RUNNING, "other_running");
    }
}
