//! Usage pace: how far the weekly usage is ahead of a linear burn.
//!
//! `pace = weekly used % - elapsed % of the weekly window`, in percentage
//! points. Positive: the week's allowance burns faster than time passes;
//! negative: there is room. The window is `[reset - 7 d, reset]`, so the
//! pace needs the weekly percent and the reset time, and nothing else.
//!
//! Reset times come in several shapes, and only some say which day: an ISO
//! timestamp and `Dec 19 at 8:00PM` do, `7:53 PM` does not (it is the reset
//! of the 5 h window, within a day). [`parse_reset`] tells them apart so the
//! weekly pace never rests on a time of day.

/// The weekly window, in seconds.
pub const WEEK_SECS: i64 = 7 * 24 * 3600;

/// A parsed reset time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reset {
    /// Seconds since the epoch (UTC).
    pub epoch: i64,
    /// The text named a day. A time of day alone (`7:53 PM`) does not, and
    /// says nothing about a weekly window.
    pub has_date: bool,
}

/// How much of the window `[reset - window, reset]` has passed at `now`, in
/// percent (0 to 100). `None` after the reset: the numbers are stale then.
pub fn elapsed_percent(reset_at: i64, now: i64, window: i64) -> Option<f64> {
    if window <= 0 || now > reset_at {
        return None;
    }
    let start = reset_at - window;
    Some(((now - start) as f64 / window as f64 * 100.0).clamp(0.0, 100.0))
}

/// The pace, in percentage points, rounded to one decimal. `None` when the
/// percent is not a number or the reset is in the past.
pub fn pace(weekly_percent: f64, reset_at: i64, now: i64, window: i64) -> Option<f64> {
    if !weekly_percent.is_finite() {
        return None;
    }
    let elapsed = elapsed_percent(reset_at, now, window)?;
    Some(round1(weekly_percent.clamp(0.0, 100.0) - elapsed))
}

/// Rounds to one decimal.
pub fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

// ---------------------------------------------------------------------------
// Dates

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date of a day count from [`days_from_civil`].
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        _ => 28,
    }
}

/// `2026-12-19T20:00:00Z` for an epoch.
pub fn format_iso(epoch: i64) -> String {
    let days = epoch.div_euclid(86_400);
    let secs = epoch.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

fn epoch_of(y: i64, m: i64, d: i64, hh: i64, mm: i64, ss: i64, offset: i64) -> Option<i64> {
    if !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
        return None;
    }
    if !(0..24).contains(&hh) || !(0..60).contains(&mm) || !(0..=60).contains(&ss) {
        return None;
    }
    Some(days_from_civil(y, m, d) * 86_400 + hh * 3600 + mm * 60 + ss - offset)
}

// ---------------------------------------------------------------------------
// Parsing reset times

/// Parses a reset time. `now` is the current epoch and `local_offset` the
/// local UTC offset in seconds (`None` when unknown: text without a zone
/// then does not parse).
///
/// - ISO: `2026-12-19T20:00:00Z`, `2026-12-19T21:00:00+01:00`,
///   `2026-12-19 20:00` (local), fractions of seconds allowed;
/// - month and day: `Dec 19 at 8:00PM`, `December 19, 8:00 PM`, `19 Dec 8pm`,
///   with an optional year, local time; without a year the next such date;
/// - a time of day: `7:53 PM`, `19:53`: the next such time, `has_date`
///   false.
///
/// A leading `resets` / `reset at` is ignored.
pub fn parse_reset(text: &str, now: i64, local_offset: Option<i64>) -> Option<Reset> {
    let text = text.trim();
    if let Some(r) = parse_iso(text, local_offset) {
        return Some(Reset {
            epoch: r,
            has_date: true,
        });
    }
    let lower = text.to_ascii_lowercase().replace(',', " ");
    let mut tokens: Vec<&str> = lower.split_whitespace().collect();
    while tokens
        .first()
        .is_some_and(|t| matches!(*t, "resets" | "reset" | "resetting" | "at" | "on" | "in"))
    {
        tokens.remove(0);
    }
    let mut month = None;
    let mut day = None;
    let mut year = None;
    let mut clock = String::new();
    for tok in tokens {
        let tok = tok.trim_matches(|c| c == '.' || c == '(' || c == ')');
        if matches!(tok, "at" | "on" | "the" | "of" | "") {
            continue;
        }
        if matches!(tok, "am" | "pm") {
            clock.push_str(tok);
        } else if let Some(m) = month_of(tok) {
            month = month.or(Some(m));
        } else if tok.contains(':') || tok.ends_with("am") || tok.ends_with("pm") {
            clock.push_str(tok);
        } else {
            let n = number_with_suffix(tok)?;
            if n > 31 && tok.len() == 4 {
                year = Some(n);
            } else if day.is_none() {
                day = Some(n);
            } else {
                return None;
            }
        }
    }
    let offset = local_offset?;
    let (hh, mm) = parse_clock(&clock)?;
    let (today, _) = split_day(now + offset);
    match (month, day) {
        (Some(m), Some(d)) => {
            let (cy, _, _) = civil_from_days(today);
            let try_year = |y: i64| epoch_of(y, m, d, hh, mm, 0, offset);
            let epoch = match year {
                Some(y) => try_year(y)?,
                None => {
                    let e = try_year(cy)?;
                    // Resets lie ahead; a date well behind is next year's
                    if e + 2 * 86_400 < now {
                        try_year(cy + 1)?
                    } else {
                        e
                    }
                }
            };
            Some(Reset {
                epoch,
                has_date: true,
            })
        }
        (None, None) if year.is_none() => {
            let at = today * 86_400 + hh * 3600 + mm * 60 - offset;
            let epoch = if at < now { at + 86_400 } else { at };
            Some(Reset {
                epoch,
                has_date: false,
            })
        }
        _ => None,
    }
}

fn split_day(local_secs: i64) -> (i64, i64) {
    (local_secs.div_euclid(86_400), local_secs.rem_euclid(86_400))
}

fn month_of(tok: &str) -> Option<i64> {
    const NAMES: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    if tok.len() < 3 || !tok.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let tok = if tok == "sept" { "sep" } else { tok };
    NAMES
        .iter()
        .position(|n| n.starts_with(tok))
        .map(|i| i as i64 + 1)
}

fn number_with_suffix(tok: &str) -> Option<i64> {
    let digits = tok
        .trim_end_matches("st")
        .trim_end_matches("nd")
        .trim_end_matches("rd")
        .trim_end_matches("th");
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) || digits.len() > 4 {
        return None;
    }
    digits.parse().ok()
}

/// `8:00pm`, `8pm`, `20:00`, `8:05 am` (spaces already removed).
fn parse_clock(s: &str) -> Option<(i64, i64)> {
    let (body, pm) = if let Some(b) = s.strip_suffix("pm") {
        (b, Some(true))
    } else if let Some(b) = s.strip_suffix("am") {
        (b, Some(false))
    } else {
        (s, None)
    };
    let (h, m) = match body.split_once(':') {
        Some((h, m)) => (h, m),
        None if pm.is_some() => (body, "0"),
        None => return None,
    };
    let mut h: i64 = h.parse().ok()?;
    let m: i64 = m.split(':').next()?.parse().ok()?;
    match pm {
        Some(pm) => {
            if !(1..=12).contains(&h) {
                return None;
            }
            h %= 12;
            if pm {
                h += 12;
            }
        }
        None if !(0..24).contains(&h) => return None,
        None => {}
    }
    (0..60).contains(&m).then_some((h, m))
}

fn parse_iso(text: &str, local_offset: Option<i64>) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() < 16 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') {
        return None;
    }
    let num = |a: usize, z: usize| -> Option<i64> { text.get(a..z)?.parse().ok() };
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    if b[13] != b':' {
        return None;
    }
    let (hh, mm) = (num(11, 13)?, num(14, 16)?);
    let mut i = 16;
    let mut ss = 0;
    if b.get(i) == Some(&b':') {
        ss = num(i + 1, i + 3)?;
        i += 3;
        if b.get(i) == Some(&b'.') {
            i += 1;
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
        }
    }
    let rest = text.get(i..)?.trim();
    let offset = match rest {
        "" => local_offset?,
        "Z" | "z" | "UTC" => 0,
        _ => {
            let sign = match rest.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let digits: String = rest[1..].chars().filter(|c| *c != ':').collect();
            if digits.len() != 4 && digits.len() != 2 {
                return None;
            }
            let oh: i64 = digits.get(0..2)?.parse().ok()?;
            let om: i64 = digits
                .get(2..)
                .filter(|s| !s.is_empty())
                .map_or(Some(0), |s| s.parse().ok())?;
            sign * (oh * 3600 + om * 60)
        }
    };
    epoch_of(y, mo, d, hh, mm, ss, offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-19T12:00:00Z
    const NOW: i64 = 1_797_681_600;

    #[test]
    fn civil_round_trip() {
        assert_eq!(format_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_iso(NOW), "2026-12-19T12:00:00Z");
        assert_eq!(
            format_iso(epoch_of(2028, 2, 29, 23, 59, 59, 0).unwrap()),
            "2028-02-29T23:59:59Z"
        );
        assert!(epoch_of(2027, 2, 29, 0, 0, 0, 0).is_none());
    }

    #[test]
    fn elapsed_window_bounds() {
        let reset = NOW + WEEK_SECS / 2;
        assert_eq!(elapsed_percent(reset, NOW, WEEK_SECS), Some(50.0));
        // At the start and the end of the window
        assert_eq!(elapsed_percent(NOW + WEEK_SECS, NOW, WEEK_SECS), Some(0.0));
        assert_eq!(elapsed_percent(NOW, NOW, WEEK_SECS), Some(100.0));
        // Before the window began: clamped to 0
        assert_eq!(
            elapsed_percent(NOW + 2 * WEEK_SECS, NOW, WEEK_SECS),
            Some(0.0)
        );
        // After the reset: stale
        assert_eq!(elapsed_percent(NOW - 1, NOW, WEEK_SECS), None);
        assert_eq!(elapsed_percent(NOW, NOW, 0), None);
    }

    #[test]
    fn pace_math() {
        let reset = NOW + WEEK_SECS / 2;
        assert_eq!(pace(60.0, reset, NOW, WEEK_SECS), Some(10.0));
        assert_eq!(pace(46.0, reset, NOW, WEEK_SECS), Some(-4.0));
        // Clamps the percent
        assert_eq!(pace(140.0, reset, NOW, WEEK_SECS), Some(50.0));
        assert_eq!(pace(-3.0, reset, NOW, WEEK_SECS), Some(-50.0));
        assert_eq!(pace(f64::NAN, reset, NOW, WEEK_SECS), None);
        assert_eq!(pace(60.0, NOW - 10, NOW, WEEK_SECS), None);
        // Rounds to one decimal
        let r = NOW + WEEK_SECS / 3;
        assert_eq!(
            pace(50.0, r, NOW, WEEK_SECS),
            Some(round1(50.0 - 200.0 / 3.0))
        );
    }

    #[test]
    fn parses_iso() {
        let z = parse_reset("2026-12-19T20:00:00Z", NOW, None).unwrap();
        assert_eq!(format_iso(z.epoch), "2026-12-19T20:00:00Z");
        assert!(z.has_date);
        let plus = parse_reset("2026-12-19T21:00:00+01:00", NOW, None).unwrap();
        assert_eq!(plus.epoch, z.epoch);
        let frac = parse_reset("2026-12-19T20:00:00.123456Z", NOW, None).unwrap();
        assert_eq!(frac.epoch, z.epoch);
        let compact = parse_reset("2026-12-19T15:00-0500", NOW, None).unwrap();
        assert_eq!(compact.epoch, z.epoch);
        // No zone: local, and unknown without an offset
        let local = parse_reset("2026-12-19 21:00", NOW, Some(3600)).unwrap();
        assert_eq!(local.epoch, z.epoch);
        assert_eq!(parse_reset("2026-12-19 21:00", NOW, None), None);
        assert_eq!(parse_reset("2026-13-19T21:00:00Z", NOW, None), None);
    }

    #[test]
    fn parses_month_and_day() {
        let off = Some(3600); // UTC+1
        for text in [
            "Dec 19 at 8:00PM",
            "Dec 19, 8:00 PM",
            "December 19 at 8:00 PM",
            "19 Dec 8pm",
            "resets Dec 19 at 8:00pm",
            "Dec 19th 20:00",
        ] {
            let r = parse_reset(text, NOW, off).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(format_iso(r.epoch), "2026-12-19T19:00:00Z", "{text}");
            assert!(r.has_date, "{text}");
        }
        // Without a year, a date behind us is next year's
        let r = parse_reset("Jan 2 at 9:00AM", NOW, off).unwrap();
        assert_eq!(format_iso(r.epoch), "2027-01-02T08:00:00Z");
        // With a year, as written
        let r = parse_reset("Dec 19 2026 8:00 PM", NOW, off).unwrap();
        assert_eq!(format_iso(r.epoch), "2026-12-19T19:00:00Z");
        // 12 AM and 12 PM
        let r = parse_reset("Dec 20 at 12:00AM", NOW, Some(0)).unwrap();
        assert_eq!(format_iso(r.epoch), "2026-12-20T00:00:00Z");
        let r = parse_reset("Dec 20 at 12:30PM", NOW, Some(0)).unwrap();
        assert_eq!(format_iso(r.epoch), "2026-12-20T12:30:00Z");
        assert_eq!(parse_reset("Dec 19 at 8:00PM", NOW, None), None);
    }

    #[test]
    fn a_time_of_day_has_no_date() {
        let off = Some(0);
        let r = parse_reset("7:53 PM", NOW, off).unwrap();
        assert!(!r.has_date);
        assert_eq!(format_iso(r.epoch), "2026-12-19T19:53:00Z");
        // Already past today: tomorrow
        let r = parse_reset("7:53 AM", NOW, off).unwrap();
        assert_eq!(format_iso(r.epoch), "2026-12-20T07:53:00Z");
        let r = parse_reset("resets 19:53", NOW, off).unwrap();
        assert!(!r.has_date);
        assert_eq!(format_iso(r.epoch), "2026-12-19T19:53:00Z");
    }

    #[test]
    fn rejects_noise() {
        for text in [
            "",
            "soon",
            "Dec",
            "Dec 19",
            "8",
            "Dec 19 Dec 20 8pm",
            "13:00 PM",
        ] {
            assert_eq!(parse_reset(text, NOW, Some(0)), None, "{text:?}");
        }
    }
}
