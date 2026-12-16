use std::time::{SystemTime, UNIX_EPOCH};

/// Formats a UNIX timestamp in microseconds as RFC 3339 with microsecond
/// precision, e.g. `2026-01-08T11:31:47.916028Z`.
pub(crate) fn format_timestamp_micros(micros: u64) -> String {
  let secs = (micros / 1_000_000) as i64;
  let subsec_micros = (micros % 1_000_000) as u32;

  let days = secs.div_euclid(86_400);
  let seconds_of_day = secs.rem_euclid(86_400);
  let (year, month, day) = civil_from_days(days);

  format!(
    "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{subsec_micros:06}Z",
    seconds_of_day / 3_600,
    (seconds_of_day % 3_600) / 60,
    seconds_of_day % 60,
  )
}

pub(crate) fn now_micros() -> u64 {
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .unwrap_or_default()
    .as_micros() as u64
}

// Howard Hinnant's `civil_from_days` algorithm.
fn civil_from_days(days_since_unix_epoch: i64) -> (i64, u32, u32) {
  let z = days_since_unix_epoch + 719_468;
  let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
  let doe = (z - era * 146_097) as u64;
  let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
  let y = yoe as i64 + era * 400;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
  let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
  (if month <= 2 { y + 1 } else { y }, month, day)
}
