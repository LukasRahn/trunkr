//! The switch in the message field the card is pulled out of: the agent's mark, its model, how hard
//! that thinks and what it may do. What changes turns over, and what stands behind it glides on.
//! At rest it stands still, also under Ultracode.

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, canvas, div, px,
};
use trunkr_chat::claude::ULTRACODE;
use trunkr_core::chrome::ChromeTheme;
use trunkr_ui::Tip;

use super::draw::{self, Named, OUT, halves, letters, mark};
use super::{Picker, effort_words, model_at};
use crate::chat_pane::stage::{
    FADE, How, Paints, SOFT, Sheet, Stage, lerp, mix, part, shape, text, wide,
};
use crate::chat_pane::{Card, ChatView};
use crate::icons;

const HIGH: f32 = 26.0;
/// Letters and lines, as in all of the field's foot.
const SIZE: (f32, f32) = (12.0, 16.0);
/// Before the first word: the mark with the room at both of its sides.
const LEAD: f32 = 29.0;
/// Between two words, with the dot in the middle.
const BETWEEN: f32 = 17.0;
/// The nine pieces that stand before the word Ultracode.
const PIECES: f32 = 17.0;
/// Behind the last word, with the chevron.
const END: f32 = 23.0;
/// What else stands in the field's foot.
const BESIDE: f32 = 130.0;
/// A name is not cut shorter than this.
const LEAST: f32 = 36.0;
/// The light that goes through the word when Ultracode turns on: when it begins, and how long it is.
const LIGHT: (f64, f64) = (260.0, 900.0);

#[derive(Default)]
pub(in crate::chat_pane) struct Chip {
    stage: Stage,
    /// The card on its way back into it.
    pub(in crate::chat_pane) leaves: Option<Box<Picker>>,
    /// How hard the agent thought before Ultracode.
    pub(super) before: Option<String>,
    over: bool,
    busy: bool,
    /// What it said in the last frame: the model's place in the list, and the effort.
    model: Option<usize>,
    effort: Option<String>,
    /// The new word comes from below: a newer model, a higher effort.
    newer: bool,
    harder: bool,
    /// When Ultracode turned on.
    lit: Option<f64>,
    /// Where its pieces stand, also while they go.
    pieces: f32,
}

impl Chip {
    /// What is another model or effort than in the last frame. `efforts`: those of the model in
    /// use, the highest last.
    fn notices(&mut self, model: Option<usize>, effort: Option<&str>, efforts: &[String]) {
        if self.model != model {
            // An agent lists its newest first.
            self.newer = self.model.zip(model).is_none_or(|(was, now)| now < was);
            self.model = model;
        }
        if self.effort.as_deref() != effort {
            let rank =
                |effort: Option<&str>| efforts.iter().position(|e| Some(e.as_str()) == effort);
            self.harder = rank(effort) >= rank(self.effort.as_deref());
            // A chat that begins with it has no light: nobody turned it on.
            let turned = effort == Some(ULTRACODE) && self.effort.is_some();
            self.lit = turned.then_some(self.stage.time);
            self.effort = effort.map(str::to_owned);
        }
        if let Some(effort) = effort.filter(|effort| *effort != ULTRACODE) {
            self.before = Some(effort.to_owned());
        }
    }
}

/// How wide the model's name and the mode stand in `room` beside what else is there: the name gives
/// way first, then the mode.
fn rooms(name: f32, mode: f32, rest: f32, room: f32) -> (f32, f32) {
    let less = (name + mode + rest - room).max(0.0);
    let short = (name - less).max(LEAST.min(name));
    let less = less - (name - short);
    (short, (mode - less).max(LEAST.min(mode)))
}

impl ChatView {
    pub(in crate::chat_pane) fn render_pick(
        &mut self,
        window: &mut Window,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut chip = std::mem::take(&mut self.chip);
        let open = matches!(self.card, Some(Card::Picker(_)));
        let (sheet, size, whole) = self.draw_chip(&mut chip, open, window, t, cx.reduce_motion());
        if chip.stage.end() || chip.busy {
            window.request_animation_frame();
        }
        self.chip = chip;
        let at = self.chip_at.clone();
        let chip = div()
            .id("chat-pick")
            .debug_selector(|| "chat-pick".into())
            .relative()
            .flex_none()
            .w(px(size))
            .h(px(HIGH))
            .cursor_pointer()
            .child(sheet.paint().absolute().size_full())
            .child(canvas(move |b, _, _| at.set(b), |_, _, _, _| {}).absolute().inset_0())
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                this.chip.over = *over;
                cx.notify();
            }))
            .on_click(cx.listener(|this, _, window, cx| match this.card {
                Some(Card::Picker(_)) => this.close_card(window, cx),
                _ => this.open_picker(None, window, cx),
            }));
        let tip = match whole.is_empty() {
            true => self.agent.name.to_owned(),
            false => format!("{}: {}", self.agent.name, whole.join(", ")),
        };
        Tip::new("chat-pick-tip", tip, chip).above().flex_none().into_any_element()
    }

    /// What is painted, how wide it is, and all it says without a cut.
    fn draw_chip(
        &self,
        chip: &mut Chip,
        open: bool,
        window: &Window,
        t: &ChromeTheme,
        still: bool,
    ) -> (Sheet<()>, f32, Vec<String>) {
        let (p, chat) = (Paints::of(t), self.chat());
        chip.stage.begin(still, chip.busy);
        let model = model_at(chat).and_then(|at| chat.models.get(at));
        // One that cannot think harder or less has no word for it.
        let thinks = model.is_none_or(|model| !model.efforts.is_empty());
        let effort = chat.effort.as_deref().filter(|effort| !effort.is_empty() && thinks);
        let mode = chat.modes.iter().find(|m| chat.mode.as_deref() == Some(m.id.as_str()));
        let efforts = model.map(|model| model.efforts.as_slice()).unwrap_or_default();
        chip.notices(model_at(chat), effort, efforts);

        let (head, tail) = match model {
            Some(model) => halves(model),
            None => (chat.model.as_deref().unwrap_or(self.agent.name), ""),
        };
        // Who serves it stands in the card.
        let head = head.split_once('/').map_or(head, |(_, name)| name.trim());
        let name = if tail.is_empty() { head.to_owned() } else { format!("{head} {tail}") };
        let known = (model.is_some() || chat.model.is_some()).then(|| name.clone());
        let words = effort.map(effort_words);
        let all = [known, words.clone(), mode.map(|mode| mode.name.clone())];
        let all: Vec<String> = all.into_iter().flatten().collect();

        let field = f32::from(self.field_at.get().size.width);
        // Before the first frame is laid out nothing is known of the room.
        let room = if field > 0.0 { field - BESIDE } else { f32::MAX };
        let narrow = field > 0.0 && field < 400.0;
        let ultra = effort == Some(ULTRACODE);
        let words = words.filter(|_| !narrow);
        let size_of = |words: &str| wide(words, SIZE.0, false, window);
        let effort_wide = words
            .as_deref()
            .map_or(0.0, |words| BETWEEN + size_of(words) + if ultra { PIECES } else { 0.0 });
        let mode_wide = mode.map_or(0.0, |mode| size_of(&mode.name));
        let rest = LEAD + effort_wide + if mode.is_some() { BETWEEN } else { 0.0 } + END;
        let named = size_of(&name);
        let (name_room, mode_room) = rooms(named, mode_wide, rest, room);

        let mut sheet = Sheet::default();
        let size = chip.stage.glide("wide", rest + name_room + mode_room);
        let lit = chip.stage.fade("lit", open || chip.over);
        let since = chip.lit.map_or(f64::MAX, |lit| chip.stage.time - lit - LIGHT.0);
        chip.busy = ultra && !still && since < LIGHT.1;
        let since = if chip.busy { since as f32 } else { f32::MAX };
        let fill = if p.dark { p.active } else { mix(p.elev, p.active, 0.5) };
        let mut ground = shape((0.0, 0.0, size, HIGH)).round(7.0).flat(fill.a(lit));
        if p.dark && (0.0..LIGHT.1 as f32).contains(&since) {
            let light = (std::f32::consts::PI * since / LIGHT.1 as f32).sin();
            ground = ground.shadows(vec![Paints::glow(p.accent, 0.16 * light, 18.0)]);
        }
        sheet.shape(ground.z(0));
        sheet.clip = Some((0.0, 0.0, size, HIGH));

        mark(&mut sheet, self.agent, (8.0, 6.0, 14.0), p.agent(self.agent.id, t).a(1.0), 1.0);
        let mut x = LEAD;
        let bright = p.text.a(1.0);
        let how = Named {
            at: (x, 5.0),
            size: SIZE,
            colours: (bright, bright),
            bold: false,
            // A little more where all of it fits: its letters one by one are wider than the word.
            room: if name_room < named { name_room } else { named + 2.0 },
            up: chip.newer,
        };
        draw::name(&mut chip.stage, &mut sheet, ("chip", 0, 0), (head, tail), &how, window);
        x += name_room;

        let dot = |stage: &mut Stage, sheet: &mut Sheet<()>, name: &'static str, x: f32| {
            let x = stage.glide((name, "dot"), x + 7.0);
            sheet.shape(shape((x, 12.5, 2.0, 2.0)).round(1.0).flat(p.faint.a(0.75)).z(4));
        };
        if let Some(words) = words {
            dot(&mut chip.stage, &mut sheet, "effort", x);
            x += BETWEEN;
            if ultra {
                chip.pieces = chip.stage.glide("pieces at", x);
                x += PIECES;
            }
            let at = (chip.stage.glide("effort at", x), 5.0);
            x += size_of(&words);
            let mut words = text(words, at, SIZE, p.dim.a(1.0));
            if ultra {
                let bright = if p.dark { p.ink } else { p.accent };
                words = words.looks(letters(
                    |i| {
                        let far = since / 34.0 - i;
                        let light = (-far * far / 5.0).exp();
                        mix(mix(p.accent, p.warn, 0.15 + i / 9.0), bright, light).a(1.0)
                    },
                    false,
                ));
            }
            chip.stage.turn("effort", words, 10.0, chip.harder, &mut sheet);
        }
        let there = ultra && !narrow;
        let pull = if there { SOFT } else { OUT };
        let pieces =
            part(chip.stage.go("pieces", f32::from(u8::from(there)), pull, How::default()));
        if pieces > 0.02 {
            for (column, row) in (0..9_u8).map(|i| (f32::from(i / 3), f32::from(i % 3))) {
                let at = (chip.pieces + column * 4.0, 8.0 + row * 3.6, 2.0, 2.6);
                sheet.stroke(at, mix(p.warn, p.accent, row / 2.0).a(pieces), 4);
            }
        }
        if let Some(mode) = mode {
            dot(&mut chip.stage, &mut sheet, "mode", x);
            x += BETWEEN;
            let colour = if mode.full { p.danger } else { p.dim }.a(1.0);
            let at = (chip.stage.glide("mode at", x), 5.0);
            let words = text(mode.name.clone(), at, SIZE, colour);
            let cut = mode_room < mode_wide;
            let words = if cut { words.wide(mode_room) } else { words };
            chip.stage.turn("mode", words, 10.0, true, &mut sheet);
        }
        let turn = chip.stage.go("turned", f32::from(u8::from(open)), FADE, How::default());
        let at = (size - 18.0, 7.5, 11.0, 11.0);
        sheet.icon(icons::CHEVRON, at, p.dim.a(1.0), 1.0, lerp(0.0, 180.0, turn), 4);
        (sheet, size, all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WHEN the pane is narrow THEN the model's name is cut first and what the agent may do last,
    /// and neither is gone.
    #[test]
    fn the_name_gives_way_before_the_permission() {
        assert_eq!(rooms(60.0, 50.0, 90.0, 400.0), (60.0, 50.0));
        assert_eq!(rooms(60.0, 50.0, 90.0, 190.0), (50.0, 50.0));
        assert_eq!(rooms(60.0, 50.0, 90.0, 170.0), (36.0, 44.0));
        assert_eq!(rooms(60.0, 50.0, 90.0, 0.0), (36.0, 36.0));
        assert_eq!(rooms(20.0, 0.0, 90.0, 0.0), (20.0, 0.0));
    }

    /// WHEN Ultracode is turned on THEN the level from before it is kept, and a chat that begins
    /// with it shows no light.
    #[test]
    fn the_level_before_ultracode_is_kept() {
        let all = ["low", "high", ULTRACODE].map(str::to_owned);
        let mut chip = Chip::default();
        chip.notices(Some(0), Some(ULTRACODE), &all);
        assert_eq!((chip.lit, chip.before.as_deref()), (None, None));
        chip.notices(Some(0), Some("high"), &all);
        assert!(!chip.harder);
        chip.notices(Some(0), Some(ULTRACODE), &all);
        assert!(chip.harder && chip.lit.is_some());
        assert_eq!(chip.before.as_deref(), Some("high"));
    }

    /// WHEN another model is taken THEN a newer one comes from below, an older one from above.
    #[test]
    fn a_newer_model_comes_from_below() {
        let mut chip = Chip::default();
        chip.notices(Some(4), None, &[]);
        chip.notices(Some(0), None, &[]);
        assert!(chip.newer);
        chip.notices(Some(4), None, &[]);
        assert!(!chip.newer);
    }
}
