//! What a chat shows of itself where only a look into its pane is: the question it asks, else what
//! was said last, both as the chat has them. It is there to be read: nothing on it answers.

use gpui::{App, Div, FontWeight, div, linear_color_stop, linear_gradient, prelude::*, px};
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
/// How many lines of what an agent wants to run, and how many answers.
const RUNS: usize = 6;
const ANSWERS: usize = 5;

/// What there is to see of a chat, and as of when.
#[derive(Clone)]
pub(crate) struct ChatLook {
    revision: u64,
    says: Says,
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
        Some(ChatLook { revision: chat.revision, says })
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

fn said(chat: &Chat) -> Option<Says> {
    let last = |kind: &Kind| match kind {
        Kind::User { text, .. } => Some((true, text.trim().to_owned())),
        // A page by its title: it is not drawn here.
        Kind::Text { text, .. } => Some((false, page::without(text).trim().to_owned())),
        _ => None,
    };
    let said = chat.thread.entries().iter().rev().filter_map(|entry| last(&entry.kind));
    let (mine, text) = said.into_iter().find(|(_, text)| !text.is_empty())?;
    let shown = prefix(&text, SAID);
    Some(Says::Said { words: Words::new([(mine, shown)]), long: shown.len() < text.len() })
}

impl ChatLook {
    /// It in a place `wide` px wide, on the ground `t.bg` of a chat.
    pub(crate) fn draw(&self, wide: f32, cx: &App) -> Div {
        self.draw_within((wide, HIGH), SIZE, cx)
    }

    /// The same in a place at most `high` px high, its words `size` px large.
    pub(crate) fn draw_within(&self, (wide, high): (f32, f32), size: f32, cx: &App) -> Div {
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
        let page = format!("Here:\n```html page Sales\n{}```", "<p>1</p>\n".repeat(400));
        chat.thread.push(None, "", Kind::Text { text: page, open: false });
        assert!(matches!(said(&chat), Some(Says::Said { long: false, .. })));
    }
}
