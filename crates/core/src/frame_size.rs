//! The pane frame's size: how tall a pane header is, how big its text is, and the room between the
//! terminal and the frame.

/// `compact`, `normal` or `large`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameSize {
    Compact,
    #[default]
    Normal,
    Large,
}

/// What a frame size sets, in px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameMetrics {
    /// `--frame-header-h`: the header's height. Its buttons are 8 px less.
    pub header_h: f32,
    /// `--frame-font`: the name.
    pub font: f32,
    /// `--frame-status-dot`: the mark of its agent's state.
    pub status_dot: f32,
    /// `--frame-pad`: between the terminal and the frame.
    pub pad: f32,
}

impl FrameSize {
    /// The setting's value; anything else is `normal`, as `frameVars` falls back.
    pub fn parse(value: Option<&str>) -> FrameSize {
        match value {
            Some("compact") => FrameSize::Compact,
            Some("large") => FrameSize::Large,
            _ => FrameSize::Normal,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            FrameSize::Compact => "compact",
            FrameSize::Normal => "normal",
            FrameSize::Large => "large",
        }
    }

    pub fn metrics(self) -> FrameMetrics {
        let m = |header_h, font, status_dot, pad| FrameMetrics { header_h, font, status_dot, pad };
        match self {
            FrameSize::Compact => m(24.0, 12.0, 8.0, 4.0),
            FrameSize::Normal => m(32.0, 13.0, 9.0, 8.0),
            FrameSize::Large => m(36.0, 14.0, 10.0, 11.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sizes_are_pinned() {
        let of = |size: FrameSize| {
            let m = size.metrics();
            (m.header_h, m.font, m.status_dot, m.pad)
        };
        // No text below 12 px, the compact header's 20 px buttons still in it.
        assert_eq!(of(FrameSize::Compact), (24.0, 12.0, 8.0, 4.0));
        assert_eq!(of(FrameSize::Normal), (32.0, 13.0, 9.0, 8.0));
        assert_eq!(of(FrameSize::Large), (36.0, 14.0, 10.0, 11.0));
    }

    #[test]
    fn an_unknown_value_is_normal() {
        for (value, want) in [
            (Some("compact"), FrameSize::Compact),
            (Some("large"), FrameSize::Large),
            (Some("normal"), FrameSize::Normal),
            (Some("Large"), FrameSize::Normal),
            (Some(""), FrameSize::Normal),
            (None, FrameSize::Normal),
        ] {
            assert_eq!(FrameSize::parse(value), want, "{value:?}");
        }
        for size in [FrameSize::Compact, FrameSize::Normal, FrameSize::Large] {
            assert_eq!(FrameSize::parse(Some(size.as_str())), size);
        }
    }
}
