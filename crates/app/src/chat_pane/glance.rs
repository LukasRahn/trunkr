//! What a chat shows of itself where only a look into its pane is: the question it asks, else what
//! was said last, both as the chat has them. It is there to be read: nothing on it answers.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    App, Bounds, Div, FontWeight, canvas, div, fill, linear_color_stop, linear_gradient,
    prelude::*, px, size as area,
};
use trunkr_chat::model::{Ask, AskKind, Chat, Kind, prefix};
use trunkr_chat::page;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_ui::{chrome, cut_text, hsla, mono_font};

use super::{ChatView, Words};
use crate::icons;

const SIZE: f32 = 12.5;
/// The most it takes of the window's height, and how far what goes on below that fades out.
const HIGH: f32 = 250.0;
const FADE: f32 = 44.0;
/// How much of a message is laid out: more than fits.
const SAID: usize = 1600;
/// From this height on a place shows the last of the chat as the chat does, its end at the foot, and
/// from the lower one over a question: so many messages, none longer than so many bytes, and how far
/// their beginning fades out.
const TALL: f32 = 240.0;
const TALL_ASKS: f32 = 150.0;
const LAST: usize = 5;
const LONGEST: usize = 6000;
const FADE_IN: f32 = 28.0;
/// How many lines of what an agent wants to run, and how many answers.
const RUNS: usize = 6;
const ANSWERS: usize = 5;

/// What there is to see of a chat, and as of when.
#[derive(Clone)]
pub(crate) struct ChatLook {
    revision: u64,
    says: Says,
    /// The last that was said, for a tall place. `None`: all of the last one would be too much.
    last: Option<Words>,
}

#[derive(Clone)]
enum Says {
    Said { words: Words, long: bool },
    Asks { title: String, runs: Option<String>, answers: Vec<String>, plan: Option<Words> },
}

impl PartialEq for ChatLook {
    fn eq(&self, other: &Self) -> bool {
        self.revision == other.revision
    }
}

impl ChatView {
    /// `None`: nobody said anything yet. `was`: what the last look had, for as long as nothing changed.
    pub(crate) fn look(&self, was: Option<&ChatLook>) -> Option<ChatLook> {
        let chat = self.chat();
        if let Some(was) = was.filter(|was| was.revision == chat.revision) {
            return Some(was.clone());
        }
        let says = chat.asks.first().and_then(asked).or_else(|| said(chat))?;
        Some(ChatLook { revision: chat.revision, says, last: last(chat) })
    }

    /// The last of what was said, as text to search in.
    pub(crate) fn last_words(&self) -> String {
        let text = |kind: &Kind| match kind {
            Kind::User { text, .. } | Kind::Text { text, .. } => {
                Some(prefix(text, SAID).to_owned())
            }
            _ => None,
        };
        let entries = self.chat().thread.entries().iter().rev();
        entries.filter_map(|entry| text(&entry.kind)).take(6).collect::<Vec<_>>().join("\n")
    }

    /// The last message of its agent, or as much of it as anybody looks at.
    pub(crate) fn last_said(&self) -> Option<String> {
        let mut entries = self.chat().thread.entries().iter().rev();
        entries.find_map(|entry| match &entry.kind {
            Kind::Text { text, .. } if !text.trim().is_empty() => {
                Some(page::without(prefix(text, SAID)).into_owned())
            }
            _ => None,
        })
    }
}

fn asked(ask: &Ask) -> Option<Says> {
    let plain = |title: &str| Says::Asks {
        title: title.to_owned(),
        runs: None,
        answers: Vec::new(),
        plan: None,
    };
    Some(match &ask.kind {
        AskKind::Permission { title, what, .. } => {
            let runs = what.trim();
            let runs = (!runs.is_empty()).then(|| runs.to_owned());
            Says::Asks { title: title.clone(), runs, answers: Vec::new(), plan: None }
        }
        AskKind::Questions(all) => {
            let first = all.first()?;
            let answers = first.options.iter().map(|(label, _)| label.clone()).collect();
            Says::Asks { title: first.text.clone(), runs: None, answers, plan: None }
        }
        AskKind::Plan { text, .. } => {
            let plan = Some(Words::new([(false, prefix(text, SAID))]));
            Says::Asks { title: "Is this plan good?".into(), runs: None, answers: Vec::new(), plan }
        }
        AskKind::SignIn { .. } => plain("It wants you to sign in"),
    })
}

/// What was said, the last first, and whether it was the user.
fn back_from_the_last(chat: &Chat) -> impl Iterator<Item = (bool, String)> {
    let words = |kind: &Kind| match kind {
        Kind::User { text, .. } => Some((true, text.trim().to_owned())),
        // A page by its name: it is not drawn here.
        Kind::Text { text, .. } => Some((false, page::names_only(text).trim().to_owned())),
        _ => None,
    };
    let said = chat.thread.entries().iter().rev().filter_map(move |entry| words(&entry.kind));
    said.filter(|(_, text)| !text.is_empty())
}

/// The last few messages, in their order.
fn last(chat: &Chat) -> Option<Words> {
    let fits = |(_, text): &(bool, String)| text.len() <= LONGEST;
    let mut said: Vec<_> = back_from_the_last(chat).take(LAST).take_while(fits).collect();
    said.reverse();
    (!said.is_empty()).then(|| Words::new(said))
}

fn said(chat: &Chat) -> Option<Says> {
    let (mine, text) = back_from_the_last(chat).next()?;
    let shown = prefix(&text, SAID);
    Some(Says::Said { words: Words::new([(mine, shown)]), long: shown.len() < text.len() })
}

impl ChatLook {
    /// It in a place `wide` px wide, on the ground `t.bg` of a chat.
    pub(crate) fn draw(&self, wide: f32, cx: &App) -> Div {
        self.short((wide, HIGH), SIZE, cx)
    }

    /// The same in a place `high` px high, its words `size` px large: with what was said before,
    /// where there is room for it.
    pub(crate) fn draw_within(&self, (wide, high): (f32, f32), size: f32, cx: &App) -> Div {
        let tall = if matches!(self.says, Says::Asks { .. }) { TALL_ASKS } else { TALL };
        let last = self.last.as_ref().filter(|_| high >= tall);
        match (&self.says, last) {
            // A plan is all there is to read.
            (Says::Asks { plan: Some(_), .. }, _) | (_, None) => self.short((wide, high), size, cx),
            (_, Some(last)) => self.tall(last, (wide, high), size, cx),
        }
    }

    /// The last of the chat, and under it what it asks.
    fn tall(&self, last: &Words, (wide, high): (f32, f32), size: f32, cx: &App) -> Div {
        let t = chrome(cx);
        let asks = match &self.says {
            Says::Asks { title, runs, answers, .. } => {
                let question = question(title, runs.as_deref(), answers, size, t);
                let card = div().flex_none().mt(px(tokens::SPACE_MD)).p(px(10.0));
                let card = card.rounded(trunkr_ui::rpx(tokens::RADIUS_SM)).bg(hsla(t.bg_elev));
                Some(card.border_1().border_color(hsla(t.border)).child(question))
            }
            Says::Said { .. } => None,
        };
        // Where it begins: over its place, all before that is cut off, and fades.
        let top = Rc::new(Cell::new(px(0.0)));
        let begins = top.clone();
        let (clear, ground) = (hsla(t.bg.with_alpha(0.0)), hsla(t.bg));
        let fade = canvas(
            |_, _, _| (),
            move |at, (), window, _| {
                if top.get() < at.top() - px(1.0) {
                    let from = linear_color_stop(ground, 0.0);
                    let down = linear_gradient(180.0, from, linear_color_stop(clear, 1.0));
                    let strip = area(at.size.width, px(FADE_IN).min(at.size.height));
                    window.paint_quad(fill(Bounds::new(at.origin, strip), down));
                }
            },
        );
        let said = div()
            .debug_selector(|| "look-last".into())
            .relative()
            .min_h(px(0.0))
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_end()
            .on_children_prepainted(move |children, _, _| {
                begins.set(children.first().map_or(px(0.0), |words| words.top()));
            })
            .child(last.draw(size, wide, cx).flex_none())
            .child(fade.absolute().top_0().left_0().size_full());
        div()
            .debug_selector(|| "look-chat".into())
            .w_full()
            .max_h(px(high))
            .overflow_hidden()
            .flex()
            .flex_col()
            .text_size(px(size))
            .child(said)
            .children(asks)
    }

    /// The question, or the last message from its beginning, in a place at most `high` px high.
    fn short(&self, (wide, high): (f32, f32), size: f32, cx: &App) -> Div {
        let t = chrome(cx);
        let (inside, long) = match &self.says {
            Says::Said { words, long } => (words.draw(size, wide, cx), *long),
            Says::Asks { title, runs, answers, plan } => {
                let plan = plan.as_ref().map(|plan| plan.draw(size, wide, cx));
                (question(title, runs.as_deref(), answers, size, t).children(plan), false)
            }
        };
        let clear = hsla(t.bg.with_alpha(0.0));
        let down = linear_gradient(
            180.0,
            linear_color_stop(clear, 0.0),
            linear_color_stop(hsla(t.bg), 1.0),
        );
        // Only what does not fit fades: the fade lies where that would begin.
        let fade = div().absolute().left_0().w_full().h(px(FADE)).bg(down);
        let fade = if long { fade.bottom_0() } else { fade.top(px(high - FADE)) };
        div()
            .debug_selector(|| "look-chat".into())
            .relative()
            .w_full()
            .max_h(px(high))
            .overflow_hidden()
            .text_size(px(size))
            .child(inside)
            .child(fade)
    }
}

/// What is asked, and between what the user can choose.
fn question(
    title: &str,
    runs: Option<&str>,
    answers: &[String],
    size: f32,
    t: &ChromeTheme,
) -> Div {
    let runs = runs.map(|runs| {
        let cut = runs.lines().count() > RUNS;
        let lines = runs.lines().take(RUNS).map(|line| {
            let line = line.to_owned();
            div().overflow_hidden().whitespace_nowrap().text_ellipsis().child(line)
        });
        div()
            .w_full()
            .px(px(tokens::SPACE_SM))
            .py(px(6.0))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .bg(hsla(t.bg_active))
            .font_family(mono_font())
            .text_size(px(size - 1.0))
            .children(lines)
            .children(cut.then(|| div().child("\u{2026}")))
    });
    let more = answers.len().saturating_sub(ANSWERS);
    let answers = answers.iter().take(ANSWERS).enumerate().map(|(i, answer)| {
        div()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .text_color(hsla(t.text_dim))
            .child(icons::icon(icons::RIGHT, 11.0).text_color(hsla(t.text_faint)))
            .child(cut_text(("look-answer", i), answer.clone()))
    });
    let more =
        (more > 0).then(|| div().text_color(hsla(t.text_faint)).child(format!("{more} more")));
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(div().font_weight(FontWeight::MEDIUM).line_clamp(3).child(title.to_owned()))
        .children(runs)
        .children(answers)
        .children(more)
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_chat::model::{Question, Sent};

    fn title(says: Option<Says>) -> (String, Vec<String>) {
        match says {
            Some(Says::Asks { title, answers, .. }) => (title, answers),
            _ => panic!("no question"),
        }
    }

    #[test]
    fn a_question_shows_what_is_asked_and_the_answers() {
        let question = Question {
            header: "Shape".into(),
            text: "Which shape?".into(),
            multi: false,
            options: vec![("Round".into(), "as a coin".into()), ("Square".into(), String::new())],
        };
        let ask = Ask { number: 1, task: None, kind: AskKind::Questions(vec![question]) };
        let want = ("Which shape?".to_owned(), vec!["Round".to_owned(), "Square".to_owned()]);
        assert_eq!(title(asked(&ask)), want);
        let ask = Ask { number: 2, task: None, kind: AskKind::Questions(Vec::new()) };
        assert!(asked(&ask).is_none());
    }

    #[test]
    fn the_last_words_are_the_last_that_say_something() {
        let mut chat = Chat::default();
        assert!(said(&chat).is_none());
        let user =
            |text: &str| Kind::User { text: text.into(), images: Vec::new(), sent: Sent::Read };
        chat.thread.push(None, "", user("Make it blue"));
        chat.thread.push(None, "", Kind::Text { text: "  ".into(), open: true });
        assert!(matches!(said(&chat), Some(Says::Said { long: false, .. })));
        chat.thread.push(None, "", Kind::Text { text: "word ".repeat(1000), open: false });
        assert!(matches!(said(&chat), Some(Says::Said { long: true, .. })));
        // A page stands there by its title, not as its code.
        assert!(last(&chat).is_some());
        let page = format!("Here:\n```html page Sales\n{}```", "<p>1</p>\n".repeat(400));
        chat.thread.push(None, "", Kind::Text { text: page, open: false });
        assert!(matches!(said(&chat), Some(Says::Said { long: false, .. })));
    }

    /// WHEN a chat shows in a tall place THEN it has its last few messages; one that is too long
    /// ends that, and alone it is read from its beginning.
    #[test]
    fn a_tall_place_has_the_last_few_messages() {
        let mut chat = Chat::default();
        assert!(last(&chat).is_none());
        let say = |chat: &mut Chat, text: String| {
            chat.thread.push(None, "", Kind::Text { text, open: false });
        };
        (0..LAST + 3).for_each(|n| say(&mut chat, format!("Step {n}")));
        assert_eq!(last(&chat).map(|words| words.len()), Some(LAST));
        say(&mut chat, "word ".repeat(LONGEST));
        assert!(last(&chat).is_none());
        say(&mut chat, "Done".into());
        assert_eq!(last(&chat).map(|words| words.len()), Some(1));
    }
}
