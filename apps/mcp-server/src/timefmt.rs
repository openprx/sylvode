//! RFC 3339 timestamps without a date library: the two directions the MCP surface needs.

/// Unix milliseconds of an RFC 3339 timestamp (`2026-12-01T10:30:00Z`, optional fraction, `Z` or a
/// numeric offset). `None` for anything else or a date before 1970.
pub fn parse_rfc3339_ms(text: &str) -> Option<u64> {
    let text = text.trim();
    let (date, rest) = text.split_once(['T', 't', ' '])?;
    let mut date_parts = date.splitn(3, '-');
    let (year_text, month_text, day_text) = (date_parts.next()?, date_parts.next()?, date_parts.next()?);
    if year_text.len() != 4 || month_text.len() != 2 || day_text.len() != 2 {
        return None;
    }
    let year: i64 = year_text.parse().ok()?;
    let month: i64 = month_text.parse().ok()?;
    let day: i64 = day_text.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || year < 1970 {
        return None;
    }
    let (clock, offset_seconds) = split_offset(rest)?;
    let mut clock_parts = clock.splitn(3, ':');
    let hour: i64 = clock_parts.next()?.parse().ok()?;
    let minute: i64 = clock_parts.next()?.parse().ok()?;
    let seconds_text = clock_parts.next()?;
    let (whole, fraction) = seconds_text.split_once('.').map_or((seconds_text, ""), |(a, b)| (a, b));
    let second: i64 = whole.parse().ok()?;
    if !(0..24).contains(&hour) || !(0..60).contains(&minute) || !(0..=60).contains(&second) {
        return None;
    }
    if !fraction.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let millis: i64 = format!("{fraction:0<3}").get(..3)?.parse().ok()?;
    let days = days_from_civil(year, month, day);
    let seconds = days
        .checked_mul(86_400)?
        .checked_add(hour * 3_600 + minute * 60 + second)?
        .checked_sub(offset_seconds)?;
    u64::try_from(seconds.checked_mul(1_000)?.checked_add(millis)?).ok()
}

fn split_offset(rest: &str) -> Option<(&str, i64)> {
    if let Some(clock) = rest.strip_suffix(['Z', 'z']) {
        return Some((clock, 0));
    }
    let index = rest.rfind(['+', '-'])?;
    let (clock, offset) = rest.split_at(index);
    let sign = if offset.starts_with('-') { -1 } else { 1 };
    let (hours, minutes) = offset.get(1..)?.split_once(':')?;
    if hours.len() != 2 || minutes.len() != 2 {
        return None;
    }
    let (hours, minutes) = (hours.parse::<i64>().ok()?, minutes.parse::<i64>().ok()?);
    if !(0..=23).contains(&hours) || !(0..=59).contains(&minutes) {
        return None;
    }
    let seconds = hours * 3_600 + minutes * 60;
    Some((clock, sign * seconds))
}

/// `YYYY-MM-DDTHH:MM:SSZ` of unix milliseconds.
pub fn format_rfc3339_ms(ms: u64) -> String {
    let total_seconds = i64::try_from(ms / 1_000).unwrap_or(i64::MAX / 2);
    let days = total_seconds.div_euclid(86_400);
    let rest = total_seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

// Howard Hinnant's civil-date algorithms.
const fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

const fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_part = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_part + 2) / 5 + 1;
    let month = if month_part < 10 {
        month_part + 3
    } else {
        month_part - 9
    };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_instants_round_trip() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_ms("2026-12-01T10:30:00Z"), Some(1_796_121_000_000));
        assert_eq!(format_rfc3339_ms(1_796_121_000_000), "2026-12-01T10:30:00Z");
        assert_eq!(format_rfc3339_ms(0), "1970-01-01T00:00:00Z");
        assert_eq!(parse_rfc3339_ms("2024-02-29T23:59:59.250Z"), Some(1_709_251_199_250));
    }

    #[test]
    fn offsets_are_applied() {
        assert_eq!(
            parse_rfc3339_ms("2026-12-01T12:30:00+02:00"),
            parse_rfc3339_ms("2026-12-01T10:30:00Z")
        );
        assert_eq!(
            parse_rfc3339_ms("2026-12-01T08:30:00-02:00"),
            parse_rfc3339_ms("2026-12-01T10:30:00Z")
        );
    }

    #[test]
    fn overflow_inputs_are_rejected_not_wrapped() {
        for bad in [
            "2026-12-01T10:30:00+99999999999999999:00",
            "2026-12-01T10:30:00+24:00",
            "2026-12-01T10:30:00+01:60",
            "99999999999999999-12-01T10:30:00Z",
            "12345-12-01T10:30:00Z",
            "2026-1-01T10:30:00Z",
            "2026-12-01T99999999999999999:30:00Z",
        ] {
            assert_eq!(parse_rfc3339_ms(bad), None, "{bad}");
        }
    }

    #[test]
    fn malformed_text_is_none() {
        for bad in [
            "",
            "yesterday",
            "2026-13-01T00:00:00Z",
            "2026-12-01",
            "2026-12-01T25:00:00Z",
            "1969-12-31T23:59:59Z",
        ] {
            assert_eq!(parse_rfc3339_ms(bad), None, "{bad}");
        }
    }
}
