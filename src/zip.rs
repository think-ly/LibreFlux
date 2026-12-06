//! Offline US ZIP code → latitude/longitude lookup.
//!
//! The table is the US Census Bureau's 2024 Gazetteer of ZIP Code Tabulation
//! Areas (public domain), reduced to the centre point of each area rounded to
//! 0.01° (about 1 km, which changes sunset by a few seconds at most).

use std::sync::OnceLock;

const TABLE: &str = include_str!("../data/us-zip-centroids.tsv");

/// (zip, latitude, longitude), sorted by zip.
fn table() -> &'static [(u32, f32, f32)] {
    static PARSED: OnceLock<Vec<(u32, f32, f32)>> = OnceLock::new();
    PARSED.get_or_init(|| {
        TABLE
            .lines()
            .filter_map(|line| {
                let mut f = line.split('\t');
                Some((
                    f.next()?.parse().ok()?,
                    f.next()?.parse().ok()?,
                    f.next()?.parse().ok()?,
                ))
            })
            .collect()
    })
}

/// Latitude and longitude for a five-digit US ZIP code.
pub fn lookup(zip: &str) -> Option<(f64, f64)> {
    let zip = zip.trim();
    if zip.len() != 5 || !zip.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let key: u32 = zip.parse().ok()?;
    let t = table();
    let i = t.binary_search_by_key(&key, |r| r.0).ok()?;
    Some((t[i].1 as f64, t[i].2 as f64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_zips() {
        let (lat, lon) = lookup("90210").unwrap();
        assert!((lat - 34.10).abs() < 0.01 && (lon + 118.41).abs() < 0.01);
        assert!(lookup("10001").is_some());
        // Leading zero (Puerto Rico).
        assert!(lookup("00601").is_some());
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(lookup("1234"), None);
        assert_eq!(lookup("abcde"), None);
        assert_eq!(lookup("00000"), None);
    }
}
