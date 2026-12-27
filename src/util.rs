//! Small helpers: ids, slugs, UTC calendar maths and cron matching.
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Random lowercase alphanumeric string without look-alike characters.
pub fn random(len: usize) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghjkmnpqrstuvwxyz023456789";
    let mut buf = vec![0u8; len];
    getrandom::fill(&mut buf).expect("system randomness is available");
    buf.iter()
        .map(|b| ALPHABET[(b & 31) as usize] as char)
        .collect()
}

pub fn id(prefix: &str) -> String {
    format!("{prefix}_{}", random(12))
}

/// The random part of an id, used where underscores are not allowed.
pub fn short(id: &str) -> &str {
    id.split_once('_').map_or(id, |(_, s)| s)
}

pub fn slugify(input: &str) -> String {
    let mut out = String::new();
    for c in input.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
        if out.len() >= 32 {
            break;
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        "app".into()
    } else {
        out
    }
}

pub fn valid_env_key(key: &str) -> bool {
    !key.is_empty()
        && !key.starts_with(|c: char| c.is_ascii_digit())
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn valid_host(host: &str) -> bool {
    host.len() <= 253
        && host.contains('.')
        && host.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Civil {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// 0 = Sunday
    pub weekday: u32,
}

/// Unix milliseconds to UTC calendar fields (Howard Hinnant's `civil_from_days`).
pub fn civil(ms: i64) -> Civil {
    let secs = ms.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400) as u32);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    Civil {
        year: yoe + era * 400 + i64::from(month <= 2),
        month,
        day: (doy - (153 * mp + 2) / 5 + 1) as u32,
        hour: rem / 3600,
        minute: rem / 60 % 60,
        second: rem % 60,
        weekday: (days + 4).rem_euclid(7) as u32,
    }
}

/// `20260102T030405Z`, as used by S3 signatures and backup file names.
pub fn compact_timestamp(ms: i64) -> String {
    let c = civil(ms);
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        c.year, c.month, c.day, c.hour, c.minute, c.second
    )
}

/// Five-field cron expression (`minute hour day month weekday`), evaluated in UTC.
#[derive(Debug, Clone)]
pub struct Cron {
    fields: [u64; 5],
    day_restricted: bool,
    weekday_restricted: bool,
}

impl Cron {
    pub fn parse(expr: &str) -> Result<Self, String> {
        let parts: Vec<&str> = expr.split_whitespace().collect();
        if parts.len() != 5 {
            return Err("A schedule needs five fields: minute hour day month weekday".into());
        }
        const RANGES: [(u32, u32); 5] = [(0, 59), (0, 23), (1, 31), (1, 12), (0, 7)];
        let mut fields = [0u64; 5];
        for (i, part) in parts.iter().enumerate() {
            fields[i] = Self::field(part, RANGES[i])
                .ok_or_else(|| format!("Invalid schedule field “{part}”"))?;
        }
        if fields[4] & (1 << 7) != 0 {
            fields[4] |= 1; // 7 is Sunday too
        }
        Ok(Self {
            fields,
            day_restricted: parts[2] != "*",
            weekday_restricted: parts[4] != "*",
        })
    }

    fn field(spec: &str, (min, max): (u32, u32)) -> Option<u64> {
        let mut bits = 0u64;
        for item in spec.split(',') {
            let (range, step) = match item.split_once('/') {
                Some((r, s)) => (r, s.parse::<u32>().ok().filter(|s| *s > 0)?),
                None => (item, 1),
            };
            let (lo, hi) = if range == "*" {
                (min, max)
            } else if let Some((a, b)) = range.split_once('-') {
                (a.parse().ok()?, b.parse().ok()?)
            } else {
                let v = range.parse().ok()?;
                (v, if item.contains('/') { max } else { v })
            };
            if lo < min || hi > max || lo > hi {
                return None;
            }
            (lo..=hi)
                .step_by(step as usize)
                .for_each(|v| bits |= 1 << v);
        }
        Some(bits)
    }

    pub fn matches(&self, ms: i64) -> bool {
        let c = civil(ms);
        self.on(0, c.minute) && self.on(1, c.hour) && self.on_day(&c)
    }

    fn on(&self, field: usize, value: u32) -> bool {
        self.fields[field] & (1 << value) != 0
    }

    fn on_day(&self, c: &Civil) -> bool {
        // Standard cron: when both day fields are restricted, either may match.
        let day = match (self.day_restricted, self.weekday_restricted) {
            (true, true) => self.on(2, c.day) || self.on(4, c.weekday),
            _ => self.on(2, c.day) && self.on(4, c.weekday),
        };
        self.on(3, c.month) && day
    }

    /// The next time the schedule fires, within a bit more than a year.
    pub fn next(&self, from: i64) -> Option<i64> {
        const DAY: i64 = 1440;
        let mut minute = from.div_euclid(60_000) + 1;
        let end = minute + 400 * DAY;
        while minute < end {
            if !self.on_day(&civil(minute * 60_000)) {
                minute = (minute.div_euclid(DAY) + 1) * DAY;
            } else if self.matches(minute * 60_000) {
                return Some(minute * 60_000);
            } else {
                minute += 1;
            }
        }
        None
    }

    /// Did the schedule fire in `(from, to]`? Looks back at most one day, so a long outage
    /// results in one catch-up run instead of many.
    pub fn due_between(&self, from: i64, to: i64) -> bool {
        let last = to.div_euclid(60_000);
        let first = (from.div_euclid(60_000) + 1).max(last - 1440);
        (first..=last).any(|m| self.matches(m * 60_000))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar() {
        let c = civil(1_709_210_096_000); // Thu 2024-02-29 12:34:56 UTC
        assert_eq!(
            (c.year, c.month, c.day, c.hour, c.minute, c.second, c.weekday),
            (2024, 2, 29, 12, 34, 56, 4)
        );
        assert_eq!(compact_timestamp(0), "19700101T000000Z");
    }

    #[test]
    fn cron_matching() {
        let feb29 = 1_709_208_000_000; // 2024-02-29 12:00 UTC, a Thursday
        assert!(Cron::parse("0 12 * * *").unwrap().matches(feb29));
        assert!(Cron::parse("*/15 10-14 29 2 *").unwrap().matches(feb29));
        assert!(
            Cron::parse("0 12 1 * 4").unwrap().matches(feb29),
            "either day field may match"
        );
        assert!(!Cron::parse("0 12 * * 0").unwrap().matches(feb29));
        assert!(Cron::parse("0 3 * * *")
            .unwrap()
            .due_between(feb29 - 12 * 3_600_000, feb29));
        assert!(!Cron::parse("0 3 * * *")
            .unwrap()
            .due_between(feb29 - 3_600_000, feb29));
        assert_eq!(
            Cron::parse("30 12 * * *").unwrap().next(feb29),
            Some(feb29 + 30 * 60_000)
        );
        let march = Cron::parse("0 0 1 3 *").unwrap().next(feb29);
        assert_eq!(march, Some(feb29 + 12 * 3_600_000));
        assert_eq!(Cron::parse("0 0 31 2 *").unwrap().next(feb29), None);
        for bad in [
            "* * * *",
            "60 * * * *",
            "*/0 * * * *",
            "5-1 * * * *",
            "a * * * *",
        ] {
            assert!(Cron::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn slugs_and_hosts() {
        assert_eq!(slugify("  My Cool_App!! "), "my-cool-app");
        assert_eq!(slugify("日本"), "app");
        assert!(
            valid_host("a.example.com")
                && !valid_host("localhost")
                && !valid_host("a..b")
                && !valid_host("-a.b")
        );
        assert!(
            valid_env_key("_A1")
                && !valid_env_key("1A")
                && !valid_env_key("A-B")
                && !valid_env_key("")
        );
    }
}
