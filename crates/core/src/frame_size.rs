//! The pane frame's size (Electron's `src/shared/frame-size.ts`, `settings.frameSize`): how tall
//! a pane header is, how big its text is, and the room between the terminal and the frame.

/// `compact`, `normal` or `large`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameSize {
    Compact,
    #[default]
    Normal,
    Large,
}

/// What a frame size sets (Electron's CSS variables of the same names), in px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameMetrics {
    /// `--frame-header-h`: the header's height. Its buttons are 8 px less.
    pub header_h: f32,
    /// `--frame-font`: the name.
    pub font: f32,
    /// `--frame-status-font`: the status and the header's hint pills.
    pub status_font: f32,
    /// `--frame-status-dot` (the status dot comes with Pulse, #17).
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
        let m = |header_h, font, status_font, status_dot, pad| FrameMetrics {
            header_h,
            font,
            status_font,
            status_dot,
            pad,
        };
        match self {
            FrameSize::Compact => m(24.0, 10.0, 9.0, 6.0, 4.0),
            FrameSize::Normal => m(32.0, 13.0, 12.0, 9.0, 8.0),
            FrameSize::Large => m(36.0, 14.0, 13.0, 10.0, 11.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sizes_are_electrons() {
        let normal = FrameSize::Normal.metrics();
        assert_eq!((normal.header_h, normal.font, normal.pad), (32.0, 13.0, 8.0));
        let compact = FrameSize::Compact.metrics();
        assert_eq!((compact.header_h, compact.font, compact.status_font), (24.0, 10.0, 9.0));
        assert_eq!((compact.status_dot, compact.pad), (6.0, 4.0));
        let large = FrameSize::Large.metrics();
        assert_eq!((large.header_h, large.font, large.status_font), (36.0, 14.0, 13.0));
        assert_eq!((large.status_dot, large.pad), (10.0, 11.0));
        // A 16 px button still fits the compact header.
        assert_eq!(compact.header_h - 8.0, 16.0);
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
