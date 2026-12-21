//! `metrics.db`: host, container and probe samples. A separate file and
//! connection from `state.db`, so sample writes never block the control
//! plane. Reads downsample into buckets in SQL.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use kh_metrics::{ContainerSample, HostSample, ProbeResult, VolumeUsage};
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;

use crate::{METRICS_MIGRATIONS, PRAGMAS, Result, migrate};

/// Rows deleted per statement when pruning, so one prune never holds the
/// write lock for long.
const PRUNE_BATCH: i64 = 5_000;

/// One bucket of the host series. Network values are bytes per second.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HostPoint {
    pub at: i64,
    pub cpu_pct: f64,
    pub load1: f64,
    pub mem_used: u64,
    pub mem_total: u64,
    pub disk_used: u64,
    pub disk_total: u64,
    pub net_rx_bps: f64,
    pub net_tx_bps: f64,
}

/// One bucket of an app's series.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AppPoint {
    pub at: i64,
    pub cpu_pct: f64,
    pub mem_bytes: u64,
    /// Share of successful probes in the bucket, if any probe ran.
    pub uptime_pct: Option<f64>,
    /// Mean probe duration for HTTP responses, excluding connection failures and timeouts.
    pub latency_ms: Option<f64>,
}

#[derive(Debug)]
pub struct MetricsDb {
    conn: Mutex<Connection>,
}

impl MetricsDb {
    pub fn open(path: &Path) -> Result<Self> {
        Self::from_connection(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(mut conn: Connection) -> Result<Self> {
        conn.execute_batch(PRAGMAS)?;
        migrate(&mut conn, METRICS_MIGRATIONS)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn insert_host(&self, s: &HostSample) -> Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO host_samples (at, cpu_pct, load1, mem_used, mem_total,
             swap_used, disk_used, disk_total, net_rx_bytes, net_tx_bytes)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            (
                s.at,
                s.cpu_pct,
                s.load1,
                to_i64(s.mem_used),
                to_i64(s.mem_total),
                to_i64(s.swap_used),
                to_i64(s.disk_used),
                to_i64(s.disk_total),
                to_i64(s.net_rx_bytes),
                to_i64(s.net_tx_bytes),
            ),
        )?;
        Ok(())
    }

    pub fn insert_containers(&self, at: i64, samples: &[ContainerSample]) -> Result<()> {
        let json = serde_json::to_string(samples)?;
        self.conn().execute(
            "INSERT OR REPLACE INTO container_samples (at, stats_json) VALUES (?1, ?2)",
            (at, json),
        )?;
        Ok(())
    }

    pub fn insert_probes(&self, at: i64, results: &[ProbeResult]) -> Result<()> {
        let json = serde_json::to_string(results)?;
        self.conn().execute(
            "INSERT OR REPLACE INTO probe_samples (at, results_json) VALUES (?1, ?2)",
            (at, json),
        )?;
        Ok(())
    }

    pub fn latest_host(&self) -> Result<Option<HostSample>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT at, cpu_pct, load1, mem_used, mem_total, swap_used, disk_used,
                 disk_total, net_rx_bytes, net_tx_bytes
                 FROM host_samples ORDER BY at DESC LIMIT 1",
                [],
                |r| {
                    Ok(HostSample {
                        at: r.get(0)?,
                        cpu_pct: r.get(1)?,
                        load1: r.get(2)?,
                        mem_used: to_u64(r.get(3)?),
                        mem_total: to_u64(r.get(4)?),
                        swap_used: to_u64(r.get(5)?),
                        disk_used: to_u64(r.get(6)?),
                        disk_total: to_u64(r.get(7)?),
                        net_rx_bytes: to_u64(r.get(8)?),
                        net_tx_bytes: to_u64(r.get(9)?),
                    })
                },
            )
            .optional()?)
    }

    pub fn latest_containers(&self) -> Result<Option<(i64, Vec<ContainerSample>)>> {
        self.latest_json("container_samples", "stats_json")
    }

    pub fn latest_probes(&self) -> Result<Option<(i64, Vec<ProbeResult>)>> {
        self.latest_json("probe_samples", "results_json")
    }

    pub fn insert_volumes(&self, at: i64, volumes: &[VolumeUsage]) -> Result<()> {
        let json = serde_json::to_string(volumes)?;
        self.conn().execute(
            "INSERT OR REPLACE INTO volume_samples (at, volumes_json) VALUES (?1, ?2)",
            (at, json),
        )?;
        Ok(())
    }

    pub fn latest_volumes(&self) -> Result<Option<(i64, Vec<VolumeUsage>)>> {
        self.latest_json("volume_samples", "volumes_json")
    }

    fn latest_json<T: serde::de::DeserializeOwned>(
        &self,
        table: &str,
        column: &str,
    ) -> Result<Option<(i64, Vec<T>)>> {
        let row: Option<(i64, String)> = self
            .conn()
            .query_row(
                &format!("SELECT at, {column} FROM {table} ORDER BY at DESC LIMIT 1"),
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        row.map(|(at, json)| Ok((at, serde_json::from_str(&json)?)))
            .transpose()
    }

    /// Host series since `since`, averaged into `step`-second buckets.
    /// Network rates come from the change in the cumulative counters
    /// between buckets; a counter reset (reboot) yields 0.
    pub fn host_series(&self, since: i64, step: i64) -> Result<Vec<HostPoint>> {
        let step = step.max(1);
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT (at / ?2) * ?2 AS t, avg(cpu_pct), avg(load1), avg(mem_used), max(mem_total),
             max(disk_used), max(disk_total), max(net_rx_bytes), max(net_tx_bytes), max(at)
             FROM host_samples WHERE at >= ?1 GROUP BY t ORDER BY t",
        )?;
        let rows = stmt.query_map((since, step), |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, f64>(1)?,
                r.get::<_, f64>(2)?,
                r.get::<_, f64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, i64>(8)?,
                r.get::<_, i64>(9)?,
            ))
        })?;
        let mut out = Vec::new();
        let mut prev: Option<(i64, i64, i64)> = None;
        for row in rows {
            let (t, cpu, load, mem, mem_total, disk, disk_total, rx, tx, last) = row?;
            let (net_rx_bps, net_tx_bps) = match prev {
                Some((pt, prx, ptx)) if last > pt => {
                    let dt = (last - pt) as f64;
                    let rate = |now: i64, before: i64| (now - before).max(0) as f64 / dt;
                    (rate(rx, prx), rate(tx, ptx))
                }
                _ => (0.0, 0.0),
            };
            prev = Some((last, rx, tx));
            out.push(HostPoint {
                at: t,
                cpu_pct: cpu,
                load1: load,
                mem_used: mem.max(0.0) as u64,
                mem_total: to_u64(mem_total),
                disk_used: to_u64(disk),
                disk_total: to_u64(disk_total),
                net_rx_bps,
                net_tx_bps,
            });
        }
        Ok(out)
    }

    /// One app's CPU, memory and uptime since `since`, in `step`-second
    /// buckets. Uses SQLite's JSON functions over the packed samples.
    pub fn app_series(&self, app: &str, since: i64, step: i64) -> Result<Vec<AppPoint>> {
        let step = step.max(1);
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "WITH c AS (
                SELECT (s.at / ?3) * ?3 AS t,
                       avg(json_extract(j.value, '$.cpu_pct')) AS cpu,
                       avg(json_extract(j.value, '$.mem_bytes')) AS mem
                FROM container_samples s, json_each(s.stats_json) j
                WHERE s.at >= ?2 AND json_extract(j.value, '$.app') = ?1
                GROUP BY t
             ), p AS (
                SELECT (s.at / ?3) * ?3 AS t,
                       avg(json_extract(j.value, '$.ok')) * 100.0 AS up,
                       avg(json_extract(j.value, '$.latency_ms'))
                           FILTER (WHERE json_extract(j.value, '$.status') IS NOT NULL) AS latency
                FROM probe_samples s, json_each(s.results_json) j
                WHERE s.at >= ?2 AND json_extract(j.value, '$.app') = ?1
                GROUP BY t
             ), ts AS (SELECT t FROM c UNION SELECT t FROM p)
             SELECT ts.t, coalesce(c.cpu, 0.0), coalesce(c.mem, 0.0), p.up, p.latency
             FROM ts LEFT JOIN c ON c.t = ts.t LEFT JOIN p ON p.t = ts.t
             ORDER BY ts.t",
        )?;
        let rows = stmt.query_map((app, since, step), |r| {
            Ok(AppPoint {
                at: r.get(0)?,
                cpu_pct: r.get(1)?,
                mem_bytes: r.get::<_, f64>(2)?.max(0.0) as u64,
                uptime_pct: r.get(3)?,
                latency_ms: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Deletes samples older than `before` in batches, then truncates the
    /// WAL so the file shrinks back. Returns the number of rows deleted.
    pub fn prune(&self, before: i64) -> Result<usize> {
        let mut total = 0;
        for table in [
            "host_samples",
            "container_samples",
            "probe_samples",
            "volume_samples",
        ] {
            loop {
                let n = self.conn().execute(
                    &format!(
                        "DELETE FROM {table} WHERE at IN
                         (SELECT at FROM {table} WHERE at < ?1 ORDER BY at LIMIT ?2)"
                    ),
                    (before, PRUNE_BATCH),
                )?;
                total += n;
                if n < PRUNE_BATCH as usize {
                    break;
                }
            }
        }
        self.conn()
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(total)
    }
}

/// SQLite integers are signed; byte counters never come near `i64::MAX`.
fn to_i64(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn to_u64(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(at: i64, cpu: f64, rx: u64) -> HostSample {
        HostSample {
            at,
            cpu_pct: cpu,
            load1: 0.1,
            mem_used: 100,
            mem_total: 1000,
            swap_used: 0,
            disk_used: 10,
            disk_total: 100,
            net_rx_bytes: rx,
            net_tx_bytes: rx / 2,
        }
    }

    fn container(app: &str, cpu: f64, mem: u64) -> ContainerSample {
        ContainerSample {
            app: app.into(),
            deployment: 1,
            state: "running".into(),
            restart_count: 0,
            oom_killed: false,
            cpu_pct: cpu,
            mem_bytes: mem,
            mem_limit_bytes: 0,
            net_rx_bytes: 0,
            net_tx_bytes: 0,
            blk_read_bytes: 0,
            blk_write_bytes: 0,
            pids: 1,
        }
    }

    fn probe(app: &str, ok: bool) -> ProbeResult {
        ProbeResult {
            app: app.into(),
            ok,
            status: ok.then_some(200),
            latency_ms: 5,
            error: (!ok).then(|| "refused".into()),
        }
    }

    #[test]
    fn host_series_buckets_and_rates() {
        let db = MetricsDb::open_in_memory().unwrap();
        for (i, at) in (0..120).step_by(5).enumerate() {
            db.insert_host(&host(at, if at < 60 { 10.0 } else { 30.0 }, i as u64 * 500))
                .unwrap();
        }
        let s = db.host_series(0, 60).unwrap();
        assert_eq!(s.len(), 2);
        assert!((s[0].cpu_pct - 10.0).abs() < 1e-9);
        assert!((s[1].cpu_pct - 30.0).abs() < 1e-9);
        assert_eq!(s[0].net_rx_bps, 0.0);
        // 500 bytes every 5 s.
        assert!((s[1].net_rx_bps - 100.0).abs() < 1e-9);
        assert_eq!(db.latest_host().unwrap().unwrap().at, 115);
        assert_eq!(db.host_series(100, 60).unwrap().len(), 1);
    }

    #[test]
    fn latency_counts_http_errors_but_excludes_timeouts() {
        let db = MetricsDb::open_in_memory().unwrap();
        let mut failed = probe("blog", false);
        failed.status = Some(502);
        failed.latency_ms = 12;
        db.insert_probes(0, &[probe("blog", true)]).unwrap();
        db.insert_probes(10, &[failed]).unwrap();
        db.insert_probes(20, &[probe("blog", false)]).unwrap();
        db.insert_probes(60, &[probe("blog", false)]).unwrap();
        db.insert_containers(120, &[container("blog", 10.0, 100)])
            .unwrap();
        let s = db.app_series("blog", 0, 60).unwrap();
        assert_eq!(s[0].latency_ms, Some(8.5));
        assert_eq!(s[1].latency_ms, None);
        assert_eq!(s[2].latency_ms, None);
    }

    #[test]
    fn app_series_reads_packed_samples() {
        let db = MetricsDb::open_in_memory().unwrap();
        db.insert_containers(
            0,
            &[container("blog", 10.0, 100), container("shop", 99.0, 9)],
        )
        .unwrap();
        db.insert_containers(10, &[container("blog", 30.0, 300)])
            .unwrap();
        db.insert_probes(0, &[probe("blog", true), probe("shop", false)])
            .unwrap();
        db.insert_probes(30, &[probe("blog", false)]).unwrap();
        db.insert_probes(70, &[probe("blog", true)]).unwrap();
        let s = db.app_series("blog", 0, 60).unwrap();
        assert_eq!(s.len(), 2);
        assert!((s[0].cpu_pct - 20.0).abs() < 1e-9);
        assert_eq!(s[0].mem_bytes, 200);
        assert_eq!(s[0].uptime_pct, Some(50.0));
        assert_eq!(s[1].cpu_pct, 0.0);
        assert_eq!(s[1].uptime_pct, Some(100.0));
        let (at, latest) = db.latest_containers().unwrap().unwrap();
        assert_eq!((at, latest.len()), (10, 1));
        assert_eq!(
            db.latest_probes().unwrap().unwrap().1,
            [probe("blog", true)]
        );
        assert!(db.app_series("nope", 0, 60).unwrap().is_empty());
    }

    #[test]
    fn prune_removes_old_rows_in_batches() {
        let db = MetricsDb::open_in_memory().unwrap();
        for at in 0..12_000 {
            db.insert_host(&host(at, 1.0, 0)).unwrap();
        }
        db.insert_containers(5, &[]).unwrap();
        db.insert_probes(11_000, &[]).unwrap();
        assert_eq!(db.prune(11_000).unwrap(), 11_001);
        assert_eq!(db.host_series(0, 100_000).unwrap()[0].at, 0);
        let left: i64 = db
            .conn()
            .query_row("SELECT count(*) FROM host_samples", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 1_000);
        assert!(db.latest_probes().unwrap().is_some());
    }
}
