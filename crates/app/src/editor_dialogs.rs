//! What the Files editor and the SFTP editor share: why a file did not open, and the two questions
//! over a file being edited (unsaved changes, a newer version on disk), so a wording or behaviour
//! fix lands in both.

use gpui::{App, Window};
use manifold_core::workspace_files::Unreadable;
use manifold_ui::{Choice, ChoiceKind, DialogOptions, confirm, open_dialog};

/// Why a file did not open (`readErrorMessage`).
pub fn unreadable(why: Unreadable) -> &'static str {
    match why {
        Unreadable::Binary => "Binary file: not opened",
        // Opening it would turn every byte that is not UTF-8 into U+FFFD, and the next save
        // would write those back for real (#504).
        Unreadable::Encoding => "Not UTF-8: not opened",
        Unreadable::TooLarge => "File too large to open",
        Unreadable::Missing => "File not found",
        Unreadable::Error => "Couldn’t open the file",
    }
}

/// What the conflict dialog offers (`conflictChoices`).
#[derive(Clone, Copy)]
pub enum Conflict {
    Reload,
    Cancel,
    Overwrite,
}

/// The file `name` changed on disk since it was opened (`conflictDialog`): Cancel is the default,
/// so Esc, Enter and the backdrop leave both copies as they are.
pub fn ask_conflict(
    name: &str,
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(Conflict, &mut Window, &mut App) + 'static,
) {
    let mut opts = DialogOptions::new(
        "File changed on disk",
        vec![
            Choice::new("Reload", ChoiceKind::Normal, Conflict::Reload),
            Choice::new("Cancel", ChoiceKind::Normal, Conflict::Cancel),
            Choice::new("Overwrite", ChoiceKind::Danger, Conflict::Overwrite),
        ],
    );
    opts.body = Some(format!("“{name}” changed on disk since you opened it.").into());
    opts.dismiss = 1;
    opts.focus = 1;
    opts.width = 460.0;
    open_dialog(window, cx, opts, then);
}

/// [`ask_discard`] for several files at once (#996): one is named, more are counted.
pub fn ask_discard_all(
    names: &[String],
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    if let [one] = names {
        return ask_discard(one, window, cx, then);
    }
    let body = format!("{} files have changes you haven’t saved.", names.len());
    let title = "Discard unsaved changes?";
    confirm(window, cx, title, body, "Discard", "Keep editing", move |yes, window, cx| {
        if yes {
            then(window, cx);
        }
    });
}

/// "Discard unsaved changes?" (`confirmDiscard`); `then` runs on Discard.
pub fn ask_discard(
    name: &str,
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    let title = "Discard unsaved changes?";
    let body = format!("“{name}” has changes you haven’t saved.");
    confirm(window, cx, title, body, "Discard", "Keep editing", move |yes, window, cx| {
        if yes {
            then(window, cx);
        }
    });
}
