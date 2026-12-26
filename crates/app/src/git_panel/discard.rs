//! Discarding changes: the question that says what goes, and the two ways back, Undo on the message
//! and "Discarded files" in the menu. git's side of it, which keeps every file, is
//! [`trunkr_git::discard`].

use std::ops::Range;

use gpui::{Context, Render, SharedString, UniformListScrollHandle, Window, div, prelude::*, px};
use trunkr_core::chrome::tokens;
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::home::age;
use trunkr_core::sftp::visible_name;
use trunkr_git::changes::{Entry, EntryKind, say_left};
use trunkr_git::discard::{Discarded, Kept, Undone};
use trunkr_git::service::{Disk, NOT_ON_A_SERVER, RepoAt};
use trunkr_ui::{
    Choice, ChoiceKind, DialogOptions, MenuItem, UniformScroll, chrome, cut_text, flash,
    flash_refused, hsla, open_dialog,
};

use super::changes::{Group, Later, NO_NAME, letter_mark, split};
use super::{GitPanel, Job, Shows};
use crate::workspace::{Message, git_on, say};

/// The list in the question.
const ROW: f32 = 24.0;
const ROWS: usize = 8;

/// Why the changes of a row cannot be discarded. A conflict has two versions, and neither is the one
/// before.
pub(super) fn why_not_discard(entry: &Entry, at: &RepoAt) -> Option<&'static str> {
    match entry.kind {
        _ if at.disk != Disk::Here => Some(NOT_ON_A_SERVER),
        _ if !entry.has_valid_name() => Some(NO_NAME),
        _ if entry.conflict.is_some() => Some("Resolve the conflict first"),
        EntryKind::Folder => Some("A whole folder is not discarded here"),
        EntryKind::Submodule => Some("This is a repository of its own"),
        EntryKind::File => None,
    }
}

const WHOLE: &str = "The whole file is deleted. You can bring it back for 7 days.";
const GONE: &str = "The file comes back. You can undo this for 7 days.";
const UNDO: &str = "You can undo this for 7 days.";

/// A path's last part, as it is shown.
fn name(path: &str) -> String {
    visible_name(split(path).0)
}

fn files(n: usize) -> String {
    if n == 1 { "1 file".into() } else { format!("{n} files") }
}

/// The question before `rows` are discarded: its title, and what goes and what comes back. `stay`:
/// rows of the list that cannot be discarded.
fn question(rows: &[Entry], stay: &[Entry], agent: bool) -> (String, String) {
    let (title, goes) = match rows {
        [one] => {
            let name = name(&one.path);
            let (title, goes) = match one.tree {
                '?' | 'A' | 'C' => (format!("Discard the new file {name}?"), WHOLE.to_owned()),
                'D' => (format!("Discard the deletion of {name}?"), GONE.to_owned()),
                'R' => {
                    let old = one.from.as_deref().map(self::name).unwrap_or_default();
                    let goes = format!("The file is called {old} again. {UNDO}");
                    (format!("Discard the new name of {name}?"), goes)
                }
                _ => {
                    let to = if one.is_staged() { "what is staged" } else { "the last commit" };
                    let back = "You can bring your changes back for 7 days.";
                    let goes = format!("The file goes back to {to}. {back}");
                    (format!("Discard changes in {name}?"), goes)
                }
            };
            (title, goes)
        }
        rows => {
            let count =
                |letters: &str| rows.iter().filter(|row| letters.contains(row.tree)).count();
            let (new, deleted, renamed) = (count("?AC"), count("D"), count("R"));
            let changed = rows.len() - new - deleted - renamed;
            let edited = || rows.iter().filter(|row| !"?ACDR".contains(row.tree));
            let to = match (edited().any(Entry::is_staged), edited().all(Entry::is_staged)) {
                (false, _) => "the last commit",
                (true, true) => "what is staged",
                (true, false) => "what is staged or committed",
            };
            let say = |n: usize, one: &str, more: &str| match n {
                0 => None,
                1 => Some(format!("1 {one}")),
                n => Some(format!("{n} {more}")),
            };
            let goes = [
                say(
                    changed,
                    &format!("changed file goes back to {to}"),
                    &format!("changed files go back to {to}"),
                ),
                say(new, "new file is deleted", "new files are deleted"),
                say(deleted, "deleted file comes back", "deleted files come back"),
                say(renamed, "file gets its old name back", "files get their old names back"),
            ];
            let goes = goes.into_iter().flatten().collect::<Vec<_>>().join(", ");
            let title = format!("Discard {}?", files(rows.len()));
            (title, format!("{goes}. You can bring them back for 7 days."))
        }
    };
    let stay = match stay {
        [] => None,
        [one] => Some(format!("{} stays as it is.", visible_name(&one.path))),
        more => Some(format!("{} others stay as they are.", more.len())),
    };
    let agent = agent.then(|| "An agent is working here.".to_owned());
    let body = [Some(goes), stay, agent];
    (title, body.into_iter().flatten().collect::<Vec<_>>().join(" "))
}

/// What the message with Undo says.
fn done_title(rows: &[Entry], done: &Discarded) -> String {
    let mut gone = rows.iter().filter(|row| !done.left.iter().any(|left| left.path == row.path));
    match (gone.next(), gone.count()) {
        (Some(one), 0) if one.tree == 'M' => format!("Discarded changes in {}", name(&one.path)),
        (Some(one), 0) => format!("Discarded {}", name(&one.path)),
        (_, more) => format!("Discarded {}", files(more + 1)),
    }
}

/// What came back. `Err`: the title and the line for what did not, because somebody wrote there since.
fn undone_line(first: &str, undone: &Undone) -> Result<String, (String, String)> {
    let back = match undone.files {
        0 => None,
        1 if undone.left.is_empty() => Some(format!("Brought back {}", name(first))),
        n => Some(format!("Brought back {}", files(n))),
    };
    let Some(said) = say_left(&undone.left) else {
        return Ok(back.unwrap_or_else(|| "It is back already".into()));
    };
    let kept = if undone.left.len() == 1 { "Its copy is kept" } else { "Their copies are kept" };
    Err((back.unwrap_or_else(|| "Not brought back".into()), format!("{said}. {kept}")))
}

/// A discard's row in "Discarded files".
fn kept_label(kept: &Kept) -> String {
    match kept.files {
        1 => name(&kept.first),
        n => format!("{} and {} more", name(&kept.first), n - 1),
    }
}

impl GitPanel {
    /// Asks, and then discards what `rows` say on screen.
    pub(super) fn ask_discard(
        &mut self,
        rows: Vec<Entry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.open().map(|open| open.at.clone()) else { return };
        let why = rows.iter().find_map(|row| why_not_discard(row, &at));
        let (rows, stay): (Vec<_>, Vec<_>) =
            rows.into_iter().partition(|row| why_not_discard(row, &at).is_none());
        if rows.is_empty() {
            return flash_refused(window, cx, why.unwrap_or("There is nothing to discard"));
        }
        let (title, body) = question(&rows, &stay, self.agent_works(&at, cx));
        let choices = vec![
            Choice::new("Cancel", ChoiceKind::Normal, false),
            Choice::new("Discard", ChoiceKind::Danger, true),
        ];
        let mut ask = DialogOptions::new(title, choices);
        ask.body = Some(body.into());
        if rows.len() > 1 {
            let rows = rows.clone();
            ask.content = Some(cx.new(|_| Goes { rows, list: Default::default() }).into());
        }
        let this = cx.weak_entity();
        open_dialog(window, cx, ask, move |yes, window, cx| {
            if yes {
                let _ = this.update(cx, |this, cx| {
                    this.start(at, Later::Discard(rows), window, cx);
                });
            }
        });
    }

    pub(super) fn run_discard(
        &mut self,
        at: RepoAt,
        rows: Vec<Entry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = rows.clone();
        let work = move |git: &trunkr_git::service::Git, at: &RepoAt| git.discard(at, &shown);
        let back = at.clone();
        let job = Job::new(Shows::Line, "Discarding\u{2026}");
        self.run(at, job, window, cx, work, move |this, done, here, window, cx| {
            let done = match done {
                Ok(done) => done,
                Err(why) => return this.failed("Discard", why, here, window, cx),
            };
            let (panel, id) = (cx.weak_entity(), done.id.clone());
            let first = rows.first().map(|row| row.path.clone()).unwrap_or_default();
            let undo = Message::news(done_title(&rows, &done), "Kept for 7 days").action(
                "Undo",
                move |_, window, cx| {
                    let undo = Later::Undo { id: id.clone(), first: first.clone() };
                    let _ = panel.update(cx, |this, cx| this.start(back.clone(), undo, window, cx));
                },
            );
            say(window, cx, undo);
            if let Some(why) = say_left(&done.left) {
                this.failed("Discard", why, here, window, cx);
            }
        });
    }

    /// Brings back what the discard `id` took, whose first file was `first`.
    pub(super) fn run_undo(
        &mut self,
        at: RepoAt,
        id: String,
        first: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let work = move |git: &trunkr_git::service::Git, at: &RepoAt| git.undo_discard(at, &id);
        let job = Job::new(Shows::Line, "Bringing back\u{2026}");
        self.run(at, job, window, cx, work, move |this, done, here, window, cx| {
            let undone = match done {
                Ok(undone) => undone,
                Err(why) => return this.failed("Undo", why, here, window, cx),
            };
            match undone_line(&first, &undone) {
                Ok(line) => flash(window, cx, line),
                Err((title, line)) => {
                    let folder = undone.folder;
                    let show = Message::failed(title, line)
                        .action("Show folder", move |_, _, cx| cx.open_with_system(&folder));
                    say(window, cx, show);
                }
            }
        });
    }

    /// "Discarded files": what can still be brought back here, the last one first. None on a server,
    /// where nothing can be discarded.
    pub(super) fn discarded_menu(&self, cx: &mut Context<Self>) -> Option<MenuItem> {
        let at = self.open()?.at.clone();
        if at.disk != Disk::Here {
            return None;
        }
        let this = cx.weak_entity();
        Some(MenuItem::submenu_lazy("Discarded files", move |menu, window, cx| {
            let (git, on) = (git_on(&at.disk, cx), at.clone());
            let kept = cx.background_executor().spawn(async move { git.discarded(&on) });
            let (this, at) = (this.clone(), at.clone());
            window
                .spawn(cx, async move |cx| {
                    let kept = kept.await;
                    let _ = cx.update(|window, cx| {
                        let rows =
                            kept.into_iter().map(|kept| kept_row(kept, &at, &this)).collect();
                        menu.ready(or_none(rows), window, cx);
                    });
                })
                .detach();
        }))
    }
}

fn kept_row(kept: Kept, at: &RepoAt, this: &gpui::WeakEntity<GitPanel>) -> MenuItem {
    let when = age(kept.at_ms, epoch_now_ms()).unwrap_or_default();
    let (this, at, label) = (this.clone(), at.clone(), kept_label(&kept));
    MenuItem::item(label, move |window, cx| {
        let undo = Later::Undo { id: kept.id.clone(), first: kept.first.clone() };
        let _ = this.update(cx, |this, cx| this.start(at.clone(), undo, window, cx));
    })
    .right(when)
}

/// The rows under what a click on one does, or that there is none.
fn or_none(rows: Vec<MenuItem>) -> Vec<MenuItem> {
    if rows.is_empty() {
        return vec![MenuItem::item("None in the last 7 days", |_, _| {}).disabled()];
    }
    std::iter::once(MenuItem::Caption("Bring back".into())).chain(rows).collect()
}

/// The files the question is about.
struct Goes {
    rows: Vec<Entry>,
    list: UniformListScrollHandle,
}

impl Render for Goes {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = cx.processor(|this, range: Range<usize>, _, cx| {
            let t = *chrome(cx);
            let row = |at: usize| {
                let entry = &this.rows[at];
                let path = cut_text(("discard-file", at), visible_name(&entry.path));
                let mark = SharedString::from(format!("discard-letter-{at}"));
                div()
                    .flex()
                    .items_center()
                    .gap(px(tokens::SPACE_SM))
                    .h(px(ROW))
                    .w_full()
                    .child(letter_mark(mark, entry, Group::Changes, &t))
                    .child(path.flex_1().text_ellipsis_start())
                    .into_any_element()
            };
            range.map(row).collect()
        });
        let height = self.rows.len().min(ROWS) as f32 * ROW;
        div()
            .h(px(height))
            .mb(px(tokens::SPACE_LG))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(chrome(cx).text))
            .child(UniformScroll::new("discard-files", &self.list, self.rows.len(), rows))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use trunkr_git::changes::{Left, parse};

    fn entries(records: &[&str]) -> Vec<Entry> {
        parse(&records.iter().map(|record| format!("{record}\0")).collect::<String>()).entries
    }

    fn changed(xy: &str, path: &str) -> String {
        format!("1 {xy} N... 100644 100644 100644 aaa bbb {path}")
    }

    #[test]
    fn the_question_says_what_goes() {
        let one = |record: &str| question(&entries(&[record]), &[], false);
        let said = |title: &str, body: &str| (title.to_owned(), body.to_owned());
        let changes = "You can bring your changes back for 7 days.";
        let committed = format!("The file goes back to the last commit. {changes}");
        assert_eq!(
            one(&changed(".M", "src/app.rs")),
            said("Discard changes in app.rs?", &committed)
        );
        let staged = format!("The file goes back to what is staged. {changes}");
        assert_eq!(one(&changed("MM", "src/app.rs")), said("Discard changes in app.rs?", &staged));
        assert_eq!(one("? a.md"), said("Discard the new file a.md?", WHOLE));
        assert_eq!(one(&changed(".D", "b.rs")), said("Discard the deletion of b.rs?", GONE));

        let many = [&*changed(".M", "a"), &changed("MM", "b"), &changed(".D", "c"), "? d", "? e"];
        let (title, body) = question(&entries(&many), &entries(&["? kit/"]), true);
        assert_eq!(title, "Discard 5 files?");
        assert_eq!(
            body,
            "2 changed files go back to what is staged or committed, 2 new files are deleted, \
             1 deleted file comes back. You can bring them back for 7 days. kit/ stays as it is. \
             An agent is working here."
        );
    }

    #[test]
    fn a_folder_and_a_conflict_are_not_discarded() {
        let conflict = "u UU N... 100644 100644 100644 100644 a b c both.rs";
        let all = entries(&["? docs/", conflict, "? new.md", &changed(".M", "a")]);
        let can = |disk: Disk| -> Vec<&str> {
            let git = || PathBuf::from("/app/.git");
            let at = RepoAt { root: "/app".into(), git_dir: git(), common_dir: git(), disk };
            let can = all.iter().filter(|entry| why_not_discard(entry, &at).is_none());
            can.map(|entry| &*entry.path).collect()
        };
        assert_eq!(can(Disk::Here), ["new.md", "a"]);
        assert!(can(Disk::Server("p1".into())).is_empty(), "its copies are kept on this disk");
    }

    #[test]
    fn a_message_says_what_went_and_what_came_back() {
        let left = |path: &str, why: &str| Left { path: path.into(), why: why.into() };
        let rows = entries(&[&changed(".M", "src/a.rs"), "? b.md"]);
        let done = |left| Discarded { id: "1".into(), files: 1, left };
        assert_eq!(done_title(&rows, &done(vec![])), "Discarded 2 files");
        let one = done(vec![left("b.md", "changed meanwhile")]);
        assert_eq!(done_title(&rows, &one), "Discarded changes in a.rs");
        let one = done(vec![left("src/a.rs", "changed meanwhile")]);
        assert_eq!(done_title(&rows, &one), "Discarded b.md");

        let undone = |files, left| Undone { files, left, folder: PathBuf::new() };
        assert_eq!(undone_line("src/a.rs", &undone(1, vec![])), Ok("Brought back a.rs".into()));
        assert_eq!(undone_line("src/a.rs", &undone(7, vec![])), Ok("Brought back 7 files".into()));
        let since = vec![left("src/a.rs", "changed since")];
        let line = "a.rs: changed since. Its copy is kept".to_owned();
        let none = undone_line("src/a.rs", &undone(0, since.clone()));
        assert_eq!(none, Err(("Not brought back".into(), line.clone())));
        let some = undone_line("src/a.rs", &undone(1, since));
        assert_eq!(some, Err(("Brought back 1 file".into(), line)));
    }
}
