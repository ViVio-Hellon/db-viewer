//! デスクトップ版の中身(窓は src-tauri が受け持つ)。**ポートを開かない**。
//!
//! 窓(WebView)は独自の宛先 `app://localhost/`(Windows では `http://app.localhost/`)を読む。
//! その要求を src-tauri が受けて `Core::handle` へ渡し、ブラウザ版と同じ振り分け(`web::router`)で答える。
//! 業務の処理はブラウザ版と同じものを通る(二重に作らない)。

use crate::app_main::{self, Other};
use crate::*;
use axum::body::Body;
use axum::http::Request;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tower::ServiceExt;

pub struct Core {
    rt: tokio::runtime::Runtime,
    router: axum::Router,
    notify: Arc<tokio::sync::Notify>,
    token: String,
    _lock: Option<std::fs::File>,
}

pub enum Start {
    Go(Core),
    /// デスクトップ版がもう動いている
    Same(control::Seen),
    /// ブラウザ版・Python 版が動いている(理由)
    Other(String),
}

/// 錠を取り、下ごしらえをする。窓はまだ開かない
pub fn start() -> Start {
    let base = app_main::prepare("desktop");
    let guard = launch_guard::Guard::new(base.conf.clone());
    let lock = match guard.hold_app_lock("desktop") {
        Ok(f) => f,
        Err(msg) => {
            return match app_main::classify_other("desktop", &msg) {
                Other::Same(s) => Start::Same(s),
                Other::Different(text) => {
                    logging::warn("launcher", &format!("起動しません: {text}"));
                    Start::Other(text)
                }
            }
        }
    };
    control::begin("desktop");
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().thread_name("dbviewer-desktop").build().expect("tokio");
    let notify = Arc::new(tokio::sync::Notify::new());
    let token = web::new_token();
    let state = web::build_state(base.conf.clone(), token.clone(), 0, base.settings, notify.clone());
    let router = {
        let _g = rt.enter();
        web::router(state.clone())
    };
    {
        let _g = rt.enter();
        crate::app_main::start_records(&state, &base.log_state, "desktop");
        app_main::initialize(&state);
    }
    state.ready.store(true, Ordering::SeqCst);
    *state.stage.lock().unwrap() = ("起動完了".into(), "done".into());
    logging::info("server", "準備状態: ready=True stage=起動完了(デスクトップ版。ポートは開きません)");
    Start::Go(Core { rt, router, notify, token, _lock: lock })
}

pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Core {
    /// 窓からの要求 1 件に答える(どのスレッドから呼んでもよい)
    pub fn handle(&self, method: &str, target: &str, headers: &[(String, String)], body: Vec<u8>) -> Reply {
        let mut b = Request::builder().method(method).uri(if target.is_empty() { "/" } else { target });
        for (k, v) in headers {
            b = b.header(k.as_str(), v.as_str());
        }
        let mut req = match b.body(Body::from(body)) {
            Ok(r) => r,
            Err(e) => return Reply { status: 400, headers: vec![], body: format!("要求を読めませんでした: {e}").into_bytes() },
        };
        req.extensions_mut().insert(web::Bridged);
        let router = self.router.clone();
        self.rt.block_on(async move {
            let res = match router.oneshot(req).await {
                Ok(r) => r,
                Err(e) => match e {},
            };
            let status = res.status().as_u16();
            let headers = res.headers().iter().filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string()))).collect();
            let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.map(|b| b.to_vec()).unwrap_or_default();
            Reply { status, headers, body }
        })
    }

    /// 外枠が自分で本体を呼ぶとき(× の確かめ)の合言葉。画面と同じもの
    pub fn token(&self) -> &str {
        &self.token
    }

    /// 画面の「終了」(/api/shutdown)で終わるとき
    pub fn on_shutdown(&self, f: impl Fn() + Send + Sync + 'static) {
        let n = self.notify.clone();
        self.rt.spawn(async move {
            n.notified().await;
            f();
        });
    }

    /// 終わるときの片付け
    pub fn finish(&self) {
        app_main::tidy();
        logging::info("launcher", "終了しました: mode=main(デスクトップ版)");
    }
}
