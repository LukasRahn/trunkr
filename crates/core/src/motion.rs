//! Motion (#192): whether the UI animates and how fast. UI-free; the `manifold_ui::motion` global
//! applies it, and every animation takes its duration from there.
//!
//! Two settings of the native app only: `motion` (`system`, `on`, `off`) and `motionSpeed`
//! (`slow`, `normal`, `fast`). Absent means the default; Electron's repair keeps them as keys it
//! does not know, so the shared config stays readable by both apps. (A `motionStyle` left from
//! #192 is such a key now too: nothing reads it.)

use serde_json::Value;

pub const MODE_KEY: &str = "motion";
pub const SPEED_KEY: &str = "motionSpeed";

/// Settings › Appearance › Animations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Follows the OS's "reduce motion" (Windows: Animation effects), as Electron's
    /// `prefers-reduced-motion` does.
    #[default]
    System,
    On,
    Off,
}

/// How long an animation takes, against Electron's own timings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Speed {
    Slow,
    #[default]
    Normal,
    Fast,
}

/// Which way Electron moves an element as it comes in: a card drops in from above, a wizard step
/// and a toast rise from below.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Above,
    Below,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::System, Mode::On, Mode::Off];

    pub fn id(self) -> &'static str {
        match self {
            Mode::System => "system",
            Mode::On => "on",
            Mode::Off => "off",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Mode::System => "System",
            Mode::On => "On",
            Mode::Off => "Off",
        }
    }

    pub fn from_id(id: &str) -> Option<Mode> {
        Mode::ALL.into_iter().find(|m| m.id() == id)
    }
}

impl Speed {
    pub const ALL: [Speed; 3] = [Speed::Slow, Speed::Normal, Speed::Fast];

    pub fn id(self) -> &'static str {
        match self {
            Speed::Slow => "slow",
            Speed::Normal => "normal",
            Speed::Fast => "fast",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Speed::Slow => "Slow",
            Speed::Normal => "Normal",
            Speed::Fast => "Fast",
        }
    }

    pub fn from_id(id: &str) -> Option<Speed> {
        Speed::ALL.into_iter().find(|s| s.id() == id)
    }

    /// What every duration is multiplied by.
    pub fn factor(self) -> f32 {
        match self {
            Speed::Slow => 1.5,
            Speed::Normal => 1.0,
            Speed::Fast => 0.6,
        }
    }

    /// `base_ms` at this speed, never under 1 (gpui divides by a duration).
    pub fn scale(self, base_ms: u64) -> u64 {
        (base_ms as f32 * self.factor()).round().max(1.0) as u64
    }
}

impl Side {
    /// How far (px, down is positive) an element coming `distance` px in from this side still is
    /// from its place at `delta` (0 to 1) of its entrance.
    pub fn offset(self, distance: f32, delta: f32) -> f32 {
        let left = distance * (1.0 - delta);
        match self {
            Side::Above => -left,
            Side::Below => left,
        }
    }
}

/// The two settings together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Motion {
    pub mode: Mode,
    pub speed: Speed,
}

impl Motion {
    /// From the config's `settings`; a value that is absent or not one of the choices is the
    /// default.
    pub fn from_settings(settings: Option<&Value>) -> Motion {
        let get = |key: &str| settings.and_then(|s| s.get(key)).and_then(Value::as_str);
        Motion {
            mode: get(MODE_KEY).and_then(Mode::from_id).unwrap_or_default(),
            speed: get(SPEED_KEY).and_then(Speed::from_id).unwrap_or_default(),
        }
    }

    /// Whether anything moves: On always, Off never, System unless the OS asks for less motion.
    pub fn moving(self, os_reduced: bool) -> bool {
        match self.mode {
            Mode::On => true,
            Mode::Off => false,
            Mode::System => !os_reduced,
        }
    }

    /// `base_ms` at this speed, and 0 while nothing moves.
    pub fn ms(self, base_ms: u64, os_reduced: bool) -> u64 {
        if self.moving(os_reduced) { self.speed.scale(base_ms) } else { 0 }
    }
}

/// A CSS `cubic-bezier()` timing function, solved for the time as browsers do (WebKit's
/// `UnitBezier`: Newton's method, then bisection).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Curve {
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
}

impl Curve {
    pub const LINEAR: Curve = Curve::new(0.0, 0.0, 1.0, 1.0);
    /// CSS `ease`: hover and active states, the wizard, the toast.
    pub const EASE: Curve = Curve::new(0.25, 0.1, 0.25, 1.0);
    /// CSS `ease-out`: the entrances.
    pub const EASE_OUT: Curve = Curve::new(0.0, 0.0, 0.58, 1.0);
    /// CSS `ease-in-out`: the boot bar, the pulses.
    pub const EASE_IN_OUT: Curve = Curve::new(0.42, 0.0, 0.58, 1.0);
    /// `cubic-bezier(.2, .8, .2, 1)`: the chord HUD's slide and pop.
    pub const SNAP: Curve = Curve::new(0.2, 0.8, 0.2, 1.0);

    pub const fn new(x1: f64, y1: f64, x2: f64, y2: f64) -> Curve {
        Curve { x1, y1, x2, y2 }
    }

    /// The progress at `x` of the time (0 to 1); outside that range, the nearer end.
    pub fn at(self, x: f32) -> f32 {
        let x = f64::from(x);
        if x.is_nan() || x <= 0.0 {
            return 0.0;
        }
        if x >= 1.0 {
            return 1.0;
        }
        bezier(self.y1, self.y2, self.solve(x)) as f32
    }

    /// The curve's parameter whose x is `x`.
    fn solve(self, x: f64) -> f64 {
        const EPSILON: f64 = 1e-7;
        let mut t = x;
        for _ in 0..8 {
            let error = bezier(self.x1, self.x2, t) - x;
            if error.abs() < EPSILON {
                return t;
            }
            let slope = slope(self.x1, self.x2, t);
            if slope.abs() < 1e-6 {
                break;
            }
            t -= error / slope;
        }
        // x(t) rises from 0 to 1 for every curve CSS allows (x1 and x2 within 0 to 1).
        let (mut lo, mut hi) = (0.0, 1.0);
        t = x;
        for _ in 0..64 {
            let value = bezier(self.x1, self.x2, t);
            if (value - x).abs() < EPSILON {
                break;
            }
            if value < x {
                lo = t;
            } else {
                hi = t;
            }
            t = (lo + hi) / 2.0;
        }
        t
    }
}

/// A CSS transition of one value (a hover look from 0 to 1, a chevron's turn): where it is at a
/// time, and a new target taken from wherever it is then. As in browsers, a transition turned
/// around halfway takes half its time back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tween {
    from: f32,
    to: f32,
    start_ms: u64,
    dur_ms: u64,
    curve: Curve,
}

impl Tween {
    /// Resting at `value`.
    pub fn at(value: f32, curve: Curve) -> Tween {
        Tween { from: value, to: value, start_ms: 0, dur_ms: 0, curve }
    }

    /// Where it is at `now_ms`.
    pub fn value(&self, now_ms: u64) -> f32 {
        let elapsed = now_ms.saturating_sub(self.start_ms);
        if self.dur_ms == 0 || elapsed >= self.dur_ms {
            return self.to;
        }
        let t = self.curve.at(elapsed as f32 / self.dur_ms as f32);
        self.from + (self.to - self.from) * t
    }

    /// Whether it still moves at `now_ms`.
    pub fn moving(&self, now_ms: u64) -> bool {
        self.from != self.to && now_ms.saturating_sub(self.start_ms) < self.dur_ms
    }

    pub fn target(&self) -> f32 {
        self.to
    }

    /// Heads for `to` from where it is at `now_ms`, over `dur_ms` for the whole way (0 jumps).
    pub fn retarget(&mut self, to: f32, now_ms: u64, dur_ms: u64) {
        if to == self.to {
            return;
        }
        let from = self.value(now_ms);
        // A whole way is 1 (from 0 to 1 and back); a part of it takes its part of the time.
        let way = (to - from).abs().min(1.0);
        let dur_ms = (dur_ms as f32 * way).round() as u64;
        *self = Tween { from, to, start_ms: now_ms, dur_ms, curve: self.curve };
    }
}

/// How far (px, right is positive) a shaking element is at `t` (0 to 1) of its shake: Electron's
/// `auth-shake` keyframes, straight lines between them.
pub fn shake_x(t: f32) -> f32 {
    const KEYS: [(f32, f32); 7] =
        [(0.0, 0.0), (0.1, -2.0), (0.3, 3.0), (0.5, -4.0), (0.7, 3.0), (0.9, -2.0), (1.0, 0.0)];
    let t = t.clamp(0.0, 1.0);
    for pair in KEYS.windows(2) {
        let ((t0, x0), (t1, x1)) = (pair[0], pair[1]);
        if t <= t1 {
            return x0 + (x1 - x0) * (t - t0) / (t1 - t0);
        }
    }
    0.0
}

/// One coordinate of the curve from 0 over `p1` and `p2` to 1, at `t`.
fn bezier(p1: f64, p2: f64, t: f64) -> f64 {
    let c = 3.0 * p1;
    let b = 3.0 * (p2 - p1) - c;
    let a = 1.0 - c - b;
    ((a * t + b) * t + c) * t
}

fn slope(p1: f64, p2: f64, t: f64) -> f64 {
    let c = 3.0 * p1;
    let b = 3.0 * (p2 - p1) - c;
    let a = 1.0 - c - b;
    (3.0 * a * t + 2.0 * b) * t + c
}

#[cfg(test)]
mod tests {
    use super::{Curve, Mode, Motion, Side, Speed, Tween, bezier, shake_x};
    use serde_json::json;

    #[test]
    fn ids_go_both_ways() {
        for m in Mode::ALL {
            assert_eq!(Mode::from_id(m.id()), Some(m));
        }
        for s in Speed::ALL {
            assert_eq!(Speed::from_id(s.id()), Some(s));
        }
        assert_eq!(Mode::from_id("System"), None);
        assert_eq!(Speed::from_id(""), None);
    }

    #[test]
    fn the_defaults_are_electrons() {
        let m = Motion::default();
        assert_eq!((m.mode, m.speed), (Mode::System, Speed::Normal));
    }

    #[test]
    fn reads_the_settings_and_falls_back_on_anything_else() {
        assert_eq!(Motion::from_settings(None), Motion::default());
        assert_eq!(Motion::from_settings(Some(&json!({}))), Motion::default());
        let bad = json!({"motion": "fast", "motionSpeed": 2, "motionStyle": null});
        assert_eq!(Motion::from_settings(Some(&bad)), Motion::default());
        let set = json!({"motion": "off", "motionSpeed": "fast", "motionStyle": "fade"});
        let m = Motion::from_settings(Some(&set));
        assert_eq!((m.mode, m.speed), (Mode::Off, Speed::Fast));
    }

    #[test]
    fn system_follows_the_os_and_on_and_off_do_not() {
        let with = |mode| Motion { mode, ..Motion::default() };
        assert!(with(Mode::System).moving(false));
        assert!(!with(Mode::System).moving(true));
        assert!(with(Mode::On).moving(true));
        assert!(!with(Mode::Off).moving(false));
    }

    #[test]
    fn durations_follow_the_speed_and_are_zero_while_nothing_moves() {
        let at = |mode, speed| Motion { mode, speed };
        assert_eq!(at(Mode::System, Speed::Normal).ms(150, false), 150);
        assert_eq!(at(Mode::System, Speed::Slow).ms(150, false), 225);
        assert_eq!(at(Mode::System, Speed::Fast).ms(150, false), 90);
        assert_eq!(at(Mode::On, Speed::Fast).ms(120, true), 72);
        assert_eq!(at(Mode::System, Speed::Slow).ms(150, true), 0);
        assert_eq!(at(Mode::Off, Speed::Normal).ms(150, false), 0);
        // Never 0 while moving: gpui divides by the duration.
        assert_eq!(at(Mode::On, Speed::Fast).ms(0, false), 1);
    }

    #[test]
    fn an_entrance_comes_from_its_side_and_ends_in_place() {
        assert_eq!(Side::Above.offset(8.0, 0.0), -8.0);
        assert_eq!(Side::Below.offset(8.0, 0.0), 8.0);
        assert_eq!(Side::Above.offset(8.0, 0.5), -4.0);
        for side in [Side::Above, Side::Below] {
            assert_eq!(side.offset(8.0, 1.0), 0.0, "{side:?} ends in place");
        }
    }

    #[test]
    fn a_tween_eases_to_its_target_and_turns_around_from_where_it_is() {
        let mut t = Tween::at(0.0, Curve::LINEAR);
        assert_eq!(t.value(0), 0.0);
        assert!(!t.moving(0));
        t.retarget(1.0, 1000, 120);
        assert!(t.moving(1000));
        assert_eq!(t.value(1000), 0.0);
        assert!((t.value(1060) - 0.5).abs() < 1e-6);
        assert_eq!(t.value(1120), 1.0);
        assert!(!t.moving(1120));
        // Turned around halfway: back from 0.5 in half the time.
        let mut t = Tween::at(0.0, Curve::LINEAR);
        t.retarget(1.0, 0, 120);
        t.retarget(0.0, 60, 120);
        assert!((t.value(60) - 0.5).abs() < 1e-6);
        assert!((t.value(90) - 0.25).abs() < 1e-6);
        assert_eq!(t.value(120), 0.0);
        assert!(!t.moving(120));
        // The same target again changes nothing; 0 ms jumps.
        t.retarget(0.0, 500, 120);
        assert_eq!(t.value(500), 0.0);
        t.retarget(1.0, 600, 0);
        assert_eq!(t.value(600), 1.0);
        assert!(!t.moving(600));
        assert_eq!(t.target(), 1.0);
    }

    #[test]
    fn the_shake_hits_electrons_keyframes_and_rests_at_both_ends() {
        for (t, x) in [(0.0, 0.0), (0.1, -2.0), (0.3, 3.0), (0.5, -4.0), (0.7, 3.0), (0.9, -2.0)] {
            assert!((shake_x(t) - x).abs() < 1e-5, "{t}: {}", shake_x(t));
        }
        assert_eq!(shake_x(1.0), 0.0);
        assert!((shake_x(0.2) - 0.5).abs() < 1e-5);
        assert_eq!(shake_x(-1.0), 0.0);
        assert_eq!(shake_x(2.0), 0.0);
    }

    #[test]
    fn curves_start_at_0_end_at_1_and_clamp() {
        for c in [Curve::LINEAR, Curve::EASE, Curve::EASE_OUT, Curve::EASE_IN_OUT, Curve::SNAP] {
            assert_eq!(c.at(0.0), 0.0);
            assert_eq!(c.at(1.0), 1.0);
            assert_eq!(c.at(-0.5), 0.0);
            assert_eq!(c.at(1.5), 1.0);
            assert_eq!(c.at(f32::NAN), 0.0);
            let mut last = 0.0;
            for i in 1..100 {
                let y = c.at(i as f32 / 100.0);
                assert!(y >= last, "{c:?} falls at {i}");
                last = y;
            }
        }
        for i in 0..=10 {
            let x = i as f32 / 10.0;
            assert!((Curve::LINEAR.at(x) - x).abs() < 1e-6);
        }
    }

    #[test]
    fn curves_match_a_brute_force_solution() {
        for c in [Curve::EASE, Curve::EASE_OUT, Curve::EASE_IN_OUT, Curve::SNAP] {
            for i in 1..20 {
                let x = f64::from(i) / 20.0;
                // The parameter whose x is nearest, by sampling the curve finely.
                let t = (0..=100_000)
                    .map(|k| f64::from(k) / 100_000.0)
                    .min_by(|a, b| {
                        let da = (bezier(c.x1, c.x2, *a) - x).abs();
                        let db = (bezier(c.x1, c.x2, *b) - x).abs();
                        da.total_cmp(&db)
                    })
                    .expect("samples");
                let want = bezier(c.y1, c.y2, t);
                let got = f64::from(c.at(x as f32));
                assert!((got - want).abs() < 1e-3, "{c:?} at {x}: {got} != {want}");
            }
        }
    }

    #[test]
    fn ease_is_the_browsers() {
        // CSS `ease` at half the time: about 80 % of the way (Chromium: 0.8024).
        assert!((Curve::EASE.at(0.5) - 0.8024).abs() < 2e-3, "{}", Curve::EASE.at(0.5));
        // ease-in-out is symmetric.
        for i in 1..10 {
            let x = i as f32 / 10.0;
            let sum = Curve::EASE_IN_OUT.at(x) + Curve::EASE_IN_OUT.at(1.0 - x);
            assert!((sum - 1.0).abs() < 1e-4, "{x}: {sum}");
        }
    }
}
