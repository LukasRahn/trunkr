//! What JavaScript does differently from Rust's standard library, where a port must match it
//! character for character: its whitespace, its truthiness, and `Number.prototype.toFixed`.

/// JavaScript's `\s` besides U+2000–U+200A. Not Rust's `char::is_whitespace`, which takes U+0085
/// and leaves U+FEFF.
const JS_SPACES: &str =
    " \t\n\u{b}\u{c}\r\u{a0}\u{1680}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";

/// JavaScript's whitespace (`\s`, what `trim()` strips). `manifold_secrets::is_js_whitespace` and
/// `manifold_update`'s `js_trim` hold the same set: neither crate can depend on this one, and
/// update's tests check all three agree.
pub fn js_space(c: char) -> bool {
    JS_SPACES.contains(c) || ('\u{2000}'..='\u{200a}').contains(&c)
}

/// JavaScript's truthiness of a JSON value (`if (leaf.ssh)`).
pub fn js_truthy(v: &serde_json::Value) -> bool {
    use serde_json::Value;
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// `x.toFixed(digits)` as JavaScript writes it: the nearest number with `digits` decimals, and of
/// two equally near the one farther from zero. Rust's formatter takes the even one. An exact tie
/// is only ever a number binary holds with `digits + 1` binary places but not with `digits` (an
/// odd multiple of `2^-(digits + 1)`), so that is all that needs the nudge. JavaScript switches to
/// exponent form from 1e21 on, which no number shown here reaches.
pub fn js_to_fixed(x: f64, digits: usize) -> String {
    let scale = 2f64.powi(digits as i32);
    let tie = (x * scale * 2.0).fract() == 0.0 && (x * scale).fract() != 0.0;
    if !tie {
        return format!("{x:.digits$}");
    }
    let half_unit = 0.5 / 10f64.powi(digits as i32);
    format!("{:.digits$}", x + half_unit.copysign(x))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn javascripts_whitespace_and_not_rusts() {
        for c in [' ', '\t', '\n', '\u{b}', '\u{c}', '\r', '\u{a0}', '\u{2000}', '\u{200a}'] {
            assert!(js_space(c), "{c:?}");
        }
        for c in ['\u{1680}', '\u{2028}', '\u{2029}', '\u{202f}', '\u{205f}', '\u{3000}'] {
            assert!(js_space(c), "{c:?}");
        }
        // The two where Rust differs.
        assert!(js_space('\u{feff}') && !'\u{feff}'.is_whitespace());
        assert!(!js_space('\u{85}') && '\u{85}'.is_whitespace());
        assert!(!js_space('\u{200b}') && !js_space('x'));
    }

    /// The values are what JavaScript writes for `(x).toFixed(digits)` (checked in Node).
    #[test]
    fn to_fixed_rounds_a_tie_away_from_zero_as_javascript_does() {
        let cases: [(f64, usize, &str); 18] = [
            (0.25, 1, "0.3"),
            (0.75, 1, "0.8"),
            (1.25, 1, "1.3"),
            (2.5, 0, "3"),
            (0.125, 2, "0.13"),
            (0.375, 2, "0.38"),
            (-0.25, 1, "-0.3"),
            (-2.5, 0, "-3"),
            // Not ties: binary holds them a little below or above.
            (1.005, 2, "1.00"),
            (0.35, 1, "0.3"),
            (0.45, 1, "0.5"),
            (1.15, 1, "1.1"),
            (2.675, 2, "2.67"),
            (1.0, 1, "1.0"),
            (12.0, 2, "12.00"),
            (999.95, 1, "1000.0"),
            (999.85, 1, "999.9"),
            (0.05, 1, "0.1"),
        ];
        for (x, digits, want) in cases {
            assert_eq!(js_to_fixed(x, digits), want, "({x}).toFixed({digits})");
        }
    }
}
