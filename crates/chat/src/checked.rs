//! Whether what a turn changed was tested after it: read off the edits and the commands of the
//! conversation, in their order. It says nothing where it is not certain: after a command nobody
//! knows, or a test whose end is hidden.

use std::path::Path;

use crate::changes::{edits, entries};
use crate::model::{Chat, Kind, TaskKind, TaskStatus, Tool, ToolKind, ToolStatus, line, prefix};
use crate::shell::{self, What};

/// How the end of a turn stands to the last test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The last test ran after the last change, and passed.
    Tested,
    /// It ran after the last change, and failed.
    Failed,
    /// Something changed after it.
    Changed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub turn: u64,
    pub verdict: Verdict,
    /// The test that ran last, in one line.
    pub command: String,
    pub passed: bool,
    /// What its runner said: `14 passed`.
    pub said: Option<String>,
    pub at: Option<u64>,
    /// Files changed since.
    pub files: usize,
}

struct Ran {
    command: String,
    passed: bool,
    said: Option<String>,
    at: Option<u64>,
}

/// What came after the last certain test.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Since {
    Nothing,
    /// These files.
    Changes(Vec<String>),
    /// Something that may have changed files, or may have been a test.
    Unsure,
}

/// The turns that have ended and of which something certain can be said, in order. What a later turn
/// made old is left out: only the newest word about a missing or a failed test counts.
pub fn checks(chat: &Chat) -> Vec<Check> {
    let mut all: Vec<Check> = Vec::new();
    let (mut ran, mut since, mut changed): (Option<Ran>, _, _) = (None, Since::Nothing, false);
    for turn in chat.thread.turns() {
        let mut speaks = false;
        for entry in entries(chat, turn.id) {
            let Kind::Tool(tool) = &entry.kind else { continue };
            for change in edits(tool) {
                changed = true;
                if is_text(&change.path) {
                    // A test may read it, and hardly does.
                    if since == Since::Nothing {
                        since = Since::Unsure;
                    }
                    continue;
                }
                speaks = true;
                match &mut since {
                    Since::Changes(files) if files.contains(&change.path) => {}
                    Since::Changes(files) => files.push(change.path.clone()),
                    since => *since = Since::Changes(vec![change.path.clone()]),
                }
            }
            if tool.kind != ToolKind::Shell {
                continue;
            }
            match look(chat, tool) {
                Look::Quiet => {}
                Look::Unsure => since = Since::Unsure,
                Look::Test { passed, said, then_unknown } => {
                    speaks = true;
                    since = if then_unknown { Since::Unsure } else { Since::Nothing };
                    let command = one_line(command_of(tool));
                    ran = Some(Ran { command, passed, said, at: entry.at });
                }
            }
        }
        if !speaks {
            continue;
        }
        all.retain(|check| check.verdict == Verdict::Tested);
        let Some(ran) = ran.as_ref().filter(|_| changed && turn.outcome.is_some()) else {
            continue;
        };
        let (verdict, files) = match &since {
            Since::Unsure => continue,
            Since::Nothing if ran.passed => (Verdict::Tested, 0),
            Since::Nothing => (Verdict::Failed, 0),
            Since::Changes(files) => (Verdict::Changed, files.len()),
        };
        let (command, said) = (ran.command.clone(), ran.said.clone());
        let (passed, at) = (ran.passed, ran.at);
        all.push(Check { turn: turn.id, verdict, command, passed, said, at, files });
    }
    all
}

enum Look {
    Quiet,
    Unsure,
    Test { passed: bool, said: Option<String>, then_unknown: bool },
}

/// The whole command, as it was written.
fn command_of(tool: &Tool) -> &str {
    if tool.detail.is_empty() { &tool.title } else { &tool.detail }
}

fn look(chat: &Chat, tool: &Tool) -> Look {
    let (what, test) = shell::read(command_of(tool));
    let Some(test) = test else {
        return if what == What::Quiet { Look::Quiet } else { Look::Unsure };
    };
    let aside = chat.task_of_tool(&tool.id).filter(|t| t.kind == TaskKind::Command && t.background);
    let ended = match (aside.map(|task| task.status), tool.status) {
        (Some(TaskStatus::Done), _) | (None, ToolStatus::Done) => tool.exit.is_none_or(|n| n == 0),
        (Some(TaskStatus::Failed), _) | (None, ToolStatus::Failed) => false,
        // It runs, or was stopped: the changes before it are not tested, and nothing failed.
        _ => return Look::Unsure,
    };
    let said = shell::said(&tool.output);
    let then_unknown = test.then_unknown;
    let words = said.words();
    let sure = |passed| Look::Test { passed, said: words, then_unknown };
    // Nothing ran: a filter that fits no test ends well too.
    let none = said.spoke && said.failed == 0 && said.passed == 0 && zero(&tool.output);
    // The program was not there, or was stopped: no test failed.
    let ran = !matches!(tool.exit, Some(126 | 127 | 130 | 137 | 143 | 9009));
    match ended {
        _ if none => Look::Unsure,
        true if test.decides && said.failed == 0 => sure(true),
        _ if test.heard && said.failed > 0 => sure(false),
        // How it ended is hidden, but what it said at last is there.
        true if test.heard && said.passed > 0 && !said.trouble => sure(true),
        false if test.alone && ran => sure(false),
        _ => Look::Unsure,
    }
}

/// Whether a runner that names no numbers of passed tests spoke here (Go): then none is no zero.
fn zero(output: &str) -> bool {
    !output.lines().any(|line| line.starts_with("ok  ") || line.starts_with("ok\t"))
}

/// Whether nothing runs what is in this file.
fn is_text(path: &str) -> bool {
    let path = Path::new(path);
    let end = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    ["adoc", "md", "mdx", "rst", "txt"].contains(&end.as_str())
}

/// The part of a command that is read in a line of the chat.
fn one_line(command: &str) -> String {
    line(&crate::tool::command_line(command))
}

/// What the agent is told to have it tested.
pub fn asks_for(check: &Check) -> String {
    // The words are the agent's own; nothing in them ends the quote.
    let command = prefix(&check.command, 400).replace('`', "'");
    match check.verdict {
        Verdict::Failed => format!("The last test failed: `{command}`. Fix it, then run it again."),
        _ => format!(
            "Files changed after the last test. Run it again: `{command}`. If something fails, fix it."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::tests::{agent, edit, shell, task};
    use crate::model::{Outcome, Thread};

    const PASS: &str = "test result: ok. 14 passed; 0 failed; 0 ignored";
    const FAIL: &str = "test result: FAILED. 13 passed; 1 failed; 0 ignored";

    /// A conversation, one turn per closure; how the last one stands.
    fn after(turns: &[&dyn Fn(&mut Chat)]) -> Option<(Verdict, Option<String>)> {
        let mut chat = Chat::default();
        for turn in turns {
            chat.thread.begin(Some(1));
            turn(&mut chat);
            chat.thread.end(Some(2), Outcome::Done);
        }
        let last = checks(&chat).pop()?;
        (last.turn == turns.len() as u64).then_some((last.verdict, last.said))
    }

    fn edits(chat: &mut Chat, at: u64, path: &str) {
        edit(&mut chat.thread, at, path, &format!("{at}\n"), &format!("{at}!\n"));
    }

    fn runs(chat: &mut Chat, at: u64, command: &str, exit: i32, output: &str) {
        shell(&mut chat.thread, at, command, exit, output);
    }

    /// WHEN a turn changed files and a known test passed after that THEN it says so with the test's
    /// own numbers; a build, a look around and a commit afterwards change nothing about it.
    #[test]
    fn a_test_after_the_last_change_counts() {
        let good = after(&[&|c| {
            edits(c, 10, "src/cart.rs");
            runs(c, 20, "cargo test", 0, PASS);
            runs(c, 30, "git commit -am 'Cart'", 0, "");
        }]);
        assert_eq!(good, Some((Verdict::Tested, Some("14 passed".into()))));
        let failed = after(&[&|c| {
            edits(c, 10, "src/cart.rs");
            runs(c, 20, "cargo test", 101, FAIL);
        }]);
        assert_eq!(failed, Some((Verdict::Failed, Some("1 failed, 13 passed".into()))));
        let cut = after(&[&|c| {
            edits(c, 10, "src/cart.rs");
            runs(c, 20, "cargo test 2>&1 | tail -5", 0, PASS);
        }]);
        assert_eq!(cut.map(|(verdict, _)| verdict), Some(Verdict::Tested));
    }

    /// WHEN a file changed after the last test THEN the end says so, whichever turn the test ran in;
    /// once a later turn tests, only that one speaks.
    #[test]
    fn a_change_after_the_last_test_is_told() {
        let one = |c: &mut Chat| {
            edits(c, 10, "src/cart.rs");
            runs(c, 20, "cargo test", 0, PASS);
        };
        let two = |c: &mut Chat| edits(c, 30, "src/mail.rs");
        let three = |c: &mut Chat| runs(c, 40, "cargo test", 0, PASS);
        assert_eq!(after(&[&one, &two]).map(|(verdict, _)| verdict), Some(Verdict::Changed));
        assert_eq!(after(&[&one, &two, &three]).map(|(v, _)| v), Some(Verdict::Tested));
        let mut chat = Chat::default();
        for turn in [&one as &dyn Fn(&mut Chat), &two, &three] {
            chat.thread.begin(Some(1));
            turn(&mut chat);
            chat.thread.end(Some(2), Outcome::Done);
        }
        assert_eq!(checks(&chat).iter().map(|c| c.turn).collect::<Vec<_>>(), [1, 3]);
    }

    /// WHEN it is not certain THEN nothing is said: no test ever ran, a command nobody knows came
    /// last, how the test ended is hidden, it ran no test, or only words changed after it.
    #[test]
    fn nothing_uncertain_is_said() {
        let last = |command: &'static str, exit: i32, output: &'static str| {
            after(&[&|c| {
                edits(c, 10, "src/cart.rs");
                runs(c, 20, command, exit, output);
            }])
        };
        assert_eq!(last("./check.sh", 0, "all good"), None);
        assert_eq!(last("cargo test | grep ok", 0, PASS), None);
        assert_eq!(last("cargo test; echo done", 0, "done"), None);
        assert_eq!(last("cargo test nothing", 0, "test result: ok. 0 passed; 0 failed"), None);
        assert_eq!(last("npm test", 127, "npm: command not found"), None);
        assert_eq!(last("./prepare.sh && npm test", 1, "no such folder"), None);
        assert_eq!(last("npm test && ./publish.sh", 0, "14 passed"), None);
        let then = |command: &'static str, path: &'static str| {
            after(&[&|c| {
                edits(c, 10, "src/cart.rs");
                runs(c, 20, "cargo test", 0, PASS);
                if path.is_empty() {
                    runs(c, 30, command, 0, "");
                } else {
                    edits(c, 30, path);
                }
            }])
        };
        assert_eq!(then("cargo fmt", ""), None);
        assert_eq!(then("", "README.md"), None);
        assert_eq!(then("", "src/mail.rs").map(|(v, _)| v), Some(Verdict::Changed));
        // It may have been a test that ran after the change.
        let maybe = after(&[&|c| {
            runs(c, 10, "cargo test", 0, PASS);
            edits(c, 20, "src/cart.rs");
            runs(c, 30, "./check.sh", 0, "");
        }]);
        assert_eq!(maybe, None);
        assert_eq!(after(&[&|c| runs(c, 10, "cargo test", 0, PASS)]), None, "nothing changed");
    }

    /// WHEN a subagent changes files after the test, or the test still runs beside the agent THEN
    /// neither counts as tested.
    #[test]
    fn what_runs_beside_the_agent_counts_by_its_time() {
        let late = after(&[&|c| {
            let mut helper = Thread::default();
            helper.begin(Some(5));
            edit(&mut helper, 40, "src/mail.rs", "a\n", "b\n");
            agent(c, 5, "a1", TaskStatus::Done, helper);
            runs(c, 20, "cargo test", 0, PASS);
        }]);
        assert_eq!(late.map(|(verdict, _)| verdict), Some(Verdict::Changed));
        let beside = |status: TaskStatus| {
            after(&[&move |c| {
                edits(c, 10, "src/cart.rs");
                runs(c, 20, "cargo test", 0, "");
                c.add_task(task("t", "s20", TaskKind::Command, status, Thread::default()));
            }])
        };
        assert_eq!(beside(TaskStatus::Running), None);
        assert_eq!(beside(TaskStatus::Done).map(|(v, _)| v), Some(Verdict::Tested));
        assert_eq!(beside(TaskStatus::Failed).map(|(v, _)| v), Some(Verdict::Failed));
    }

    /// WHEN the agent is asked to test again THEN it hears which command, and nothing in that command
    /// ends the quote it stands in.
    #[test]
    fn the_question_names_the_command() {
        let check = Check {
            turn: 1,
            verdict: Verdict::Changed,
            command: "npm test -- `x`".into(),
            passed: true,
            said: None,
            at: None,
            files: 1,
        };
        assert_eq!(
            asks_for(&check),
            "Files changed after the last test. Run it again: `npm test -- 'x'`. If something fails, \
             fix it."
        );
    }
}
