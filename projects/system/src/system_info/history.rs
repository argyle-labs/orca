use crate::system_info_types::{GpuPoint, SystemHistoryPoint, SystemInfoReport};
use std::path::PathBuf;
use std::sync::Once;

pub const SERIES: &str = "system";

const FALLBACK_MAX_AGE_SECS: i64 = 24 * 60 * 60;

fn current_max_age_secs() -> i64 {
    if let Ok(Some(ms)) = db::metrics::retention(SERIES) {
        return ms / 1000;
    }
    db::pool::with_pooled_or_open(|conn| Ok(hosts::host_status::retention_seconds(conn)))
        .ok()
        .unwrap_or(FALLBACK_MAX_AGE_SECS)
}

#[must_use]
pub fn point_from(snap: &SystemInfoReport) -> Option<SystemHistoryPoint> {
    let ts = snap.snapshot_at_unix?;
    if snap.cpu_usage_percent.is_none() && snap.mem_used_mb.is_none() && snap.gpus.is_empty() {
        return None;
    }
    Some(SystemHistoryPoint {
        ts,
        cpu_percent: snap.cpu_usage_percent,
        mem_used_mb: snap.mem_used_mb,
        mem_total_mb: snap.mem_total_mb,
        process_rss_mb: snap.process_rss_mb,
        fs_total_gb: snap.orca_fs_total_gb,
        fs_used_gb: match (snap.orca_fs_total_gb, snap.orca_fs_avail_gb) {
            (Some(total), Some(avail)) => Some(total.saturating_sub(avail)),
            _ => None,
        },
        fs_total_mb: snap.orca_fs_total_mb,
        fs_used_mb: match (snap.orca_fs_total_mb, snap.orca_fs_avail_mb) {
            (Some(total), Some(avail)) => Some(total.saturating_sub(avail)),
            _ => None,
        },
        gpus: snap
            .gpus
            .iter()
            .map(|g| GpuPoint {
                name: g.name.clone(),
                utilization_percent: g.utilization_percent,
                vram_used_mb: g.vram_used_mb,
                vram_total_mb: g.vram_total_mb,
                temperature_c: g.temperature_c,
            })
            .collect(),
    })
}

pub fn append(point: &SystemHistoryPoint) {
    migrate_legacy_jsonl_once();
    let ts_ms = point.ts.saturating_mul(1000);
    if let Err(e) = db::metrics::record_json(SERIES, ts_ms, point) {
        tracing::warn!(error=%e, "history record failed");
        return;
    }
    let max_age = current_max_age_secs();
    if max_age > 0 {
        let cutoff_ms = utils::time::now().unix_seconds().saturating_sub(max_age) * 1000;
        if let Err(e) = db::metrics::sweep(SERIES, cutoff_ms) {
            tracing::warn!(error=%e, "history retention sweep failed");
        }
    } else if let Err(e) = db::metrics::sweep(SERIES, ts_ms) {
        tracing::warn!(error=%e, "history truncate failed");
    }
}

pub fn read_tail(n: usize) -> Vec<SystemHistoryPoint> {
    migrate_legacy_jsonl_once();
    let page = match db::metrics::query(SERIES, 0, i64::MAX, n) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(error=%e, "history read failed");
            return Vec::new();
        }
    };
    page.samples
        .into_iter()
        .rev()
        .filter_map(|s| serde_json::from_str::<SystemHistoryPoint>(&s.payload).ok())
        .collect()
}

pub fn read_since(since: i64) -> Vec<SystemHistoryPoint> {
    migrate_legacy_jsonl_once();
    let start_ms = since.saturating_mul(1000);
    let mut end_ms = i64::MAX;
    let mut out = Vec::new();
    loop {
        let page = match db::metrics::query(SERIES, start_ms, end_ms, 5000) {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(error=%e, "history read failed");
                break;
            }
        };
        out.extend(
            page.samples
                .into_iter()
                .filter_map(|s| serde_json::from_str::<SystemHistoryPoint>(&s.payload).ok()),
        );
        match page.next_cursor {
            Some(c) => end_ms = c,
            None => break,
        }
    }
    out.reverse();
    out
}

fn legacy_jsonl_path() -> Option<PathBuf> {
    Some(
        files::ops::orca_home()?
            .join("history")
            .join("system.jsonl"),
    )
}

fn migrate_legacy_jsonl_once() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let Some(path) = legacy_jsonl_path() else {
            return;
        };
        let Ok(contents) = std::fs::read_to_string(&path) else {
            return;
        };
        let mut imported = 0usize;
        for line in contents.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Ok(p) = serde_json::from_str::<SystemHistoryPoint>(line) {
                let ts_ms = p.ts.saturating_mul(1000);
                if db::metrics::record_json(SERIES, ts_ms, &p).is_ok() {
                    imported += 1;
                }
            }
        }
        std::fs::remove_file(&path).ok();
        if imported > 0 {
            tracing::info!(imported, "migrated legacy history JSONL into metrics.db");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_info_types::SystemInfoReport;

    #[test]
    fn point_from_skips_empty_snapshot() {
        let snap = SystemInfoReport {
            snapshot_at_unix: Some(1000),
            ..Default::default()
        };
        assert!(point_from(&snap).is_none());
    }

    #[test]
    fn point_from_keeps_with_cpu() {
        let snap = SystemInfoReport {
            snapshot_at_unix: Some(1000),
            cpu_usage_percent: Some(12.5),
            ..Default::default()
        };
        let p = point_from(&snap).unwrap();
        assert_eq!(p.ts, 1000);
        assert_eq!(p.cpu_percent, Some(12.5));
    }
}
