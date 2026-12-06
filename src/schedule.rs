//! Turns the settings into a colour temperature for any time of day.
//!
//! The day is laid out starting from wake time:
//!
//! ```text
//! wake ─ fade ─ day ─ sunset ─ fade ─ evening ─ fade ─ wind-down ─ fade ─ bedtime ─ night
//!  bed→day      day   day→sunset          sunset→wind-down   wind-down→bed        bed
//! ```
//!
//! Each named point has its own time and colour; between them the colour
//! fades evenly (in mireds).

use chrono::{DateTime, Local, Timelike};

use crate::colour::{NEUTRAL_TEMP, lerp_temp};
use crate::config::{Config, Control, SunsetMode};
use crate::sun;

const DAY: f64 = 1440.0;

/// Resolved times of day (minutes after midnight) for one date.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Times {
    pub wake: f64,
    /// When the sunset fade starts (with a location, this is the real
    /// sunset minus `sunset_lead_min`).
    pub sunset: f64,
    /// The sun's actual setting time, when known from the location.
    pub real_sunset: Option<f64>,
    pub wind_down: f64,
    pub bedtime: f64,
    /// True if sunset came from the location rather than the fixed time.
    pub sunset_from_location: bool,
}

impl Times {
    pub fn for_date(cfg: &Config, date: chrono::NaiveDate) -> Self {
        let located = match cfg.sunset_mode {
            SunsetMode::Location if cfg.location_set() => {
                sun::sunrise_sunset(date, cfg.latitude, cfg.longitude).map(|(_, s)| s)
            }
            // No location yet, or fixed mode: use the fixed time.
            _ => None,
        };
        let sunset = match located {
            Some(s) => (s - cfg.sunset_lead_min as f64).rem_euclid(DAY),
            None => cfg.sunset_time.minutes(),
        };
        Self {
            wake: cfg.wake_time.minutes(),
            sunset,
            real_sunset: located,
            wind_down: cfg.wind_down_time.minutes(),
            bedtime: cfg.bedtime.minutes(),
            sunset_from_location: located.is_some(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Waking,
    Day,
    Sunset,
    Evening,
    WindingDown,
    Night,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Phase::Waking => "waking up",
            Phase::Day => "daytime",
            Phase::Sunset => "sunset",
            Phase::Evening => "evening",
            Phase::WindingDown => "winding down",
            Phase::Night => "bedtime",
        }
    }
}

/// The six corners of the daily curve, as minutes after midnight
/// (0..1440). Between them the colour is either flat or fading.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Breakpoints {
    /// Wake time: start fading from bedtime colour to daytime colour.
    pub wake: f64,
    /// End of the morning fade.
    pub day_start: f64,
    /// Sunset: start fading to the sunset colour.
    pub sunset_start: f64,
    /// Sunset colour reached; start fading to the wind-down colour.
    pub evening: f64,
    /// Wind-down colour reached; start fading to the bedtime colour.
    pub wind_down: f64,
    /// Bedtime colour reached.
    pub bedtime: f64,
}

/// Breakpoints measured in minutes since wake time, kept in order even if
/// the settings are odd (e.g. a bedtime before sunset): each point is no
/// earlier than the one before it.
fn relative_breakpoints(cfg: &Config, times: &Times) -> [f64; 6] {
    let rel = |m: f64| (m - times.wake).rem_euclid(DAY);
    let day_start = (cfg.wake_fade_min as f64).min(DAY);
    let sunset_start = rel(times.sunset).max(day_start);
    let evening = (sunset_start + cfg.sunset_fade_min as f64).min(DAY);
    let wind_down = rel(times.wind_down).max(evening);
    let bedtime = rel(times.bedtime).max(wind_down);
    [0.0, day_start, sunset_start, evening, wind_down, bedtime]
}

pub fn breakpoints(cfg: &Config, times: &Times) -> Breakpoints {
    let [a, b, c, d, e, f] =
        relative_breakpoints(cfg, times).map(|r| (r + times.wake).rem_euclid(DAY));
    Breakpoints {
        wake: a,
        day_start: b,
        sunset_start: c,
        evening: d,
        wind_down: e,
        bedtime: f,
    }
}

/// Colour temperature and phase at `minute` (0..1440) of the day.
pub fn temp_at(cfg: &Config, times: &Times, minute: f64) -> (u32, Phase) {
    let x = (minute - times.wake).rem_euclid(DAY);
    let [_, day_start, sunset_start, evening, wind_down, bedtime] =
        relative_breakpoints(cfg, times);
    let frac = |a: f64, b: f64| if b > a { (x - a) / (b - a) } else { 1.0 };

    if x < day_start {
        let t = lerp_temp(cfg.bedtime_temp, cfg.day_temp, frac(0.0, day_start));
        (t, Phase::Waking)
    } else if x < sunset_start {
        (cfg.day_temp, Phase::Day)
    } else if x < evening {
        let t = lerp_temp(cfg.day_temp, cfg.sunset_temp, frac(sunset_start, evening));
        (t, Phase::Sunset)
    } else if x < wind_down {
        let t = lerp_temp(
            cfg.sunset_temp,
            cfg.wind_down_temp,
            frac(evening, wind_down),
        );
        (t, Phase::Evening)
    } else if x < bedtime {
        let t = lerp_temp(
            cfg.wind_down_temp,
            cfg.bedtime_temp,
            frac(wind_down, bedtime),
        );
        (t, Phase::WindingDown)
    } else {
        (cfg.bedtime_temp, Phase::Night)
    }
}

/// Why the screen has the colour it has right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Scheduled(Phase),
    Paused,
    Disabled,
    Preview,
}

impl Reason {
    pub fn label(self) -> &'static str {
        match self {
            Reason::Scheduled(p) => p.label(),
            Reason::Paused => "paused",
            Reason::Disabled => "off",
            Reason::Preview => "preview",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub temp: u32,
    pub reason: Reason,
}

pub fn minute_of_day(now: &DateTime<Local>) -> f64 {
    now.hour() as f64 * 60.0 + now.minute() as f64 + now.second() as f64 / 60.0
}

/// The colour the screen should have at `now`.
pub fn target(cfg: &Config, control: &Control, now: DateTime<Local>) -> Target {
    let unix = now.timestamp();
    let unix_f = unix as f64 + now.timestamp_subsec_millis() as f64 / 1000.0;
    if let Some(temp) = control.active_preview(unix_f) {
        return Target {
            temp,
            reason: Reason::Preview,
        };
    }
    if !cfg.enabled {
        return Target {
            temp: NEUTRAL_TEMP,
            reason: Reason::Disabled,
        };
    }
    if control.is_paused(unix) {
        return Target {
            temp: NEUTRAL_TEMP,
            reason: Reason::Paused,
        };
    }
    let times = Times::for_date(cfg, now.date_naive());
    let (temp, phase) = temp_at(cfg, &times, minute_of_day(&now));
    Target {
        temp,
        reason: Reason::Scheduled(phase),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn times(cfg: &Config) -> Times {
        Times {
            wake: cfg.wake_time.minutes(),
            sunset: cfg.sunset_time.minutes(),
            real_sunset: None,
            wind_down: cfg.wind_down_time.minutes(),
            bedtime: cfg.bedtime.minutes(),
            sunset_from_location: false,
        }
    }

    #[test]
    fn default_curve() {
        // wake 07:00, sunset 19:00 (+50 min fade), wind-down 21:30, bed 23:00
        let cfg = Config::default();
        let t = times(&cfg);
        assert_eq!(temp_at(&cfg, &t, 12.0 * 60.0), (cfg.day_temp, Phase::Day));
        assert_eq!(
            temp_at(&cfg, &t, 2.0 * 60.0),
            (cfg.bedtime_temp, Phase::Night)
        );
        let (mid, p) = temp_at(&cfg, &t, 19.5 * 60.0);
        assert_eq!(p, Phase::Sunset);
        assert!(mid < cfg.day_temp && mid > cfg.sunset_temp);
        let (w, p) = temp_at(&cfg, &t, 7.0 * 60.0 + 15.0);
        assert_eq!(p, Phase::Waking);
        assert!(w > cfg.bedtime_temp && w < cfg.day_temp);
    }

    #[test]
    fn evening_and_wind_down_points() {
        let cfg = Config::default();
        let t = times(&cfg);
        // Each point is exactly its own colour…
        assert_eq!(
            temp_at(&cfg, &t, 19.0 * 60.0 + 50.0),
            (cfg.sunset_temp, Phase::Evening)
        );
        assert_eq!(
            temp_at(&cfg, &t, 21.5 * 60.0),
            (cfg.wind_down_temp, Phase::WindingDown)
        );
        // …with straight fades in between.
        let (k, p) = temp_at(&cfg, &t, 20.5 * 60.0);
        assert_eq!(p, Phase::Evening);
        assert!(k < cfg.sunset_temp && k > cfg.wind_down_temp);
        let (k, p) = temp_at(&cfg, &t, 22.5 * 60.0);
        assert_eq!(p, Phase::WindingDown);
        assert!(k < cfg.wind_down_temp && k > cfg.bedtime_temp);
    }

    #[test]
    fn location_sunset_starts_early() {
        let cfg = Config {
            sunset_mode: SunsetMode::Location,
            latitude: 40.75,
            longitude: -74.0,
            ..Config::default()
        };
        let t = Times::for_date(&cfg, chrono::NaiveDate::from_ymd_opt(2026, 6, 21).unwrap());
        let real = t.real_sunset.unwrap();
        assert!((minutes(real - t.sunset) - 30.0).abs() < 0.01);
    }

    fn minutes(m: f64) -> f64 {
        m.rem_euclid(DAY)
    }

    #[test]
    fn unset_location_uses_fixed_sunset() {
        let cfg = Config {
            sunset_mode: SunsetMode::Location,
            latitude: 0.0,
            longitude: 0.0,
            ..Config::default()
        };
        let t = Times::for_date(&cfg, chrono::NaiveDate::from_ymd_opt(2026, 6, 21).unwrap());
        assert_eq!(t.real_sunset, None);
        assert_eq!(t.sunset, cfg.sunset_time.minutes());
    }

    #[test]
    fn bedtime_after_midnight() {
        let cfg = Config {
            bedtime: crate::config::ClockTime::hm(1, 30),
            ..Config::default()
        };
        let t = times(&cfg);
        assert_eq!(temp_at(&cfg, &t, 0.0).1, Phase::WindingDown);
        assert_eq!(temp_at(&cfg, &t, 3.0 * 60.0).1, Phase::Night);
    }

    #[test]
    fn curve_is_continuous() {
        let cfg = Config::default();
        let t = times(&cfg);
        // Compare in mireds, the unit fades are linear in.
        let mired = |k: u32| 1e6 / k as f64;
        let mut prev = mired(temp_at(&cfg, &t, 0.0).0);
        for m in 1..1440 {
            let cur = mired(temp_at(&cfg, &t, m as f64).0);
            assert!(
                (cur - prev).abs() < 20.0,
                "jump at minute {m}: {prev} -> {cur}"
            );
            prev = cur;
        }
    }
}
