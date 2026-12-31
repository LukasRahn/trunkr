//! Where the main window stood when the app ended, and where it opens again, UI-free. It is kept on
//! this device only (`ui.window`). A screen may be gone or smaller by then: the window always opens
//! whole on one that is there, and anything odd in what was kept means none was. And where a window
//! of its own opens beside another ([`beside`]).

use serde_json::{Value, json};

/// The least size the main window has.
pub const WINDOW_MIN: (f32, f32) = (640.0, 480.0);

/// Beyond this no screen reaches: a number past it is not a place.
const FAR: f64 = 100_000.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    /// How much of `self` lies in `other`.
    fn shared(&self, other: &Rect) -> f32 {
        let along = |a: f32, a_len: f32, b: f32, b_len: f32| {
            ((a + a_len).min(b + b_len) - a.max(b)).max(0.0)
        };
        along(self.x, self.w, other.x, other.w) * along(self.y, self.h, other.y, other.h)
    }

    /// Whether the corner a window is placed by lies in `area`.
    fn starts_in(&self, area: &Rect) -> bool {
        (area.x..area.x + area.w).contains(&self.x) && (area.y..area.y + area.h).contains(&self.y)
    }

    /// `self` no bigger than `area` and all in it.
    fn whole_in(&self, area: &Rect) -> Rect {
        let (w, h) = (self.w.min(area.w), self.h.min(area.h));
        // Not `clamp`: with odd scales the room left can round to just under none, where that panics.
        let x = self.x.min(area.x + area.w - w).max(area.x);
        let y = self.y.min(area.y + area.h - h).max(area.y);
        Rect { x, y, w, h }
    }
}

/// A screen that is there: its name, as far as it has one, and the part of it windows may take.
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    pub name: Option<String>,
    pub area: Rect,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowPlace {
    /// Where it stands, or would if it were not maximised.
    pub rect: Rect,
    pub maximised: bool,
    /// The screen it is on. Two of them can lie at the same place where their scales differ.
    pub screen: Option<String>,
    /// The size of what is in it, which a maximised window has another of than `rect`.
    pub view: (f32, f32),
}

impl WindowPlace {
    /// What `ui.window` holds; `None` when anything of it is not as [`Self::to_value`] writes it.
    pub fn parse(value: &Value) -> Option<WindowPlace> {
        Self::parse_least(value, WINDOW_MIN)
    }

    /// [`Self::parse`] for a window that is `(w, h)` big at least.
    pub fn parse_least(value: &Value, (min_w, min_h): (f32, f32)) -> Option<WindowPlace> {
        let number = |value: &Value| value.as_f64().filter(|n| n.abs() <= FAR).map(|n| n as f32);
        let of = |key: &str| value.get(key).and_then(number);
        let rect = Rect { x: of("x")?, y: of("y")?, w: of("w")?, h: of("h")? };
        let view = value.get("view")?.as_array()?;
        let [w, h] = view.as_slice() else { return None };
        let view = (number(w)?, number(h)?);
        let least = |(w, h): (f32, f32)| w >= min_w && h >= min_h;
        let maximised = value.get("maximized")?.as_bool()?;
        // A maximised window has its screen's size, however small that is.
        let seen = if maximised { view.0 >= 1.0 && view.1 >= 1.0 } else { least(view) };
        (least((rect.w, rect.h)) && seen).then_some(WindowPlace {
            rect,
            maximised,
            screen: value.get("screen").and_then(Value::as_str).map(str::to_owned),
            view,
        })
    }

    /// Whole numbers, so that a start and an end without a change write the same.
    pub fn to_value(&self) -> Value {
        let whole = |n: f32| n.round() as i64;
        let Rect { x, y, w, h } = self.rect;
        json!({
            "x": whole(x), "y": whole(y), "w": whole(w), "h": whole(h),
            "maximized": self.maximised, "screen": self.screen,
            "view": [whole(self.view.0), whole(self.view.1)],
        })
    }

    /// [`Self::on`] for a window that comes back only onto its own screen; `None`: that is gone.
    pub fn on_its_own(&self, screens: &[Screen]) -> Option<(Rect, usize)> {
        let (rect, screen) = self.on(screens)?;
        let same = self.screen.is_none() || screens[screen].name == self.screen;
        (same && self.rect.shared(&screens[screen].area) > 0.0).then_some((rect, screen))
    }

    /// Where the window opens on the `screens` there are, the main one first: on the one it was on,
    /// else on the one that has most of it, else on the main one, no bigger than that and all on it.
    /// With the index of that screen; `None` without one.
    pub fn on(&self, screens: &[Screen]) -> Option<(Rect, usize)> {
        let shared = |i: usize| self.rect.shared(&screens[i].area);
        let there: Vec<usize> = (0..screens.len())
            .filter(|&i| screens[i].area.w >= 1.0 && screens[i].area.h >= 1.0)
            .collect();
        let same = there
            .iter()
            .copied()
            .find(|&i| self.screen.is_some() && screens[i].name == self.screen && shared(i) > 0.0);
        // The first of those that have the same share.
        let most = || {
            there.iter().copied().reduce(|best, i| if shared(i) > shared(best) { i } else { best })
        };
        let screen = same.or_else(most)?;
        Some((self.rect.whole_in(&screens[screen].area), screen))
    }
}

/// Where a window opens that is to stand at `rect`, as the window it comes from says it: on the
/// screen under its corner, no bigger than that and all on it. `screens`: that window's own first,
/// which it is where two lie at one place, as their scales differ, and where the corner is on none.
/// With the index of that screen; `None` without one.
pub fn beside(rect: Rect, screens: &[Screen]) -> Option<(Rect, usize)> {
    let under = screens.iter().position(|screen| rect.starts_in(&screen.area)).unwrap_or(0);
    Some((rect.whole_in(&screens.get(under)?.area), under))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    fn screen(name: &str, area: Rect) -> Screen {
        Screen { name: Some(name.into()), area }
    }

    /// The main screen, and one left of it.
    fn two() -> [Screen; 2] {
        let main = screen("main", rect(0.0, 0.0, 1920.0, 1040.0));
        [main, screen("left", rect(-2560.0, -200.0, 2560.0, 1400.0))]
    }

    fn at(rect: Rect, screen: &str) -> WindowPlace {
        let view = (rect.w, rect.h);
        WindowPlace { rect, maximised: false, screen: Some(screen.into()), view }
    }

    #[test]
    fn a_window_of_its_own_comes_back_only_onto_its_screen() {
        let screen = |name: &str, x: f32| {
            let area = Rect { x, y: 0.0, w: 1920.0, h: 1080.0 };
            Screen { name: Some(name.into()), area }
        };
        let rect = Rect { x: 2000.0, y: 100.0, w: 500.0, h: 400.0 };
        let (screen_of, view) = (Some("right".to_owned()), (500.0, 400.0));
        let place = WindowPlace { rect, maximised: false, screen: screen_of, view };
        // Smaller than the main window ever is.
        assert_eq!(WindowPlace::parse(&place.to_value()), None);
        assert_eq!(
            WindowPlace::parse_least(&place.to_value(), (320.0, 200.0)),
            Some(place.clone())
        );
        let both = [screen("left", 0.0), screen("right", 1920.0)];
        assert_eq!(place.on_its_own(&both), Some((rect, 1)));
        assert_eq!(place.on_its_own(&both[..1]), None);
        // The same screen, now where the window is not.
        assert_eq!(place.on_its_own(&[screen("right", -1920.0)]), None);
    }

    #[test]
    fn it_opens_where_it_was_also_left_of_the_main_screen() {
        let here = rect(100.0, 60.0, 1400.0, 900.0);
        assert_eq!(at(here, "main").on(&two()), Some((here, 0)));
        let left = rect(-2400.0, -150.0, 1400.0, 900.0);
        assert_eq!(at(left, "left").on(&two()), Some((left, 1)));
        // By where it is, when its screen goes by another name now.
        assert_eq!(at(left, "other").on(&two()), Some((left, 1)));
    }

    #[test]
    fn a_screen_that_is_gone_leaves_it_on_the_main_one() {
        let [main, _] = two();
        let left = rect(-2400.0, -150.0, 1400.0, 900.0);
        let opens = at(left, "left").on(&[main]);
        assert_eq!(opens, Some((rect(0.0, 0.0, 1400.0, 900.0), 0)));
        // Its name went to a screen elsewhere, which has nothing of it.
        let [mut main, mut left_one] = two();
        (main.name, left_one.name) = (left_one.name, main.name);
        assert_eq!(at(left, "left").on(&[main, left_one]), Some((left, 1)));
        assert_eq!(at(left, "left").on(&[]), None);
        assert_eq!(at(left, "left").on(&[screen("none", rect(0.0, 0.0, 0.0, 0.0))]), None);
    }

    #[test]
    fn a_smaller_screen_has_all_of_it() {
        let small = [screen("main", rect(0.0, 30.0, 1280.0, 690.0))];
        let big = at(rect(300.0, 100.0, 1800.0, 1000.0), "main");
        assert_eq!(big.on(&small), Some((rect(0.0, 30.0, 1280.0, 690.0), 0)));
        // Of the same size, but hanging out at the right and below.
        let out = at(rect(900.0, 500.0, 800.0, 600.0), "main");
        assert_eq!(out.on(&small), Some((rect(480.0, 120.0, 800.0, 600.0), 0)));
        // Smaller than the least size.
        let tiny = [screen("main", rect(0.0, 0.0, 500.0, 400.0))];
        assert_eq!(out.on(&tiny), Some((rect(0.0, 0.0, 500.0, 400.0), 0)));
    }

    /// A screen of an odd scale beside another: its numbers are no whole ones, and the room left
    /// beside a window as big as it is rounds to under none.
    #[test]
    fn a_window_as_big_as_a_screen_of_any_scale_opens() {
        for from in [1280.0f32, 1366.0, 1920.0, 2560.0, 3840.0] {
            for wide in [1366.0f32, 1920.0, 2560.0, 3440.0, 3840.0] {
                for scale in [1.0f32, 1.25, 1.5, 1.75, 2.25] {
                    let area = rect(from / scale, from / scale, wide / scale, wide / scale);
                    let big = at(rect(0.0, 0.0, wide, wide), "main");
                    let opens = big.on(&[screen("main", area)]);
                    assert_eq!(opens, Some((area, 0)), "{from} {wide} {scale}");
                }
            }
        }
    }

    /// Two screens of different scales, the second one's place over the first one's.
    #[test]
    fn of_two_at_one_place_it_is_the_one_it_was_on() {
        let screens = [
            screen("main", rect(0.0, 0.0, 1920.0, 1040.0)),
            screen("sharp", rect(960.0, 0.0, 1920.0, 1040.0)),
        ];
        let place = rect(1000.0, 100.0, 800.0, 600.0);
        assert_eq!(at(place, "sharp").on(&screens), Some((place, 1)));
        assert_eq!(at(place, "main").on(&screens), Some((place, 0)));
    }

    #[test]
    fn a_window_beside_another_opens_whole_on_the_screen_under_its_corner() {
        let [main, left] = two();
        let from_main = [main.clone(), left.clone()];
        let from_left = [left.clone(), main.clone()];
        let at = |x: f32, y: f32| rect(x, y, 800.0, 600.0);
        assert_eq!(beside(at(300.0, 200.0), &from_main), Some((at(300.0, 200.0), 0)));
        assert_eq!(beside(at(-2000.0, 0.0), &from_main), Some((at(-2000.0, 0.0), 1)));
        assert_eq!(beside(at(-2000.0, 0.0), &from_left), Some((at(-2000.0, 0.0), 0)));
        assert_eq!(beside(at(300.0, 200.0), &from_left), Some((at(300.0, 200.0), 1)));
        // At a screen's edge it moves in; on no screen it is on the one it comes from.
        assert_eq!(beside(at(1900.0, 1000.0), &from_main), Some((at(1120.0, 440.0), 0)));
        assert_eq!(beside(at(300.0, 1100.0), &from_main), Some((at(300.0, 440.0), 0)));
        assert_eq!(beside(at(-10.0, 1100.0), &from_left), Some((at(-800.0, 600.0), 0)));
        let big = rect(-2000.0, 0.0, 4000.0, 3000.0);
        assert_eq!(beside(big, &from_left), Some((left.area, 0)));
        // Of two at one place it is its own.
        let sharp = screen("sharp", rect(960.0, 0.0, 1920.0, 1040.0));
        assert_eq!(beside(at(1000.0, 0.0), &[sharp, main]), Some((at(1000.0, 0.0), 0)));
        assert_eq!(beside(at(0.0, 0.0), &[]), None);
    }

    #[test]
    fn what_was_written_reads_the_same() {
        let mut place = at(rect(-2400.0, -150.0, 1400.0, 900.0), "left");
        assert_eq!(WindowPlace::parse(&place.to_value()), Some(place.clone()));
        // Maximised it still knows its other size, and what is in it has the screen's.
        (place.maximised, place.view) = (true, (2560.0, 1400.0));
        let read = WindowPlace::parse(&place.to_value()).unwrap();
        assert_eq!(read, place);
        assert_eq!(read.on(&two()), Some((rect(-2400.0, -150.0, 1400.0, 900.0), 1)));
        place.screen = None;
        assert_eq!(WindowPlace::parse(&place.to_value()), Some(place));
        // A number written as JavaScript writes it, and one between two pixels.
        let mut value = at(rect(0.4, 7.6, 800.0, 600.0), "main").to_value();
        assert_eq!((&value["x"], &value["y"]), (&json!(0), &json!(8)));
        value["w"] = json!(800.0);
        assert!(WindowPlace::parse(&value).is_some());
    }

    #[test]
    fn anything_odd_means_no_place() {
        let good = at(rect(10.0, 10.0, 1000.0, 700.0), "main").to_value();
        assert!(WindowPlace::parse(&good).is_some());
        for (key, odd) in [
            ("x", Value::Null),
            ("x", json!("10")),
            ("y", json!(1e300)),
            ("y", json!(-200_000)),
            ("w", json!(0)),
            ("w", json!(-1000)),
            ("w", json!(639)),
            ("h", json!(479)),
            ("maximized", json!("yes")),
            ("view", json!([1000])),
            ("view", json!([1000, "700"])),
            ("view", json!([0, 0])),
            ("view", json!({"w": 1000, "h": 700})),
        ] {
            let mut value = good.clone();
            value[key] = odd.clone();
            assert_eq!(WindowPlace::parse(&value), None, "{key}: {odd}");
        }
        for odd in [Value::Null, json!([1, 2]), json!("window"), json!({})] {
            assert_eq!(WindowPlace::parse(&odd), None, "{odd}");
        }
    }
}
