//! Low-disk alert evaluation. Pure: the caller provides the volume numbers,
//! the recent free-space samples and the thresholds.

use serde::{Deserialize, Serialize};

const GB: u64 = 1_000_000_000;
const DAY_SECS: u64 = 86_400;

/// User-tunable thresholds (`[alerts]` in config.toml).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AlertThresholds {
    /// Warn when free space drops below this percentage of the disk.
    #[serde(default = "default_min_free_percent")]
    pub min_free_percent: f64,
    /// Warn when free space drops below this many gigabytes.
    #[serde(default = "default_min_free_gb")]
    pub min_free_gb: u64,
    /// Warn when the disk lost at least this many gigabytes in 24 hours.
    #[serde(default = "default_fast_fill_gb")]
    pub fast_fill_gb: u64,
}

fn default_min_free_percent() -> f64 {
    15.0
}
fn default_min_free_gb() -> u64 {
    50
}
fn default_fast_fill_gb() -> u64 {
    50
}

impl Default for AlertThresholds {
    fn default() -> Self {
        Self {
            min_free_percent: default_min_free_percent(),
            min_free_gb: default_min_free_gb(),
            fast_fill_gb: default_fast_fill_gb(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertLevel {
    Ok,
    Warning,
    Critical,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AlertReason {
    LowFreePercent { percent: f64, threshold: f64 },
    LowFreeBytes { free: u64, threshold: u64 },
    FastFill { lost: u64, hours: u64 },
}

/// One free-space measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    pub at: u64,
    pub free: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiskStatus {
    pub total: u64,
    pub used: u64,
    pub free: u64,
    pub free_percent: f64,
    pub level: AlertLevel,
    pub reasons: Vec<AlertReason>,
}

/// Evaluate the volume against the thresholds. `history` holds earlier
/// samples (any order); only the last 24 hours count for fast-fill.
pub fn evaluate(
    total: u64,
    used: u64,
    free: u64,
    history: &[Sample],
    now: u64,
    t: &AlertThresholds,
) -> DiskStatus {
    let free_percent = if total > 0 {
        free as f64 * 100.0 / total as f64
    } else {
        100.0
    };
    let mut reasons = Vec::new();
    let mut level = AlertLevel::Ok;
    let mut raise = |l: AlertLevel| level = level.max(l);

    if t.min_free_percent > 0.0 && free_percent < t.min_free_percent {
        reasons.push(AlertReason::LowFreePercent {
            percent: free_percent,
            threshold: t.min_free_percent,
        });
        raise(if free_percent < t.min_free_percent / 2.0 {
            AlertLevel::Critical
        } else {
            AlertLevel::Warning
        });
    }
    let min_free = t.min_free_gb.saturating_mul(GB);
    if min_free > 0 && free < min_free {
        reasons.push(AlertReason::LowFreeBytes {
            free,
            threshold: min_free,
        });
        raise(if free < min_free / 2 {
            AlertLevel::Critical
        } else {
            AlertLevel::Warning
        });
    }
    let fast = t.fast_fill_gb.saturating_mul(GB);
    if fast > 0
        && let Some(peak) = history
            .iter()
            .filter(|s| s.at <= now && now - s.at <= DAY_SECS)
            .max_by_key(|s| s.free)
        && peak.free > free
        && peak.free - free >= fast
    {
        reasons.push(AlertReason::FastFill {
            lost: peak.free - free,
            hours: ((now - peak.at) / 3600).max(1),
        });
        raise(AlertLevel::Warning);
    }

    DiskStatus {
        total,
        used,
        free,
        free_percent,
        level,
        reasons,
    }
}

/// Small clock inversions are tolerated; a sample further in the future than
/// this is dropped so a corrected clock can start recording again.
const MAX_CLOCK_SKEW: u64 = 5 * 60;
/// One sample per minute per volume keeps frequent `check` calls from growing
/// the file without bound while retaining two days of history. Each minute
/// keeps its latest reading and its free-space peak: fast-fill compares the
/// current free space with the highest value seen, so dropping the peak would
/// hide a drop that happened inside a single minute.
const SAMPLE_INTERVAL: u64 = 60;
const SAMPLES_PER_MINUTE: usize = 2;
const MAX_SAMPLES: usize = 2 * 24 * 60 * SAMPLES_PER_MINUTE + 16;

/// Keep the sample list bounded: drop anything older than two days, any
/// sample left in the future by a clock correction, and extra readings that
/// fall in the same minute (keeping that minute's peak and latest reading).
pub fn push_sample(history: &mut Vec<Sample>, sample: Sample, now: u64) {
    history.push(sample);
    let horizon = now.saturating_add(MAX_CLOCK_SKEW);
    let newest = history
        .iter()
        .map(|s| s.at)
        .filter(|at| *at <= horizon)
        .max()
        .unwrap_or(sample.at.min(horizon));
    history.retain(|s| s.at <= horizon && newest.saturating_sub(s.at) <= 2 * DAY_SECS);

    history.sort_by_key(|s| s.at);
    let mut coalesced: Vec<Sample> = Vec::with_capacity(history.len());
    {
        let mut samples = history.drain(..).peekable();
        while let Some(first) = samples.next() {
            let minute = first.at / SAMPLE_INTERVAL;
            let mut latest = first;
            let mut peak = first;
            while let Some(next) = samples.peek() {
                if next.at / SAMPLE_INTERVAL != minute {
                    break;
                }
                let next = samples.next().expect("just peeked");
                latest = next;
                if next.free > peak.free {
                    peak = next;
                }
            }
            if peak.at != latest.at {
                coalesced.push(peak);
            }
            coalesced.push(latest);
        }
    }
    if coalesced.len() > MAX_SAMPLES {
        coalesced.drain(..coalesced.len() - MAX_SAMPLES);
    }
    *history = coalesced;
}

#[cfg(test)]
mod tests {
    use super::*;

    const TB: u64 = 1_000 * GB;

    #[test]
    fn healthy_disk_is_ok() {
        let s = evaluate(TB, 500 * GB, 500 * GB, &[], 0, &AlertThresholds::default());
        assert_eq!(s.level, AlertLevel::Ok);
        assert!(s.reasons.is_empty());
    }

    #[test]
    fn low_percent_warns_and_very_low_is_critical() {
        let t = AlertThresholds::default();
        let warn = evaluate(TB, 880 * GB, 120 * GB, &[], 0, &t);
        assert_eq!(warn.level, AlertLevel::Warning);
        let crit = evaluate(TB, 950 * GB, 50 * GB, &[], 0, &t);
        assert_eq!(crit.level, AlertLevel::Critical);
    }

    #[test]
    fn absolute_floor_applies_to_big_disks() {
        let t = AlertThresholds {
            min_free_percent: 0.0,
            ..AlertThresholds::default()
        };
        let s = evaluate(10 * TB, 0, 40 * GB, &[], 0, &t);
        assert!(matches!(s.reasons[0], AlertReason::LowFreeBytes { .. }));
    }

    #[test]
    fn fast_fill_uses_oldest_sample_within_a_day() {
        let t = AlertThresholds::default();
        let now = 10 * DAY_SECS;
        let history = [
            Sample {
                at: now - 3 * DAY_SECS,
                free: 900 * GB,
            },
            Sample {
                at: now - 20 * 3600,
                free: 600 * GB,
            },
            Sample {
                at: now - 3600,
                free: 560 * GB,
            },
        ];
        let s = evaluate(TB, 460 * GB, 540 * GB, &history, now, &t);
        assert_eq!(s.level, AlertLevel::Warning);
        assert_eq!(
            s.reasons,
            vec![AlertReason::FastFill {
                lost: 60 * GB,
                hours: 20
            }]
        );
    }

    #[test]
    fn fast_fill_compares_with_the_peak_inside_the_window() {
        let t = AlertThresholds::default();
        let now = 10 * DAY_SECS;
        let history = [
            Sample {
                at: now - 23 * 3600,
                free: 100 * GB,
            },
            Sample {
                at: now - 2 * 3600,
                free: 300 * GB,
            },
        ];
        let s = evaluate(TB, 780 * GB, 220 * GB, &history, now, &t);
        assert_eq!(
            s.reasons,
            vec![AlertReason::FastFill {
                lost: 80 * GB,
                hours: 2
            }]
        );
    }

    #[test]
    fn out_of_order_sample_keeps_newer_ones() {
        let mut h = vec![Sample {
            at: 10 * DAY_SECS,
            free: 1,
        }];
        push_sample(
            &mut h,
            Sample {
                at: 10 * DAY_SECS - 60,
                free: 2,
            },
            10 * DAY_SECS,
        );
        assert_eq!(h.len(), 2);
    }

    #[test]
    fn a_future_sample_does_not_block_recording_after_a_clock_fix() {
        let now = 10 * DAY_SECS;
        let mut h = vec![Sample {
            at: now + 3 * DAY_SECS,
            free: 1,
        }];
        push_sample(&mut h, Sample { at: now, free: 2 }, now);
        assert_eq!(
            h,
            vec![Sample { at: now, free: 2 }],
            "the sample from the wrong clock must be dropped"
        );
    }

    #[test]
    fn many_checks_in_one_minute_keep_the_peak_and_the_latest() {
        let start = 10 * DAY_SECS;
        let mut h = Vec::new();
        for second in 0..120 {
            let now = start + second;
            push_sample(
                &mut h,
                Sample {
                    at: now,
                    free: 1_000 - second,
                },
                now,
            );
        }
        assert_eq!(h.len(), 4, "peak and latest per minute across two minutes");
        assert_eq!(h[0].free, 1_000, "peak of the first minute");
        assert_eq!(h[1].free, 1_000 - 59, "latest of the first minute");
        assert_eq!(h[2].free, 1_000 - 60, "peak of the second minute");
        assert_eq!(h[3].free, 1_000 - 119, "latest of the second minute");
    }

    #[test]
    fn a_drop_inside_a_minute_still_counts_as_a_fast_fill() {
        let t = AlertThresholds::default();
        let start = 10 * DAY_SECS;
        let mut h = Vec::new();
        push_sample(
            &mut h,
            Sample {
                at: start,
                free: 300 * GB,
            },
            start,
        );
        push_sample(
            &mut h,
            Sample {
                at: start + 30,
                free: 250 * GB,
            },
            start + 30,
        );
        push_sample(
            &mut h,
            Sample {
                at: start + 120,
                free: 220 * GB,
            },
            start + 120,
        );
        let now = start + 120;
        let s = evaluate(TB, 780 * GB, 220 * GB, &h, now, &t);
        assert_eq!(
            s.reasons,
            vec![AlertReason::FastFill {
                lost: 80 * GB,
                hours: 1
            }],
            "the 300 GB peak from the earlier minute must survive: {h:?}"
        );
    }

    #[test]
    fn samples_older_than_two_days_are_dropped() {
        let mut h = vec![
            Sample { at: 0, free: 1 },
            Sample {
                at: DAY_SECS,
                free: 1,
            },
        ];
        push_sample(
            &mut h,
            Sample {
                at: 3 * DAY_SECS,
                free: 1,
            },
            3 * DAY_SECS,
        );
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].at, DAY_SECS);
    }
}
