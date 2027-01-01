//! The list over the field while a `/` or an `@` is typed: what the agent can be told to do, the
//! user's own prompts, and the files and folders of the folder it works in.

use std::ops::Range;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Focusable, InteractiveElement, IntoElement, ParentElement,
    ScrollStrategy, StatefulInteractiveElement, Styled, UniformListScrollHandle, Window, div, px,
    relative,
};
use trunkr_chat::model::Command;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_ui::{UniformScroll, cut_text, hsla};

use super::composer::mention;
use super::tasks::panel;
use super::{ChatEvent, ChatView};
use crate::icons;
use crate::pane::ChatAsks;

/// Rows of it that show at once, and the height of one.
const ROWS: usize = 8;
const ROW: f32 = 26.0;
/// What stands around it over the field, at least.
const AROUND: f32 = 130.0;
/// So many files and folders are offered; the next letter finds the others.
const PATHS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Offer {
    Command,
    File,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum What {
    Command,
    Path,
    /// One of the user's own, by its id.
    Prompt(String),
}

/// A row that can be taken.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Hit {
    what: What,
    /// `/compact`, `src/`, a prompt's title.
    word: String,
    /// What a command wants behind it.
    wants: String,
    about: String,
}

pub(super) struct Popup {
    offer: Offer,
    /// What a pick replaces.
    range: Range<usize>,
    hits: Vec<Hit>,
    at: usize,
    scroll: UniformListScrollHandle,
}

impl Popup {
    /// The line of the heading over the prompts, which stand last.
    fn head(&self) -> Option<usize> {
        self.hits.iter().position(|hit| matches!(hit.what, What::Prompt(_)))
    }

    fn lines(&self) -> usize {
        self.hits.len() + usize::from(self.head().is_some())
    }

    /// Which hit stands in `line`; `None`: the heading.
    fn hit_in(&self, line: usize) -> Option<usize> {
        match self.head() {
            Some(head) if line == head => None,
            Some(head) if line > head => Some(line - 1),
            _ => Some(line),
        }
    }

    fn go_to(&mut self, at: usize) {
        self.at = at;
        let below_head = self.head().is_some_and(|head| at >= head);
        self.scroll.scroll_to_item(at + usize::from(below_head), ScrollStrategy::Nearest);
    }

    /// One row up or down, from an end on to the other.
    pub(super) fn step(&mut self, up: bool) {
        let by = if up { self.hits.len() - 1 } else { 1 };
        self.go_to((self.at + by) % self.hits.len());
    }

    /// A page up or down, no further than the end.
    pub(super) fn page(&mut self, up: bool) {
        let to = if up { self.at.saturating_sub(ROWS) } else { self.at + ROWS };
        self.go_to(to.min(self.hits.len() - 1));
    }
}

/// The commands that begin with `find`, then those that hold it.
fn commands(all: &[Command], find: &str) -> Vec<Hit> {
    let find = find.to_lowercase();
    let at = |c: &&Command| c.name.to_lowercase().find(&find);
    let begin = all.iter().filter(|c| at(c) == Some(0));
    let hold = all.iter().filter(|c| at(c).is_some_and(|at| at > 0));
    let hit = |c: &Command| Hit {
        what: What::Command,
        word: format!("/{}", c.name),
        wants: first_line(&c.hint),
        about: first_line(&c.about),
    };
    begin.chain(hold).map(hit).collect()
}

/// `/word` as the whole text so far, or `@word` after a gap: which, and where it begins.
fn being_typed(before: &str) -> Option<(Offer, usize)> {
    if before.starts_with('/') && !before.contains(char::is_whitespace) {
        return Some((Offer::Command, 0));
    }
    let word = before
        .rfind(char::is_whitespace)
        .map_or(0, |i| i + before[i..].chars().next().map_or(1, char::len_utf8));
    before[word..].starts_with('@').then_some((Offer::File, word))
}

/// What the command that `text` begins with wants, while nothing stands behind it yet.
fn wanted<'a>(text: &str, all: &'a [Command]) -> Option<&'a Command> {
    let (name, rest) = text.strip_prefix('/')?.split_once(char::is_whitespace)?;
    let command = all.iter().find(|c| c.name == name)?;
    (rest.trim().is_empty() && !command.hint.trim().is_empty()).then_some(command)
}

fn first_line(text: &str) -> String {
    text.trim().lines().next().unwrap_or_default().to_owned()
}

/// `crates/app/src/` as `src` and `crates/app`.
fn name_and_place(path: &str) -> (&str, &str) {
    let path = path.trim_end_matches('/');
    path.rsplit_once('/').map_or((path, ""), |(place, name)| (name, place))
}

impl ChatView {
    /// The text changed: whether a `/` or an `@` is being typed at the caret.
    pub(super) fn typed(&mut self, cx: &mut Context<Self>) {
        self.leave_page(cx);
        // There is more to say: what Enter was to send waits for another one.
        self.sends = None;
        let was = self.popup.take();
        let (all, caret) = {
            let input = self.composer.read(cx).input().read(cx);
            (input.text(), input.selection())
        };
        let still = |i: usize| self.said.get(i).is_some_and(|s| s.message.text == *all);
        if self.recalled.is_some_and(|i| !still(i)) {
            // It is a message of its own now, with all that came along.
            self.recalled = None;
            self.brought.clear();
        }
        self.note_face(cx);
        cx.emit(ChatEvent::Looked);
        cx.notify();
        if self.recalled.is_some() {
            return;
        }
        let Some(before) = all.get(..caret.start).filter(|_| caret.is_empty()) else { return };
        let Some((offer, from)) = being_typed(before) else { return };
        let find = &before[from + 1..];
        let was = was.filter(|was| was.offer == offer);
        let hits = match offer {
            Offer::Command => {
                if was.is_none() {
                    self.read_library(cx);
                }
                let mut hits = commands(&self.chat().commands, find);
                hits.extend(self.library.matching(find).into_iter().map(|prompt| Hit {
                    what: What::Prompt(prompt.id),
                    word: prompt.title,
                    wants: String::new(),
                    about: first_line(&prompt.body),
                }));
                hits
            }
            Offer::File => {
                self.walk_files(cx);
                let hits = self.files.matching(find, PATHS).unwrap_or_default();
                let hit = |word| Hit {
                    what: What::Path,
                    word,
                    wants: String::new(),
                    about: String::new(),
                };
                hits.into_iter().map(hit).collect()
            }
        };
        if hits.is_empty() {
            return;
        }
        let range = from..caret.start;
        // More came for the same letters: the row that was picked stays.
        let stays = was.filter(|w| w.range == range && w.hits.get(w.at) == hits.get(w.at));
        let (at, scroll) = stays.map(|was| (was.at, was.scroll)).unwrap_or_default();
        self.popup = Some(Popup { offer, range, hits, at, scroll });
    }

    /// Takes row `at` of the list into the text. `on`: a folder is gone into, to pick what is in it.
    pub(super) fn take_hit(
        &mut self,
        at: usize,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(popup) = self.popup.take() else { return };
        let Some(Hit { what, word, .. }) = popup.hits.get(at).cloned() else { return };
        let input = self.composer.read(cx).input().clone();
        let typed = input.read(cx).text().get(popup.range.clone()).map(str::to_owned);
        let into = on && word.ends_with('/') && !word.contains(char::is_whitespace);
        let text = match &what {
            What::Command => format!("{word} "),
            // Already in it: then it is the one that is meant.
            What::Path if into && typed != Some(format!("@{word}")) => format!("@{word}"),
            What::Path => format!("{} ", mention(&word)),
            What::Prompt(_) => String::new(),
        };
        input.update(cx, |input, cx| {
            input.select(popup.range, cx);
            input.insert(&text, cx);
        });
        window.focus(&self.composer.focus_handle(cx), cx);
        if !text.ends_with('/') {
            self.popup = None;
        }
        if let What::Prompt(id) = what {
            cx.emit(ChatEvent::Asks(ChatAsks::Prompt(id)));
        }
        cx.notify();
    }

    /// Whether Enter takes a row of the list, and does not send what is typed.
    pub(super) fn enter_takes(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(popup) = &self.popup else { return false };
        let (at, typed) = (popup.at, self.composer.read(cx).text(cx));
        let whole = popup
            .hits
            .get(at)
            .is_some_and(|hit| hit.what == What::Command && hit.word == typed.trim());
        if !whole {
            self.take_hit(at, false, window, cx);
        }
        !whole
    }

    /// Tab takes the row too, and goes on into a folder.
    pub(super) fn tab_takes(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(at) = self.popup.as_ref().map(|popup| popup.at) else { return false };
        self.take_hit(at, true, window, cx);
        true
    }

    pub(super) fn render_popup(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let Some(popup) = &self.popup else { return self.render_wanted(t, cx) };
        // Eight rows, or what a low pane has room for.
        let room = (f32::from(self.body.get().size.height) * 0.8 - AROUND) / ROW;
        let shown = popup.lines().min(ROWS.min(room.max(3.0) as usize));
        let (view, t) = (cx.weak_entity(), *t);
        let rows = move |lines: Range<usize>, _: &mut Window, cx: &mut App| {
            let rows = view.update(cx, |this, cx| {
                lines.map(|line| this.popup_row(line, &t, cx)).collect::<Vec<_>>()
            });
            rows.unwrap_or_default()
        };
        let list = UniformScroll::new("chat-hits", &popup.scroll, popup.lines(), rows);
        Some(
            panel("chat-popup", &t)
                .debug_selector(|| "chat-popup".into())
                .flex_none()
                .p(px(4.0))
                .child(div().h(px(ROW * shown as f32)).child(list))
                .into_any_element(),
        )
    }

    fn popup_row(&self, line: usize, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let Some(popup) = &self.popup else { return div().into_any_element() };
        let row = div().w_full().flex().items_center().h(px(ROW)).px(px(tokens::SPACE_SM));
        let Some(i) = popup.hit_in(line) else {
            return row
                .debug_selector(|| "chat-hits-prompts".into())
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child("Prompts")
                .into_any_element();
        };
        let Some(hit) = popup.hits.get(i) else { return row.into_any_element() };
        let (name, about) = match hit.what {
            What::Path => name_and_place(&hit.word),
            _ => (hit.word.as_str(), hit.about.as_str()),
        };
        let icon = match hit.what {
            What::Path if hit.word.ends_with('/') => Some(icons::FOLDER),
            What::Path => Some(icons::FILE),
            _ => None,
        };
        let wants = (!hit.wants.is_empty()).then(|| {
            cut_text(("chat-hit-wants", i), hit.wants.clone())
                .max_w(relative(0.3))
                .flex_none()
                .text_color(hsla(t.text_faint))
        });
        row.id(("chat-hit", i))
            .debug_selector(move || format!("chat-hit-{i}"))
            .gap(px(tokens::SPACE_SM))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .when(i == popup.at, |d| d.bg(hsla(t.bg_active)))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.hover)))
            .children(
                icon.map(|icon| icons::icon(icon, 13.0).flex_none().text_color(hsla(t.text_faint))),
            )
            .child(cut_text(("chat-hit-word", i), name.to_owned()).max_w(relative(0.6)).flex_none())
            .children(wants)
            .child(
                cut_text(("chat-hit-about", i), about.to_owned())
                    .flex_1()
                    .ml(px(tokens::SPACE_XS))
                    .text_color(hsla(t.text_dim)),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.take_hit(i, false, window, cx)))
            .into_any_element()
    }

    /// What the command in the field wants, until something stands behind it.
    fn render_wanted(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let text = self.composer.read(cx).text(cx);
        let command = wanted(&text, &self.chat().commands)?;
        let words = format!("/{} {}", command.name, first_line(&command.hint));
        Some(
            div()
                .debug_selector(|| "chat-wanted".into())
                .flex_none()
                .px(px(10.0))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child(cut_text("chat-wanted-words", words))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::super::standing::chat;
    use super::*;

    fn command(name: &str, hint: &str) -> Command {
        Command { name: name.into(), about: String::new(), hint: hint.into() }
    }

    fn words(view: &ChatView) -> Vec<&str> {
        let hits = view.popup.iter().flat_map(|popup| &popup.hits);
        hits.map(|hit| hit.word.as_str()).collect()
    }

    #[test]
    fn a_slash_counts_only_at_the_start_and_an_at_only_after_a_gap() {
        assert_eq!(being_typed("/com"), Some((Offer::Command, 0)));
        assert_eq!(being_typed("/compact now"), None);
        assert_eq!(being_typed("see /com"), None);
        assert_eq!(being_typed("@"), Some((Offer::File, 0)));
        assert_eq!(being_typed("look at\n@src/ma"), Some((Offer::File, 8)));
        assert_eq!(being_typed("me@example.org"), None);
        assert_eq!(being_typed(""), None);
    }

    /// WHEN a command that wants something is in the field THEN what it wants is said until it is
    /// there.
    #[test]
    fn a_command_says_what_it_wants() {
        let all = [command("review", "[pull request]"), command("compact", "")];
        assert!(wanted("/review ", &all).is_some_and(|c| c.hint == "[pull request]"));
        for no in ["/review", "/review 12", "/compact ", "review ", "/other "] {
            assert!(wanted(no, &all).is_none(), "{no}");
        }
    }

    /// WHEN a `/` is typed THEN every hit is in the list, however many, with the user's prompts
    /// under their own heading, and the keys go through all of it.
    #[gpui::test]
    fn a_slash_shows_all_there_is(cx: &mut TestAppContext) {
        let mut chat = chat(cx);
        let dir = trunkr_pulse::prompts::library_dir(chat.data.path());
        trunkr_pulse::prompts::create(&dir, "Do the dishes", "Wash {{what}}").unwrap();
        chat.with(|view, _, _| {
            let all = (0..30).map(|n| command(&format!("do-{n:02}"), "")).collect();
            view.talk.engine.chat_mut().commands = all;
        });
        chat.cx.simulate_input("/d");
        chat.cx.run_until_parked();
        chat.with(|view, _, _| {
            assert_eq!(words(view).len(), 31);
            assert_eq!(words(view)[30], "Do the dishes");
            let popup = view.popup.as_mut().unwrap();
            assert_eq!((popup.lines(), popup.head(), popup.hit_in(30)), (32, Some(30), None));
            assert_eq!(popup.hit_in(31), Some(30));
            popup.step(true);
            assert_eq!(popup.at, 30, "from the first on to the last");
            popup.step(false);
            popup.page(false);
            assert_eq!(popup.at, ROWS);
        });
    }
}
