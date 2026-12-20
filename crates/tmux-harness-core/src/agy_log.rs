//! agy's own log (`~/.gemini/antigravity-cli/log/cli-<start>.log`, glog format): the one
//! place agy records a usage limit in a structured way. A turn that hits one logs
//!
//! ```text
//! E1220 17:58:19.030181   17382 errorreport.go:271] generating and executing: transport error
//! (ResourceExhausted, HTTP 429): 5-hour third-party usage limit reached. Switch to Gemini
//! models or wait for your limit to reset. Resets in 4h45m9s.: RESOURCE_EXHAUSTED ...
//! ```
//!
//! (one line), so the limit's start and its reset time come from the log, not from the
//! screen, which may be too short to show agy's warning.

/// A usage limit read from one log line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLimit {
    /// Unix seconds of the log line.
    pub since: u64,
    /// agy's words, e.g. "5-hour third-party usage limit reached. Switch to Gemini models or
    /// wait for your limit to reset."
    pub detail: String,
    /// Unix seconds the limit resets.
    pub resets_at: u64,
}

/// The year of a log file from its name (`cli-20261220_174213.log`).
pub fn year_of(file_name: &str) -> Option<(i32, u32)> {
    let digits = file_name.strip_prefix("cli-")?.get(..8)?;
    let year = digits.get(..4)?.parse().ok()?;
    let month = digits.get(4..6)?.parse().ok()?;
    Some((year, month))
}

/// The usage limit a log line reports, if it is one. `file` is the year and month of the
/// log file (glog lines carry only month and day).
pub fn limit_from_line(line: &str, file: (i32, u32)) -> Option<LogLimit> {
    if !(line.contains("errorreport.go")
        && line.contains("ResourceExhausted")
        && line.contains("Resets in "))
    {
        return None;
    }
    let since = glog_time(line, file)?;
    let after = line.split("Resets in ").nth(1)?;
    let resets_at = since + parse_duration(after)?;
    let detail = line
        .split("HTTP 429): ")
        .nth(1)
        .and_then(|rest| rest.split(" Resets in ").next())
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .unwrap_or("Usage limit reached")
        .to_string();
    Some(LogLimit {
        since,
        detail,
        resets_at,
    })
}

/// "4h45m9s." or "45m9.5s" at the start of `s`, in seconds.
fn parse_duration(s: &str) -> Option<u64> {
    let mut total = 0f64;
    let mut number = String::new();
    let mut any = false;
    for c in s.chars() {
        match c {
            '0'..='9' | '.' => number.push(c),
            'h' | 'm' | 's' if !number.is_empty() => {
                let n: f64 = number.trim_end_matches('.').parse().ok()?;
                total += n * match c {
                    'h' => 3600.0,
                    'm' => 60.0,
                    _ => 1.0,
                };
                number.clear();
                any = true;
            }
            _ => break,
        }
    }
    // Whole seconds; a fraction never moves a reset shown to the minute
    any.then_some(total as u64)
}

/// The local time of a glog line ("E1220 17:58:19.030181 ...") as Unix seconds.
fn glog_time(line: &str, (year, file_month): (i32, u32)) -> Option<u64> {
    let head = line.get(1..)?;
    let month: u32 = head.get(..2)?.parse().ok()?;
    let day: u32 = head.get(2..4)?.parse().ok()?;
    let clock = head.get(5..13)?;
    let mut parts = clock.split(':');
    let h: u32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let s: u32 = parts.next()?.parse().ok()?;
    // A log started in December still writes on in January
    let year = if month < file_month { year + 1 } else { year };
    local_to_unix(year, month, day, h, m, s)
}

fn local_to_unix(year: i32, month: u32, day: u32, h: u32, m: u32, s: u32) -> Option<u64> {
    // SAFETY: `tm` is plain data; mktime reads and normalises it.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        tm.tm_year = year - 1900;
        tm.tm_mon = i32::try_from(month).ok()? - 1;
        tm.tm_mday = i32::try_from(day).ok()?;
        tm.tm_hour = i32::try_from(h).ok()?;
        tm.tm_min = i32::try_from(m).ok()?;
        tm.tm_sec = i32::try_from(s).ok()?;
        tm.tm_isdst = -1;
        u64::try_from(libc::mktime(&mut tm)).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = "E1220 17:58:19.030181   17382 errorreport.go:271] generating and executing: transport error (ResourceExhausted, HTTP 429): 5-hour third-party usage limit reached. Switch to Gemini models or wait for your limit to reset. Resets in 4h45m9s.: RESOURCE_EXHAUSTED";

    #[test]
    fn a_usage_limit_line_gives_its_start_reset_and_words() {
        let file = year_of("cli-20261220_174213.log").unwrap();
        assert_eq!(file, (2026, 12));
        let limit = limit_from_line(LINE, file).unwrap();
        assert_eq!(limit.resets_at - limit.since, 4 * 3600 + 45 * 60 + 9);
        assert_eq!(
            limit.detail,
            "5-hour third-party usage limit reached. Switch to Gemini models or wait for your limit to reset."
        );
        assert_eq!(Some(limit.since), local_to_unix(2026, 12, 20, 17, 58, 19));
    }

    #[test]
    fn other_lines_are_not_limits() {
        let file = (2026, 12);
        assert!(limit_from_line("I1220 18:48:58.714574 333 quota_manager.go:74] doRefreshQuota: starting reload (force=true)", file).is_none());
        assert!(
            limit_from_line(
                "E1220 17:42:17.379887 3429 skills.go:304] Failed to parse skill file",
                file
            )
            .is_none()
        );
        assert_eq!(parse_duration("45m9.5s"), Some(45 * 60 + 9));
        assert_eq!(parse_duration("soon"), None);
    }
}
