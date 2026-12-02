//! `WAVYZON_PLUGIN_ACCESS_FAIL2BAN`: how many failed authentications an IP may make within a
//! window before it is blocked, and how.
//!
//! Format `<tries>:<window>:<action>`, e.g. `3:20d:BLOCK` = the third failure
//! within 20 days blocks the IP for good.
//! - `tries`: 1 to 20.
//! - `window`: a positive number and an English unit, spelled out or short:
//!   `minute(s)`/`min`, `hour(s)`/`h`, `day(s)`/`d`, `week(s)`/`w`,
//!   `month(s)`/`mo` (30 days), `year(s)`/`y` (365 days). A bare `m` is refused
//!   (minute or month?). At most 10 years.
//! - `action`:
//!   - `BLOCK`: every request answered `403`, for good;
//!   - `IGNORE_BLOCK`: never answered, for good (the connection is closed at
//!     accept; behind a trusted proxy, each request's connection instead);
//!   - `IGNORE`: never answered for one window, then forgiven; kept in memory
//!     only. The one to use behind a proxy you can't list (or not sure of).
use std::fmt;
use std::time::Duration;

/// What happens to a blocked IP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Answered `403 Forbidden` on every request.
    Block,
    /// Dropped at accept: no answer at all.
    IgnoreBlock,
    /// No answer for one window (`Rule::window`), then forgiven. Never stored.
    Ignore,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Action::Block => "BLOCK",
            Action::IgnoreBlock => "IGNORE_BLOCK",
            Action::Ignore => "IGNORE",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_uppercase().replace('-', "_").as_str() {
            "BLOCK" => Some(Action::Block),
            "IGNORE_BLOCK" => Some(Action::IgnoreBlock),
            "IGNORE" => Some(Action::Ignore),
            _ => None,
        }
    }
}

/// A parsed `WAVYZON_PLUGIN_ACCESS_FAIL2BAN`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    pub tries: u32,
    pub window: Duration,
    pub action: Action,
}

pub const MAX_TRIES: u32 = 20;
const MAX_WINDOW: Duration = Duration::from_secs(10 * 365 * 86_400);

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}s:{}", self.tries, self.window.as_secs(), self.action.as_str())
    }
}

impl Rule {
    /// Parse the variable's value; the error says what is wrong, in the
    /// variable's own terms.
    pub fn parse(value: &str) -> Result<Self, String> {
        let parts: Vec<&str> = value.split(':').map(str::trim).collect();
        let [tries, window, action] = parts[..] else {
            return Err(format!("{value:?} is not <tries>:<window>:<action> (e.g. 3:20d:BLOCK)"));
        };
        let tries: u32 = tries
            .parse()
            .ok()
            .filter(|n| (1..=MAX_TRIES).contains(n))
            .ok_or_else(|| format!("tries {tries:?} must be a whole number from 1 to {MAX_TRIES}"))?;
        let window = parse_window(window)?;
        let action =
            Action::parse(action).ok_or_else(|| format!("action {action:?} must be BLOCK, IGNORE_BLOCK or IGNORE"))?;
        Ok(Rule { tries, window, action })
    }
}

fn parse_window(w: &str) -> Result<Duration, String> {
    let digits = w.chars().take_while(char::is_ascii_digit).count();
    let (n, unit) = w.split_at(digits);
    let n: u64 = n
        .parse()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("window {w:?} must start with a positive number (e.g. 20d)"))?;
    let unit = unit.trim().to_ascii_lowercase();
    let secs: u64 = match unit.as_str() {
        "min" | "mins" | "minute" | "minutes" => 60,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3_600,
        "d" | "day" | "days" => 86_400,
        "w" | "week" | "weeks" => 7 * 86_400,
        "mo" | "month" | "months" => 30 * 86_400,
        "y" | "yr" | "year" | "years" => 365 * 86_400,
        "m" => {
            return Err(format!(
                "window {w:?}: \"m\" could be minutes or months, write min or mo"
            ));
        }
        _ => {
            return Err(format!(
                "window {w:?}: unknown unit {unit:?} (minute(s), hour(s), day(s), week(s), month(s), year(s))"
            ));
        }
    };
    let total = n
        .checked_mul(secs)
        .map(Duration::from_secs)
        .filter(|d| *d <= MAX_WINDOW)
        .ok_or_else(|| format!("window {w:?} is longer than 10 years"))?;
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400;

    #[test]
    fn the_documented_example() {
        assert_eq!(
            Rule::parse("3:20d:BLOCK"),
            Ok(Rule {
                tries: 3,
                window: Duration::from_secs(20 * DAY),
                action: Action::Block
            })
        );
    }

    #[test]
    fn units_spelled_out_or_short_any_case() {
        let w = |s: &str| Rule::parse(&format!("5:{s}:block")).map(|r| r.window.as_secs());
        assert_eq!(w("1minute"), Ok(60));
        assert_eq!(w("30 minutes"), Ok(1_800));
        assert_eq!(w("15min"), Ok(900));
        assert_eq!(w("2h"), Ok(7_200));
        assert_eq!(w("1 Hour"), Ok(3_600));
        assert_eq!(w("1week"), Ok(7 * DAY));
        assert_eq!(w("2mo"), Ok(60 * DAY));
        assert_eq!(w("1 month"), Ok(30 * DAY));
        assert_eq!(w("1y"), Ok(365 * DAY));
        assert_eq!(w("2 YEARS"), Ok(730 * DAY));
    }

    #[test]
    fn actions() {
        assert_eq!(Rule::parse("1:1d:IGNORE_BLOCK").unwrap().action, Action::IgnoreBlock);
        assert_eq!(Rule::parse("1:1d:ignore-block").unwrap().action, Action::IgnoreBlock);
        assert_eq!(Rule::parse("3:10min:ignore").unwrap().action, Action::Ignore);
        assert!(
            Rule::parse("1:1d:BAN")
                .unwrap_err()
                .contains("BLOCK, IGNORE_BLOCK or IGNORE")
        );
    }

    #[test]
    fn refusals_say_what_is_wrong() {
        assert!(Rule::parse("3:20d").unwrap_err().contains("<tries>:<window>:<action>"));
        assert!(Rule::parse("0:20d:BLOCK").unwrap_err().contains("1 to 20"));
        assert!(Rule::parse("21:20d:BLOCK").unwrap_err().contains("1 to 20"));
        assert!(Rule::parse("3:0d:BLOCK").unwrap_err().contains("positive"));
        assert!(Rule::parse("3:d:BLOCK").unwrap_err().contains("positive"));
        assert!(Rule::parse("3:5m:BLOCK").unwrap_err().contains("min or mo"));
        assert!(Rule::parse("3:5s:BLOCK").unwrap_err().contains("unknown unit"));
        assert!(Rule::parse("3:11y:BLOCK").unwrap_err().contains("10 years"));
        assert!(
            Rule::parse("3:99999999999999999y:BLOCK")
                .unwrap_err()
                .contains("10 years")
        );
    }
}
