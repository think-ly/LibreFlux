//! Colour-temperature helpers.

/// Warmest temperature GNOME Night Light accepts.
pub const MIN_TEMP: u32 = 1000;
/// Neutral white: at or above this, no tint is applied.
pub const NEUTRAL_TEMP: u32 = 6500;

/// Approximate sRGB colour of a black-body radiator at `kelvin`
/// (Tanner Helland's curve fit). Good enough for swatches and graphs.
pub fn kelvin_to_rgb(kelvin: u32) -> [u8; 3] {
    let t = kelvin.clamp(1000, 40000) as f64 / 100.0;
    let r = if t <= 66.0 {
        255.0
    } else {
        329.698_727_446 * (t - 60.0).powf(-0.133_204_759_2)
    };
    let g = if t <= 66.0 {
        99.470_802_586_1 * t.ln() - 161.119_568_166_1
    } else {
        288.122_169_528_3 * (t - 60.0).powf(-0.075_514_849_2)
    };
    let b = if t >= 66.0 {
        255.0
    } else if t <= 19.0 {
        0.0
    } else {
        138.517_731_223_1 * (t - 10.0).ln() - 305.044_792_730_7
    };
    [clamp_u8(r), clamp_u8(g), clamp_u8(b)]
}

fn clamp_u8(v: f64) -> u8 {
    v.round().clamp(0.0, 255.0) as u8
}

/// Interpolate between two temperatures in mired space (1e6 / K), which is
/// much closer to how the eye perceives the change than linear kelvin.
pub fn lerp_temp(a: u32, b: u32, t: f64) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ma = 1e6 / a.max(1) as f64;
    let mb = 1e6 / b.max(1) as f64;
    (1e6 / (ma + (mb - ma) * t)).round() as u32
}

/// A familiar light source close to `kelvin`, for slider labels.
pub fn describe(kelvin: u32) -> &'static str {
    match kelvin {
        0..=1499 => "ember",
        1500..=2099 => "candle",
        2100..=2899 => "incandescent",
        2900..=3699 => "halogen",
        3700..=4799 => "fluorescent",
        4800..=6099 => "morning sun",
        _ => "daylight",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_is_near_white() {
        let [r, g, b] = kelvin_to_rgb(6500);
        assert!(r > 240 && g > 230 && b > 230, "{r} {g} {b}");
    }

    #[test]
    fn lerp_endpoints() {
        assert_eq!(lerp_temp(6500, 1900, 0.0), 6500);
        assert_eq!(lerp_temp(6500, 1900, 1.0), 1900);
        let mid = lerp_temp(6500, 1900, 0.5);
        assert!(mid > 1900 && mid < 6500);
    }
}
