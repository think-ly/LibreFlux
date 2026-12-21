//! Gamma ramps for the backends that set display gamma directly

use crate::colour::{NEUTRAL_TEMP, kelvin_to_rgb};

/// Per-channel multipliers for `temp`, relative to neutral white
pub fn whitepoint(temp: u32) -> [f64; 3] {
    let t = kelvin_to_rgb(temp);
    let n = kelvin_to_rgb(NEUTRAL_TEMP);
    [0, 1, 2].map(|i| (t[i] as f64 / n[i] as f64).min(1.0))
}

/// Red, green and blue ramps of `size` entries each, as 16-bit values
pub fn ramps(size: usize, temp: u32) -> [Vec<u16>; 3] {
    let w = whitepoint(temp);
    let step = |i: usize| {
        if size > 1 {
            i as f64 / (size - 1) as f64
        } else {
            1.0
        }
    };
    [0, 1, 2].map(|c| {
        (0..size)
            .map(|i| (step(i) * w[c] * 65535.0).round() as u16)
            .collect()
    })
}

/// Whether ramps whose red and blue end at these values were set by
/// LibreFlux, one an update took over from or one that crashed, rather than
/// being a calibration worth putting back
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn looks_warm(red_top: u16, blue_top: u16) -> bool {
    (blue_top as f64) < red_top as f64 * 0.97
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_warm_from_calibrated() {
        let top = |t| {
            let [r, _, b] = ramps(256, t);
            (r[255], b[255])
        };
        let (r, b) = top(NEUTRAL_TEMP);
        assert!(!looks_warm(r, b));
        let (r, b) = top(5000);
        assert!(looks_warm(r, b));
        // A calibration that lowers every channel a little
        assert!(!looks_warm(64000, 63500));
    }

    #[test]
    fn neutral_is_identity() {
        let [r, g, b] = ramps(256, NEUTRAL_TEMP);
        assert_eq!((r[0], r[255], g[255], b[255]), (0, 65535, 65535, 65535));
        assert_eq!(r[128], (128.0 / 255.0 * 65535.0f64).round() as u16);
    }

    #[test]
    fn warm_cuts_blue_most() {
        let [r, g, b] = ramps(256, 2000);
        assert_eq!(r[255], 65535);
        assert!(g[255] < r[255] && b[255] < g[255]);
    }
}
