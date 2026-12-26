//! 権限(編集可 / 閲覧のみ)。Python 版 `auth.py` + `access_rights.py`(読む側)+ `access_log.py` と同じ決まり:
//! - この PC のログイン ID・PC 名で、設定ファイルの「アクセス権限」を引く。表に行が無ければ誰でも編集可
//! - 届かないときは前回読めた結果(runtime/access_rights.json)で決める。それも無ければ閲覧のみ
//! - 画面を開けば自動で入る(セッションはプロセスに 1 つ)。5 分ごとに裏で読み直す
//! - 入ったら Access.log(DB のフォルダ。cp932・CRLF)に 1 行、last_user を保存

use crate::app_config::AppConfig;
use crate::settings_file::{read_rows, value_text, SettingsFile};
use crate::shared::Shared;
use crate::user_settings::UserSettings;
use crate::vba::norm_key;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const EDIT_LEVEL: i64 = 5;
pub const VIEW_LEVEL: i64 = 1;
pub const LABEL_EDIT: &str = "編集可";
pub const LABEL_VIEW: &str = "閲覧のみ";
pub const RECHECK_SEC: f64 = 300.0;
const DEVELOPER_IDS: [&str; 2] = ["Satoshi-Harada", "satoshi"];
const DEVELOPER_PCS: [&str; 2] = ["NLM-NGY-221790", "PCH370"];
const EDIT_WORDS: [&str; 2] = ["編集可", "dbviewer:edit"];
const OFF: [&str; 9] = ["0", "false", "no", "off", "×", "x", "無効", "いいえ", "n"];
const COLS: [&str; 6] = ["管理番号", "ログインID", "PC名", "権限", "有効", "備考"];

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn network_id() -> String {
    crate::web::network_id()
}

pub fn pc_name() -> String {
    std::env::var("COMPUTERNAME").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| crate::logging::pc_name())
}

#[derive(Debug, Clone)]
pub struct Decision {
    pub edit: bool,
    pub source: String,
    pub reason: String,
    /// Python `Decision.to_dict()`(edit・source・reason・login_id・pc・path・matched・checked_at・label の順)
    pub dict: Value,
}

fn decision(edit: bool, source: &str, reason: String, login: &str, pc: &str, path: &str, matched: Vec<Value>) -> Decision {
    let dict = json!({"edit": edit, "source": source, "reason": reason, "login_id": login, "pc": pc, "path": path,
        "matched": matched, "checked_at": now(), "label": if edit { LABEL_EDIT } else { LABEL_VIEW }});
    Decision { edit, source: source.into(), reason, dict }
}

#[derive(Debug, Clone)]
pub struct Session {
    pub user_id: String,
    pub level: i64,
    pub developer: bool,
    pub last_seen: f64,
    pub checked_at: f64,
    pub source: String,
    pub rights: Option<Value>,
}

impl Session {
    pub fn can_edit(&self) -> bool {
        self.level >= EDIT_LEVEL
    }
    pub fn label(&self) -> &'static str {
        if self.can_edit() { LABEL_EDIT } else { LABEL_VIEW }
    }
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

fn val_str(v: Option<&Value>) -> String {
    v.map(value_text).unwrap_or_default()
}

pub fn enabled(v: Option<&Value>) -> bool {
    !OFF.contains(&norm_key(&val_str(v)).as_str())
}

fn applies(r: &Map<String, Value>, login: &str, pc: &str) -> bool {
    let (rid, rpc) = (norm_key(&val_str(r.get("ログインID"))), norm_key(&val_str(r.get("PC名"))));
    if rid.is_empty() && rpc.is_empty() {
        return false;
    }
    (rid.is_empty() || rid == norm_key(login)) && (rpc.is_empty() || rpc == norm_key(pc))
}

fn is_edit(v: Option<&Value>) -> bool {
    let n = norm_key(&val_str(v));
    EDIT_WORDS.iter().any(|w| norm_key(w) == n)
}

pub struct Auth<'a> {
    pub us: &'a UserSettings,
    pub conf: &'a AppConfig,
}

impl<'a> Auth<'a> {
    pub fn new(us: &'a UserSettings, conf: &'a AppConfig) -> Self {
        Auth { us, conf }
    }

    fn cache_file(&self) -> std::path::PathBuf {
        self.conf.local_dir("runtime").join("access_rights.json")
    }

    pub fn read_rows(path: &std::path::Path) -> Result<Vec<Map<String, Value>>, String> {
        if !path.is_file() {
            return Err(format!("見つかりません: {}", path.display()));
        }
        let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI).map_err(|e| e.to_string())?;
        let _ = c.busy_timeout(Duration::from_secs(3));
        if !crate::db::table_exists_any(&c, "アクセス権限") {
            return Err(format!("{} に「アクセス権限」の表がありません", path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()));
        }
        read_rows(&c, "アクセス権限").map_err(|e| e.to_string())
    }

    /// この人・この端末は 編集可 か 閲覧のみ か(Python `access_rights.evaluate`)。
    pub fn evaluate(&self, login: &str, pc: &str) -> Decision {
        let sf = SettingsFile::new(self.us, self.conf);
        let path = match sf.ensure() {
            Ok(p) => p,
            Err(e) => {
                crate::logging::warn("access_rights", &format!("設定ファイルを開けません: {e}"));
                sf.path()
            }
        };
        let pstr = path.display().to_string();
        let rows = match Self::read_rows(&path) {
            Ok(r) => r,
            Err(exc) => {
                let cached: Option<Value> = std::fs::read_to_string(self.cache_file()).ok().and_then(|t| serde_json::from_str(&t).ok());
                if let Some(c) = cached.filter(|c| {
                    c.get("path").and_then(Value::as_str) == Some(&pstr)
                        && norm_key(&val_str(c.get("login_id"))) == norm_key(login)
                        && norm_key(&val_str(c.get("pc"))) == norm_key(pc)
                }) {
                    let at = c.get("checked_at").and_then(Value::as_f64).unwrap_or(0.0);
                    let when = chrono::DateTime::from_timestamp(at as i64, 0).map(|d| d.with_timezone(&chrono::Local).format("%m/%d %H:%M").to_string()).unwrap_or_default();
                    crate::logging::warn("access_rights", &format!("設定ファイルのアクセス権限を読めないので前回の結果({when})を使います: {exc}"));
                    let matched = match c.get("matched") {
                        Some(Value::Array(a)) => a.clone(),
                        _ => vec![],
                    };
                    let edit = c.get("edit").map_or(false, |v| match v {
                        Value::Bool(b) => *b,
                        Value::Number(n) => n.as_f64() != Some(0.0),
                        Value::String(s) => !s.is_empty(),
                        Value::Null => false,
                        Value::Array(a) => !a.is_empty(),
                        Value::Object(o) => !o.is_empty(),
                    });
                    return decision(edit, "cache", format!("設定ファイルに届かないので、前回({when})読めた結果を使っています: {exc}"), login, pc, &pstr, matched);
                }
                crate::logging::warn("access_rights", &format!("設定ファイルのアクセス権限を読めません(前回の結果も無いので閲覧のみ): {exc}"));
                return decision(false, "unreachable", format!("設定ファイルのアクセス権限を読めないので、閲覧のみにしています: {exc}"), login, pc, &pstr, vec![]);
            }
        };
        if rows.is_empty() {
            return decision(true, "unset", "アクセス権限の表にまだ行が無いので、誰でも編集できます(設定 → かんたん設定 → 権限 で行を足すと効き始めます)。".into(), login, pc, &pstr, vec![]);
        }
        let hit: Vec<&Map<String, Value>> = rows.iter().filter(|r| is_edit(r.get("権限")) && enabled(r.get("有効")) && applies(r, login, pc)).collect();
        let edit = !hit.is_empty();
        let reason = if edit { format!("アクセス権限の {} 行が当てはまりました({LABEL_EDIT})。", hit.len()) } else { format!("アクセス権限に、この ID・PC で {LABEL_EDIT} の行がありません。") };
        let matched: Vec<Value> = hit.iter().map(|r| Value::Object(COLS.iter().map(|k| (k.to_string(), r.get(*k).cloned().unwrap_or(Value::Null))).collect())).collect();
        let d = decision(edit, "master", reason, login, pc, &pstr, matched);
        let _ = std::fs::create_dir_all(self.cache_file().parent().unwrap());
        let _ = std::fs::write(self.cache_file(), crate::trace::py_json(&d.dict));
        d
    }

    /// Access.log に 1 行(VBA と同じ: 日時 TAB PC TAB OS TAB ユーザー TAB 文 TAB VER。cp932・CRLF)。
    pub fn access_log(&self, message: &str) -> bool {
        if self.us.get("access_log") == Some(Value::Bool(false)) {
            return false;
        }
        let shared = Shared::new(self.us, self.conf);
        if !shared.is_set() {
            return false;
        }
        let path = shared.server_dir().join("Access.log");
        let host = std::env::var("COMPUTERNAME").ok().filter(|s| !s.is_empty()).unwrap_or_else(crate::logging::pc_name);
        let line = [chrono::Local::now().format("%Y/%m/%d %H:%M:%S").to_string(), host, os_info(), network_id(), message.to_string(), self.conf.version_label()].join("\t");
        let (bytes, _, _) = encoding_cp932(&(line + "\r\n"));
        match std::fs::OpenOptions::new().create(true).append(true).open(&path).and_then(|mut f| std::io::Write::write_all(&mut f, &bytes)) {
            Ok(()) => true,
            Err(e) => {
                crate::logging::warn("access_log", &format!("Access.log に書けませんでした({}): {e}", path.display()));
                false
            }
        }
    }

    fn rights_session(&self) -> Session {
        let (id, pc) = (network_id(), pc_name());
        let d = self.evaluate(&id, &pc);
        let dev = DEVELOPER_IDS.contains(&id.as_str()) || DEVELOPER_PCS.contains(&pc.as_str());
        self.access_log("認証成功");
        self.us.save("last_user", Value::String(id.clone()));
        let t = now();
        Session { user_id: id, level: if d.edit || dev { EDIT_LEVEL } else { VIEW_LEVEL }, developer: dev, last_seen: t, checked_at: t, source: d.source, rights: Some(d.dict) }
    }

    fn expired(&self, s: &Session) -> bool {
        let minutes = self.us.get("relogin_minutes").and_then(|v| v.as_i64()).unwrap_or(0);
        minutes > 0 && now() - s.last_seen > (minutes * 60) as f64
    }

    /// いまのログイン(無操作で切れていれば消して None)。
    pub fn current(&self) -> Option<Session> {
        let mut g = SESSION.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = g.as_ref() {
            if self.expired(s) {
                crate::logging::info("auth", &format!("無操作だったので権限を読み直します: {}", s.user_id));
                *g = None;
            }
        }
        g.clone()
    }

    /// いまのセッション。無ければ始める。古ければ読み直す(Python は裏のスレッド。ここではその場で)。
    pub fn ensure(&self) -> Session {
        match self.current() {
            None => self.sign_in(),
            Some(s) if now() - s.checked_at > RECHECK_SEC => {
                let fresh = self.rights_session();
                let mut g = SESSION.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(cur) = g.as_mut() {
                    if cur.level != fresh.level {
                        crate::logging::info("auth", &format!("権限が変わりました: {} → {}", cur.label(), fresh.label()));
                    }
                    cur.level = fresh.level;
                    cur.rights = fresh.rights.clone();
                    cur.source = fresh.source.clone();
                    cur.checked_at = now();
                }
                g.clone().unwrap_or(fresh)
            }
            Some(s) => s,
        }
    }

    /// 権限を引き直して、セッションを始め直す(Python `sign_in`)。
    pub fn sign_in(&self) -> Session {
        let s = self.rights_session();
        crate::logging::info("auth", &format!("権限: {} / {} → {}({})", s.user_id, pc_name(), s.label(), s.source));
        *SESSION.lock().unwrap_or_else(|e| e.into_inner()) = Some(s.clone());
        s
    }

    pub fn touch(&self) {
        if let Some(s) = SESSION.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            s.last_seen = now();
        }
    }

    pub fn level(&self) -> i64 {
        self.current().map(|s| s.level).unwrap_or(0)
    }
}

/// いまのログイン(記録に添える。切れたかどうかは見ない)。
pub fn current_session() -> Option<Session> {
    SESSION.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn end() {
    *SESSION.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn required_level(mode: &str) -> i64 {
    match mode {
        "新規" | "削除" => 3,
        "修正" => 2,
        _ => 0,
    }
}

/// Python `access_log.os_info`: Windows は `platform.system() release (version)`、ほかは platform.platform() に近いもの。
fn os_info() -> String {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct OsVersionInfoW { size: u32, major: u32, minor: u32, build: u32, platform: u32, csd: [u16; 128] }
        #[link(name = "ntdll")]
        extern "system" {
            fn RtlGetVersion(info: *mut OsVersionInfoW) -> i32;
        }
        let mut v = OsVersionInfoW { size: std::mem::size_of::<OsVersionInfoW>() as u32, major: 0, minor: 0, build: 0, platform: 0, csd: [0; 128] };
        if unsafe { RtlGetVersion(&mut v) } == 0 {
            // Python 3.12 の platform.release(): ビルド 22000 以上は "11"
            let release = if v.major == 10 && v.build >= 22000 { "11".to_string() } else { v.major.to_string() };
            return format!("Windows {release} ({}.{}.{})", v.major, v.minor, v.build);
        }
        "Windows".into()
    }
    #[cfg(not(windows))]
    {
        std::env::consts::OS.into()
    }
}

/// cp932 で書く(書けない文字は ?。Python の errors="replace" と同じ)。
pub fn encoding_cp932(s: &str) -> (Vec<u8>, &'static str, bool) {
    let mut out = Vec::with_capacity(s.len());
    let mut buf = [0u8; 4];
    for ch in s.chars() {
        let (b, _, bad) = encoding_rs::SHIFT_JIS.encode(ch.encode_utf8(&mut buf));
        if bad { out.push(b'?') } else { out.extend_from_slice(&b) }
    }
    (out, "cp932", false)
}
