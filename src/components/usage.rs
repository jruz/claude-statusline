use chrono::{DateTime, Utc};
use num_traits::ToPrimitive as _;
use owo_colors::OwoColorize as _;
use serde::Deserialize;

use crate::shared::logging;
use crate::shared::progress_bar;

const THRESHOLD_RED: u8 = 20;
const THRESHOLD_YELLOW: u8 = 40;

#[derive(Debug, Clone, Default)]
pub struct Usage {
    pub five_hour: Option<Window>,
    pub seven_day: Option<Window>,
}

#[derive(Debug, Clone)]
pub struct Window {
    pub resets_at: Option<DateTime<Utc>>,
    pub used_percentage: f64,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid used_percentage: {0}")]
    InvalidUtilization(f64),

    #[error("Failed to parse JSON")]
    ParseJson(#[source] serde_json::Error),

    #[error("Failed to read stdin")]
    ReadStdin(#[source] std::io::Error),
}

#[derive(Debug, Deserialize)]
struct StdinJson {
    rate_limits: Option<RateLimitsJson>,
}

#[derive(Debug, Deserialize)]
struct RateLimitsJson {
    five_hour: Option<WindowJson>,
    seven_day: Option<WindowJson>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
struct WindowJson {
    resets_at: Option<f64>,
    used_percentage: Option<f64>,
}

pub fn parse(result: Result<String, std::io::Error>) -> Result<Usage, Error> {
    let input = result.map_err(Error::ReadStdin)?;
    let parsed: StdinJson = serde_json::from_str(&input).map_err(Error::ParseJson)?;
    let Some(limits) = parsed.rate_limits else {
        let empty = Usage::default();
        return Ok(empty);
    };
    Ok(Usage {
        five_hour: limits.five_hour.and_then(to_window),
        seven_day: limits.seven_day.and_then(to_window),
    })
}

fn to_window(json: WindowJson) -> Option<Window> {
    let used_percentage = json.used_percentage?;
    let resets_at = json
        .resets_at
        .and_then(|secs| secs.to_i64())
        .and_then(|secs| DateTime::from_timestamp(secs, 0));
    if resets_at.is_some_and(|time| time <= Utc::now()) {
        return None;
    }
    Some(Window {
        resets_at,
        used_percentage,
    })
}

fn time_until_reset(
    resets_at: Option<DateTime<Utc>>,
    length: chrono::Duration,
) -> chrono::Duration {
    let Some(time) = resets_at else {
        return length;
    };
    let now = Utc::now();
    time.signed_duration_since(now)
}

fn format_duration(duration: chrono::Duration) -> String {
    if duration.num_seconds() <= 0 {
        return "0m".to_string();
    }

    let total_minutes = duration.num_minutes();
    let total_hours = duration.num_hours();
    let total_days = duration.num_days();

    if total_hours < 1 {
        format!("{total_minutes}m")
    } else if total_hours < 24 {
        let remaining_minutes = total_minutes.rem_euclid(60);
        format!("{total_hours}h {remaining_minutes}m")
    } else {
        let remaining_hours = total_hours.rem_euclid(24);
        format!("{total_days}d {remaining_hours}h")
    }
}

pub fn render(usage: Option<&Result<Usage, Error>>) -> String {
    match usage {
        Some(Ok(data)) => format!(
            "{}\n{}",
            render_window("5h", chrono::Duration::hours(5), data.five_hour.as_ref()),
            render_window("7d", chrono::Duration::days(7), data.seven_day.as_ref())
        ),
        Some(Err(_err)) => {
            format!("5h: {}\n7d: {}", "err".red(), "err".red())
        }
        None => "5h: ...\n7d: ...".to_string(),
    }
}

fn remaining_percentage(window: &Window) -> Result<u8, Error> {
    let invalid = Error::InvalidUtilization(window.used_percentage);
    let used = window
        .used_percentage
        .clamp(0.0, 100.0)
        .round()
        .to_u8()
        .ok_or(invalid)?;
    let remaining = 100_u8.saturating_sub(used);
    Ok(remaining)
}

fn colorize_bar(text: &str, remaining: u8) -> String {
    match remaining {
        0..THRESHOLD_RED => text.red().to_string(),
        THRESHOLD_RED..=THRESHOLD_YELLOW => text.yellow().to_string(),
        _ => text.green().to_string(),
    }
}

fn render_bar(label: &str, length: chrono::Duration, window: &Window) -> Result<String, Error> {
    let remaining = remaining_percentage(window)?;
    let percentage = f64::from(remaining);
    let bar = progress_bar::render(percentage, 10);
    let until_reset = time_until_reset(window.resets_at, length);
    Ok(format!(
        "{label}: {}{} {remaining:>3}% ({})",
        colorize_bar(&bar.filled, remaining),
        bar.empty,
        format_duration(until_reset)
    ))
}

fn render_window(label: &str, length: chrono::Duration, window: Option<&Window>) -> String {
    let Some(data) = window else {
        return format!("{label}: {}", "n/a".dimmed());
    };
    match render_bar(label, length, data) {
        Ok(line) => line,
        Err(err) => {
            logging::log_error("usage", &format!("{label} render: {err}"));
            format!("{label}: {}", "err".red())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stdin_json(five_hour_resets_at: i64, seven_day_resets_at: i64) -> String {
        format!(
            r#"{{"rate_limits": {{
                "five_hour": {{ "used_percentage": 40.0, "resets_at": {five_hour_resets_at} }},
                "seven_day": {{ "used_percentage": 60.0, "resets_at": {seven_day_resets_at} }}
            }}}}"#
        )
    }

    fn parse_str(input: &str) -> Result<Usage, Error> {
        let owned = input.to_string();
        let result = Ok(owned);
        parse(result)
    }

    #[test]
    fn format_duration_minutes() {
        let duration = chrono::Duration::minutes(45);
        assert_eq!(format_duration(duration), "45m");
    }

    #[test]
    fn format_duration_hours() {
        let duration = chrono::Duration::hours(2) + chrono::Duration::minutes(15);
        assert_eq!(format_duration(duration), "2h 15m");
    }

    #[test]
    fn format_duration_days() {
        let duration = chrono::Duration::days(3) + chrono::Duration::hours(12);
        assert_eq!(format_duration(duration), "3d 12h");
    }

    #[test]
    fn parse_reads_both_windows() {
        let now = Utc::now().timestamp();
        let json = stdin_json(now + 3 * 3600, now + 5 * 86400);

        let usage = parse_str(&json).expect("parse should succeed");
        let five_hour = usage.five_hour.expect("five_hour should be present");
        let seven_day = usage.seven_day.expect("seven_day should be present");
        assert_eq!(five_hour.used_percentage.to_i64(), Some(40));
        assert_eq!(seven_day.used_percentage.to_i64(), Some(60));
    }

    #[test]
    fn parse_drops_expired_window() {
        let now = Utc::now().timestamp();
        let json = stdin_json(now - 3600, now + 5 * 86400);

        let usage = parse_str(&json).expect("parse should succeed");
        assert!(usage.five_hour.is_none());
        assert!(usage.seven_day.is_some());
    }

    #[test]
    fn parse_without_rate_limits_has_no_windows() {
        let usage = parse_str("{}").expect("parse should succeed");
        assert!(usage.five_hour.is_none());
        assert!(usage.seven_day.is_none());
    }

    #[test]
    fn render_missing_windows_shows_na() {
        let usage = parse_str("{}");
        let usage_ref = Some(&usage);
        let output = render(usage_ref);
        assert!(output.contains("5h: \x1b[2mn/a"));
        assert!(output.contains("7d: \x1b[2mn/a"));
    }

    #[test]
    fn render_window_without_reset_shows_full_length() {
        let json = r#"{"rate_limits": {"five_hour": {"used_percentage": 0}}}"#;

        let usage = parse_str(json);
        let usage_ref = Some(&usage);
        let output = render(usage_ref);
        assert!(output.contains("100% (5h 0m)"));
    }
}
