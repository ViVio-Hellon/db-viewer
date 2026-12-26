//! 画面が居なくなったら終わる(Python 版 `dbviewer/idle_exit.py` と同じ決まり)。
//! - 心拍(`POST /api/alive`)が途切れたら終わる。閉じた合図(sendBeacon)は猶予のあとで
//! - 裏に回った画面は心拍が止まっても落とさない。画面ごとに見る
//! - 1 度も繋がっていなければ落とさない(`--no-browser` で立てておく使い方)
//! - スリープから戻ったら待ち直す(monotonic と壁時計の両方で測る)
//! - 処理中は落とさない(長時間処理は R6 で移す。それまでは「処理中」は無い)

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const IDLE_SEC: f64 = 90.0;
pub const GRACE_SEC: f64 = 8.0;
pub const TICK_SEC: f64 = 2.0;
pub const SLEEP_GAP_SEC: f64 = 30.0;

#[derive(Debug, Clone)]
struct Screen {
    seen: Instant,
    hidden: bool,
    leaving_at: Option<Instant>,
}

struct Inner {
    screens: Vec<(String, Screen)>,
    ever: bool,
    resumed_at: Option<Instant>,
}

pub struct IdleWatch {
    inner: Mutex<Inner>,
    pub idle_sec: f64,
    pub grace_sec: f64,
    stop: Box<dyn Fn() + Send + Sync>,
    busy: Box<dyn Fn() -> bool + Send + Sync>,
}

static WATCH: OnceLock<Arc<IdleWatch>> = OnceLock::new();

fn wall() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn tick_gap(mono_sec: f64, wall_sec: f64) -> f64 {
    mono_sec.max(wall_sec.abs())
}

impl IdleWatch {
    pub fn new(stop: Box<dyn Fn() + Send + Sync>, busy: Box<dyn Fn() -> bool + Send + Sync>) -> Self {
        IdleWatch { inner: Mutex::new(Inner { screens: vec![], ever: false, resumed_at: None }), idle_sec: IDLE_SEC, grace_sec: GRACE_SEC, stop, busy }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn beat(&self, screen: &str, visible: Option<bool>, keep_leaving: bool) {
        let now = Instant::now();
        let mut g = self.lock();
        g.ever = true;
        if !g.screens.iter().any(|(k, _)| k == screen) {
            g.screens.push((screen.to_string(), Screen { seen: now, hidden: false, leaving_at: None }));
        }
        let s = &mut g.screens.iter_mut().find(|(k, _)| k == screen).unwrap().1;
        s.seen = now;
        if !keep_leaving {
            s.leaving_at = None;
        }
        if let Some(v) = visible {
            if s.hidden == v {
                s.hidden = !v;
                drop(g);
                crate::logging::info("idle_exit", &format!("画面が{}になりました({})", if v { "表" } else { "裏" }, if screen.is_empty() { "-" } else { screen }));
            }
        }
    }

    pub fn hidden(&self, screen: &str) {
        self.beat(screen, Some(false), true);
    }

    pub fn resumed(&self, screen: &str, gap_sec: f64, visible: bool) {
        if gap_sec != 0.0 {
            crate::logging::info("idle_exit", &format!("画面がスリープなどから戻りました({:.0}秒 止まっていた / {})", gap_sec, if screen.is_empty() { "-" } else { screen }));
        }
        self.beat(screen, Some(visible), false);
    }

    pub fn leaving(&self, screen: &str) {
        let others = {
            let mut g = self.lock();
            if !g.ever {
                return;
            }
            if !g.screens.iter().any(|(k, _)| k == screen) {
                g.screens.push((screen.to_string(), Screen { seen: Instant::now(), hidden: false, leaving_at: None }));
            }
            g.screens.iter_mut().find(|(k, _)| k == screen).unwrap().1.leaving_at = Some(Instant::now());
            g.screens.iter().filter(|(k, v)| !k.is_empty() && k != screen && v.leaving_at.is_none()).count()
        };
        if others > 0 {
            crate::logging::info("idle_exit", &format!("画面が1つ閉じました(ほかに {others} つ開いています)"));
        } else {
            crate::logging::info("idle_exit", &format!("画面が閉じました。{:.0}秒 待って終了します", self.grace_sec));
        }
    }

    pub fn check_sleep(&self, elapsed: f64) -> bool {
        if elapsed < TICK_SEC + SLEEP_GAP_SEC {
            return false;
        }
        self.lock().resumed_at = Some(Instant::now());
        crate::logging::info("idle_exit", &format!("スリープから戻ったようです({:.0}秒 止まっていた)。画面が戻るのを {:.0}秒 待ちます", elapsed, self.idle_sec));
        true
    }

    /// 終わってよいか。よければ理由。
    pub fn overdue(&self) -> Option<String> {
        let now = Instant::now();
        let mut g = self.lock();
        if !g.ever {
            return None;
        }
        if let Some(r) = g.resumed_at {
            if now.duration_since(r).as_secs_f64() < self.idle_sec {
                return None;
            }
        }
        let mut closed = false;
        let keyed = g.screens.iter().any(|(k, _)| !k.is_empty());
        let mut keep: Vec<(String, Screen)> = Vec::new();
        let screens = std::mem::take(&mut g.screens);
        let mut result: Option<Option<String>> = None;
        for (key, s) in screens {
            if result.is_some() {
                keep.push((key, s));
                continue;
            }
            if let Some(at) = s.leaving_at {
                if now.duration_since(at).as_secs_f64() < self.grace_sec {
                    keep.push((key, s));
                    result = Some(None);
                    continue;
                }
                closed = true;
                continue; // 閉じた画面はもう数えない
            }
            if s.hidden {
                keep.push((key, s));
                result = Some(None);
                continue;
            }
            let limit = if !key.is_empty() || !keyed { self.idle_sec } else { self.idle_sec.min(self.grace_sec) };
            if now.duration_since(s.seen).as_secs_f64() < limit {
                keep.push((key, s));
                result = Some(None);
                continue;
            }
            keep.push((key, s));
        }
        g.screens = keep;
        if let Some(r) = result {
            return r;
        }
        Some(if closed { "画面が閉じられました".to_string() } else { format!("{:.0}秒 心拍がありません", self.idle_sec) })
    }

    fn run(self: Arc<Self>) {
        crate::logging::info("idle_exit", &format!("自動終了の見張りを始めました(無通信 {:.0}秒 / 閉じたら {:.0}秒 / 裏に回った画面は落とさない)", self.idle_sec, self.grace_sec));
        std::thread::Builder::new()
            .name("idle-watch".into())
            .spawn(move || {
                let (mut last_wall, mut last_mono) = (wall(), Instant::now());
                loop {
                    std::thread::sleep(Duration::from_secs_f64(TICK_SEC));
                    let (now_wall, now_mono) = (wall(), Instant::now());
                    self.check_sleep(tick_gap(now_mono.duration_since(last_mono).as_secs_f64(), now_wall - last_wall));
                    last_wall = now_wall;
                    last_mono = now_mono;
                    let Some(why) = self.overdue() else { continue };
                    if (self.busy)() {
                        crate::logging::info("idle_exit", "誰も見ていませんが、処理中なので待ちます");
                        continue;
                    }
                    crate::logging::info("idle_exit", &format!("誰も見ていないので終了します({why})"));
                    crate::trace::event("app.stop", &format!("誰も見ていないので終了します({why})"), "INFO", None, &[]);
                    (self.stop)();
                    return;
                }
            })
            .ok();
    }
}

/// 見張りを 1 つ立てる(2 度呼んでも 1 つ)。
pub fn install(stop: Box<dyn Fn() + Send + Sync>, busy: Box<dyn Fn() -> bool + Send + Sync>) -> Arc<IdleWatch> {
    let mut fresh = false;
    let w = WATCH
        .get_or_init(|| {
            fresh = true;
            Arc::new(IdleWatch::new(stop, busy))
        })
        .clone();
    if fresh {
        w.clone().run();
    }
    w
}

pub fn get() -> Option<Arc<IdleWatch>> {
    WATCH.get().cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watch(idle: f64, grace: f64) -> IdleWatch {
        let mut w = IdleWatch::new(Box::new(|| {}), Box::new(|| false));
        w.idle_sec = idle;
        w.grace_sec = grace;
        w
    }

    #[test]
    fn never_connected_never_stops() {
        assert_eq!(watch(0.0, 0.0).overdue(), None);
    }

    #[test]
    fn closed_after_grace() {
        let w = watch(90.0, 0.0);
        w.beat("a", Some(true), false);
        assert_eq!(w.overdue(), None);
        w.leaving("a");
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(w.overdue().as_deref(), Some("画面が閉じられました"));
    }

    #[test]
    fn hidden_screen_is_kept_and_heartbeat_timeout() {
        let w = watch(0.0, 0.0);
        w.hidden("a");
        assert_eq!(w.overdue(), None);
        let w = watch(0.0, 0.0);
        w.beat("a", None, false);
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(w.overdue().as_deref(), Some("0秒 心拍がありません"));
    }

    #[test]
    fn two_screens_one_closed() {
        let w = watch(90.0, 0.0);
        w.beat("a", None, false);
        w.beat("b", None, false);
        w.leaving("a");
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(w.overdue(), None);
    }
}
