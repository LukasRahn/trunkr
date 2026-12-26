//! What the Files editor and the SFTP editor share: why a file did not open, and the two questions
//! over a file being edited (unsaved changes, a newer version on disk), so a wording or behaviour
//! fix lands in both.

use gpui::{App, Window};
use trunkr_core::workspace_files::Unreadable;
use trunkr_ui::{Choice, ChoiceKind, DialogOptions, confirm, open_dialog};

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
    ask_over(name, false, window, cx, then);
}

/// [`ask_conflict`]. `cut_off`: the user's own last save broke off, so the text in the editor may be
/// the only whole one, and nothing is loaded over it.
pub fn ask_over(
    name: &str,
    cut_off: bool,
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(Conflict, &mut Window, &mut App) + 'static,
) {
    let mut choices = vec![
        Choice::new("Reload", ChoiceKind::Normal, Conflict::Reload),
        Choice::new("Cancel", ChoiceKind::Normal, Conflict::Cancel),
        Choice::new("Overwrite", ChoiceKind::Danger, Conflict::Overwrite),
    ];
    let (title, body) = if cut_off {
        choices.remove(0);
        ("Your last save was cut off", format!("“{name}” has other text on the server now."))
    } else {
        ("File changed on disk", format!("“{name}” changed on disk since you opened it."))
    };
    let cancel = choices.len() - 2;
    let mut opts = DialogOptions::new(title, choices);
    opts.body = Some(body.into());
    opts.dismiss = cancel;
    opts.focus = cancel;
    opts.width = 500.0;
    open_dialog(window, cx, opts, then);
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
