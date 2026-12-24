//! The rules every dialog follows, from Electron's `confirm-dialog.ts` and `focus-trap.ts`: a
//! dismissal or the default button is never the destructive choice, Tab stays inside the dialog,
//! and with dialogs stacked only the top one acts.

use std::fmt;

/// How a dialog button looks, and whether choosing it destroys something.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChoiceKind {
    Normal,
    Primary,
    Danger,
}

/// What the safety rule needs to know about one button.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ChoiceSpec {
    pub kind: ChoiceKind,
    /// The choice runs a check that can refuse it (a prompt's OK).
    pub validates: bool,
}

/// A dialog wired so that a reflex (Esc, Enter, a click beside it) could destroy something or
/// leave no way out. A bug in our own code, never a user error.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UnsafeDialog {
    DismissMissing,
    FocusMissing,
    DismissDestructive,
    FocusDestructive,
    DismissValidates,
}

impl fmt::Display for UnsafeDialog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            UnsafeDialog::DismissMissing => "the dismiss value is not one of the choices",
            UnsafeDialog::FocusMissing => "the focus value is not one of the choices",
            UnsafeDialog::DismissDestructive => "a dismissal may not be the destructive choice",
            UnsafeDialog::FocusDestructive => {
                "the focused button may not be the destructive choice"
            }
            UnsafeDialog::DismissValidates => "a dismissal may not be refusable",
        })
    }
}

/// Electron's `assertSafeDefaults`: `dismiss` (Esc, backdrop, ✕) and `focus` (what Enter takes)
/// name existing buttons, neither is destructive, and the dismissal cannot be refused.
pub fn check_safe_defaults(
    choices: &[ChoiceSpec],
    dismiss: usize,
    focus: usize,
) -> Result<(), UnsafeDialog> {
    let d = choices.get(dismiss).ok_or(UnsafeDialog::DismissMissing)?;
    let f = choices.get(focus).ok_or(UnsafeDialog::FocusMissing)?;
    if d.kind == ChoiceKind::Danger {
        return Err(UnsafeDialog::DismissDestructive);
    }
    if f.kind == ChoiceKind::Danger {
        return Err(UnsafeDialog::FocusDestructive);
    }
    if d.validates {
        return Err(UnsafeDialog::DismissValidates);
    }
    Ok(())
}

/// Which button Enter takes: the focused one, else the dialog's default (`focus`).
pub fn enter_target(focused_choice: Option<usize>, focus: usize) -> usize {
    focused_choice.unwrap_or(focus)
}

/// What is asked before the user closes a tab that runs sessions (`requestCloseTab`): its title
/// and body; `None` when nothing runs there and it simply closes.
pub fn close_tab_question(title: &str, live: usize) -> Option<(String, String)> {
    let body = match live {
        0 => return None,
        1 => "This tab has a running session that will be terminated.".to_owned(),
        n => format!("This tab has {n} running sessions that will be terminated."),
    };
    Some((format!("Close \u{201c}{title}\u{201d}?"), body))
}

/// The body of "Quit Manifold?" (`onConfirmQuit`): the running sessions, and each open document
/// with unsaved changes (`unsaved`, their names); `None` with neither, and the window simply
/// closes.
pub fn quit_question(live: usize, unsaved: &[String]) -> Option<String> {
    let plural = if live == 1 { "" } else { "s" };
    let sessions =
        (live > 0).then(|| format!("{live} running session{plural} will be terminated."));
    let lines: Vec<String> =
        sessions.into_iter().chain(unsaved.iter().map(String::as_str).map(unsaved_line)).collect();
    (!lines.is_empty()).then(|| lines.join(" "))
}

/// What a quit says of an open file with unsaved changes (`path`): "Quit Manifold?" and
/// "Restart to update".
pub fn unsaved_line(path: &str) -> String {
    format!("Unsaved changes in \u{201c}{path}\u{201d} will be lost.")
}

#[cfg(test)]
mod tests {
    use super::{
        ChoiceKind, ChoiceSpec, UnsafeDialog, check_safe_defaults, close_tab_question,
        enter_target, quit_question,
    };

    fn spec(kind: ChoiceKind) -> ChoiceSpec {
        ChoiceSpec { kind, validates: false }
    }

    #[test]
    fn safe_defaults_like_electron() {
        let choices = [spec(ChoiceKind::Normal), spec(ChoiceKind::Danger)];
        assert_eq!(check_safe_defaults(&choices, 0, 0), Ok(()));
        assert_eq!(check_safe_defaults(&choices, 1, 0), Err(UnsafeDialog::DismissDestructive));
        assert_eq!(check_safe_defaults(&choices, 0, 1), Err(UnsafeDialog::FocusDestructive));
        assert_eq!(check_safe_defaults(&choices, 5, 0), Err(UnsafeDialog::DismissMissing));
        assert_eq!(check_safe_defaults(&choices, 0, 5), Err(UnsafeDialog::FocusMissing));
        let refusable = [ChoiceSpec { kind: ChoiceKind::Normal, validates: true }];
        assert_eq!(check_safe_defaults(&refusable, 0, 0), Err(UnsafeDialog::DismissValidates));
        // A validated OK button is fine as long as it is not the dismissal.
        let prompt =
            [spec(ChoiceKind::Normal), ChoiceSpec { kind: ChoiceKind::Primary, validates: true }];
        assert_eq!(check_safe_defaults(&prompt, 0, 1), Ok(()));
    }

    #[test]
    fn enter_takes_the_focused_button_else_the_default() {
        assert_eq!(enter_target(Some(2), 0), 2);
        assert_eq!(enter_target(None, 1), 1);
    }

    #[test]
    fn closing_asks_only_while_something_runs() {
        assert_eq!(close_tab_question("Web", 0), None);
        let (title, body) = close_tab_question("Web", 1).unwrap();
        assert_eq!(title, "Close \u{201c}Web\u{201d}?");
        assert_eq!(body, "This tab has a running session that will be terminated.");
        let (_, body) = close_tab_question("Web", 3).unwrap();
        assert_eq!(body, "This tab has 3 running sessions that will be terminated.");
        assert_eq!(quit_question(0, &[]), None);
        assert_eq!(quit_question(1, &[]).as_deref(), Some("1 running session will be terminated."));
        assert_eq!(
            quit_question(2, &[]).as_deref(),
            Some("2 running sessions will be terminated.")
        );
        // An unsaved file is asked about too, with or without a session running.
        let lost = "Unsaved changes in \u{201c}a.md\u{201d} will be lost.";
        let file = ["a.md".to_owned()];
        assert_eq!(quit_question(0, &file).as_deref(), Some(lost));
        let both = quit_question(1, &file).unwrap();
        assert_eq!(both, format!("1 running session will be terminated. {lost}"));
        // A file in Files and a note in Memory: each is named.
        let two = quit_question(0, &["a.md".to_owned(), "auth".to_owned()]).unwrap();
        assert_eq!(two, format!("{lost} Unsaved changes in \u{201c}auth\u{201d} will be lost."));
    }
}
