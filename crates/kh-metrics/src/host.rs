//! Host metrics from `/proc` and `statvfs`, the same sources `top`, `free`
//! and `df` use. Parsers are separate from file reads so they are tested on
//! fixed text.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::MetricsError;

/// One host sample; the columns of `metrics.db`'s `host_samples`.
/// Network counters are cumulative bytes since boot; rates are derived
/// when reading.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HostSample {
    pub at: i64,
    pub cpu_pct: f64,
    pub load1: f64,
    pub mem_used: u64,
    pub mem_total: u64,
    pub swap_used: u64,
    pub disk_used: u64,
    pub disk_total: u64,
    pub net_rx_bytes: u64,
    pub net_tx_bytes: u64,
}

impl HostSample {
    pub fn mem_pct(&self) -> f64 {
        pct(self.mem_used, self.mem_total)
    }

    pub fn disk_pct(&self) -> f64 {
        pct(self.disk_used, self.disk_total)
    }
}

fn pct(used: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        used as f64 * 100.0 / total as f64
    }
}

/// Aggregate CPU jiffies from the first line of `/proc/stat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CpuTimes {
    pub busy: u64,
    pub total: u64,
}

pub fn parse_proc_stat(text: &str) -> Option<CpuTimes> {
    let line = text.lines().find(|l| l.starts_with("cpu "))?;
    let fields: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    // user nice system idle iowait irq softirq steal [guest guest_nice]
    // guest time is already counted in user/nice, so it is not added again.
    let total: u64 = fields.iter().take(8).sum();
    let idle = fields.get(3)? + fields.get(4).copied().unwrap_or(0);
    Some(CpuTimes {
        busy: total.saturating_sub(idle),
        total,
    })
}

/// CPU busy percentage between two readings (all cores = 100 %).
pub fn cpu_pct(prev: CpuTimes, now: CpuTimes) -> f64 {
    let total = now.total.saturating_sub(prev.total);
    if total == 0 {
        return 0.0;
    }
    now.busy.saturating_sub(prev.busy) as f64 * 100.0 / total as f64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Memory {
    pub used: u64,
    pub total: u64,
    pub swap_used: u64,
}

/// `used` is `MemTotal - MemAvailable`, as `free` reports it.
pub fn parse_meminfo(text: &str) -> Option<Memory> {
    let kib = |key: &str| -> Option<u64> {
        let line = text.lines().find(|l| l.split(':').next() == Some(key))?;
        line.split_whitespace().nth(1)?.parse::<u64>().ok()
    };
    let total = kib("MemTotal")?;
    let available = kib("MemAvailable")?;
    let swap_total = kib("SwapTotal").unwrap_or(0);
    let swap_free = kib("SwapFree").unwrap_or(0);
    Some(Memory {
        used: total.saturating_sub(available) * 1024,
        total: total * 1024,
        swap_used: swap_total.saturating_sub(swap_free) * 1024,
    })
}

pub fn parse_loadavg(text: &str) -> Option<f64> {
    text.split_whitespace().next()?.parse().ok()
}

/// Interfaces that carry container-internal traffic, not host traffic.
fn is_virtual(iface: &str) -> bool {
    iface == "lo"
        || iface.starts_with("veth")
        || iface.starts_with("docker")
        || iface.starts_with("br-")
}

/// Total received and sent bytes over the host's real interfaces.
pub fn parse_net_dev(text: &str) -> Option<(u64, u64)> {
    let mut rx = 0u64;
    let mut tx = 0u64;
    for line in text.lines().skip(2) {
        let (iface, rest) = line.split_once(':')?;
        if is_virtual(iface.trim()) {
            continue;
        }
        let cols: Vec<&str> = rest.split_whitespace().collect();
        rx = rx.saturating_add(cols.first()?.parse().ok()?);
        tx = tx.saturating_add(cols.get(8)?.parse().ok()?);
    }
    Some((rx, tx))
}

/// Reads host metrics; keeps the previous CPU reading to compute a rate.
#[derive(Debug)]
pub struct HostCollector {
    proc_root: PathBuf,
    disk_path: PathBuf,
    prev_cpu: Option<CpuTimes>,
}

impl HostCollector {
    /// `proc_root` is normally `/proc`; `disk_path` the filesystem holding
    /// Keelhost's data (normally `/`).
    pub fn new(proc_root: impl Into<PathBuf>, disk_path: impl Into<PathBuf>) -> Self {
        Self {
            proc_root: proc_root.into(),
            disk_path: disk_path.into(),
            prev_cpu: None,
        }
    }

    fn read(&self, name: &str) -> Result<String, MetricsError> {
        let path = self.proc_root.join(name);
        std::fs::read_to_string(&path).map_err(|source| MetricsError::Read {
            path: path.display().to_string(),
            source,
        })
    }

    /// Takes one sample. The first call reports CPU usage since boot.
    pub fn sample(&mut self, at: i64) -> Result<HostSample, MetricsError> {
        let cpu = parse_proc_stat(&self.read("stat")?).ok_or(MetricsError::Parse("stat"))?;
        let mem = parse_meminfo(&self.read("meminfo")?).ok_or(MetricsError::Parse("meminfo"))?;
        let load1 = parse_loadavg(&self.read("loadavg")?).ok_or(MetricsError::Parse("loadavg"))?;
        let (net_rx_bytes, net_tx_bytes) =
            parse_net_dev(&self.read("net/dev")?).ok_or(MetricsError::Parse("net/dev"))?;
        let (disk_used, disk_total) = disk_usage(&self.disk_path)?;
        let cpu_pct = cpu_pct(self.prev_cpu.unwrap_or_default(), cpu);
        self.prev_cpu = Some(cpu);
        Ok(HostSample {
            at,
            cpu_pct,
            load1,
            mem_used: mem.used,
            mem_total: mem.total,
            swap_used: mem.swap_used,
            disk_used,
            disk_total,
            net_rx_bytes,
            net_tx_bytes,
        })
    }
}

/// Used and total bytes as `df` counts them: total is used plus what an
/// unprivileged user may still write, so the percentage matches `df`.
pub fn disk_usage(path: &Path) -> Result<(u64, u64), MetricsError> {
    let st = rustix::fs::statvfs(path).map_err(|e| MetricsError::Read {
        path: path.display().to_string(),
        source: e.into(),
    })?;
    let frsize = st.f_frsize;
    let used = st
        .f_blocks
        .saturating_sub(st.f_bfree)
        .saturating_mul(frsize);
    let avail = st.f_bavail.saturating_mul(frsize);
    Ok((used, used.saturating_add(avail)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAT_A: &str = "cpu  100 0 50 800 50 0 0 0 0 0\ncpu0 1 2 3 4\n";
    const STAT_B: &str = "cpu  160 0 70 900 70 0 0 0 0 0\n";

    #[test]
    fn cpu_rate_between_two_readings() {
        let a = parse_proc_stat(STAT_A).unwrap();
        let b = parse_proc_stat(STAT_B).unwrap();
        assert_eq!(
            a,
            CpuTimes {
                busy: 150,
                total: 1000
            }
        );
        // 80 busy out of 200 elapsed jiffies.
        assert!((cpu_pct(a, b) - 40.0).abs() < 1e-9);
        assert_eq!(cpu_pct(b, b), 0.0);
    }

    #[test]
    fn meminfo_like_free() {
        let text = "MemTotal:        1000 kB\nMemFree:          100 kB\nMemAvailable:     400 kB\nSwapTotal:        200 kB\nSwapFree:         150 kB\n";
        let m = parse_meminfo(text).unwrap();
        assert_eq!(m.total, 1000 * 1024);
        assert_eq!(m.used, 600 * 1024);
        assert_eq!(m.swap_used, 50 * 1024);
        assert!(parse_meminfo("MemTotal: 1 kB\n").is_none());
    }

    #[test]
    fn net_dev_skips_virtual_interfaces() {
        let text = "Inter-|   Receive                                                |  Transmit\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n    lo: 999 1 0 0 0 0 0 0 999 1 0 0 0 0 0 0\n  eth0: 1000 10 0 0 0 0 0 0 2000 20 0 0 0 0 0 0\ndocker0: 5 1 0 0 0 0 0 0 5 1 0 0 0 0 0 0\nvethab12: 7 1 0 0 0 0 0 0 7 1 0 0 0 0 0 0\n  ens4: 1 1 0 0 0 0 0 0 2 1 0 0 0 0 0 0\n";
        assert_eq!(parse_net_dev(text), Some((1001, 2002)));
    }

    #[test]
    fn collector_reads_a_proc_tree() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("net")).unwrap();
        std::fs::write(root.join("stat"), STAT_A).unwrap();
        std::fs::write(
            root.join("meminfo"),
            "MemTotal: 2048 kB\nMemAvailable: 1024 kB\n",
        )
        .unwrap();
        std::fs::write(root.join("loadavg"), "0.50 0.40 0.30 1/100 42\n").unwrap();
        std::fs::write(
            root.join("net/dev"),
            "h1\nh2\n eth0: 10 0 0 0 0 0 0 0 20 0 0 0 0 0 0 0\n",
        )
        .unwrap();
        let mut c = HostCollector::new(root, root);
        let first = c.sample(1).unwrap();
        assert!((first.cpu_pct - 15.0).abs() < 1e-9);
        std::fs::write(root.join("stat"), STAT_B).unwrap();
        let second = c.sample(2).unwrap();
        assert!((second.cpu_pct - 40.0).abs() < 1e-9);
        assert_eq!(second.mem_used, 1024 * 1024);
        assert!((second.mem_pct() - 50.0).abs() < 1e-9);
        assert_eq!((second.net_rx_bytes, second.net_tx_bytes), (10, 20));
        assert!((second.load1 - 0.5).abs() < 1e-9);
        assert!(second.disk_total >= second.disk_used && second.disk_total > 0);
    }
}
