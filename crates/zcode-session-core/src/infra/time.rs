//! 时间格式化：ISO 8601（UTC）。
use chrono::{DateTime, Utc};

pub fn iso_time(ms: i64) -> Option<String> {
    if ms <= 0 {
        return None;
    }
    DateTime::<Utc>::from_timestamp_millis(ms).map(|dt| dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
}

pub fn iso_time_opt(ms: Option<i64>) -> Option<String> {
    ms.and_then(iso_time)
}
