//! The filter over the history: words that a commit's subject, its author, its branches and tags
//! hold, or that its hash begins with. What matches is listed alone, without the lanes, which would
//! lead to commits that are not there; the commits further back are read for it. Closing it leaves the
//! picked commit picked, among the ones around it.

use gpui::Focusable as _;
use trunkr_core::find_text;
use trunkr_ui::{FieldLook, IconButton, IconKind, TextField, TextFieldEvent, TextFieldOptions};

use super::*;
use crate::finder::found_ground;

/// The narrowest the field gets beside the scope.
const FIELD: f32 = 220.0;

pub(super) struct Filter {
    field: Entity<TextField>,
    /// In lower case; every one has to match.
    words: Vec<String>,
    /// The places of the commits that match, from the top.
    found: Vec<usize>,
    scroll: UniformListScrollHandle,
    _typed: gpui::Subscription,
}

impl Filter {
    /// Whether it leaves anything out.
    fn works(&self) -> bool {
        !self.words.is_empty()
    }
}

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_lowercase).collect()
}

/// Whether all of `words` stand in what the list says of `commit`.
fn holds(words: &[String], commit: &Commit, labels: Option<&Vec<Label>>) -> bool {
    let mut text = format!("{}\n{}", commit.subject, commit.author);
    for label in labels.into_iter().flatten() {
        text.push('\n');
        text.push_str(&label.whole);
    }
    let text = text.to_lowercase();
    // "add" is a word, and "adde15f" is one no subject has.
    let is_hash = |word: &str| {
        word.len() >= 4
            && word.bytes().all(|b| b.is_ascii_hexdigit())
            && commit.id.to_string().starts_with(word)
    };
    words.iter().all(|word| text.contains(word.as_str()) || is_hash(word))
}

/// What else than its subject brought `commit` into the list: the branch, the tag or the author that
/// holds the first word the subject does not. `None`: the subject says it all.
pub(super) fn elsewhere(
    words: &[String],
    commit: &Commit,
    labels: Option<&Vec<Label>>,
) -> Option<String> {
    let subject = commit.subject.to_lowercase();
    let word = words.iter().find(|word| !subject.contains(word.as_str()))?;
    let holds = |text: &str| text.to_lowercase().contains(word.as_str());
    let label = labels.into_iter().flatten().find(|label| holds(&label.whole));
    let label = label.map(|label| label.whole.clone());
    let author = || holds(&commit.author).then(|| commit.author.clone());
    Some(label.or_else(author).unwrap_or_else(|| commit.id.short()))
}

/// Where `words` stand in `subject`, to be marked there.
fn marks(words: &[String], subject: &str) -> Vec<Range<usize>> {
    let mut found: Vec<Range<usize>> = Vec::new();
    for word in words {
        found.extend(find_text::matches(subject, word));
    }
    found.sort_by_key(|range| (range.start, range.end));
    // One word may lie in another.
    let mut whole: Vec<Range<usize>> = Vec::new();
    for range in found {
        match whole.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => whole.push(range),
        }
    }
    whole
}

impl History {
    /// The filter while it leaves commits out.
    fn sifting(&self) -> Option<&Filter> {
        self.filter.as_ref().filter(|filter| filter.works())
    }

    pub(super) fn is_sifting(&self) -> bool {
        self.sifting().is_some()
    }

    /// Opens the field, or goes back to it with its words selected.
    pub(super) fn open_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.filter.is_none() {
            let field = cx.new(|cx| {
                let options = TextFieldOptions {
                    size: Size::Compact,
                    placeholder: "Filter commits\u{2026}".into(),
                    ..TextFieldOptions::default()
                };
                TextField::new(options, cx).look(FieldLook::Find)
            });
            let typed =
                cx.subscribe_in(&field, window, |this, field, event, window, cx| match event {
                    TextFieldEvent::Changed => {
                        let words = words(&field.read(cx).text(cx));
                        let Some(filter) = &mut this.filter else { return };
                        if filter.words != words {
                            filter.words = words;
                            filter.scroll = UniformListScrollHandle::new();
                            this.sift(cx);
                            this.show_pick();
                            cx.notify();
                        }
                    }
                    TextFieldEvent::Submit => {
                        window.focus(&this.focus, cx);
                        this.step(0, cx);
                    }
                });
            self.filter = Some(Filter {
                field,
                words: Vec::new(),
                found: Vec::new(),
                scroll: UniformListScrollHandle::new(),
                _typed: typed,
            });
        }
        if let Some(filter) = &self.filter {
            window.focus(&filter.field.focus_handle(cx), cx);
            filter.field.update(cx, |field, cx| field.select_all(cx));
        }
        cx.notify();
    }

    /// Shows all commits again, the picked one where it was found.
    pub(super) fn close_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.filter.take().is_some() {
            self.show_pick();
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    /// Whether the keyboard is in the field.
    pub(super) fn is_typing(&self, window: &Window, cx: &gpui::App) -> bool {
        let filter = self.filter.as_ref();
        filter.is_some_and(|filter| filter.field.focus_handle(cx).contains_focused(window, cx))
    }

    /// Brings the picked commit into view, in whichever list there is.
    fn show_pick(&self) {
        let Some(read) = &self.listed.read else { return };
        let Some(at) = self.picked_at(read) else { return };
        match self.sifting() {
            Some(filter) => {
                if let Ok(row) = filter.found.binary_search(&at) {
                    filter.scroll.scroll_to_item(row, ScrollStrategy::Center);
                }
            }
            None => {
                self.listed.scroll.scroll_to_item(at + read.above(), ScrollStrategy::Center);
            }
        }
    }

    /// Works out what matches in the commits as they are read now, and asks for the ones further
    /// back.
    pub(super) fn sift(&mut self, cx: &mut Context<Self>) {
        let (Some(filter), Some(read)) = (&mut self.filter, &self.listed.read) else { return };
        filter.found = match filter.works() {
            true => {
                let holds = |(_, commit): &(usize, &Commit)| {
                    holds(&filter.words, commit, read.labels.get(&commit.id))
                };
                read.commits.iter().enumerate().filter(holds).map(|(at, _)| at).collect()
            }
            false => Vec::new(),
        };
        if filter.works() && !read.at_end() {
            self.more(cx);
        }
    }

    /// Whether the commit number `at` is in the list.
    pub(super) fn is_listed(&self, at: usize) -> bool {
        self.sifting().is_none_or(|filter| filter.found.binary_search(&at).is_ok())
    }

    /// Scrolls to the commit number `at` where the filter lists it; false: it lists none.
    pub(super) fn scroll_to_found(&self, at: usize) -> bool {
        let Some(filter) = self.sifting() else { return false };
        if let Ok(row) = filter.found.binary_search(&at) {
            filter.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
        true
    }

    /// The commit `by` rows from the picked one among those that match. `None`: nothing is filtered.
    pub(super) fn step_found(&self, by: isize) -> Option<Option<usize>> {
        let (filter, read) = (self.sifting()?, self.listed.read.as_ref()?);
        let Some(last) = filter.found.len().checked_sub(1) else { return Some(None) };
        let row = match self.picked_at(read).map(|at| filter.found.binary_search(&at)) {
            Some(Ok(row)) => row.saturating_add_signed(by).min(last),
            // The pick is not one of them.
            Some(Err(_)) | None => 0,
        };
        Some(filter.found.get(row).copied())
    }

    /// The list that is on screen.
    pub(super) fn scroll_of(&self) -> &UniformListScrollHandle {
        self.sifting().map_or(&self.listed.scroll, |filter| &filter.scroll)
    }

    /// The field beside the scope, or the button that opens it.
    pub(super) fn render_filter(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(filter) = &self.filter else {
            let open = cx.listener(|this, _: &Pressed, window, cx| this.open_filter(window, cx));
            let button = IconButton::svg("git-history-filter", IconKind::Nav, icons::SEARCH);
            let tip = Tip::new("git-history-filter-tip", "Filter commits", button.on_press(open));
            return div().ml_auto().flex_none().child(tip).into_any_element();
        };
        let press = cx.listener(|this, _: &Pressed, window, cx| this.close_filter(window, cx));
        let close = IconButton::svg("git-history-filter-close", IconKind::Nav, icons::CLOSE);
        let close = close.on_press(press);
        let field = div()
            .debug_selector(|| "git-history-field".into())
            .flex_1()
            .min_w(px(0.0))
            .child(filter.field.clone());
        div()
            .ml_auto()
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .max_w(px(FIELD))
            .items_center()
            .gap(px(2.0))
            .child(field)
            .child(Tip::new("git-history-filter-close-tip", "Show all (Esc)", close).flex_none())
            .into_any_element()
    }

    /// The commits that match, or the line that says why there is none. `None`: nothing is filtered.
    pub(super) fn render_found(
        &self,
        read: &Read,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let filter = self.sifting()?;
        let reads = !read.at_end() && self.listed.failed.is_none();
        if filter.found.is_empty() {
            let line = match reads {
                true => running("git-history-searching", "Searching\u{2026}", t, cx),
                false => div().text_color(hsla(t.text_faint)).child("No commit matches"),
            };
            // It may be on a branch that is not listed.
            let wider = (!reads && self.listed.scope != Scope::Everything).then(|| {
                let look = cx.listener(|this, _: &Pressed, _, cx| {
                    this.choose_scope(Scope::Everything, cx);
                });
                Button::new("git-history-everywhere", "Look in everything")
                    .size(Size::Compact)
                    .on_press(look)
            });
            return Some(middle().child(line).children(wider).into_any_element());
        }
        let rows = cx.processor(|this, range: Range<usize>, window, cx| {
            let (Some(filter), Some(read)) = (this.sifting(), &this.listed.read) else {
                return Vec::new();
            };
            let t = *chrome(cx);
            let keys = focus_visible(&this.focus, window)
                .then(|| this.picked_at(read).or(filter.found.first().copied()))
                .flatten();
            let width = f32::from(this.body_at.get().size.width);
            let look = Rc::new(Look::new(&crate::theme::palette(cx), &t, 1, width));
            range
                .map(|row| {
                    let Some(&at) = filter.found.get(row) else {
                        return last_line(read, &t);
                    };
                    let words = Some(filter.words.as_slice());
                    let line = this.render_commit_row(read, at, words, &look, &t, window, cx);
                    this.ringed(line, keys == Some(at), &t)
                })
                .collect()
        });
        let count = filter.found.len() + usize::from(read.more);
        let list = UniformScroll::new("git-history-found", &filter.scroll, count, rows);
        Some(div().flex_1().min_h(px(0.0)).child(list).into_any_element())
    }

    #[cfg(test)]
    pub(super) fn found(&self) -> Option<&[usize]> {
        self.sifting().map(|filter| filter.found.as_slice())
    }
}

/// The row under the matches while there is more than was read.
fn last_line(read: &Read, t: &ChromeTheme) -> AnyElement {
    let text = if read.at_end() { OLDER } else { "Searching\u{2026}" };
    div()
        .w_full()
        .h(px(tokens::ROW_H))
        .flex()
        .items_center()
        .pl(px(tokens::SPACE_MD))
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text_faint))
        .child(text)
        .into_any_element()
}

/// A commit's subject with the words that were looked for marked in it.
pub(super) fn marked(subject: String, words: &[String], t: &ChromeTheme) -> gpui::StyledText {
    let ground = gpui::HighlightStyle {
        background_color: Some(found_ground(t)),
        ..gpui::HighlightStyle::default()
    };
    let marks: Vec<_> = marks(words, &subject).into_iter().map(|range| (range, ground)).collect();
    gpui::StyledText::new(subject).with_highlights(marks)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(subject: &str, author: &str) -> Commit {
        Commit {
            id: Oid::parse("adde15f000000000000000000000000000000000").unwrap(),
            parents: Vec::new(),
            author: author.into(),
            when: 1,
            subject: subject.into(),
        }
    }

    #[test]
    fn every_word_has_to_stand_somewhere() {
        let commit = commit("Keep the caf\u{e9}'s Basket", "Jane Doe");
        let label = Label { kind: LabelKind::Tag, text: "v1.4".into(), whole: "v1.4".into() };
        let labels = Some(vec![label]);
        let found = |text: &str| holds(&words(text), &commit, labels.as_ref());
        assert!(found("basket jane"), "one in the subject, one in the author");
        assert!(found("CAF\u{c9} V1.4") && found("adde15f") && found("adde"));
        assert!(!found("basket john") && !found("add") && !found("dde15f"));
        assert!(found("  "), "no word leaves nothing out");
        let why = |text: &str| elsewhere(&words(text), &commit, labels.as_ref());
        assert_eq!(why("basket"), None);
        assert_eq!(why("basket jane").as_deref(), Some("Jane Doe"));
        assert_eq!(
            (why("v1").as_deref(), why("adde1").as_deref()),
            (Some("v1.4"), Some("adde15f"))
        );
    }

    #[test]
    fn a_subject_shows_what_was_looked_for() {
        let marks = |text: &str| marks(&words(text), "Add the add-on to a basket");
        assert_eq!(marks("add"), [0..3, 8..11]);
        assert_eq!(marks("add add-on bas"), [0..3, 8..14, 20..23]);
        assert!(marks("nothing").is_empty());
    }
}
