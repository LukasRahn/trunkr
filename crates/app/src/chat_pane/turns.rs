//! What the turns of a conversation did, as their last lines tell it: the files, whether a test ran
//! after the last change, the notes on them that nobody has sent yet. And the sheet over the chat
//! that shows the changes of one ([`Review`]).

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use gpui::{
    AnyElement, AppContext as _, Bounds, Context, Entity, Focusable as _, InteractiveElement,
    IntoElement, ParentElement, Pixels, StatefulInteractiveElement, Styled, Subscription, Window,
    div, point, prelude::FluentBuilder, px, size,
};
use trunkr_chat::changes::{self, File};
use trunkr_chat::checked::{Check, Verdict, asks_for, checks};
use trunkr_chat::engine::Message;
use trunkr_chat::model::{Chat, Kind, Phase, ToolKind};
use trunkr_chat::rows::{Changed, Row};
use trunkr_chat::shell::{self, What};
use trunkr_chat::when;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::home::same_path;
use trunkr_git::notes::{Found, find};
use trunkr_ui::{Tip, flash_refused, hsla};

use super::review::{Of, Out, Review, noted};
use super::{COLUMN, ChatEvent, ChatView};
use crate::git_panel::all_notes;
use crate::icons;
use crate::pane::ChatAsks;

/// From this width of the pane on the last line of a turn says in words how it was tested, and from
/// this one in a word.
const WORDS: f32 = 640.0;
const WORD: f32 = 440.0;
/// So many turns with changes are looked through for a note.
const BACK: usize = 40;

/// What a turn did.
pub(super) struct Did {
    pub files: Rc<Vec<File>>,
    pub counts: Vec<Changed>,
    /// A command nobody knows ran: it may have changed more.
    pub more: bool,
}

impl Did {
    fn of(chat: &Chat, turn: u64) -> Did {
        let files = changes::files(chat, turn);
        let unknown = |command: &str| shell::read(command).0 == What::Unknown;
        let more = !files.is_empty()
            && changes::entries(chat, turn).iter().any(|entry| {
                matches!(&entry.kind, Kind::Tool(tool) if tool.kind == ToolKind::Shell
                    && unknown(if tool.detail.is_empty() { &tool.title } else { &tool.detail }))
            });
        Did { counts: changes::counts(&files), files: Rc::new(files), more }
    }

    pub(super) fn sum(&self) -> (usize, usize) {
        self.counts.iter().fold((0, 0), |(a, r), f| (a + f.added, r + f.removed))
    }
}

/// What a turn did, as it was read last.
struct Known {
    /// The conversation's revision it was looked at last.
    seen: u64,
    /// What it came from.
    stamp: u64,
    did: Rc<Did>,
}

#[derive(Default)]
pub(super) struct Turns {
    /// By turn.
    did: RefCell<HashMap<u64, Known>>,
    checks: Vec<Check>,
    /// What `checks` came from.
    checked: u64,
    /// The notes that wait, by the last turn whose changes they stand in.
    notes: HashMap<u64, usize>,
    open: Option<Sheet>,
    /// What had the keys in a sheet that went with its turn: they go to the message field.
    left: Option<gpui::FocusHandle>,
}

/// The sheet over the chat.
struct Sheet {
    view: Entity<Review>,
    keys: gpui::FocusHandle,
    _hears: Subscription,
}

impl ChatView {
    /// What is being written in the sheet stays as a note.
    pub(super) fn keep_open_note(&mut self, cx: &mut Context<Self>) {
        if let Some(sheet) = &self.turns.open {
            sheet.view.update(cx, |view, cx| view.keep(cx));
        }
    }

    /// What `turn` did, read again only when something of it is another.
    pub(super) fn did(&self, turn: u64) -> Rc<Did> {
        let chat = self.talk.chat();
        let mut all = self.turns.did.borrow_mut();
        let known = all.get(&turn);
        if let Some(known) = known.filter(|known| known.seen == chat.revision) {
            return known.did.clone();
        }
        let stamp = changes::stamp(chat, turn);
        let same = known.filter(|known| known.stamp == stamp).map(|known| known.did.clone());
        let did = same.unwrap_or_else(|| Rc::new(Did::of(chat, turn)));
        all.insert(turn, Known { seen: chat.revision, stamp, did: did.clone() });
        did
    }

    /// Something of the conversation changed: what its turns did, and the sheet that shows one.
    pub(super) fn follow_turns(&mut self, cx: &mut Context<Self>) {
        let chat = self.talk.chat();
        let mut hasher = DefaultHasher::new();
        for turn in chat.thread.turns() {
            (turn.id, turn.outcome.is_some()).hash(&mut hasher);
        }
        for task in &chat.tasks {
            (task.status as u8, task.background).hash(&mut hasher);
        }
        let now = hasher.finish();
        if std::mem::replace(&mut self.turns.checked, now) != now {
            self.turns.checks = checks(chat);
            self.count_notes(cx);
        }
        let Some(view) = self.turns.open.as_ref().map(|sheet| sheet.view.clone()) else { return };
        let turn = view.read(cx).turn();
        if self.talk.chat().thread.turn(turn).is_none() {
            self.turns.left = self.turns.open.take().map(|sheet| sheet.keys);
            return;
        }
        let did = self.did(turn);
        view.update(cx, |view, cx| view.follow(did.files.clone(), did.more, cx));
    }

    /// Another program has the conversation, and counts its turns anew.
    pub(super) fn turns_anew(&mut self) {
        // What is being written in the sheet stays as a note.
        let left = self.turns.open.take().map(|sheet| sheet.keys).or(self.turns.left.take());
        self.turns = Turns { left, ..Turns::default() };
    }

    /// The keys of a sheet that is not there any more are the message field's.
    pub(super) fn takes_keys_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(was) = self.turns.left.take() else { return };
        if window.focused(cx).is_none() || was.contains_focused(window, cx) {
            window.focus(&self.composer.focus_handle(cx), cx);
        }
    }

    // ---- the sheet -----------------------------------------------------------------------------

    /// Whether the sheet lies over the chat and has the keys.
    pub(super) fn reviews(&self, cx: &gpui::App) -> bool {
        self.turns.open.as_ref().is_some_and(|sheet| !sheet.view.read(cx).shuts())
    }

    /// Whether something lies over the chat that has the keys.
    pub(super) fn covered(&self, cx: &gpui::App) -> bool {
        self.card.is_some() || self.viewer.is_some() || self.reviews(cx)
    }

    pub(super) fn render_review(&self) -> Option<AnyElement> {
        Some(self.turns.open.as_ref()?.view.clone().into_any_element())
    }

    /// Who has the keys while the sheet is there.
    pub(super) fn review_focus(&self, cx: &gpui::App) -> Option<gpui::FocusHandle> {
        let view = self.turns.open.as_ref()?.view.read(cx);
        (!view.shuts()).then(|| view.focus())
    }

    pub(super) fn size_review(&self, cx: &mut Context<Self>) {
        if let Some(sheet) = &self.turns.open {
            sheet.view.update(cx, |view, cx| view.set_size(self.size, cx));
        }
    }

    /// Where the last line of `turn` stands; out of sight, it is the message field.
    fn line_of(&self, turn: u64) -> Bounds<Pixels> {
        let body = self.body.get();
        let row = self
            .shown
            .iter()
            .position(|(row, _)| matches!(row, Row::End { turn: at, .. } if *at == turn));
        let Some(b) = row.and_then(|at| self.list.bounds_for_item(at)) else {
            return self.field_at.get();
        };
        let above = px(super::entry::gap(&self.shown[row.unwrap_or_default()].0));
        let wide = (body.size.width - px(2.0 * tokens::SPACE_LG)).min(px(COLUMN));
        let left = body.left() + (body.size.width - wide) / 2.0;
        Bounds::new(point(left, b.top() + above), size(wide, px(28.0)))
    }

    /// The changes of `turn` over the chat, at `path` where one is named.
    pub(super) fn open_changes(
        &mut self,
        turn: u64,
        path: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let did = self.did(turn);
        if did.files.is_empty() {
            return flash_refused(window, cx, "Nothing is changed any more");
        }
        self.close_card(window, cx);
        self.close_viewer(window, cx);
        self.close_rail(window, cx);
        self.popup = None;
        let folder = self.ground.folder.to_string_lossy().into_owned();
        let checkout = self.ground.checkout.as_ref();
        let ended = self.chat().thread.turn(turn).and_then(|turn| turn.ended);
        let of = Of {
            turn,
            files: did.files.clone(),
            more: did.more,
            folder: self.folder.clone(),
            cwd: self.cwd(),
            root: checkout.map_or(folder, |checkout| checkout.root.clone()),
            git: checkout.is_some(),
            when: ended.and_then(|at| when::short(at, epoch_now_ms())),
            size: self.size,
            line: self.line_of(turn),
            body: self.body.clone(),
        };
        let view = cx.new(|cx| Review::new(of, cx));
        if let Some(path) = path {
            view.update(cx, |view, cx| view.begin_at(path, cx));
        }
        let hears = cx.subscribe_in(&view, window, |this, view, out: &Out, window, cx| match out {
            Out::Closes => {
                let line = this.line_of(view.read(cx).turn());
                view.update(cx, |view, _| view.goes_to(line));
                if view.read(cx).is_shut() {
                    this.turns.open = None;
                }
                window.focus(&gpui::Focusable::focus_handle(this, cx), cx);
                cx.notify();
            }
            Out::Shut => {
                this.turns.open = None;
                cx.notify();
            }
            Out::Open(path, line) => this.open_file(path.clone(), *line, cx),
            Out::Git => cx.emit(ChatEvent::Asks(ChatAsks::Git)),
            Out::Send(text) => this.say(text.clone(), cx),
            Out::Copied => cx.emit(ChatEvent::Copied),
        });
        let keys = view.read(cx).focus();
        window.focus(&keys, cx);
        self.turns.open = Some(Sheet { view, keys, _hears: hears });
        cx.notify();
    }

    /// The folder the agent works in, as it names it itself.
    pub(super) fn cwd(&self) -> String {
        let told = self.chat().cwd.clone();
        told.unwrap_or_else(|| self.folder.to_string_lossy().into_owned())
    }

    /// Ctrl+D: the changes of the last turn that made some.
    pub(super) fn last_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let turns: Vec<u64> = self.chat().thread.turns().iter().rev().map(|turn| turn.id).collect();
        match turns.into_iter().find(|turn| !self.did(*turn).files.is_empty()) {
            Some(turn) => self.open_changes(turn, None, window, cx),
            None => flash_refused(window, cx, "Nothing is changed yet"),
        }
    }

    /// A question came: nothing lies over it. What was being written stays, as a note.
    pub(super) fn close_review(&mut self, cx: &mut Context<Self>) {
        if self.reviews(cx)
            && let Some(sheet) = &self.turns.open
        {
            sheet.view.clone().update(cx, |view, cx| view.close(cx));
        }
    }

    /// `text` goes to the agent as a message of the user's; what stands in the field stays there.
    pub(super) fn say(&mut self, text: String, cx: &mut Context<Self>) {
        self.goes(Message::says(text), false, cx);
    }

    // ---- notes that wait -----------------------------------------------------------------------

    /// Where the notes stand that nobody has sent.
    pub(super) fn count_notes(&mut self, cx: &mut Context<Self>) {
        self.turns.notes.clear();
        let folder = self.ground.folder.to_string_lossy().into_owned();
        let root = self.ground.checkout.as_ref().map_or(folder, |c| c.root.clone());
        let waits =
            |note: &&trunkr_git::notes::Note| note.sent_at.is_none() && note.commit.is_none();
        let mut left: Vec<_> = all_notes(cx).of(&root).filter(waits).cloned().collect();
        let turns: Vec<u64> = self.chat().thread.turns().iter().rev().map(|turn| turn.id).collect();
        let (cwd, mut looked) = (self.cwd(), 0);
        for turn in turns {
            if left.is_empty() || looked == BACK {
                break;
            }
            let did = self.did(turn);
            looked += usize::from(!did.files.is_empty());
            let was = left.len();
            for file in did.files.iter() {
                let path = noted(&file.path, &cwd, &root);
                left.retain(|note| {
                    let here = same_path(&note.path, &path, cfg!(windows))
                        && file.change.parts.iter().any(|p| find(&note.lines, p) != Found::Gone);
                    !here
                });
            }
            if was > left.len() {
                self.turns.notes.insert(turn, was - left.len());
            }
        }
    }

    /// `2 notes`, where some wait.
    pub(super) fn render_waiting(
        &self,
        turn: u64,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let count = *self.turns.notes.get(&turn)?;
        let words = if count == 1 { "1 note".to_owned() } else { format!("{count} notes") };
        let line = div()
            .id(("end-notes", turn))
            .debug_selector(|| "chat-notes".into())
            .flex_none()
            .ml(px(tokens::SPACE_MD))
            .cursor_pointer()
            .text_color(hsla(t.text_dim))
            .hover(|s| s.text_color(hsla(t.text)))
            .child(words)
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.open_changes(turn, None, window, cx)
            }));
        Some(Tip::new(("end-notes-tip", turn), "Not sent yet", line).into_any_element())
    }

    // ---- whether it was tested -----------------------------------------------------------------

    /// Whether the agent can be asked right now to look after a test.
    fn may_ask(&self) -> bool {
        let chat = self.chat();
        !chat.working()
            && chat.asks.is_empty()
            && !chat.signed_out
            && chat.limit.is_none()
            && !self.has_queue()
            && matches!(chat.phase, Phase::Ready | Phase::Ended(_))
    }

    /// How the last line of `turn` stands to the last test; `None`: nothing about it is certain.
    pub(super) fn render_checked(
        &self,
        turn: u64,
        wide: f32,
        // Nothing but the stroke is before it.
        first: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let check = self.turns.checks.iter().find(|check| check.turn == turn)?;
        let (icon, words, word, colour) = match check.verdict {
            Verdict::Tested => {
                (icons::CHECK, "Tested after the last change", "Tested", t.added.readable_on(t.bg))
            }
            Verdict::Changed => (
                icons::ALERT,
                "Changed after the last test",
                "Changed since",
                t.warning.readable_on(t.bg),
            ),
            Verdict::Failed => {
                (icons::CLOSE, "The last test failed", "Test failed", t.danger.readable_on(t.bg))
            }
        };
        let asks = check.verdict != Verdict::Tested && self.may_ask();
        let quiet = check.verdict == Verdict::Tested;
        let words = match wide {
            w if w >= WORDS => Some(words),
            w if w >= WORD => Some(word),
            _ => None,
        };
        let (ground, says) = (hsla(t.hover), asks_for(check));
        let mark = div()
            .id(("end-checked", turn))
            .debug_selector(|| "chat-checked".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(5.0))
            .h(px(22.0))
            .px(px(6.0))
            // Its words stand where they would without the room around them.
            .ml(px(if first { 0.0 } else { tokens::SPACE_MD } - 6.0))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .child(icons::icon(icon, 12.0).flex_none().text_color(hsla(colour)))
            .children(words.map(|words| {
                div().text_color(hsla(if quiet { t.text_dim } else { colour })).child(words)
            }))
            .when(asks, |d| {
                d.cursor_pointer().hover(move |s| s.bg(ground)).on_click(cx.listener(
                    move |this, _, _, cx| {
                        cx.stop_propagation();
                        if this.may_ask() {
                            this.say(says.clone(), cx);
                        }
                    },
                ))
            });
        Some(Tip::new(("end-checked-tip", turn), about(check, asks), mark).into_any_element())
    }
}

/// What a hover says of it: the command, what came of it and when, and what a click does.
fn about(check: &Check, asks: bool) -> String {
    let result = check
        .said
        .clone()
        .unwrap_or_else(|| if check.passed { "passed" } else { "failed" }.to_owned());
    let at = check.at.and_then(|at| when::short(at, epoch_now_ms()));
    let since = (check.verdict == Verdict::Changed).then(|| match check.files {
        1 => "1 file changed since".to_owned(),
        n => format!("{n} files changed since"),
    });
    let line: Vec<String> = [Some(result), at, since].into_iter().flatten().collect();
    let click = match check.verdict {
        Verdict::Changed if asks => "\nClick to have it run again",
        Verdict::Failed if asks => "\nClick to have it fixed",
        _ => "",
    };
    format!("{}\n{}{click}", check.command, line.join(" \u{b7} "))
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext};
    use serde_json::{Value, json};
    use trunkr_chat::engine::Message;

    use super::super::standing::{Standing, chat};
    use super::*;

    fn begins(chat: &mut Standing) {
        chat.with(|view, _, cx| {
            view.talk.submit(Message::says("work"), false, epoch_now_ms());
            view.changed(cx);
        });
    }

    fn calls(chat: &mut Standing, name: &str, input: Value, output: &str, more: Value) {
        let id = format!("toolu_{}", chat.with(|view, _, _| view.chat().revision));
        chat.hears(&json!({"type": "assistant", "parent_tool_use_id": null, "message": {
            "id": format!("m{id}"), "role": "assistant", "content": [
                {"type": "tool_use", "id": id, "name": name, "input": input}]}}));
        let failed = output.contains("FAILED");
        chat.hears(&json!({"type": "user", "parent_tool_use_id": null, "tool_use_result": more,
            "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id,
                "content": output, "is_error": failed}]}}));
    }

    /// Line 2 of `path` becomes `new`.
    fn edits(chat: &mut Standing, path: &str, old: &str, new: &str) {
        let input = json!({"file_path": path, "old_string": old, "new_string": new});
        let lines = json!([" fn total() {", format!("-{old}"), format!("+{new}"), " }"]);
        let patch =
            json!([{"oldStart": 1, "oldLines": 3, "newStart": 1, "newLines": 3, "lines": lines}]);
        let more = json!({"filePath": path, "structuredPatch": patch});
        calls(chat, "Edit", input, "Updated", more);
    }

    fn runs(chat: &mut Standing, command: &str, output: &str) {
        calls(chat, "Bash", json!({"command": command}), output, Value::Null);
    }

    fn ends(chat: &mut Standing) {
        chat.hears(
            &json!({"type": "result", "subtype": "success", "is_error": false, "result": ""}),
        );
    }

    /// A chat whose agent changed two files, one of them twice, and is done.
    fn worked(cx: &mut TestAppContext) -> Standing<'_> {
        cx.update(|cx| cx.set_reduce_motion(true));
        let mut chat = chat(cx);
        chat.cx.update(|_, cx| cx.bind_keys(super::super::bindings()));
        begins(&mut chat);
        edits(&mut chat, "src/cart.rs", "  1", "  2");
        edits(&mut chat, "src/cart.rs", "  2", "  3");
        edits(&mut chat, "src/mail.rs", "  a", "  b");
        ends(&mut chat);
        chat
    }

    fn click(chat: &mut Standing, what: &'static str) {
        let at = chat.cx.debug_bounds(what).unwrap_or_else(|| panic!("no {what}")).center();
        chat.cx.simulate_click(at, Modifiers::none());
        chat.cx.run_until_parked();
    }

    fn there(chat: &mut Standing, what: &'static str) -> bool {
        chat.cx.debug_bounds(what).is_some()
    }

    fn said(chat: &mut Standing) -> String {
        let last = |view: &mut ChatView| {
            view.chat().thread.entries().iter().rev().find_map(|entry| match &entry.kind {
                Kind::User { text, .. } => Some(text.clone()),
                _ => None,
            })
        };
        chat.with(|view, _, _| last(view)).unwrap_or_default()
    }

    /// WHEN the files at the end of a turn are clicked THEN its changes lie over the chat, each file
    /// once with what its edits come to; Esc goes back to the message field, and Ctrl+D opens and
    /// closes them too.
    #[gpui::test]
    fn the_changes_of_a_turn_open_from_its_end(cx: &mut TestAppContext) {
        let mut chat = worked(cx);
        // The pane cuts nothing off at its round corners: what fills the chat is round there.
        let round = |chat: &mut Standing| {
            let at = chat.cx.debug_bounds("chat").expect("the chat");
            let round = chat.with(|_, window, _| crate::ground::lower_corners(at, window));
            !round.is_empty() && round.iter().all(|r| *r > 0.0)
        };
        assert!(round(&mut chat), "the chat is square at the pane's corners");
        click(&mut chat, "chat-changes");
        assert!(there(&mut chat, "chat-review"));
        assert!(round(&mut chat), "its changes are");
        let shown = chat.with(|view, _, cx| view.turns.open.as_ref().unwrap().view.read(cx).told());
        assert_eq!(shown, ["src/cart.rs +1 -1", "src/mail.rs +1 -1"]);
        chat.keys("escape");
        assert!(!there(&mut chat, "chat-review"));
        let here = chat.with(|view, window, cx| view.composer.focus_handle(cx).is_focused(window));
        assert!(here, "the keys are the field's again");
        chat.keys("ctrl-d");
        assert!(there(&mut chat, "chat-review"));
        chat.keys("ctrl-d");
        assert!(!there(&mut chat, "chat-review"));
    }

    /// WHEN a note is written on a line and sent THEN it is the next message, with its line, and
    /// what stood in the message field stays there.
    #[gpui::test]
    fn notes_are_the_next_message(cx: &mut TestAppContext) {
        let mut chat = worked(cx);
        chat.cx.simulate_input("half a thought");
        click(&mut chat, "chat-changes");
        assert!(!there(&mut chat, "review-foot"), "there is nothing to send");
        // The added line of the first file.
        click(&mut chat, "review-gutter-0-3");
        assert!(there(&mut chat, "review-card"));
        chat.cx.simulate_input("no numbers here");
        chat.keys("secondary-enter");
        assert!(there(&mut chat, "review-note") && there(&mut chat, "review-foot"));
        chat.keys("secondary-enter");
        assert!(!there(&mut chat, "chat-review"));
        let text = said(&mut chat);
        assert!(text.starts_with("Notes on the changes in this folder:"), "{text}");
        assert!(text.contains("src/cart.rs:2\n>   3\nno numbers here"), "{text}");
        assert_eq!(chat.field(), "half a thought");
        assert!(!there(&mut chat, "chat-notes"), "it is sent");
    }

    /// WHEN notes are written with the keys alone THEN the next change is the one after the lines of
    /// the last note, in the next file too, and going to a file starts at its first change, to the
    /// last one with End.
    #[gpui::test]
    fn the_keys_go_on_from_the_last_note(cx: &mut TestAppContext) {
        let mut chat = worked(cx);
        chat.keys("ctrl-d f7 enter");
        chat.cx.simulate_input("one");
        chat.keys("secondary-enter f7 enter");
        chat.cx.simulate_input("two");
        chat.keys("secondary-enter alt-left f7 n");
        chat.cx.simulate_input("three");
        chat.keys("secondary-enter end f7 n");
        chat.cx.simulate_input("four");
        chat.keys("secondary-enter");
        let notes = chat.with(|view, _, cx| {
            let root = view.ground.folder.to_string_lossy().into_owned();
            let notes = all_notes(cx).of(&root);
            notes.map(|note| format!("{} {}", note.path, note.text)).collect::<Vec<_>>()
        });
        assert_eq!(
            notes,
            ["src/cart.rs one", "src/mail.rs two", "src/cart.rs three", "src/mail.rs four"]
        );
    }

    /// WHEN End goes to the end of a long file THEN the keys go on from the lines in view, not from
    /// where the file begins.
    #[gpui::test]
    fn the_keys_go_on_from_what_is_in_view(cx: &mut TestAppContext) {
        let mut chat = worked(cx);
        begins(&mut chat);
        let lines: Vec<String> = (1..=300).map(|n| format!("+line {n}")).collect();
        let patch =
            json!([{"oldStart": 1, "oldLines": 0, "newStart": 1, "newLines": 300, "lines": lines}]);
        let input = json!({"file_path": "src/long.rs", "old_string": "", "new_string": "line"});
        let more = json!({"filePath": "src/long.rs", "structuredPatch": patch});
        calls(&mut chat, "Edit", input, "Updated", more);
        ends(&mut chat);
        chat.keys("ctrl-d end down n");
        chat.cx.simulate_input("here");
        chat.keys("secondary-enter");
        let at = chat.with(|view, _, cx| {
            let root = view.ground.folder.to_string_lossy().into_owned();
            all_notes(cx).of(&root).next().map(|note| note.lines.first)
        });
        assert!(at.is_some_and(|at| at > 200), "{at:?}");
    }

    /// WHEN a question of the agent's comes while a note is written THEN nothing lies over it, and
    /// the note is kept and stands at the end of its turn.
    #[gpui::test]
    fn a_question_takes_no_note_away(cx: &mut TestAppContext) {
        let mut chat = worked(cx);
        begins(&mut chat);
        click(&mut chat, "chat-changes");
        click(&mut chat, "review-gutter-0-3");
        chat.cx.simulate_input("wait");
        chat.hears(&json!({"type": "control_request", "request_id": "q1", "request": {
            "subtype": "can_use_tool", "tool_name": "Bash", "tool_use_id": "t9",
            "input": {"command": "git push"}}}));
        assert!(!there(&mut chat, "chat-review"));
        assert!(there(&mut chat, "chat-notes"));
        let texts = chat.with(|view, _, cx| {
            let root = view.ground.folder.to_string_lossy().into_owned();
            all_notes(cx).of(&root).map(|note| note.text.clone()).collect::<Vec<_>>()
        });
        assert_eq!(texts, ["wait"]);
    }

    /// WHEN the agent starts anew while a note is written on a turn's changes THEN the note is kept and
    /// what is typed next goes into the message field.
    #[gpui::test]
    fn a_new_start_gives_the_keys_back(cx: &mut TestAppContext) {
        let mut chat = worked(cx);
        for writes in [false, true] {
            if writes {
                begins(&mut chat);
                edits(&mut chat, "src/cart.rs", "  3", "  4");
                ends(&mut chat);
            }
            chat.keys("ctrl-d");
            if writes {
                chat.keys("f7 n");
                chat.cx.simulate_input("wait");
            }
            chat.with(|view, _, cx| {
                view.meets(Box::new(trunkr_chat::claude::Claude::new(None, false)));
                view.changed(cx);
            });
            assert!(!there(&mut chat, "chat-review"));
            chat.cx.simulate_input("x");
        }
        assert_eq!(chat.field(), "xx");
        let notes = chat.with(|view, _, cx| {
            let root = view.ground.folder.to_string_lossy().into_owned();
            all_notes(cx).of(&root).map(|note| note.text.clone()).collect::<Vec<_>>()
        });
        assert_eq!(notes, ["wait"]);
    }

    /// WHEN files changed after the last test THEN the turn's end says so, and a click asks the
    /// agent to run it again; once it ran and passed, the end says that. A turn with a command
    /// nobody knows says nothing.
    #[gpui::test]
    fn an_old_test_is_run_again_with_a_click(cx: &mut TestAppContext) {
        let mut chat = worked(cx);
        assert!(!there(&mut chat, "chat-checked"), "no test ever ran");
        begins(&mut chat);
        edits(&mut chat, "src/cart.rs", "  3", "  4");
        runs(&mut chat, "cargo test cart", "test result: ok. 14 passed; 0 failed");
        edits(&mut chat, "src/cart.rs", "  4", "  5");
        assert!(!there(&mut chat, "chat-checked"), "it still works");
        ends(&mut chat);
        let verdicts = |chat: &mut Standing| {
            chat.with(|view, _, _| view.turns.checks.iter().map(|c| c.verdict).collect::<Vec<_>>())
        };
        assert_eq!(verdicts(&mut chat), [Verdict::Changed]);
        click(&mut chat, "chat-checked");
        let text = said(&mut chat);
        assert!(text.contains("Run it again: `cargo test cart`"), "{text}");
        runs(&mut chat, "cargo test cart", "test result: ok. 14 passed; 0 failed");
        ends(&mut chat);
        assert_eq!(verdicts(&mut chat), [Verdict::Tested]);
        begins(&mut chat);
        edits(&mut chat, "src/cart.rs", "  5", "  6");
        runs(&mut chat, "./tidy", "ok");
        ends(&mut chat);
        assert_eq!(verdicts(&mut chat), [Verdict::Tested], "nothing is certain about the last one");
    }
}
