//! Persistent settings (`~/.config/libreflux/config.toml`) and the small
//! runtime control file the tray, settings window and CLI use to talk to
//! the background loop.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::colour::{MIN_TEMP, NEUTRAL_TEMP};

/// A time of day, stored as minutes after midnight and written as "HH:MM".
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct ClockTime(pub u16);

impl ClockTime {
    pub const fn hm(h: u16, m: u16) -> Self {
        Self(h * 60 + m)
    }
    pub fn minutes(self) -> f64 {
        self.0 as f64
    }
    /// Parse "19:30", "7:30 pm", "7pm" or "7:30a".
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().to_ascii_lowercase();
        let (body, pm) = if let Some(b) = s.strip_suffix("pm").or(s.strip_suffix('p')) {
            (b, Some(true))
        } else if let Some(b) = s.strip_suffix("am").or(s.strip_suffix('a')) {
            (b, Some(false))
        } else {
            (s.as_str(), None)
        };
        let body = body.trim();
        let (h, m) = body.split_once(':').unwrap_or((body, "0"));
        let (h, m): (u16, u16) = (h.trim().parse().ok()?, m.trim().parse().ok()?);
        if m >= 60 {
            return None;
        }
        let h = match pm {
            None if h < 24 => h,
            Some(pm) if (1..=12).contains(&h) => h % 12 + if pm { 12 } else { 0 },
            _ => return None,
        };
        Some(Self::hm(h, m))
    }
}

impl fmt::Display for ClockTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.0 / 60 % 24, self.0 % 60)
    }
}

impl Serialize for ClockTime {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for ClockTime {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::parse(&s)
            .ok_or_else(|| serde::de::Error::custom(format!("bad time {s:?}, want HH:MM")))
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum SunsetMode {
    /// Use `sunset_time`.
    #[default]
    Fixed,
    /// Work sunset out from `latitude`/`longitude`.
    Location,
}

/// How times are shown in the settings window.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum TimeFormat {
    /// Follow the desktop's clock setting, then the locale.
    #[default]
    Auto,
    #[serde(rename = "12h")]
    H12,
    #[serde(rename = "24h")]
    H24,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Config {
    /// Master switch. When off, the screen is left neutral.
    pub enabled: bool,

    /// Colour during the day (kelvin).
    pub day_temp: u32,
    /// Colour reached after sunset (kelvin).
    pub sunset_temp: u32,
    /// Colour reached while winding down, before bedtime (kelvin).
    pub wind_down_temp: u32,
    /// Warmest colour, reached at bedtime (kelvin).
    pub bedtime_temp: u32,

    pub wake_time: ClockTime,
    /// When the wind-down colour is reached.
    pub wind_down_time: ClockTime,
    /// When the bedtime colour is reached.
    pub bedtime: ClockTime,

    pub sunset_mode: SunsetMode,
    pub sunset_time: ClockTime,
    pub latitude: f64,
    pub longitude: f64,
    /// US ZIP code the latitude/longitude were filled in from, if any.
    pub zip_code: String,

    /// Minutes from sunset until the sunset colour is reached (the
    /// "Evening" point on the graph).
    pub sunset_fade_min: u16,
    /// With a location, start the sunset fade this many minutes before
    /// the sun actually sets.
    pub sunset_lead_min: u16,
    /// Minutes to fade back to day colour, starting at wake time.
    pub wake_fade_min: u16,

    /// 12- or 24-hour times in the settings window.
    pub time_format: TimeFormat,

    /// Keep the settings window above other windows ("Keep on top").
    pub always_on_top: bool,
    /// Close the settings window when focus moves elsewhere, like f.lux.
    pub auto_hide: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            day_temp: NEUTRAL_TEMP,
            sunset_temp: 3400,
            wind_down_temp: 2600,
            bedtime_temp: 1900,
            wake_time: ClockTime::hm(7, 0),
            wind_down_time: ClockTime::hm(21, 30),
            bedtime: ClockTime::hm(23, 0),
            sunset_mode: SunsetMode::Fixed,
            sunset_time: ClockTime::hm(19, 0),
            latitude: 0.0,
            longitude: 0.0,
            zip_code: String::new(),
            sunset_fade_min: 50,
            sunset_lead_min: 30,
            wake_fade_min: 30,
            time_format: TimeFormat::Auto,
            always_on_top: true,
            auto_hide: true,
        }
    }
}

impl Config {
    /// Clamp values into ranges the rest of the program can rely on.
    pub fn sanitised(mut self) -> Self {
        let t = |v: u32| v.clamp(MIN_TEMP, NEUTRAL_TEMP);
        self.day_temp = t(self.day_temp);
        self.sunset_temp = t(self.sunset_temp);
        self.wind_down_temp = t(self.wind_down_temp);
        self.bedtime_temp = t(self.bedtime_temp);
        self.latitude = self.latitude.clamp(-90.0, 90.0);
        self.longitude = self.longitude.clamp(-180.0, 180.0);
        for m in [
            &mut self.sunset_fade_min,
            &mut self.wake_fade_min,
            &mut self.sunset_lead_min,
        ] {
            *m = (*m).min(360);
        }
        self
    }

    /// Latitude and longitude of 0, 0 mean "no location entered yet".
    pub fn location_set(&self) -> bool {
        self.latitude != 0.0 || self.longitude != 0.0
    }

    pub fn path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from(".config"))
            .join("libreflux")
            .join("config.toml")
    }

    /// Load the config, falling back to defaults if it is missing or invalid.
    pub fn load() -> Self {
        match fs::read_to_string(Self::path()) {
            Ok(s) => match toml::from_str::<Config>(&s) {
                Ok(c) => c.sanitised(),
                Err(e) => {
                    eprintln!("libreflux: ignoring invalid config: {e}");
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> io::Result<()> {
        let body = toml::to_string_pretty(self).map_err(io::Error::other)?;
        write_atomic(&Self::path(), body.as_bytes())
    }
}

/// Runtime overrides, kept in `$XDG_RUNTIME_DIR` so they vanish at logout.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Control {
    /// Unix time until which the schedule is paused (screen neutral).
    /// `i64::MAX` means "until resumed".
    pub paused_until: Option<i64>,
    /// A temporary preview colour from the settings window.
    pub preview: Option<Preview>,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct Preview {
    pub temp: u32,
    /// Unix time (seconds, fractional) after which the preview is ignored,
    /// so a crashed settings window can't leave it stuck.
    pub expires: f64,
}

impl Control {
    pub fn path() -> PathBuf {
        runtime_dir().join("control.toml")
    }

    pub fn load() -> Self {
        fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> io::Result<()> {
        let body = toml::to_string(self).map_err(io::Error::other)?;
        write_atomic(&Self::path(), body.as_bytes())
    }

    /// Load, change and save in one go.
    pub fn update(f: impl FnOnce(&mut Control)) -> io::Result<()> {
        let mut c = Self::load();
        f(&mut c);
        c.save()
    }

    pub fn is_paused(&self, now: i64) -> bool {
        self.paused_until.is_some_and(|t| t > now)
    }

    pub fn active_preview(&self, now: f64) -> Option<u32> {
        self.preview.filter(|p| p.expires > now).map(|p| p.temp)
    }
}

pub fn runtime_dir() -> PathBuf {
    dirs::runtime_dir()
        .or_else(dirs::cache_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("libreflux")
}

pub fn state_dir() -> PathBuf {
    dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(|| PathBuf::from(".local/state"))
        .join("libreflux")
}

pub fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Write via a temporary file and rename, so readers never see half a file.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&tmp, data)?;
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_time_round_trip() {
        assert_eq!(ClockTime::parse("07:05"), Some(ClockTime::hm(7, 5)));
        assert_eq!(ClockTime::hm(23, 0).to_string(), "23:00");
        assert_eq!(ClockTime::parse("24:00"), None);
        assert_eq!(ClockTime::parse("7:30 pm"), Some(ClockTime::hm(19, 30)));
        assert_eq!(ClockTime::parse("12am"), Some(ClockTime::hm(0, 0)));
        assert_eq!(ClockTime::parse("12:15 PM"), Some(ClockTime::hm(12, 15)));
        assert_eq!(ClockTime::parse("9a"), Some(ClockTime::hm(9, 0)));
        assert_eq!(ClockTime::parse("13pm"), None);
    }

    #[test]
    fn config_round_trip() {
        let c = Config::default();
        let s = toml::to_string_pretty(&c).unwrap();
        assert_eq!(toml::from_str::<Config>(&s).unwrap(), c);
    }

    #[test]
    fn partial_config_uses_defaults() {
        let c: Config = toml::from_str("bedtime_temp = 1500").unwrap();
        assert_eq!(c.bedtime_temp, 1500);
        assert_eq!(c.day_temp, Config::default().day_temp);
    }
}
