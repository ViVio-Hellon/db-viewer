//! 見る DB はどれか(Python 版 `shared_db.configured` / `db_path` / `server_dir` / `probe`)。
//! 0.18.0 までの 5 つの設定しか無い PC は、指していたファイルを 1 回だけ「DB ファイル」に移す。
//! まだ選んでいない PC は、設定ファイルの接続先のいちばん上。

use crate::app_config::{app_root, AppConfig};
use crate::paths::resolve_dir;
use crate::settings_file::{value_text, SettingsFile};
use crate::user_settings::UserSettings;
use serde_json::Value;
use std::path::PathBuf;

/// (progNo, 本体の .accdb, オンライン時のフォルダ)。Python `config.PROFILES` と同じ。
const PROFILES: [(i64, &str, &str); 7] = [
    (1, "ISO文書台帳管理.accdb", r"\\nlmsrvngy03\各課共有\0109_仕上課\04 ISO\ISO管理台帳"),
    (2, "00_マスタ.accdb", r"\\Nlmfangyshrd\DocuWorks\0000_共通\003_化学物質管理"),
    (3, "仮払出納帳.accdb", r"\\nlmfangyshrd\各課共有\0102_事務課\総務／環境伝票など\仮払出納帳"),
    (4, "作業標準管理システム.accdb", r"\\nlmfangyshrd\各課共有\0130_日軽稲沢\梱包課\AIM\【■】_参照用ファイル\作業標準DB"),
    (5, "技革保管リスト.accdb", r"\\nlmsrvngy03\各課共有\0110_技術室\003_技革-板ｻﾝﾌﾟﾙ"),
    (6, "4M管理.accdb", r"\\nlmsrvngy03\各課共有\0109_仕上課"),
    (7, "仕上課人事データベース.accdb", r"\\nlmsrvngy03\各課共有\0109_仕上課\データベース"),
];
const DEFAULT_PROG_NO: i64 = 4;
const LEGACY_KEYS: [&str; 5] = ["prog_no", "online", "server_dir", "local_dir", "db_file"];

fn profile(no: i64) -> (i64, &'static str, &'static str) {
    PROFILES.iter().copied().find(|p| p.0 == no).unwrap_or(PROFILES[3])
}

pub struct Shared<'a> {
    pub us: &'a UserSettings,
    pub conf: &'a AppConfig,
}

impl<'a> Shared<'a> {
    pub fn new(us: &'a UserSettings, conf: &'a AppConfig) -> Self {
        Shared { us, conf }
    }

    pub fn configured(&self) -> String {
        let text = match self.us.get("db_path") {
            None => {
                let m = self.migrate_legacy();
                if m.is_empty() { self.first_registered() } else { m }
            }
            Some(v) => value_text(&v),
        };
        text.trim().to_string()
    }

    fn first_registered(&self) -> String {
        let sf = SettingsFile::new(self.us, self.conf);
        let Ok(dbs) = sf.dbs() else { return String::new() };
        let Some(first) = dbs.first() else { return String::new() };
        let p = first.get("パス").map(value_text).unwrap_or_default();
        self.us.save("db_path", Value::String(p.clone()));
        p
    }

    fn migrate_legacy(&self) -> String {
        let data = self.us.load_all();
        if !LEGACY_KEYS.iter().any(|k| data.contains_key(*k)) {
            return String::new();
        }
        let no = data.get("prog_no").and_then(|v| v.as_i64().or_else(|| v.as_str()?.trim().parse().ok())).unwrap_or(DEFAULT_PROG_NO);
        let prof = profile(no);
        let root = app_root();
        let text = |k: &str| data.get(k).map(value_text).unwrap_or_default();
        let folder = if data.get("online") == Some(&Value::Bool(false)) {
            resolve_dir(&text("local_dir"), &root)
        } else {
            let s = text("server_dir");
            resolve_dir(if s.is_empty() { prof.2 } else { &s }, &root)
        };
        let stem = std::path::Path::new(prof.1).file_stem().unwrap().to_string_lossy().into_owned();
        let file = { let f = text("db_file"); if f.is_empty() { format!("{stem}.sqlite3") } else { f } };
        let path = folder.join(file).display().to_string();
        self.us.save("db_path", Value::String(path.clone()));
        for k in LEGACY_KEYS {
            self.us.delete(k);
        }
        crate::logging::info("shared_db", &format!("接続先を DB ファイル 1 つに移しました: {path}"));
        path
    }

    pub fn is_set(&self) -> bool {
        !self.configured().is_empty()
    }

    pub fn db_path(&self) -> PathBuf {
        let t = self.configured();
        if t.is_empty() { PathBuf::new() } else { resolve_dir(&t, &app_root()) }
    }

    /// DB ファイルのあるフォルダ(VBA `SrvPath`)。決めていなければアプリのフォルダ。
    pub fn server_dir(&self) -> PathBuf {
        if self.is_set() { self.db_path().parent().map(|p| p.to_path_buf()).unwrap_or_default() } else { app_root() }
    }

    pub fn mtime(&self) -> Option<f64> {
        if !self.is_set() {
            return None;
        }
        let m = std::fs::metadata(self.db_path()).ok()?;
        if !m.is_file() {
            return None;
        }
        Some(m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64())
    }
}
