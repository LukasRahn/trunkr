//! What a turn changed: the edits of its agent and of those it set to work, file by file, each as
//! the one diff they come to ([`crate::joined`]). What a command wrote is not among them: nobody
//! says what that was.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use crate::joined::{Joined, join};
use crate::model::{Chat, Entry, FileChange, Kind, Tool, ToolKind, ToolStatus};
use crate::rows::Changed;

/// One file a turn changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    /// As it was named first, or where it was moved to last.
    pub path: String,
    pub change: Joined,
}

/// The entries of turn `turn` and those of the agents it set to work, by their time.
pub fn entries(chat: &Chat, turn: u64) -> Vec<&Entry> {
    let own = chat.thread.entries();
    let from = own.partition_point(|e| e.turn < turn);
    let to = own.partition_point(|e| e.turn <= turn);
    let (mut all, mut seen) = (Vec::with_capacity(to - from), HashSet::new());
    gather(chat, &own[from..to], None, &mut seen, &mut all);
    // One that says no time stays behind the one before it.
    all.sort_by_key(|(at, _)| *at);
    all.into_iter().map(|(_, entry)| entry).collect()
}

fn gather<'a>(
    chat: &'a Chat,
    entries: &'a [Entry],
    mut at: Option<u64>,
    seen: &mut HashSet<&'a str>,
    all: &mut Vec<(Option<u64>, &'a Entry)>,
) {
    for entry in entries {
        at = entry.at.max(at);
        all.push((at, entry));
        let Kind::Tool(tool) = &entry.kind else { continue };
        if !matches!(tool.kind, ToolKind::Agent | ToolKind::Flow) {
            continue;
        }
        let Some(task) = chat.task_of_tool(&tool.id) else { continue };
        let steps = chat.tasks.iter().filter(|t| t.step_of.as_deref() == Some(&task.id));
        for task in std::iter::once(task).chain(steps) {
            if seen.insert(&task.id) {
                gather(chat, task.thread.entries(), at, seen, all);
            }
        }
    }
}

/// What a call changed, once it is done.
pub fn edits(tool: &Tool) -> &[FileChange] {
    if tool.status == ToolStatus::Done { &tool.changes } else { &[] }
}

/// The files turn `turn` changed, in the order they were first touched, each under the name it has
/// at the end. One that is as it was before is left out.
pub fn files(chat: &Chat, turn: u64) -> Vec<File> {
    let mut all: Vec<(&str, Vec<&FileChange>)> = Vec::new();
    let mut places: HashMap<String, usize> = HashMap::new();
    for entry in entries(chat, turn) {
        let Kind::Tool(tool) = &entry.kind else { continue };
        for change in edits(tool) {
            let place = *places.entry(key(&change.path, chat.cwd.as_deref())).or_insert(all.len());
            match all.get_mut(place) {
                Some((_, edits)) => edits.push(change),
                None => all.push((&change.path, vec![change])),
            }
            if let Some(to) = &change.moved_to {
                // What follows under the new name is the same file, and the old one is free again.
                all[place].0 = to;
                places.remove(&key(&change.path, chat.cwd.as_deref()));
                let over = places.insert(key(to, chat.cwd.as_deref()), place);
                if let Some(over) = over.filter(|over| *over != place) {
                    // It took the place of that one.
                    all[over].1.clear();
                }
            }
        }
    }
    let files = all.into_iter().filter_map(|(path, edits)| {
        let change = join(edits.iter().copied());
        // An edit that told no line of it is one all the same, and so is a move.
        let blank = edits.iter().any(|edit| edit.lines.is_empty() && edit.moved_to.is_none());
        let cwd = chat.cwd.as_deref();
        let went = edits.first().is_some_and(|first| !same_place(&first.path, path, cwd));
        (blank || went || !change.is_nothing()).then(|| File { path: path.to_owned(), change })
    });
    files.collect()
}

/// Whether two names are one place, seen from `cwd`.
pub fn same_place(a: &str, b: &str, cwd: Option<&str>) -> bool {
    let bare = |path: &str| key(path, cwd).trim_end_matches('/').to_owned();
    bare(a) == bare(b)
}

/// The same for two names of one file: from the folder the agent works in, with one kind of slash.
fn key(path: &str, cwd: Option<&str>) -> String {
    let plain = |path: &str| {
        let path = path.replace('\\', "/");
        // Windows' own paths do not tell upper from lower case.
        if path.as_bytes().get(1) == Some(&b':') { path.to_lowercase() } else { path }
    };
    let (path, cwd) = (plain(path), cwd.map(plain).unwrap_or_default());
    let inside = path.strip_prefix(cwd.trim_end_matches('/')).filter(|_| !cwd.is_empty());
    match inside.and_then(|rest| rest.strip_prefix('/')) {
        Some(rest) => rest.to_owned(),
        // Named from there, on a disk whose names have no case.
        None if cwd.as_bytes().get(1) == Some(&b':') => {
            path.strip_prefix("./").unwrap_or(&path).to_lowercase()
        }
        None => path.strip_prefix("./").unwrap_or(&path).to_owned(),
    }
}

/// The files with their numbers alone.
pub fn counts(files: &[File]) -> Vec<Changed> {
    let one = |f: &File| Changed {
        path: f.path.clone(),
        added: f.change.added,
        removed: f.change.removed,
    };
    files.iter().map(one).collect()
}

/// Another number whenever [`files`] of the turn, or a command in it, may be others.
pub fn stamp(chat: &Chat, turn: u64) -> u64 {
    let mut hasher = DefaultHasher::new();
    for entry in entries(chat, turn) {
        if let Kind::Tool(tool) = &entry.kind {
            let lines: usize = tool.changes.iter().map(|c| c.lines.len()).sum();
            (entry.id, tool.status as u8, tool.exit, tool.changes.len(), lines).hash(&mut hasher);
            if let Some(task) = chat.task_of_tool(&tool.id) {
                (task.status as u8, task.background).hash(&mut hasher);
            }
        }
    }
    hasher.finish()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model::{Outcome, Task, TaskKind, TaskStatus, Thread};
    use crate::tool::{between, change};

    pub(crate) fn shell(thread: &mut Thread, at: u64, command: &str, exit: i32, output: &str) {
        let mut tool = Tool::new(&format!("s{at}"), "Bash");
        (tool.kind, tool.title) = (ToolKind::Shell, command.to_owned());
        tool.detail = command.to_owned();
        tool.status = if exit == 0 { ToolStatus::Done } else { ToolStatus::Failed };
        tool.exit = (exit != 0).then_some(exit);
        tool.set_output(output);
        thread.push(Some(at), "", Kind::Tool(tool));
    }

    pub(crate) fn edit(thread: &mut Thread, at: u64, path: &str, old: &str, new: &str) {
        let mut tool = Tool::new(&format!("e{at}"), "Edit");
        (tool.kind, tool.status) = (ToolKind::Edit, ToolStatus::Done);
        tool.changes = vec![change(path, between(old, new))];
        thread.push(Some(at), "", Kind::Tool(tool));
    }

    pub(crate) fn agent(chat: &mut Chat, at: u64, id: &str, status: TaskStatus, thread: Thread) {
        let mut tool = Tool::new(id, "Agent");
        (tool.kind, tool.status) = (ToolKind::Agent, ToolStatus::Done);
        chat.thread.push(Some(at), "", Kind::Tool(tool));
        chat.add_task(task(id, id, TaskKind::Agent, status, thread));
    }

    pub(crate) fn task(
        id: &str,
        tool: &str,
        kind: TaskKind,
        status: TaskStatus,
        thread: Thread,
    ) -> Task {
        Task {
            id: format!("task {id}"),
            tool: Some(tool.to_owned()),
            parent: None,
            kind,
            title: String::new(),
            role: None,
            status,
            background: true,
            now: String::new(),
            started: None,
            ended: None,
            tokens: None,
            calls: None,
            flow: None,
            step_of: None,
            thread,
            output: String::new(),
            output_cut: false,
            result: None,
        }
    }

    /// WHEN the agent and one it set to work change the same file THEN it is one file with one diff,
    /// in the order of their edits; a file changed back is none, and the next turn has its own.
    #[test]
    fn a_turn_counts_each_file_once() {
        let mut chat = Chat { cwd: Some("E:\\shop".into()), ..Chat::default() };
        chat.thread.begin(Some(1));
        edit(&mut chat.thread, 10, "E:\\shop\\src\\cart.rs", "a\nb\n", "a\nB\n");
        let mut helper = Thread::default();
        helper.begin(Some(20));
        edit(&mut helper, 21, "e:/shop/src/cart.rs", "a\nB\n", "a\nB\nc\n");
        edit(&mut helper, 22, "src/mail.rs", "x\n", "y\n");
        edit(&mut helper, 40, "src/cart.rs", "a\nBB\nc\n", "a\nBB\nd\n");
        agent(&mut chat, 20, "a1", TaskStatus::Done, helper);
        edit(&mut chat.thread, 30, "E:\\shop\\src\\cart.rs", "a\nB\nc\n", "a\nBB\nc\n");
        edit(&mut chat.thread, 31, "src/mail.rs", "y\n", "x\n");
        let before = stamp(&chat, 1);
        chat.thread.end(Some(50), Outcome::Done);
        assert_eq!(before, stamp(&chat, 1), "nothing of it changed");
        chat.thread.begin(Some(60));
        edit(&mut chat.thread, 61, "src/new.rs", "", "1\n");
        let all = files(&chat, 1);
        assert_eq!(all.len(), 1, "{all:#?}");
        let texts: Vec<&str> = all[0].change.parts[0].iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["@@ -1 +1 @@", " a", "-b", "+BB", "+d"]);
        assert_eq!(
            counts(&files(&chat, 2))[0],
            Changed { path: "src/new.rs".into(), added: 1, removed: 0 }
        );
        assert_ne!(before, stamp(&chat, 2));
    }

    /// WHEN an agent moves a file THEN the turn has it under its new name, with what was done to it
    /// before and after; one moved back is as it was.
    #[test]
    fn a_moved_file_goes_by_its_new_name() {
        let mut chat = Chat { cwd: Some("/shop".into()), ..Chat::default() };
        let moves = |chat: &mut Chat, at: u64, path: &str, to: &str| {
            let mut tool = Tool::new(&format!("m{at}"), "Edit");
            (tool.kind, tool.status) = (ToolKind::Edit, ToolStatus::Done);
            tool.changes = vec![crate::tool::moved(change(path, Vec::new()), Some(to))];
            chat.thread.push(Some(at), "", Kind::Tool(tool));
        };
        let all = |chat: &Chat, turn: u64| {
            let counted = counts(&files(chat, turn));
            counted.into_iter().map(|c| (c.path, c.added, c.removed)).collect::<Vec<_>>()
        };
        chat.thread.begin(Some(1));
        edit(&mut chat.thread, 2, "/shop/a", "1\n", "2\n");
        moves(&mut chat, 3, "/shop/a", "/shop/b");
        edit(&mut chat.thread, 4, "b", "2\n", "2\n3\n");
        // Another one of the old name.
        edit(&mut chat.thread, 5, "a", "", "x\n");
        assert_eq!(all(&chat, 1), [("/shop/b".to_owned(), 2, 1), ("a".to_owned(), 1, 0)]);
        chat.thread.end(Some(6), Outcome::Done);
        chat.thread.begin(Some(7));
        moves(&mut chat, 8, "c", "d");
        assert_eq!(all(&chat, 2), [("d".to_owned(), 0, 0)]);
        moves(&mut chat, 9, "d", "c");
        assert_eq!(all(&chat, 2), []);
    }
}
