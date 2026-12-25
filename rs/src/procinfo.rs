//! プロセスの生死と起動時刻(Python 版 `launch_guard` / `office_bridge.procs` と同じ考え方)。
//! PID は使い回されるので、PID と起動時刻が両方合うときだけ「同じプロセス」とみなす(0.44.0)。

/// そのプロセスが起動した時刻(time.time() と同じ物差しの秒)。分からなければ None。
pub fn start_epoch(pid: u32) -> Option<f64> {
    imp::start_epoch(pid)
}

/// そのプロセスが居るか(終わってゾンビのものは居ない扱い)。
pub fn is_alive(pid: u32) -> bool {
    pid > 0 && imp::is_alive(pid)
}

/// 終わらせる(照合は呼ぶ側)。
pub fn terminate(pid: u32) {
    imp::terminate(pid)
}

pub fn own_start_epoch() -> f64 {
    start_epoch(std::process::id()).unwrap_or(0.0)
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    };

    pub fn start_epoch(pid: u32) -> Option<f64> {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                return None;
            }
            let mut c = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let (mut e, mut k, mut u) = (c, c, c);
            let alive = WaitForSingleObject(h, 0) != WAIT_OBJECT_0;
            let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0;
            CloseHandle(h);
            if !ok || !alive {
                return None;
            }
            let ft = ((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64;
            Some(ft as f64 / 1e7 - 11644473600.0)
        }
    }

    pub fn is_alive(pid: u32) -> bool {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                // 開けない = 居ないか、別の利用者のもの。自分の利用者のプロセスは必ず開ける
                return false;
            }
            let alive = WaitForSingleObject(h, 0) != WAIT_OBJECT_0;
            CloseHandle(h);
            alive
        }
    }

    pub fn terminate(pid: u32) {
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !h.is_null() {
                TerminateProcess(h, 1);
                CloseHandle(h);
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    fn stat_fields(pid: u32) -> Option<Vec<String>> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let rest = &stat[stat.rfind(')')? + 2..];
        Some(rest.split_whitespace().map(str::to_string).collect())
    }

    pub fn start_epoch(pid: u32) -> Option<f64> {
        let f = stat_fields(pid)?;
        if f.first().map(String::as_str) == Some("Z") {
            return None;
        }
        let ticks: f64 = f.get(19)?.parse().ok()?;
        let btime: f64 = std::fs::read_to_string("/proc/stat")
            .ok()?
            .lines()
            .find(|l| l.starts_with("btime"))?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()?;
        Some(btime + ticks / 100.0) // CLK_TCK は Linux ではほぼ 100
    }

    pub fn is_alive(pid: u32) -> bool {
        match stat_fields(pid) {
            Some(f) => f.first().map(String::as_str) != Some("Z"),
            None => false,
        }
    }

    pub fn terminate(pid: u32) {
        let _ = std::process::Command::new("kill").arg(pid.to_string()).status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_process_is_alive_with_start_time() {
        let me = std::process::id();
        assert!(is_alive(me));
        let t = start_epoch(me).expect("起動時刻");
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
        assert!(t <= now + 2.0 && t > now - 86400.0 * 30.0, "{t} {now}");
    }

    #[test]
    fn missing_process_is_not_alive() {
        assert!(!is_alive(0));
        assert!(!is_alive(4_000_000));
    }
}
