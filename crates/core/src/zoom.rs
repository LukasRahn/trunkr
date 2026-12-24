//! Font zoom (Electron's `src/shared/zoom.ts`): Ctrl +, Ctrl -, Ctrl 0, one point per step. The
//! range itself is the config's (`manifold_config::repair` clamps a stored size the same way).

pub const DEFAULT_FONT_SIZE: f64 = 13.0;
pub const MIN_FONT_SIZE: f64 = 6.0;
pub const MAX_FONT_SIZE: f64 = 40.0;

/// `size` kept inside the supported range.
pub fn clamp_to_range(size: f64) -> f64 {
    size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
}

/// One zoom step from `current`.
pub fn clamp_font_size(current: f64, delta: f64) -> f64 {
    clamp_to_range(current + delta)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoomIntent {
    In,
    Out,
    Reset,
}

/// The zoom a chord asks for: `key` is the printed key (not the physical one, so `+`, `-` and `0`
/// work on a German layout, where they sit elsewhere than on a US one); `primary` is whether the
/// platform's app modifier is held (Cmd on macOS, Ctrl elsewhere).
pub fn zoom_intent(key: &str, primary: bool) -> Option<ZoomIntent> {
    if !primary {
        return None;
    }
    match key {
        "+" | "=" => Some(ZoomIntent::In),
        "-" | "_" => Some(ZoomIntent::Out),
        "0" => Some(ZoomIntent::Reset),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_stay_in_range() {
        assert_eq!(clamp_font_size(13.0, 1.0), 14.0);
        assert_eq!(clamp_font_size(40.0, 1.0), 40.0);
        assert_eq!(clamp_font_size(6.0, -1.0), 6.0);
        assert_eq!(clamp_to_range(13.5), 13.5);
    }

    #[test]
    fn only_the_printed_keys_with_the_modifier_zoom() {
        assert_eq!(zoom_intent("+", true), Some(ZoomIntent::In));
        assert_eq!(zoom_intent("_", true), Some(ZoomIntent::Out));
        assert_eq!(zoom_intent("0", true), Some(ZoomIntent::Reset));
        assert_eq!(zoom_intent("+", false), None);
        assert_eq!(zoom_intent("Add", true), None);
    }
}
