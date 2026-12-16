//! Percentile/statistics helpers shared by all benchmark subcommands.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub count: usize,
    pub min: f64,
    pub p50: f64,
    pub p95: f64,
    pub max: f64,
    pub mean: f64,
}

/// Median with the same even-count convention as Opensky's scorer (average of
/// the two middle values).
pub fn median(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = sorted.len();
    Some(if n.is_multiple_of(2) {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    } else {
        sorted[n / 2]
    })
}

/// Nearest-rank percentile (ceil(p/100 * n)), matching common latency tables.
pub fn percentile(values: &[f64], p: f64) -> Option<f64> {
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    Some(sorted[idx])
}

pub fn summarize(values: &[f64]) -> Option<Stats> {
    if values.is_empty() {
        return None;
    }
    let count = values.len();
    let mean = values.iter().sum::<f64>() / count as f64;
    Some(Stats {
        count,
        min: values.iter().copied().fold(f64::INFINITY, f64::min),
        p50: median(values)?,
        p95: percentile(values, 95.0)?,
        max: values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        mean,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_matches_opensky_convention() {
        assert_eq!(median(&[]), None);
        assert_eq!(median(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&[4.0, 1.0, 3.0, 2.0]), Some(2.5));
        // Opensky whisper first-run numbers after dropping the warm-up -> 369 ms.
        assert_eq!(median(&[376.0, 364.0, 369.0, 363.0, 370.0]), Some(369.0));
    }

    #[test]
    fn percentile_and_summary() {
        let v: Vec<f64> = (1..=100).map(|i| i as f64).collect();
        assert_eq!(percentile(&v, 50.0), Some(50.0));
        assert_eq!(percentile(&v, 95.0), Some(95.0));
        assert_eq!(percentile(&v, 100.0), Some(100.0));
        let s = summarize(&[10.0, 20.0, 30.0]).unwrap();
        assert_eq!(s.count, 3);
        assert_eq!(s.min, 10.0);
        assert_eq!(s.p50, 20.0);
        assert_eq!(s.max, 30.0);
        assert_eq!(s.mean, 20.0);
        assert!(summarize(&[]).is_none());
    }
}
