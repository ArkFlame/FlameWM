//! Formats a result for the display: at most 12 significant digits, no trailing zeros.

/// Significant digits shown. Doubles carry about 15-17, so 12 hides binary rounding noise such
/// as `0.1 + 0.2` showing as `0.30000000000000004`.
const SIGNIFICANT_DIGITS: i32 = 12;

/// Formats `value` for display. Values from 1e-6 up to (not including) 1e15 use fixed notation;
/// others use scientific notation such as `1e-7` or `1.5e20`.
///
/// `evaluate` only returns finite values. A non-finite input is formatted with `f64`'s own
/// `Display` rather than panicking.
#[must_use]
pub fn format_number(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    if value == 0.0 {
        // Also covers -0.0, which would otherwise print as "-0".
        return String::from("0");
    }
    let magnitude = value.abs();
    if (1e-6..1e15).contains(&magnitude) {
        let exponent = magnitude.log10().floor() as i32;
        let decimals = (SIGNIFICANT_DIGITS - 1 - exponent).max(0) as usize;
        trim_fraction(&format!("{:.*}", decimals, value))
    } else {
        let text = format!("{:.*e}", (SIGNIFICANT_DIGITS - 1) as usize, value);
        match text.split_once('e') {
            Some((mantissa, exponent)) => {
                format!("{}e{exponent}", trim_fraction(mantissa))
            }
            None => text,
        }
    }
}

/// Drops trailing zeros after a decimal point, and the point itself if nothing follows it.
/// Text without a point is returned unchanged, so `100` keeps its zeros.
fn trim_fraction(text: &str) -> String {
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text.to_owned()
    }
}
