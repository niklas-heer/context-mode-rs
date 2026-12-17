//! CPU time and memory of a running process from `/proc`. On other systems the values are missing.

use std::fs;

/// On-CPU time in milliseconds: all live threads exactly, plus ended children that the process waited for (in steps
/// of 10 ms, which is all that Linux tells).
pub fn cpu_ms(pid: u32) -> Option<f64> {
    let mut ns = 0_u64;
    for task in fs::read_dir(format!("/proc/{pid}/task")).ok()?.flatten() {
        let stat = fs::read_to_string(task.path().join("schedstat")).unwrap_or_default();
        ns += stat
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
    }
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    let ticks = [13, 14]
        .iter()
        .filter_map(|&i| fields.get(i)?.parse::<u32>().ok())
        .sum::<u32>();
    let micros = u32::try_from(ns / 1_000).ok()?;
    Some(f64::from(micros) / 1e3 + f64::from(ticks) * 10.0)
}

fn status_mib(pid: u32, key: &str) -> Option<f64> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let line = status.lines().find_map(|l| l.strip_prefix(key))?;
    let kib: u32 = line
        .trim_start_matches(':')
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    Some(f64::from(kib) / 1024.0)
}

/// Largest resident set since the program started.
pub fn peak_rss_mib(pid: u32) -> Option<f64> {
    status_mib(pid, "VmHWM")
}

/// Resident set now.
pub fn rss_mib(pid: u32) -> Option<f64> {
    status_mib(pid, "VmRSS")
}

/// Direct children that are running now.
pub fn children(pid: u32) -> usize {
    fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).map_or(0, |c| c.split_whitespace().count())
}
