//! The rules every dialog follows: a dismissal or the default button is never the destructive
//! choice, Tab stays inside the dialog, and with dialogs stacked only the top one acts.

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

/// `dismiss` (Esc, backdrop, ✕) and `focus` (what Enter takes) name existing buttons, neither is
/// destructive, and the dismissal cannot be refused.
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

/// "2 agents and 1 terminal"; `None` for none.
pub fn what_runs(agents: usize, terminals: usize) -> Option<String> {
    let count = |n: usize, one: &str| match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {one}s")),
    };
    let all: Vec<String> =
        [count(agents, "agent"), count(terminals, "terminal")].into_iter().flatten().collect();
    (!all.is_empty()).then(|| all.join(" and "))
}

/// What "Close tab?" says of a tab that runs something: its whole name and what ends; `None` when
/// nothing runs there and it simply closes.
pub fn close_tab_question(title: &str, agents: usize, terminals: usize) -> Option<String> {
    let what = what_runs(agents, terminals)?;
    Some(format!("Closing \u{201c}{title}\u{201d} ends {what}."))
}

/// "2 terminals will end."; `None` for none.
pub fn ends(live: usize) -> Option<String> {
    let plural = if live == 1 { "" } else { "s" };
    (live > 0).then(|| format!("{live} terminal{plural} will end."))
}

/// The body of "Quit Trunkr?" (`onConfirmQuit`): how many panes end while something runs in them
/// (`live`), and each open document with unsaved changes (`unsaved`, their names); `None` with
/// neither, and the window simply closes.
pub fn quit_question(live: usize, unsaved: &[String]) -> Option<String> {
    let lines: Vec<String> = ends(live)
        .into_iter()
        .chain(unsaved.iter().map(String::as_str).map(unsaved_line))
        .collect();
    (!lines.is_empty()).then(|| lines.join(" "))
}

/// What a quit says of an open file with unsaved changes (`path`): "Quit Trunkr?" and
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
    fn the_defaults_are_safe() {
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
        assert_eq!(close_tab_question("Web", 0, 0), None);
        let asked = |agents, terminals| close_tab_question("Web", agents, terminals).unwrap();
        assert_eq!(asked(1, 0), "Closing \u{201c}Web\u{201d} ends 1 agent.");
        assert_eq!(asked(0, 3), "Closing \u{201c}Web\u{201d} ends 3 terminals.");
        assert_eq!(asked(2, 1), "Closing \u{201c}Web\u{201d} ends 2 agents and 1 terminal.");
        assert_eq!(quit_question(0, &[]), None);
        assert_eq!(quit_question(1, &[]).as_deref(), Some("1 terminal will end."));
        assert_eq!(quit_question(2, &[]).as_deref(), Some("2 terminals will end."));
        // An unsaved file is asked about too, with or without something running.
        let lost = "Unsaved changes in \u{201c}a.md\u{201d} will be lost.";
        let file = ["a.md".to_owned()];
        assert_eq!(quit_question(0, &file).as_deref(), Some(lost));
        let both = quit_question(1, &file).unwrap();
        assert_eq!(both, format!("1 terminal will end. {lost}"));
        // A file in Files and a note in Memory: each is named.
        let two = quit_question(0, &["a.md".to_owned(), "auth".to_owned()]).unwrap();
        assert_eq!(two, format!("{lost} Unsaved changes in \u{201c}auth\u{201d} will be lost."));
    }
}
