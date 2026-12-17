//! Container counters from the helper's `docker.stats` answer, turned into
//! the per-sample view kept in `metrics.db`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Cumulative counters for one container, as the helper reported them.
/// Kept independent of `kh-protocol` so this crate does not depend on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerReading {
    pub app: String,
    pub deployment: u64,
    /// `running`, `exited`, `restarting`, ...
    pub state: String,
    pub restart_count: u32,
    pub oom_killed: bool,
    pub cpu_ns: u64,
    pub mem_bytes: u64,
    pub mem_limit_bytes: u64,
    pub net_rx_bytes: u64,
    pub net_tx_bytes: u64,
    pub blk_read_bytes: u64,
    pub blk_write_bytes: u64,
    pub pids: u32,
}

/// One container at one sample time. `cpu_pct` is relative to one core
/// (200 means two full cores), like `docker stats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContainerSample {
    pub app: String,
    pub deployment: u64,
    pub state: String,
    pub restart_count: u32,
    pub oom_killed: bool,
    pub cpu_pct: f64,
    pub mem_bytes: u64,
    pub mem_limit_bytes: u64,
    pub net_rx_bytes: u64,
    pub net_tx_bytes: u64,
    pub blk_read_bytes: u64,
    pub blk_write_bytes: u64,
    pub pids: u32,
}

/// Remembers the previous CPU counter of each container to derive a rate.
#[derive(Debug, Default)]
pub struct ContainerRates {
    prev: HashMap<(String, u64), (i64, u64)>,
}

impl ContainerRates {
    /// Converts readings taken at `at` (Unix seconds). A container seen for
    /// the first time, or whose counter went backwards (restart), reports
    /// 0 % until the next sample.
    pub fn sample(&mut self, at: i64, readings: Vec<ContainerReading>) -> Vec<ContainerSample> {
        let mut next = HashMap::with_capacity(readings.len());
        let out = readings
            .into_iter()
            .map(|r| {
                let key = (r.app.clone(), r.deployment);
                let cpu_pct = match self.prev.get(&key) {
                    Some(&(t, ns)) if at > t && r.cpu_ns >= ns => {
                        (r.cpu_ns - ns) as f64 / ((at - t) as f64 * 1e9) * 100.0
                    }
                    _ => 0.0,
                };
                next.insert(key, (at, r.cpu_ns));
                ContainerSample {
                    app: r.app,
                    deployment: r.deployment,
                    state: r.state,
                    restart_count: r.restart_count,
                    oom_killed: r.oom_killed,
                    cpu_pct,
                    mem_bytes: r.mem_bytes,
                    mem_limit_bytes: r.mem_limit_bytes,
                    net_rx_bytes: r.net_rx_bytes,
                    net_tx_bytes: r.net_tx_bytes,
                    blk_read_bytes: r.blk_read_bytes,
                    blk_write_bytes: r.blk_write_bytes,
                    pids: r.pids,
                }
            })
            .collect();
        self.prev = next;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(cpu_ns: u64) -> ContainerReading {
        ContainerReading {
            app: "blog".into(),
            deployment: 1,
            state: "running".into(),
            restart_count: 0,
            oom_killed: false,
            cpu_ns,
            mem_bytes: 1,
            mem_limit_bytes: 2,
            net_rx_bytes: 0,
            net_tx_bytes: 0,
            blk_read_bytes: 0,
            blk_write_bytes: 0,
            pids: 1,
        }
    }

    #[test]
    fn cpu_percent_from_counter_deltas() {
        let mut r = ContainerRates::default();
        assert_eq!(r.sample(100, vec![reading(1_000_000_000)])[0].cpu_pct, 0.0);
        // 5 s of CPU time over 10 s: half a core.
        let s = r.sample(110, vec![reading(6_000_000_000)]);
        assert!((s[0].cpu_pct - 50.0).abs() < 1e-9);
        // Counter reset after a restart.
        assert_eq!(r.sample(120, vec![reading(10)])[0].cpu_pct, 0.0);
    }

    #[test]
    fn gone_containers_are_forgotten() {
        let mut r = ContainerRates::default();
        r.sample(100, vec![reading(1)]);
        r.sample(110, vec![]);
        assert_eq!(r.sample(120, vec![reading(10_000_000_000)])[0].cpu_pct, 0.0);
    }
}
