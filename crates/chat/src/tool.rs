//! A tool call in words: what kind it is, what it acts on, which lines it changes. The names are
//! those the agents use; one nobody knows shows as it is called.

use serde_json::Value;
use trunkr_core::diff_lines::{DiffKind, DiffLine, added_lines, diff_lines};

use crate::model::{
    FileChange, MAX_DIFF, MAX_TEXT, Todo, TodoState, Tool, ToolKind, cut, line, prefix,
};

pub fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty())
}

/// Reads what call `tool` (one of Claude Code's) is about from its `input`.
pub fn read_input(tool: &mut Tool, input: &Value) {
    let (kind, title) = match tool.name.as_str() {
        "Bash" | "PowerShell" | "Monitor" => (ToolKind::Shell, text(input, "command")),
        "Read" | "NotebookRead" => (ToolKind::Read, text(input, "file_path")),
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => {
            (ToolKind::Edit, text(input, "file_path").or_else(|| text(input, "notebook_path")))
        }
        "Grep" | "Glob" | "ToolSearch" => {
            (ToolKind::Search, text(input, "pattern").or_else(|| text(input, "query")))
        }
        "LS" => (ToolKind::Read, text(input, "path")),
        "WebFetch" => (ToolKind::Web, text(input, "url")),
        "WebSearch" => (ToolKind::Web, text(input, "query")),
        "Agent" | "Task" => (ToolKind::Agent, text(input, "description")),
        "Workflow" => (ToolKind::Flow, text(input, "name").or(Some(""))),
        "Skill" => (ToolKind::Skill, text(input, "skill").or_else(|| text(input, "command"))),
        "TodoWrite" | "TaskCreate" | "TaskUpdate" | "TaskList" | "TaskGet" => {
            (ToolKind::Todo, text(input, "subject"))
        }
        "AskUserQuestion" => {
            let first = input.pointer("/questions/0/question").and_then(Value::as_str);
            (ToolKind::Other, first)
        }
        "ExitPlanMode" => (ToolKind::Other, Some("the next steps")),
        name if name.starts_with("mcp__") => (ToolKind::Mcp, None),
        _ => (ToolKind::Other, None),
    };
    tool.kind = kind;
    let whole = match (kind, title) {
        (ToolKind::Mcp, _) => mcp_name(&tool.name),
        (_, Some(title)) => title.to_owned(),
        // The first words of the call, whatever they are called.
        _ => first_text(input).unwrap_or_default().to_owned(),
    };
    tool.title = match kind {
        ToolKind::Shell => command_line(&whole),
        _ => line(&whole),
    };
    tool.note = text(input, "description").map(line).filter(|n| *n != tool.title);
    tool.detail = match kind {
        ToolKind::Shell => cut(&whole),
        ToolKind::Agent => cut(text(input, "prompt").unwrap_or_default()),
        ToolKind::Mcp | ToolKind::Other => {
            tool.note = None;
            match input.as_object().filter(|o| !o.is_empty()) {
                Some(_) => cut(&serde_json::to_string_pretty(input).unwrap_or_default()),
                None => String::new(),
            }
        }
        _ => String::new(),
    };
    if kind == ToolKind::Edit {
        tool.changes = input_changes(input).into_iter().collect();
    }
}

fn first_text(input: &Value) -> Option<&str> {
    input.as_object()?.values().find_map(Value::as_str)
}

/// `mcp__github__create_issue` as `github: create issue`.
fn mcp_name(name: &str) -> String {
    let rest = name.strip_prefix("mcp__").unwrap_or(name);
    match rest.split_once("__") {
        Some((server, tool)) => format!("{}: {}", server_name(server), tool.replace('_', " ")),
        None => rest.to_owned(),
    }
}

/// What a server is called: one that came with a plugin of the same name, `plugin_docs_docs`, as `docs`.
fn server_name(server: &str) -> &str {
    let both = server.strip_prefix("plugin_").unwrap_or_default();
    let (plugin, own) = both.split_at_checked(both.len() / 2).unwrap_or_default();
    match own.strip_prefix('_').filter(|own| *own == plugin && !own.is_empty()) {
        Some("trunkr") => "Trunkr",
        Some(own) => own,
        None => server,
    }
}

/// The line of a command that says what it does: a folder change in front of it goes.
pub fn command_line(command: &str) -> String {
    let mut rest = command.trim();
    while let Some((first, after)) = rest.split_once("&&") {
        if !first.trim_start().starts_with("cd ") || first.contains('\n') {
            break;
        }
        rest = after.trim_start();
    }
    let mut lines = rest.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines
        .by_ref()
        .find(|l| !l.starts_with('#') && !l.starts_with("set ") && !l.starts_with("cd "))
        .or_else(|| rest.lines().next())
        .unwrap_or_default();
    line(first)
}

/// The change an edit's own input describes, before it ran: the lines without their numbers,
/// since nobody has said where they are.
pub fn input_changes(input: &Value) -> Option<FileChange> {
    let path = text(input, "file_path").or_else(|| text(input, "notebook_path"))?;
    if let Some(content) = input.get("content").and_then(Value::as_str) {
        return Some(change(path, added_lines(content)));
    }
    let edits: Vec<&Value> = match input.get("edits").and_then(Value::as_array) {
        Some(edits) => edits.iter().collect(),
        None => vec![input],
    };
    let mut lines = Vec::new();
    for edit in edits {
        let old = edit.get("old_string").and_then(Value::as_str).unwrap_or_default();
        let new = edit.get("new_string").or_else(|| edit.get("new_source"));
        let new = new.and_then(Value::as_str).unwrap_or_default();
        lines.extend(
            between(old, new).into_iter().filter(|l| l.kind != DiffKind::Hunk).map(|l| DiffLine {
                old_line: None,
                new_line: None,
                ..l
            }),
        );
    }
    Some(change(path, lines))
}

/// The lines that turn `old` into `new`.
pub fn between(old: &str, new: &str) -> Vec<DiffLine> {
    // Past this a comparison could take long: then all of the old goes and all of the new comes.
    if old.lines().count() + new.lines().count() > 2 * MAX_DIFF {
        let gone = added_lines(old).into_iter().map(|l| DiffLine {
            kind: DiffKind::Del,
            text: format!("-{}", l.text.get(1..).unwrap_or_default()),
            old_line: l.new_line,
            new_line: None,
        });
        return gone.chain(added_lines(new)).collect();
    }
    let patch = diffy::create_patch(old, new).to_string();
    let mut lines = diff_lines(&patch);
    lines.retain(|l| l.kind != DiffKind::Meta);
    lines
}

/// `lines` of file `path`, counted and within [`MAX_DIFF`].
pub fn change(path: &str, mut lines: Vec<DiffLine>) -> FileChange {
    let count = |kind| lines.iter().filter(|l| l.kind == kind).count();
    let (added, removed) = (count(DiffKind::Add), count(DiffKind::Del));
    let mut was_cut = lines.len() > MAX_DIFF;
    lines.truncate(MAX_DIFF);
    for l in &mut lines {
        if l.text.len() > 4096 {
            was_cut = true;
            l.text = format!("{}…", prefix(&l.text, 4096));
        }
    }
    FileChange { path: line(path), lines, added, removed, cut: was_cut }
}

/// A unified diff of one file, as Codex and git write it.
pub fn unified(path: &str, diff: &str) -> FileChange {
    let mut lines = diff_lines(cut(diff).as_str());
    lines.retain(|l| l.kind != DiffKind::Meta);
    let mut change = change(path, lines);
    change.cut |= diff.len() > MAX_TEXT;
    change
}

/// The change a finished edit reports (`tool_use_result`): with the numbers of its lines.
pub fn result_change(result: &Value) -> Option<FileChange> {
    let path = text(result, "filePath")?;
    let hunks = result.get("structuredPatch").and_then(Value::as_array)?;
    if hunks.is_empty() {
        let new_file = result.get("originalFile").is_none_or(Value::is_null);
        let content = result.get("content").and_then(Value::as_str).filter(|_| new_file)?;
        return Some(change(path, added_lines(content)));
    }
    let mut patch = String::new();
    for hunk in hunks {
        let n = |key: &str| hunk.get(key).and_then(Value::as_u64).unwrap_or(0);
        let (old, new) = (n("oldStart"), n("newStart"));
        patch.push_str(&format!("@@ -{old},{} +{new},{} @@\n", n("oldLines"), n("newLines")));
        for l in hunk.get("lines").and_then(Value::as_array).into_iter().flatten() {
            if let Some(l) = l.as_str().filter(|l| l.starts_with(['+', '-', ' '])) {
                // One row each, whatever a line holds.
                patch.push_str(&l.replace(['\n', '\r'], " "));
                patch.push('\n');
            }
        }
        if patch.len() > 1024 * 1024 {
            break;
        }
    }
    Some(change(path, diff_lines(&patch)))
}

/// The list a `TodoWrite` hands over.
pub fn todos(input: &Value) -> Option<Vec<Todo>> {
    let list = input.get("todos")?.as_array()?;
    let todo = |(i, t): (usize, &Value)| {
        Some(Todo {
            id: i.to_string(),
            text: line(text(t, "content")?),
            state: todo_state(text(t, "status").unwrap_or_default()),
        })
    };
    Some(list.iter().take(200).enumerate().filter_map(todo).collect())
}

pub fn todo_state(name: &str) -> TodoState {
    match name {
        "in_progress" | "inProgress" => TodoState::Doing,
        "completed" => TodoState::Done,
        _ => TodoState::Open,
    }
}

/// `n` calls of one kind in words: `Read 3 files`; `Reading 3 files` while they run.
pub fn count_words(kind: ToolKind, n: usize, runs: bool) -> String {
    let (now, past, one, many) = match kind {
        ToolKind::Shell => ("Running", "Ran", "command", "commands"),
        ToolKind::Edit => ("Editing", "Edited", "file", "files"),
        ToolKind::Read => ("Reading", "Read", "file", "files"),
        ToolKind::Search => ("Searching", "Searched", "time", "times"),
        ToolKind::Web => ("Looking up", "Looked up", "page", "pages"),
        ToolKind::Agent => ("Starting", "Started", "subagent", "subagents"),
        ToolKind::Flow => ("Running", "Ran", "workflow", "workflows"),
        ToolKind::Skill => ("Using", "Used", "skill", "skills"),
        ToolKind::Mcp => ("Calling", "Called", "MCP tool", "MCP tools"),
        ToolKind::Todo => ("Updating", "Updated", "task", "tasks"),
        ToolKind::Other => ("Using", "Used", "tool", "tools"),
    };
    format!("{} {n} {}", if runs { now } else { past }, if n == 1 { one } else { many })
}

/// The word before one call's title: `Ran`, `Read`.
pub fn verb(tool: &Tool, runs: bool) -> &'static str {
    match (tool.name.as_str(), runs) {
        ("AskUserQuestion", true) => return "Asking",
        ("AskUserQuestion", false) => return "Asked",
        ("ExitPlanMode", _) => return "Planned",
        _ => {}
    }
    match (tool.kind, runs) {
        (ToolKind::Shell, true) => "Running",
        (ToolKind::Shell, false) => "Ran",
        (ToolKind::Edit, true) => "Editing",
        (ToolKind::Edit, false) => "Edited",
        (ToolKind::Read, true) => "Reading",
        (ToolKind::Read, false) => "Read",
        (ToolKind::Search, true) => "Searching",
        (ToolKind::Search, false) => "Searched",
        (ToolKind::Web, true) => "Looking up",
        (ToolKind::Web, false) => "Looked up",
        (ToolKind::Agent, _) => "Subagent",
        (ToolKind::Flow, _) => "Workflow",
        (ToolKind::Skill, _) => "Skill",
        (ToolKind::Mcp, true) => "Calling",
        (ToolKind::Mcp, false) => "Called",
        (ToolKind::Todo, _) => "Tasks",
        (ToolKind::Other, true) => "Using",
        (ToolKind::Other, false) => "Used",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(name: &str, input: Value) -> Tool {
        let mut t = Tool::new("t", name);
        read_input(&mut t, &input);
        t
    }

    #[test]
    fn a_question_and_a_plan_read_as_what_they_are() {
        let ask = tool("AskUserQuestion", json!({"questions": [{"question": "Which one?"}]}));
        assert_eq!((verb(&ask, true), ask.title.as_str()), ("Asking", "Which one?"));
        let plan = tool("ExitPlanMode", json!({"plan": "1. a"}));
        assert_eq!((verb(&plan, false), plan.title.as_str()), ("Planned", "the next steps"));
        assert_eq!(verb(&tool("Bash", json!({"command": "ls"})), false), "Ran");
    }

    #[test]
    fn a_call_says_what_it_acts_on() {
        let t = tool("Bash", json!({"command": "cd /x && npm test\necho", "description": "Test"}));
        assert_eq!((t.kind, t.title.as_str()), (ToolKind::Shell, "npm test"));
        assert_eq!(t.detail, "cd /x && npm test\necho", "the whole command stays readable");
        assert_eq!(t.note.as_deref(), Some("Test"));
        let t = tool("mcp__git_hub__create_issue", json!({"title": "x"}));
        assert_eq!((t.kind, t.title.as_str()), (ToolKind::Mcp, "git_hub: create issue"));
        let title = |name: &str| tool(name, json!({})).title;
        assert_eq!(title("mcp__plugin_trunkr_trunkr__create_project"), "Trunkr: create project");
        assert_eq!(title("mcp__plugin_my_docs_my_docs__find"), "my_docs: find");
        assert_eq!(title("mcp__plugin_docs_web__find"), "plugin_docs_web: find");
        let t = tool("Whatever", json!({"a": 1, "b": "words\nmore"}));
        assert_eq!((t.kind, t.title.as_str()), (ToolKind::Other, "words"));
    }

    #[test]
    fn an_edit_shows_its_lines_and_numbers_only_once_they_are_known() {
        let input = json!({"file_path": "a.rs", "old_string": "a\nb\n", "new_string": "a\nc\n"});
        let t = tool("Edit", input);
        let c = &t.changes[0];
        assert_eq!((c.added, c.removed), (1, 1));
        assert!(c.lines.iter().all(|l| l.old_line.is_none() && l.new_line.is_none()));
        let done = json!({"filePath": "a.rs", "originalFile": "", "structuredPatch": [
            {"oldStart": 7, "oldLines": 2, "newStart": 7, "newLines": 2, "lines": [" a", "-b", "+c"]}
        ]});
        let c = result_change(&done).unwrap();
        let new: Vec<_> = c.lines.iter().filter_map(|l| l.new_line).collect();
        assert_eq!(new, [7, 8]);
        assert_eq!((c.added, c.removed), (1, 1));
    }

    #[test]
    fn a_new_file_is_all_added() {
        let done = json!({"filePath": "n", "content": "x\ny\n", "structuredPatch": [], "originalFile": null});
        assert_eq!(result_change(&done).unwrap().added, 2);
        // The same file written again unchanged changed nothing.
        let same =
            json!({"filePath": "n", "content": "x", "structuredPatch": [], "originalFile": "x"});
        assert_eq!(result_change(&same), None);
    }

    #[test]
    fn a_huge_change_is_cut_and_still_counted() {
        let c = change("f", added_lines(&"x\n".repeat(MAX_DIFF + 5)));
        assert_eq!((c.lines.len(), c.added, c.cut), (MAX_DIFF, MAX_DIFF + 5, true));
    }

    #[test]
    fn counts_read_as_words() {
        assert_eq!(count_words(ToolKind::Read, 3, false), "Read 3 files");
        assert_eq!(count_words(ToolKind::Shell, 1, true), "Running 1 command");
    }
}
