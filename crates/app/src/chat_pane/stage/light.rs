//! Light that runs: two of it around a card's edge, and the sparks it leaves behind. What sets them
//! off says when and in which colours.

use gpui::{Hsla, px};

use super::{Ink, Paints, Rect, Sheet, dice, mix, part, shape};

/// The edge of a card as a way to run along, from a place on its right side, or on its left one, up
/// and down to the middle of the opposite side.
#[derive(Clone, Copy)]
pub(crate) struct Edge {
    pub at: Rect,
    pub round: f32,
    /// How far down that place is.
    pub from: f32,
    pub left: bool,
}

impl Edge {
    fn arc(&self) -> f32 {
        self.round * std::f32::consts::FRAC_PI_2
    }

    /// How long either way is.
    pub(crate) fn half(&self) -> f32 {
        self.at.2 + self.at.3 - 4.0 * self.round + 2.0 * self.arc()
    }

    /// The place `far` along the way `up`, or the one down.
    pub(crate) fn place(&self, far: f32, up: bool) -> (f32, f32) {
        let (x, y) = self.unturned(far, up);
        (self.at.0 + if self.left { self.at.2 - x } else { x }, self.at.1 + y)
    }

    /// [`Self::place`] in a card at 0, 0 that is left on its right side.
    fn unturned(&self, mut far: f32, up: bool) -> (f32, f32) {
        let ((_, _, w, h), round, arc) = (self.at, self.round, self.arc());
        let first = if up { self.from } else { h - self.from } - round;
        let y = |y: f32| if up { y } else { h - y };
        if far <= first {
            return (w, if up { self.from - far } else { self.from + far });
        }
        far -= first;
        if far < arc {
            let turn = far / round;
            return (w - round + round * turn.cos(), y(round - round * turn.sin()));
        }
        far -= arc;
        if far < w - 2.0 * round {
            return (w - round - far, y(0.0));
        }
        far -= w - 2.0 * round;
        if far < arc {
            let turn = far / round;
            return (round - round * turn.sin(), y(round - round * turn.cos()));
        }
        (0.0, y(round + far - arc))
    }

    /// The two lights `done` of their way, each with a tail as long as `tail`, from `cool` at its end
    /// to `hot` at its head. Where they meet they flare up, while `fade` goes.
    pub(crate) fn lights<K>(
        &self,
        sheet: &mut Sheet<K>,
        p: &Paints,
        (cool, hot): (Ink, Ink),
        (done, fade): (f32, f32),
        tail: f32,
    ) {
        let bright = if p.dark { p.ink } else { cool };
        let half = self.half();
        let head = super::smooth(0.0, 1.0, done) * half;
        for up in [true, false] {
            if done < 1.0 {
                let (x, y) = self.place(head, up);
                let glow = Paints::glow(cool, 0.75, 16.0).spread_radius(px(4.0));
                let light = shape((x - 1.5, y - 1.5, 3.0, 3.0)).round(2.0);
                let light = light.flat(mix(hot, bright, 0.6).a(1.0)).shadows(vec![glow]);
                sheet.shape(light.fade(fade).z(6));
            }
            for i in 0..(tail / 2.0) as u16 {
                let back = f32::from(i) * 2.0;
                if back > head {
                    break;
                }
                let (x, y) = self.place(head - back, up);
                let left = 1.0 - back / tail;
                let colour = mix(cool, hot, 0.45 + 0.4 * left);
                let colour = mix(colour, bright, 0.7 * part(1.0 - f32::from(i) / 8.0));
                sheet.stroke((x - 1.0, y - 1.0, 2.0, 2.0), colour.a(left.powf(1.6) * fade), 6);
            }
        }
        if done >= 1.0 {
            let (x, y) = self.place(half, true);
            let tall = (self.at.3 * 0.4).min(28.0);
            let glow = Paints::glow(cool, 0.7 * fade, 22.0).spread_radius(px(4.0));
            let light = shape((x - 1.0, y - tall / 2.0, 3.0, tall)).round(2.0);
            let light = light.flat(mix(hot, bright, 0.4).a(1.0)).shadows(vec![glow]);
            sheet.shape(light.fade(fade).z(6));
        }
    }
}

/// A spark in its flight. Which one of many it is decides how it flies, always the same way.
pub(crate) struct Spark {
    n: f32,
    secs: f32,
    lasts: f32,
}

impl Spark {
    /// The spark `n`, `secs` after it flew off; `None`: it does not fly yet, or no longer.
    pub(crate) fn fly(n: f32, secs: f32) -> Option<Spark> {
        let lasts = 0.30 + dice(n + 3.0) * 0.34;
        (0.0..=lasts).contains(&secs).then_some(Spark { n, secs, lasts })
    }

    /// How far it is from where it began, one that flies up and falls.
    pub(crate) fn by(&self) -> (f32, f32) {
        let (n, secs) = (self.n, self.secs);
        let up = (60.0 + dice(n + 5.0) * 90.0) * secs - 90.0 * secs * secs;
        ((dice(n + 7.0) - 0.6) * 70.0 * secs, -up)
    }

    /// How far it is on a way of its own, thrown `speed` px a second and held back by the air.
    pub(crate) fn thrown(&self, speed: f32) -> f32 {
        speed * (0.5 + dice(self.n + 5.0)) * (1.0 - (-self.secs * 5.0).exp()) / 5.0
    }

    pub(crate) fn clear(&self) -> f32 {
        1.0 - self.secs / self.lasts
    }

    /// Its upper left at `at`, as clear as `clear`, between the colours `cool` and `hot`.
    pub(crate) fn draw<K>(
        &self,
        sheet: &mut Sheet<K>,
        p: &Paints,
        (cool, hot): (Ink, Ink),
        at: (f32, f32),
        clear: f32,
    ) {
        let colour = mix(cool, hot, dice(self.n + 2.0));
        let colour = mix(colour, if p.dark { p.ink } else { cool }, clear * clear * 0.5);
        let colour: Hsla = colour.a(clear * 0.95);
        sheet.stroke((at.0, at.1, 2.0, 3.0 + 5.0 * dice(self.n + 1.0)), colour, 5);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both ways end at the same place, whichever side they leave from.
    #[test]
    fn the_lights_meet_on_the_other_side() {
        for left in [false, true] {
            let edge = Edge { at: (10.0, 20.0, 200.0, 80.0), round: 8.0, from: 22.0, left };
            let begins = if left { 10.0 } else { 210.0 };
            assert_eq!(edge.place(0.0, true), (begins, 42.0));
            let (up, down) = (edge.place(edge.half(), true), edge.place(edge.half(), false));
            assert!(
                (up.0 - down.0).abs() < 0.01 && (up.1 - down.1).abs() < 0.01,
                "{up:?} {down:?}"
            );
            assert_eq!(up.0, if left { 210.0 } else { 10.0 });
        }
    }
}
