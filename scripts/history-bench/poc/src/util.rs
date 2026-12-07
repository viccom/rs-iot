use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ns() -> i64 {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(elapsed.as_nanos()).unwrap_or(i64::MAX)
}

pub fn now_ms() -> i64 {
    now_ns() / 1_000_000
}

/// Format epoch milliseconds as a naive UTC timestamp for DataFusion's `TIMESTAMP`
/// literal. Deliberately no `Z`: Chronix stores `_time` as `Timestamp(Nanosecond,
/// None)` and the `time_bucket` UDF signature matches that type exactly.
pub fn timestamp_text_ms(ms: i64) -> anyhow::Result<String> {
    let dt = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)
        .ok_or_else(|| anyhow::anyhow!("timestamp out of representable range: {ms} ms"))?;
    Ok(dt.format("%Y-%m-%dT%H:%M:%S%.3f").to_string())
}

pub fn percentile(sorted: &[u64], p: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[rank.min(sorted.len() - 1)]
}

pub fn dir_size(path: &Path) -> std::io::Result<u64> {
    let mut total = 0_u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        for entry in entries {
            let entry = entry?;
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    Ok(total)
}

/// Small deterministic xorshift so every run is reproducible without a rand dependency.
#[derive(Debug, Clone)]
pub struct XorShift64 {
    state: u64,
}

impl XorShift64 {
    pub fn new(seed: u64) -> Self {
        Self { state: seed.max(1) }
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next_u64() % n }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_round_trips_known_instant() {
        assert_eq!(
            timestamp_text_ms(1_700_000_000_123).unwrap(),
            "2023-11-14T22:13:20.123"
        );
    }

    #[test]
    fn percentile_keeps_bounds() {
        let values = [10, 20, 30, 40, 50];
        assert_eq!(percentile(&values, 0.0), 10);
        assert_eq!(percentile(&values, 0.99), 50);
        assert_eq!(percentile(&[], 0.99), 0);
    }
}
