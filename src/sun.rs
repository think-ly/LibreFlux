//! Sunrise/sunset times from latitude and longitude, using the standard
//! "sunrise equation" (accurate to about a minute, which is plenty here).

use chrono::{DateTime, Local, NaiveDate, Timelike, Utc};

const J2000: f64 = 2_451_545.0;
const UNIX_EPOCH_JD: f64 = 2_440_587.5;

/// Sunrise and sunset for `date` as local minutes after midnight.
/// Returns `None` during polar day or polar night.
pub fn sunrise_sunset(date: NaiveDate, lat: f64, lon: f64) -> Option<(f64, f64)> {
    let epoch = NaiveDate::from_ymd_opt(2000, 1, 1)?;
    let n = (date - epoch).num_days() as f64;
    let j_star = n - lon / 360.0;
    let m = (357.5291 + 0.985_600_28 * j_star)
        .rem_euclid(360.0)
        .to_radians();
    let c = 1.9148 * m.sin() + 0.02 * (2.0 * m).sin() + 0.0003 * (3.0 * m).sin();
    let lambda = (m.to_degrees() + c + 180.0 + 102.9372)
        .rem_euclid(360.0)
        .to_radians();
    let j_transit = J2000 + j_star + 0.0053 * m.sin() - 0.0069 * (2.0 * lambda).sin();
    let sin_d = lambda.sin() * 23.4397_f64.to_radians().sin();
    let cos_d = sin_d.asin().cos();
    let phi = lat.to_radians();
    let cos_w = ((-0.833_f64).to_radians().sin() - phi.sin() * sin_d) / (phi.cos() * cos_d);
    if !(-1.0..=1.0).contains(&cos_w) {
        return None;
    }
    let w = cos_w.acos().to_degrees();
    let rise = jd_to_local_minutes(j_transit - w / 360.0)?;
    let set = jd_to_local_minutes(j_transit + w / 360.0)?;
    Some((rise, set))
}

fn jd_to_local_minutes(jd: f64) -> Option<f64> {
    let secs = (jd - UNIX_EPOCH_JD) * 86_400.0;
    let utc = DateTime::<Utc>::from_timestamp(secs.floor() as i64, 0)?;
    let local = utc.with_timezone(&Local);
    Some(local.hour() as f64 * 60.0 + local.minute() as f64 + local.second() as f64 / 60.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equator_has_roughly_12h_day() {
        let d = NaiveDate::from_ymd_opt(2026, 3, 20).unwrap();
        let (rise, set) = sunrise_sunset(d, 0.0, 0.0).unwrap();
        let len = (set - rise).rem_euclid(1440.0);
        assert!((len - 727.0).abs() < 10.0, "day length {len}");
    }

    #[test]
    fn polar_night_is_none() {
        let d = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        assert!(sunrise_sunset(d, 80.0, 0.0).is_none());
    }
}
