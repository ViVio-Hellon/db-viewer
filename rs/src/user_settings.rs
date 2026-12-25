//! この PC の設定(user_config.json)。Python 版 `dbviewer/user_settings.py`(0.46.3)と同じ決まり:
//! - 隣に書いてから差し替える(途中の姿を見せない)。書き終えた中身を `.bak` に控える
//! - 読めない(書いている途中に見えた)ときは少し待って読み直す。だめなら `.bak` で続ける
//! - 書式は Python と同じ(UTF-8・字下げ 2・日本語はそのまま)

use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

static LOCK: Mutex<()> = Mutex::new(());
const READ_TRIES: u32 = 5;
pub const HIDDEN_IN_LOG: [&str; 2] = ["admin_password", "password"];

pub struct UserSettings {
    path: PathBuf,
}

fn backup_path(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".bak");
    PathBuf::from(s)
}

/// (中身, 読めたか)。ファイルが無いのは「空で読めた」。
fn read(path: &Path) -> (Map<String, Value>, bool) {
    for i in 0..READ_TRIES {
        match std::fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(Value::Object(m)) => return (m, true),
                Ok(_) => return (Map::new(), true),
                Err(_) => {}
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Map::new(), true),
            Err(_) => {}
        }
        std::thread::sleep(Duration::from_millis(50 * (i as u64 + 1)));
    }
    (Map::new(), false)
}

/// Python の `json.dumps(data, ensure_ascii=False, indent=2)` と同じ形。
pub fn to_python_json(v: &Value) -> String {
    let mut buf = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(b"  ");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
    serde::Serialize::serialize(v, &mut ser).expect("JSON にできない値");
    let s = String::from_utf8(buf).expect("UTF-8");
    // Python は空の辞書・配列を "{}" "[]" と書く(serde_json も同じ)。区切りの ": " も同じ
    s
}

impl UserSettings {
    pub fn new(path: PathBuf) -> Self {
        UserSettings { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load_all(&self) -> Map<String, Value> {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        self.load_all_locked()
    }

    fn load_all_locked(&self) -> Map<String, Value> {
        if !self.path.exists() {
            return Map::new();
        }
        let (data, ok) = read(&self.path);
        if ok {
            return data;
        }
        let (bak, ok_bak) = read(&backup_path(&self.path));
        if ok_bak && !bak.is_empty() {
            crate::logging::warn("user_settings", &format!("設定ファイルが壊れていたので、控えの内容で続けます: {}", backup_path(&self.path).display()));
            return bak;
        }
        crate::logging::warn("user_settings", "設定ファイルを読めませんでした(既定値で続行)");
        Map::new()
    }

    pub fn get(&self, key: &str) -> Option<Value> {
        self.load_all().get(key).cloned()
    }

    pub fn get_str(&self, key: &str) -> String {
        match self.get(key) {
            Some(Value::String(s)) => s,
            _ => String::new(),
        }
    }

    fn write(&self, data: &Map<String, Value>) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut tmp = self.path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, to_python_json(&Value::Object(data.clone())))?;
        let mut last = None;
        for i in 0..10u64 {
            match std::fs::rename(&tmp, &self.path) {
                Ok(()) => {
                    last = None;
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    last = Some(e);
                    std::thread::sleep(Duration::from_millis(50 * (i + 1)));
                }
                Err(e) => return Err(e),
            }
        }
        if let Some(e) = last {
            return Err(e);
        }
        let _ = std::fs::copy(&self.path, backup_path(&self.path));
        Ok(())
    }

    pub fn save(&self, key: &str, value: Value) -> bool {
        let shown = if HIDDEN_IN_LOG.contains(&key) { "(伏せます)".to_string() } else { python_repr(&value) };
        {
            let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut data = self.load_all_locked();
            data.insert(key.to_string(), value);
            if let Err(e) = self.write(&data) {
                crate::logging::warn("user_settings", &format!("設定ファイルに書けませんでした: {e}"));
                return false;
            }
        }
        crate::logging::info("user_settings", &format!("設定を保存しました: {key}={shown}"));
        true
    }

    pub fn delete(&self, key: &str) -> bool {
        {
            let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut data = self.load_all_locked();
            if data.remove(key).is_none() {
                return true;
            }
            if let Err(e) = self.write(&data) {
                crate::logging::warn("user_settings", &format!("設定ファイルに書けませんでした: {e}"));
                return false;
            }
        }
        crate::logging::info("user_settings", &format!("設定を消しました: {key}"));
        true
    }
}

/// ログに出す値の書き方(Python の `%s` に近い形: 文字はそのまま、ほかは JSON)。
fn python_repr(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings() -> (tempfile::TempDir, UserSettings) {
        let d = tempfile::tempdir().unwrap();
        let s = UserSettings::new(d.path().join("user_config.json"));
        (d, s)
    }

    #[test]
    fn save_and_read_back() {
        let (_d, s) = settings();
        assert!(s.save("db_path", json!("x.sqlite3")));
        assert!(s.save("n", json!(3)));
        assert_eq!(s.get_str("db_path"), "x.sqlite3");
        let text = std::fs::read_to_string(s.path()).unwrap();
        assert_eq!(text, "{\n  \"db_path\": \"x.sqlite3\",\n  \"n\": 3\n}");
    }

    #[test]
    fn broken_file_uses_backup_and_is_not_wiped() {
        let (_d, s) = settings();
        s.save("db_path", json!("x.sqlite3"));
        s.save("log_dir", json!("L"));
        std::fs::write(s.path(), "").unwrap();
        assert_eq!(s.get_str("db_path"), "x.sqlite3");
        s.save("last_user", json!("u"));
        let all = s.load_all();
        assert_eq!(all["db_path"], "x.sqlite3");
        assert_eq!(all["log_dir"], "L");
        assert_eq!(all["last_user"], "u");
    }

    #[test]
    fn threads_do_not_lose_keys() {
        let (_d, s) = settings();
        let s = std::sync::Arc::new(s);
        s.save("db_path", json!("x"));
        let hs: Vec<_> = (0..6)
            .map(|i| {
                let s = s.clone();
                std::thread::spawn(move || {
                    for j in 0..20 {
                        s.save(&format!("k{i}"), json!(j));
                        let _ = s.get("db_path");
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        let all = s.load_all();
        assert_eq!(all["db_path"], "x");
        for i in 0..6 {
            assert_eq!(all[&format!("k{i}")], 19);
        }
    }

    #[test]
    fn python_written_file_is_readable() {
        let (_d, s) = settings();
        std::fs::write(s.path(), "{\n  \"db_path\": \"\\\\\\\\server\\\\共有\\\\a.sqlite3\",\n  \"access_log\": false\n}").unwrap();
        assert_eq!(s.get_str("db_path"), r"\\server\共有\a.sqlite3");
        assert_eq!(s.get("access_log"), Some(json!(false)));
    }
}
