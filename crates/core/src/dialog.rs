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

/// What runs in some panes: agents, and terminals without one.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Running {
    pub agents: usize,
    pub terminals: usize,
}

impl Running {
    pub fn count(self) -> usize {
        self.agents + self.terminals
    }

    /// Of these what is not among `others`.
    pub fn without(self, others: Running) -> Running {
        Running {
            agents: self.agents.saturating_sub(others.agents),
            terminals: self.terminals.saturating_sub(others.terminals),
        }
    }

    /// "2 agents and 1 terminal"; `None` for none.
    pub fn said(self) -> Option<String> {
        let count = |n: usize, one: &str| match n {
            0 => None,
            1 => Some(format!("1 {one}")),
            n => Some(format!("{n} {one}s")),
        };
        let all = [count(self.agents, "agent"), count(self.terminals, "terminal")];
        let all: Vec<String> = all.into_iter().flatten().collect();
        (!all.is_empty()).then(|| all.join(" and "))
    }
}

impl std::ops::Add for Running {
    type Output = Running;

    fn add(self, more: Running) -> Running {
        Running { agents: self.agents + more.agents, terminals: self.terminals + more.terminals }
    }
}

/// What closing a tab or a pane ends that does not come back with it.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Ends {
    /// Agents at work.
    pub working: usize,
    /// Agents that wait for the user.
    pub waiting: usize,
    /// Agents at rest whose conversation would not come back.
    pub open: usize,
    /// Prompts typed at an agent at rest and not sent.
    pub unsent: usize,
    /// Programs in a shell.
    pub commands: usize,
    /// Connections to a server.
    pub servers: usize,
    /// Terminals nobody can look into (WSL's).
    pub unknown: usize,
}

impl Ends {
    /// One short sentence for each; `None` when nothing is lost.
    pub fn said(self) -> Option<String> {
        let each = |n: usize, one: &str, many: &str| match n {
            0 => None,
            1 => Some(one.to_owned()),
            n => Some(format!("{n} {many}")),
        };
        let lines = [
            each(
                self.working,
                "An agent in it is still working.",
                "agents in it are still working.",
            ),
            each(self.waiting, "An agent in it waits for you.", "agents in it wait for you."),
            each(self.open, "An agent in it is still open.", "agents in it are still open."),
            each(
                self.unsent,
                "A prompt you typed there was not sent.",
                "prompts you typed there were not sent.",
            ),
            each(
                self.commands,
                "A command in it is still running.",
                "commands in it are still running.",
            ),
            each(self.servers, "Its connection to the server ends.", "connections to servers end."),
            (self.unknown > 0).then(|| "What still runs in it ends.".to_owned()),
        ];
        let lines: Vec<String> = lines.into_iter().flatten().collect();
        (!lines.is_empty()).then(|| lines.join(" "))
    }
}

/// What is asked before the user closes something.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloseQuestion {
    pub title: String,
    /// What is lost, under its whole name unless the question stands in what closes.
    pub body: Option<String>,
    /// Something is lost: the yes is red, and Enter is the no.
    pub loses: bool,
}

/// What is asked before the user closes `what` ("tab", "pane"), which `ends` this. `name` is what it
/// is called, where the question does not stand in the pane itself.
pub fn close_question(what: &str, name: Option<&str>, ends: Ends) -> CloseQuestion {
    let title = match name {
        Some(_) => format!("Close {what}?"),
        None => format!("Close this {what}?"),
    };
    // Several come as [`names_of`] quotes them.
    let several = name.is_some_and(|name| name.starts_with('\u{201c}'));
    let quoted = |name: &str| match several {
        true => name.to_owned(),
        false => format!("\u{201c}{name}\u{201d}"),
    };
    let of_all = |said: String| match several {
        true => said.replace(" in it ", " in them ").replace("Its connection", "A connection"),
        false => said,
    };
    let (name, lost) = (name.map(quoted), ends.said().map(of_all));
    let loses = lost.is_some();
    let lines: Vec<String> = name.into_iter().chain(lost).collect();
    CloseQuestion { title, body: (!lines.is_empty()).then(|| lines.join("\n")), loses }
}

/// What several tabs are called in one line: the first three, and how many more.
pub fn names_of<T: AsRef<str>>(names: &[T]) -> String {
    let quoted = |name: &T| format!("\u{201c}{}\u{201d}", name.as_ref());
    let shown = if names.len() == 4 { 4 } else { names.len().min(3) };
    let mut said: Vec<String> = names[..shown].iter().map(quoted).collect();
    if names.len() > shown {
        said.push(format!("{} more", names.len() - shown));
    }
    match said.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => said.concat(),
    }
}

/// The same shorter, for a message: the first one and how many more.
pub fn first_of<T: AsRef<str>>(names: &[T]) -> String {
    match names {
        [] => String::new(),
        [one] => one.as_ref().to_owned(),
        [one, two] => format!("{} and {}", one.as_ref(), two.as_ref()),
        [first, rest @ ..] => format!("{} and {} more", first.as_ref(), rest.len()),
    }
}

/// The body of "Quit Trunkr?" (`onConfirmQuit`): the agents and terminals that end (`live`), and
/// each open document with unsaved changes (`unsaved`, their names); `None` with neither, and the
/// window simply closes.
pub fn quit_question(live: Running, unsaved: &[String]) -> Option<String> {
    quit_question_with(live, 0, unsaved)
}

/// [`quit_question`] where `going_on` of the agents that end are at work and go on by themselves
/// after the next start.
pub fn quit_question_with(live: Running, going_on: usize, unsaved: &[String]) -> Option<String> {
    let ends = live.said().map(|what| format!("{what} will end."));
    let all = going_on == live.agents && live.terminals == 0;
    let on = match going_on.min(live.agents) {
        0 => None,
        1 if all => Some("It goes on with the next start.".to_owned()),
        _ if all => Some("They go on with the next start.".to_owned()),
        1 => Some("The agent at work goes on with the next start.".to_owned()),
        n => Some(format!("The {n} agents at work go on with the next start.")),
    };
    let ends = ends.into_iter().chain(on);
    let lines: Vec<String> =
        ends.chain(unsaved.iter().map(String::as_str).map(unsaved_line)).collect();
    (!lines.is_empty()).then(|| lines.join(" "))
}

/// What a quit says of an open file with unsaved changes (`path`): "Quit Trunkr?" and
/// "Restart & update?".
pub fn unsaved_line(path: &str) -> String {
    format!("Unsaved changes in \u{201c}{path}\u{201d} will be lost.")
}

#[cfg(test)]
mod tests {
    use super::{
        ChoiceKind, ChoiceSpec, Ends, Running, UnsafeDialog, check_safe_defaults, close_question,
        enter_target, first_of, names_of, quit_question, quit_question_with,
    };

    fn spec(kind: ChoiceKind) -> ChoiceSpec {
        ChoiceSpec { kind, validates: false }
    }

    #[test]
    fn several_tabs_are_named_in_one_line() {
        assert_eq!(names_of(&["a", "b"]), "\u{201c}a\u{201d} and \u{201c}b\u{201d}");
        let four = names_of(&["a", "b", "c", "d"]);
        assert!(four.ends_with("and \u{201c}d\u{201d}"), "{four}");
        let many = names_of(&["a", "b", "c", "d", "e"]);
        assert!(many.ends_with("\u{201c}c\u{201d} and 2 more"), "{many}");
        let asked = close_question("5 tabs", Some(&many), Ends::default());
        assert_eq!((asked.title.as_str(), asked.body), ("Close 5 tabs?", Some(many)));
        assert_eq!(first_of(&["a", "b", "c"]), "a and 2 more");
        assert_eq!((first_of(&["a", "b"]), first_of(&["a"])), ("a and b".into(), "a".into()));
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
    fn closing_always_asks_and_says_what_is_lost() {
        let asked = |name, ends| {
            let q = close_question(if name == Some("Web") { "tab" } else { "pane" }, name, ends);
            (q.title, q.body, q.loses)
        };
        let of = |title: &str, body: &str, loses| (title.to_owned(), Some(body.to_owned()), loses);
        let nothing = Ends::default();
        // In the pane itself: which one it is shows.
        assert_eq!(asked(None, nothing), ("Close this pane?".to_owned(), None, false));
        assert_eq!(asked(Some("Web"), nothing), of("Close tab?", "\u{201c}Web\u{201d}", false));
        let one = Ends { working: 1, ..nothing };
        let works = "An agent in it is still working.";
        assert_eq!(asked(None, one), of("Close this pane?", works, true));
        let body = format!("\u{201c}Web\u{201d}\n{works}");
        assert_eq!(asked(Some("Web"), one), of("Close tab?", &body, true));
        // Several tabs at once.
        let names = names_of(&["Web", "Api"]);
        let question = close_question("2 tabs", Some(&names), Ends { commands: 2, ..one });
        let runs = "An agent in them is still working. 2 commands in them are still running.";
        assert_eq!(question.title, "Close 2 tabs?");
        assert_eq!(question.body, Some(format!("{names}\n{runs}")));
        let more = Ends { working: 2, commands: 1, ..nothing };
        let body = "2 agents in it are still working. A command in it is still running.";
        assert_eq!(asked(None, more).1.as_deref(), Some(body));
        let (none, one) = (Running::default(), Running { agents: 0, terminals: 1 });
        assert_eq!(quit_question(none, &[]), None);
        assert_eq!(quit_question(one, &[]).as_deref(), Some("1 terminal will end."));
        let both = quit_question(Running { agents: 2, ..one }, &[]);
        assert_eq!(both.as_deref(), Some("2 agents and 1 terminal will end."));
        // An unsaved file is asked about too, with or without something running.
        let lost = "Unsaved changes in \u{201c}a.md\u{201d} will be lost.";
        let file = ["a.md".to_owned()];
        assert_eq!(quit_question(none, &file).as_deref(), Some(lost));
        let both = quit_question(one, &file).unwrap();
        assert_eq!(both, format!("1 terminal will end. {lost}"));
        // A file in Files and a note in Memory: each is named.
        let two = quit_question(none, &["a.md".to_owned(), "auth".to_owned()]).unwrap();
        assert_eq!(two, format!("{lost} Unsaved changes in \u{201c}auth\u{201d} will be lost."));
    }

    /// WHEN agents that end are at work and go on by themselves THEN the quit's question says so.
    #[test]
    fn a_quit_says_who_goes_on() {
        let said = |agents, terminals, on| {
            quit_question_with(Running { agents, terminals }, on, &[]).unwrap()
        };
        assert_eq!(said(1, 0, 0), "1 agent will end.");
        assert_eq!(said(1, 0, 1), "1 agent will end. It goes on with the next start.");
        assert_eq!(said(2, 0, 2), "2 agents will end. They go on with the next start.");
        let one = "The agent at work goes on with the next start.";
        assert_eq!(said(2, 1, 1), format!("2 agents and 1 terminal will end. {one}"));
        let two = "The 2 agents at work go on with the next start.";
        assert_eq!(said(3, 0, 2), format!("3 agents will end. {two}"));
        assert_eq!(said(0, 1, 1), "1 terminal will end.");
    }
}
