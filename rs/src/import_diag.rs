//! 取り込みの診断記録(取り込み診断_PC名_YYYYMMDD.log。Python 版 `dbviewer/import_diag.py`)。
//!
//! 何を読んで、何を足し・入れ替え・作り直したか、書く前の控えはどこかを 1 か所に残す。書けなくても処理は止めない。

use crate::app_config::AppConfig;
use std::io::Write;
use std::path::PathBuf;

pub fn path_for() -> PathBuf {
    crate::logging::current_dir().join(format!("{}_取り込み診断_{}_{}.log", crate::logging::TOOL_LOG_NAME, crate::trace::pc_name(), chrono::Local::now().format("%Y%m%d")))
}

/// 1 行(複数行でもよい)を足す。
pub fn write(_conf: &AppConfig, text: &str) {
    let path = path_for();
    let r = (|| -> std::io::Result<()> {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
        let now = chrono::Local::now().format("%H:%M:%S").to_string();
        let lines: Vec<&str> = if text.is_empty() { vec![""] } else { text.lines().collect() };
        for l in lines {
            f.write_all(format!("{now} {l}\n").as_bytes())?;
        }
        Ok(())
    })();
    let _ = r;
}
