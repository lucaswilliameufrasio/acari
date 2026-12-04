//! Timestamp parsing for container metadata (RFC 3339) and history lines
//! (`%Y-%m-%d %H:%M:%S`, written in local time and read as UTC as before).

use anyhow::{Context, Result};
use jiff::{Timestamp, civil::DateTime, tz::Offset};

/// Whole seconds since the Unix epoch of an RFC 3339 timestamp with offset.
pub(super) fn rfc3339_seconds(input: &str) -> Result<u64> {
    let timestamp: Timestamp = input.parse().context("invalid RFC 3339 timestamp")?;
    u64::try_from(timestamp.as_second()).context("timestamp before the Unix epoch")
}

/// Whole seconds since the Unix epoch of a history stamp, read as UTC.
pub(super) fn legacy_utc_seconds(input: &str) -> Result<u64> {
    let civil =
        DateTime::strptime("%Y-%m-%d %H:%M:%S", input).context("invalid history timestamp")?;
    let timestamp = Offset::UTC.to_timestamp(civil)?;
    u64::try_from(timestamp.as_second()).context("timestamp before the Unix epoch")
}

#[cfg(test)]
mod tests {
    use super::{legacy_utc_seconds, rfc3339_seconds};

    #[test]
    fn rfc3339_applies_offsets_and_drops_fractions() {
        for stamp in [
            "1970-01-01T00:00:00Z",
            "1970-01-01T00:00:00.999999999Z",
            "1970-01-01T05:30:00+05:30",
            "1969-12-31T23:30:00-00:30",
        ] {
            assert_eq!(rfc3339_seconds(stamp).unwrap(), 0, "{stamp}");
        }
        // Docker and Podman report nanoseconds.
        assert_eq!(
            rfc3339_seconds("2026-11-20T10:00:00.123456789Z").unwrap(),
            1795168800
        );
    }

    #[test]
    fn rfc3339_rejects_missing_offset_invalid_dates_and_pre_epoch() {
        for stamp in [
            "1970-01-01T00:00:00",
            "1970-02-29T00:00:00Z",
            "1969-12-31T23:59:59Z",
            "not a date",
        ] {
            assert!(rfc3339_seconds(stamp).is_err(), "{stamp}");
        }
    }

    #[test]
    fn history_stamps_are_read_as_utc() {
        assert_eq!(legacy_utc_seconds("1970-01-01 00:00:00").unwrap(), 0);
        assert_eq!(
            legacy_utc_seconds("2026-11-26 09:00:00").unwrap(),
            1795683600
        );
        for stamp in [
            "1969-12-31 23:59:59",
            "2100-02-29 00:00:00",
            "2026-11-26T09:00:00",
        ] {
            assert!(legacy_utc_seconds(stamp).is_err(), "{stamp}");
        }
    }
}
