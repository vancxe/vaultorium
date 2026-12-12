use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, SecondsFormat, TimeZone, Utc};

use crate::error::{MemoryError, Result};

pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

pub struct FixedClock(pub DateTime<Utc>);

impl Clock for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        self.0
    }
}

pub fn format(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub fn now(clock: &dyn Clock) -> String {
    format(clock.now())
}

fn date_only(value: &str) -> bool {
    value.len() == 10
        && value.as_bytes().get(4) == Some(&b'-')
        && value.as_bytes().get(7) == Some(&b'-')
}

fn parse_naive(value: &str) -> Option<NaiveDateTime> {
    for fmt in ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M"] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(value, fmt) {
            return Some(dt);
        }
    }
    None
}

pub fn parse_point(value: &str) -> Result<DateTime<Utc>> {
    let value = value.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(value) {
        return Ok(dt.with_timezone(&Utc));
    }
    if let Ok(date) = NaiveDate::parse_from_str(value, "%Y-%m-%d") {
        return Ok(Utc.from_utc_datetime(&date.and_hms_opt(0, 0, 0).expect("midnight")));
    }
    if let Some(dt) = parse_naive(value) {
        return Ok(Utc.from_utc_datetime(&dt));
    }
    Err(MemoryError::Invalid(format!(
        "expected an RFC 3339 timestamp or YYYY-MM-DD date, got {value:?}"
    )))
}

/// Start bound. Date-only values mean the start of that day.
pub fn parse_from(value: Option<&str>) -> Result<Option<String>> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        Some(value) => Ok(Some(format(parse_point(value)?))),
        None => Ok(None),
    }
}

/// End bound. Date-only values are inclusive, stored as the next day (exclusive).
pub fn parse_until(value: Option<&str>) -> Result<Option<String>> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        Some(value) if date_only(value) => {
            let date = NaiveDate::parse_from_str(value, "%Y-%m-%d").map_err(|error| {
                MemoryError::Invalid(format!("invalid date {value:?}: {error}"))
            })?;
            let next = date + Duration::days(1);
            Ok(Some(format(Utc.from_utc_datetime(
                &next.and_hms_opt(0, 0, 0).expect("midnight"),
            ))))
        }
        Some(value) => Ok(Some(format(parse_point(value)?))),
        None => Ok(None),
    }
}

pub fn normalize_optional(value: Option<&str>) -> Result<Option<String>> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        Some(value) => Ok(Some(format(parse_point(value)?))),
        None => Ok(None),
    }
}

/// Half-open interval containment.
pub fn contains(from: Option<&str>, until: Option<&str>, point: &str) -> bool {
    from.is_none_or(|from| from <= point) && until.is_none_or(|until| point < until)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overlap {
    Yes,
    No,
}

pub fn overlap(
    a_from: Option<&str>,
    a_until: Option<&str>,
    b_from: Option<&str>,
    b_until: Option<&str>,
) -> Overlap {
    let a_starts_before_b_ends = b_until.is_none_or(|end| a_from.is_none_or(|start| start < end));
    let b_starts_before_a_ends = a_until.is_none_or(|end| b_from.is_none_or(|start| start < end));
    if a_starts_before_b_ends && b_starts_before_a_ends {
        Overlap::Yes
    } else {
        Overlap::No
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_only_until_is_inclusive() {
        let until = parse_until(Some("2026-03-01")).unwrap().unwrap();
        assert_eq!(until, "2026-03-02T00:00:00Z");
        assert!(contains(None, Some(&until), "2026-03-01T23:59:59Z"));
        assert!(!contains(None, Some(&until), "2026-03-02T00:00:00Z"));
    }

    #[test]
    fn overlap_handles_open_ends() {
        assert_eq!(
            overlap(
                Some("2026-01-01T00:00:00Z"),
                None,
                None,
                Some("2026-02-01T00:00:00Z")
            ),
            Overlap::Yes
        );
        assert_eq!(
            overlap(
                Some("2026-01-01T00:00:00Z"),
                Some("2026-02-01T00:00:00Z"),
                Some("2026-02-01T00:00:00Z"),
                None
            ),
            Overlap::No
        );
    }
}
