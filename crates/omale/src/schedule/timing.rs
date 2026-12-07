//! When a schedule fires: `every <interval>` or a cron expression, UTC unless
//! `CRON_TZ=` names a zone.

use std::str::FromStr;

use chrono::{DateTime, TimeZone, Utc};

#[derive(Clone, Debug)]
pub(crate) enum Timing {
    Cron {
        cron: Box<croner::Cron>,
        tz: chrono_tz::Tz,
    },
    Every {
        secs: i64,
    },
    Off,
}

impl Timing {
    pub(crate) fn parse(spec: &str) -> anyhow::Result<Self> {
        let spec = spec.trim();
        if spec.eq_ignore_ascii_case("off") {
            return Ok(Timing::Off);
        }
        if let Some(rest) = spec.strip_prefix("@every") {
            let secs = parse_interval(rest.trim())
                .ok_or_else(|| anyhow::anyhow!("'{spec}': expected '@every <n><s|m|h|d>…'"))?;
            anyhow::ensure!(secs >= 1, "'{spec}': the interval must be at least 1s");
            return Ok(Timing::Every { secs });
        }
        let (tz, expr) = match spec
            .strip_prefix("CRON_TZ=")
            .or_else(|| spec.strip_prefix("TZ="))
        {
            Some(rest) => {
                let (zone, expr) = rest
                    .split_once(char::is_whitespace)
                    .ok_or_else(|| anyhow::anyhow!("'{spec}': CRON_TZ= needs an expression"))?;
                let tz = chrono_tz::Tz::from_str(zone)
                    .map_err(|e| anyhow::anyhow!("'{spec}': unknown timezone '{zone}': {e}"))?;
                (tz, expr.trim())
            }
            None => (chrono_tz::UTC, spec),
        };
        let cron = croner::parser::CronParser::builder()
            .seconds(croner::parser::Seconds::Optional)
            .build()
            .parse(expr)
            .map_err(|e| anyhow::anyhow!("'{spec}': {e}"))?;
        Ok(Timing::Cron {
            cron: Box::new(cron),
            tz,
        })
    }

    /// The latest slot at or before `at`.
    pub(crate) fn slot_at(&self, at: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match self {
            Timing::Off => None,
            Timing::Every { secs } => {
                let t = at.timestamp().div_euclid(*secs) * secs;
                Utc.timestamp_opt(t, 0).single()
            }
            Timing::Cron { cron, tz } => cron
                .find_previous_occurrence(&at.with_timezone(tz), true)
                .ok()
                .map(|d| d.with_timezone(&Utc)),
        }
    }

    /// The first slot strictly after `after`.
    pub(crate) fn next_after(&self, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match self {
            Timing::Off => None,
            Timing::Every { secs } => {
                let t = (after.timestamp().div_euclid(*secs) + 1) * secs;
                Utc.timestamp_opt(t, 0).single()
            }
            Timing::Cron { cron, tz } => cron
                .find_next_occurrence(&after.with_timezone(tz), false)
                .ok()
                .map(|d| d.with_timezone(&Utc)),
        }
    }
}

/// `5m`, `1h30m`, `90s`, `1d` → seconds.
fn parse_interval(s: &str) -> Option<i64> {
    if s.is_empty() {
        return None;
    }
    let mut total: i64 = 0;
    let mut num = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            num.push(c);
            continue;
        }
        let unit = match c {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86_400,
            _ => return None,
        };
        let n: i64 = num.parse().ok()?;
        total = total.checked_add(n.checked_mul(unit)?)?;
        num.clear();
    }
    num.is_empty().then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn intervals() {
        assert_eq!(parse_interval("5m"), Some(300));
        assert_eq!(parse_interval("1h30m"), Some(5400));
        assert_eq!(parse_interval("1d"), Some(86_400));
        assert_eq!(parse_interval("5"), None);
        assert_eq!(parse_interval("5x"), None);
        assert_eq!(parse_interval(""), None);
    }

    #[test]
    fn every_is_epoch_aligned() {
        let t = Timing::parse("@every 5m").unwrap();
        assert_eq!(
            t.slot_at(at("2026-01-15T09:07:10Z")),
            Some(at("2026-01-15T09:05:00Z"))
        );
        assert_eq!(
            t.next_after(at("2026-01-15T09:05:00Z")),
            Some(at("2026-01-15T09:10:00Z"))
        );
    }

    #[test]
    fn cron_in_utc_and_in_a_zone() {
        let t = Timing::parse("0 9 * * *").unwrap();
        assert_eq!(
            t.slot_at(at("2026-01-15T09:00:00Z")),
            Some(at("2026-01-15T09:00:00Z"))
        );
        assert_eq!(
            t.next_after(at("2026-01-15T09:00:00Z")),
            Some(at("2026-01-16T09:00:00Z"))
        );
        // Summer: Paris is UTC+2.
        let t = Timing::parse("CRON_TZ=Europe/Paris 0 9 * * *").unwrap();
        assert_eq!(
            t.slot_at(at("2026-07-01T08:00:00Z")),
            Some(at("2026-07-01T07:00:00Z"))
        );
        // Weekly, Monday 09:00.
        let t = Timing::parse("0 9 * * MON").unwrap();
        assert_eq!(
            t.next_after(at("2026-01-15T00:00:00Z")),
            Some(at("2026-01-19T09:00:00Z"))
        );
    }

    #[test]
    fn bad_specs_fail() {
        assert!(Timing::parse("every tuesday").is_err());
        assert!(Timing::parse("@every 0s").is_err());
        assert!(Timing::parse("CRON_TZ=Mars/Olympus 0 9 * * *").is_err());
        assert!(matches!(Timing::parse("OFF").unwrap(), Timing::Off));
    }
}
