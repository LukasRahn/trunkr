//! What every text open in the app shares (a file of Files, one of the SFTP browser, a memory note):
//! why a file did not open, and the two questions over one being edited (unsaved changes, a newer
//! version on disk), so a wording or behaviour fix lands in all.

use gpui::{App, Entity, Window};
use trunkr_core::file_stamp::FileStamp;
use trunkr_core::text_eol::Eol;
use trunkr_core::workspace_files::{FileText, Unreadable};
use trunkr_ui::{Choice, ChoiceKind, DialogOptions, TextInput, Within, open_dialog};

/// Why a file did not open (`readErrorMessage`).
pub fn unreadable(why: Unreadable) -> &'static str {
    match why {
        Unreadable::Binary => "Binary file: not opened",
        // Opening it would turn every byte that is not UTF-8 into U+FFFD, and the next save
        // would write those back for real (#504).
        Unreadable::Encoding => "Not UTF-8: not opened",
        Unreadable::TooLarge => "File too large to open",
        Unreadable::Missing => "File not found",
        Unreadable::Error => "Could not open the file",
    }
}

/// Under the head of a text from the last run (`workspace::unsaved`) whose file is another one now.
pub const CHANGED_SINCE: &str = "The file changed since. Save asks first";
pub const GONE_SINCE: &str = "The file is gone. Save makes it again";

/// The file of such a text where there is none any more: empty, with its line breaks.
pub fn gone(eol: Eol) -> FileText {
    FileText { content: String::new(), eol, mixed_eol: false, stamp: FileStamp::Absent }
}

/// What the conflict dialog offers (`conflictChoices`).
#[derive(Clone, Copy)]
pub enum Conflict {
    Reload,
    Cancel,
    Overwrite,
}

/// The file `name` changed on disk since it was opened (`conflictDialog`): Cancel is the default,
/// so Esc, Enter and the backdrop leave both copies as they are. It stands `within` the document.
pub fn ask_conflict(
    name: &str,
    within: Option<Within>,
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(Conflict, &mut Window, &mut App) + 'static,
) {
    ask_over(name, false, within, window, cx, then);
}

/// [`ask_conflict`]. `cut_off`: the user's own last save broke off, so the text in the editor may be
/// the only whole one, and nothing is loaded over it.
pub fn ask_over(
    name: &str,
    cut_off: bool,
    within: Option<Within>,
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
    opts.within = within;
    open_dialog(window, cx, opts, then);
}

/// What happens to the unsaved changes of a text that is about to go from the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leave {
    Save,
    DontSave,
    /// The text stays open, and what was to follow does not happen.
    Stay,
}

/// The text `name` has unsaved changes and is about to go. Save is the main answer, and Ctrl+S is
/// too; Esc and a click beside the question stay. `follows`: it only follows on something else, a
/// change of tab say, so the user may be typing elsewhere: it waits for a pause, and Enter and Space
/// stay. It stands `within` the text while that is on screen.
pub fn ask_save(
    name: &str,
    follows: bool,
    within: Option<Within>,
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(Leave, &mut Window, &mut App) + 'static,
) {
    let choices = vec![
        Choice::new("Don’t save", ChoiceKind::Normal, Leave::DontSave),
        Choice::new("Cancel", ChoiceKind::Normal, Leave::Stay),
        Choice::new("Save", ChoiceKind::Primary, Leave::Save),
    ];
    let mut opts = DialogOptions::new(format!("Save changes to “{name}”?"), choices);
    opts.dismiss = 1;
    opts.focus = 2;
    opts.guarded = follows;
    opts.save = Some(2);
    opts.within = within;
    open_dialog(window, cx, opts, then);
}

/// Esc in a text that is being written: what is marked in it is no longer. False where nothing is,
/// and Esc leads out of the text.
pub fn unmark(text: &Entity<TextInput>, cx: &mut App) -> bool {
    let marked = text.read(cx).selection();
    if !marked.is_empty() {
        text.update(cx, |text, cx| text.select(marked.end..marked.end, cx));
    }
    !marked.is_empty()
}
