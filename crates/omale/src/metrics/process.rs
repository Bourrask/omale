//! Linux only (`/proc`); elsewhere the families are declared empty.

use super::registry::ScrapeFamily;

pub(super) fn process_families() -> Vec<ScrapeFamily> {
    let mut cpu = ScrapeFamily::counter(
        "process_cpu_seconds",
        "User + system CPU time consumed by this process",
    );
    let mut rss = ScrapeFamily::gauge(
        "process_resident_memory_bytes",
        "Resident memory of this process",
    );
    let mut vsz = ScrapeFamily::gauge(
        "process_virtual_memory_bytes",
        "Virtual memory of this process",
    );
    let mut fds = ScrapeFamily::gauge("process_open_fds", "Open file descriptors");
    let mut max_fds = ScrapeFamily::gauge("process_max_fds", "File descriptor limit");
    let mut threads = ScrapeFamily::gauge("process_threads", "OS threads of this process");
    if let Some(p) = proc_stats() {
        cpu.push(&[], p.cpu_seconds);
        rss.push(&[], p.rss_bytes);
        vsz.push(&[], p.vsize_bytes);
        threads.push(&[], p.threads);
        if let Some(n) = p.open_fds {
            fds.push(&[], n);
        }
        if let Some(n) = p.max_fds {
            max_fds.push(&[], n);
        }
    }
    vec![cpu, rss, vsz, fds, max_fds, threads]
}

struct ProcStats {
    cpu_seconds: f64,
    rss_bytes: f64,
    vsize_bytes: f64,
    threads: f64,
    open_fds: Option<f64>,
    max_fds: Option<f64>,
}

#[cfg(target_os = "linux")]
fn proc_stats() -> Option<ProcStats> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    parse_proc_stat(&stat, clock_ticks(), page_size()).map(|stat| ProcStats {
        cpu_seconds: stat.cpu_seconds,
        rss_bytes: stat.rss_bytes,
        vsize_bytes: stat.vsize_bytes,
        threads: stat.threads,
        open_fds: std::fs::read_dir("/proc/self/fd")
            .ok()
            .map(|d| d.count() as f64),
        max_fds: std::fs::read_to_string("/proc/self/limits")
            .ok()
            .and_then(|l| parse_max_open_files(&l)),
    })
}

#[cfg(not(target_os = "linux"))]
fn proc_stats() -> Option<ProcStats> {
    None
}

#[cfg(target_os = "linux")]
fn clock_ticks() -> f64 {
    // SAFETY: sysconf reads a constant system configuration value.
    let t = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if t > 0 {
        t as f64
    } else {
        100.0
    }
}

#[cfg(target_os = "linux")]
fn page_size() -> f64 {
    // SAFETY: sysconf reads a constant system configuration value.
    let p = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if p > 0 {
        p as f64
    } else {
        4096.0
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, PartialEq)]
struct ProcStat {
    cpu_seconds: f64,
    rss_bytes: f64,
    vsize_bytes: f64,
    threads: f64,
}

/// The field number (`man 5 proc`) of the first field after the
/// parenthesised command name: field 3, the state.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const FIRST_FIELD_AFTER_COMM: usize = 3;

/// Fields are counted from the last `)` (the command name may hold spaces and
/// parentheses): utime 14, stime 15, num_threads 20, vsize 23, rss 24 (in
/// pages).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_proc_stat(stat: &str, ticks: f64, page: f64) -> Option<ProcStat> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let at =
        |field: usize| -> Option<f64> { fields.get(field - FIRST_FIELD_AFTER_COMM)?.parse().ok() };
    Some(ProcStat {
        cpu_seconds: (at(14)? + at(15)?) / ticks,
        rss_bytes: at(24)? * page,
        vsize_bytes: at(23)?,
        threads: at(20)?,
    })
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_max_open_files(limits: &str) -> Option<f64> {
    let line = limits.lines().find(|l| l.starts_with("Max open files"))?;
    line["Max open files".len()..]
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_stat() {
        // comm with a space and a parenthesis, as the kernel allows.
        let stat = "42 (my (cool) app) S 1 42 42 0 -1 4194560 100 0 0 0 250 50 0 0 20 0 \
                    7 0 12345 104857600 2560 18446744073709551615";
        let p = parse_proc_stat(stat, 100.0, 4096.0).unwrap();
        assert_eq!(p.cpu_seconds, 3.0);
        assert_eq!(p.rss_bytes, 2560.0 * 4096.0);
        assert_eq!(p.vsize_bytes, 104_857_600.0);
        assert_eq!(p.threads, 7.0);
        let limits = "Limit                     Soft Limit           Hard Limit           Units\n\
                      Max open files            1024                 524288               files\n";
        assert_eq!(parse_max_open_files(limits), Some(1024.0));
    }
}
