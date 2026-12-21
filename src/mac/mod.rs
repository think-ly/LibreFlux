//! macOS support: helpers shared by the macOS parts of LibreFlux

pub mod desktop;
pub mod screen;

use objc2_foundation::{NSDateFormatter, NSLocale, NSString};

/// Does the user's region (or their choice in System Settings) use a
/// 12-hour clock?
pub fn locale_uses_12h() -> bool {
    // "j" is "the hour, as this locale writes it"; 12-hour formats add "a"
    // for AM/PM
    NSDateFormatter::dateFormatFromTemplate_options_locale(
        &NSString::from_str("j"),
        0,
        Some(&NSLocale::currentLocale()),
    )
    .is_some_and(|f| f.to_string().contains('a'))
}
