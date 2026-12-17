//! CPU time and memory of a running process from `/proc`. On other systems the values are missing.

use std::fs;

/// On-CPU time in milliseconds of all threads, ended ones included, and of ended children that the process waited for.
/// Linux tells that in steps of 10 ms, so only the mean of many calls is useful. The exact time of the live threads is
/// used when it is larger, as for a process that has just started.
pub fn cpu_ms(pid: u32) -> Option<f64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let ticks = stat
        .rsplit_once(')')?
        .1
        .split_whitespace()
        .skip(11)
        .take(4)
        .filter_map(|n| n.parse::<u32>().ok())
        .sum::<u32>();
    let live = fs::read_dir(format!("/proc/{pid}/task"))
        .ok()?
        .flatten()
        .filter_map(|task| {
            let stat = fs::read_to_string(task.path().join("schedstat")).ok()?;
            stat.split_whitespace().next()?.parse::<u64>().ok()
        })
        .sum::<u64>();
    let live = f64::from(u32::try_from(live / 1_000).ok()?) / 1e3;
    Some(live.max(f64::from(ticks) * 10.0))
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
