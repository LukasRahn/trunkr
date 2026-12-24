//! Motion a mod describes on a part of its view (#1021): `frames`, `loop`, `spin`, `transition`.
//! The app moves it on its own frame clock, never with the mod's script. What a moment of each
//! looks like is here, UI-free; [`Clock`] is the time a part has moved, which stands still while
//! the part is not shown or the window is not in front.

use std::f64::consts::TAU;

/// The fewest and the most milliseconds a frame, a loop's period or a turn takes.
pub const MIN_MS: u32 = 50;
pub const MAX_MS: u32 = 60_000;
/// The longest a transition takes.
pub const MAX_TRANSITION_MS: u32 = 5_000;
/// The most frames one `frames` takes.
pub const MAX_FRAMES: usize = 100;
/// How far `x` and `y` move a part, either way, in px.
pub const MAX_SHIFT: f32 = 200.0;
/// The smallest and largest `size` of a mark, in px.
pub const SIZE_RANGE: (f32, f32) = (2.0, 48.0);

/// What a loop moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Property {
    /// 0 (unseen) to 1.
    Opacity,
    /// Px to the right of where it sits.
    X,
    /// Px below where it sits.
    Y,
    /// A mark's size in px.
    Size,
}

impl Property {
    pub const NAMES: [&str; 4] = ["opacity", "x", "y", "size"];

    pub fn of(name: &str) -> Option<Self> {
        Some(match name {
            "opacity" => Self::Opacity,
            "x" => Self::X,
            "y" => Self::Y,
            "size" => Self::Size,
            _ => return None,
        })
    }

    /// The values it takes.
    pub fn range(self) -> (f32, f32) {
        match self {
            Self::Opacity => (0.0, 1.0),
            Self::X | Self::Y => (-MAX_SHIFT, MAX_SHIFT),
            Self::Size => SIZE_RANGE,
        }
    }
}

/// `loop`: a property goes from `from` to `to` and back, once per `period_ms`, eased at both ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Loop {
    pub property: Property,
    pub from: f32,
    pub to: f32,
    pub period_ms: u32,
}

impl Loop {
    /// The value after `played_ms`: `from` at 0, `to` at half the period, `from` again at its end.
    pub fn at(&self, played_ms: f64) -> f32 {
        let phase = (played_ms / f64::from(self.period_ms)).fract();
        let k = (1.0 - (phase * TAU).cos()) / 2.0;
        self.from + (self.to - self.from) * k as f32
    }
}

/// The motion of one part of a view.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Motion {
    pub looping: Option<Loop>,
    /// A turn of a mark takes this long.
    pub spin_ms: Option<u32>,
    /// A change of the part to the next view animates this long.
    pub transition_ms: Option<u32>,
}

impl Motion {
    /// It moves on its own: it needs a frame after each frame while it shows.
    pub fn runs(&self) -> bool {
        self.looping.is_some() || self.spin_ms.is_some()
    }
}

/// Which of `count` frames of `ms` each shows after `played_ms`.
pub fn frame_at(count: usize, ms: u32, played_ms: f64) -> usize {
    if count == 0 {
        return 0;
    }
    ((played_ms / f64::from(ms)) as u64 % count as u64) as usize
}

/// How long until the next frame of `ms` each comes, after `played_ms`.
pub fn next_frame_in(ms: u32, played_ms: f64) -> f64 {
    let ms = f64::from(ms);
    (ms - played_ms % ms).max(1.0)
}

/// The turn of a spin of `ms` a turn after `played_ms`, in radians.
pub fn spin_at(ms: u32, played_ms: f64) -> f32 {
    ((played_ms / f64::from(ms)).fract() * TAU) as f32
}

/// How far a transition of `ms` is, `since_ms` after its change: 0 to 1, eased out.
pub fn transition_at(ms: u32, since_ms: f64) -> f32 {
    if ms == 0 {
        return 1.0;
    }
    let t = (since_ms / f64::from(ms)).clamp(0.0, 1.0);
    (1.0 - (1.0 - t).powi(3)) as f32
}

/// The time a part has moved. It runs only while the part is drawn with its window in front and
/// motion on; a gap between two draws longer than the part's next frame was due (it was hidden)
/// does not count, so it goes on where it stood.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Clock {
    played_ms: f64,
    last_ms: Option<f64>,
}

/// More than this past when the next frame was due means the part was not drawn meanwhile.
pub const LATE_MS: f64 = 250.0;
/// The longest gap between two draws that still counts: a slow `frames` wakes once per frame, and
/// a part hidden for less than that frame would count its hidden time otherwise.
pub const MAX_GAP_MS: f64 = 1000.0;

impl Clock {
    /// A draw at `now_ms`; `running` is whether it may move now, `due_ms` how long after the last
    /// draw the next was asked for. The time it has played.
    pub fn step(&mut self, now_ms: f64, running: bool, due_ms: f64) -> f64 {
        if !running {
            self.last_ms = None;
            return self.played_ms;
        }
        if let Some(last) = self.last_ms {
            let gap = now_ms - last;
            if (0.0..=(due_ms + LATE_MS).min(MAX_GAP_MS)).contains(&gap) {
                self.played_ms += gap;
            }
        }
        self.last_ms = Some(now_ms);
        self.played_ms
    }

    pub fn played_ms(&self) -> f64 {
        self.played_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_follow_each_other_and_come_round() {
        assert_eq!(frame_at(4, 100, 0.0), 0);
        assert_eq!(frame_at(4, 100, 99.0), 0);
        assert_eq!(frame_at(4, 100, 100.0), 1);
        assert_eq!(frame_at(4, 100, 350.0), 3);
        assert_eq!(frame_at(4, 100, 400.0), 0);
        assert_eq!(next_frame_in(100, 30.0), 70.0);
    }

    #[test]
    fn a_loop_goes_there_and_back_smoothly() {
        let l = Loop { property: Property::Opacity, from: 0.2, to: 1.0, period_ms: 1000 };
        assert!((l.at(0.0) - 0.2).abs() < 1e-6);
        assert!((l.at(500.0) - 1.0).abs() < 1e-6);
        assert!((l.at(1000.0) - 0.2).abs() < 1e-6);
        // No step bigger than a frame's share of the way.
        let mut last = l.at(0.0);
        for ms in (16..2000).step_by(16) {
            let now = l.at(f64::from(ms));
            assert!((now - last).abs() < 0.06, "{last} -> {now} at {ms}");
            last = now;
        }
    }

    #[test]
    fn a_spin_turns_once_per_its_time() {
        assert_eq!(spin_at(800, 0.0), 0.0);
        assert!((spin_at(800, 400.0) - std::f32::consts::PI).abs() < 1e-5);
        assert!(spin_at(800, 800.0).abs() < 1e-5);
    }

    #[test]
    fn a_transition_eases_to_its_end() {
        assert_eq!(transition_at(300, 0.0), 0.0);
        assert!(transition_at(300, 150.0) > 0.5);
        assert_eq!(transition_at(300, 300.0), 1.0);
        assert_eq!(transition_at(300, 900.0), 1.0);
        assert_eq!(transition_at(0, 0.0), 1.0);
    }

    #[test]
    fn the_clock_stands_while_hidden_or_in_the_background_and_goes_on() {
        let mut c = Clock::default();
        assert_eq!(c.step(1000.0, true, 16.0), 0.0);
        assert_eq!(c.step(1016.0, true, 16.0), 16.0);
        // Hidden for ten seconds: no draws, then one; the gap does not count.
        assert_eq!(c.step(11_016.0, true, 16.0), 16.0);
        assert_eq!(c.step(11_032.0, true, 16.0), 32.0);
        // In the background: stands, and the time there does not count either.
        assert_eq!(c.step(11_048.0, false, 16.0), 32.0);
        assert_eq!(c.step(11_064.0, true, 16.0), 32.0);
        assert_eq!(c.step(11_080.0, true, 16.0), 48.0);
        // A frame's slow wake (frames of a second) counts; a gap of more than a second does not,
        // whatever was due.
        assert_eq!(c.step(12_080.0, true, 1000.0), 1048.0);
        assert_eq!(c.step(17_080.0, true, 10_000.0), 1048.0);
    }
}
