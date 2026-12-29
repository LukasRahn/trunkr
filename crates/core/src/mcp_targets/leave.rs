//! What an app that leaves this computer takes out of the agents' files: its own entries, which
//! would name a program that is gone, at each start of the agent. The text is cut, so all else in the
//! user's file stays as it is: a comment goes only where it stands within the lines of an entry.

use std::ops::Range;

use serde_json::{Map, Value};
use toml_edit::{DocumentMut, ImDocument, Item};

use super::{AgentFile, Format, launched};
use crate::agent_tools::{PLUGIN, SERVER_ARGS};
use crate::names;

/// The text of an agent's file without Trunkr's entries (the Library's, and the one of Trunkr's
/// tools) whose program `goes`. `None`: it has none, or it cannot be read or changed safely, and is
/// to stay as it is. The blank line above the first of them may be Trunkr's or the user's: it stays.
pub fn without_ours(f: &AgentFile, text: &str, goes: impl Fn(&str) -> bool) -> Option<String> {
    let mut left = f.read(text)?;
    let ours = |name: &str, entry: &Value| {
        let program = entry.get("command").and_then(Value::as_str);
        (launched(entry).is_some() || is_tools(name, entry)) && program.is_some_and(&goes)
    };
    let ours: Vec<String> = f
        .servers(&left)
        .filter(|(name, entry)| ours(name, entry))
        .map(|(name, _)| name.to_owned())
        .collect();
    if ours.is_empty() {
        return None;
    }
    if let Some(Value::Object(servers)) = left.get_mut(f.block) {
        servers.retain(|name, _| !ours.contains(name));
    }
    let left = without_empty_block(f, left);
    let reads_the_same =
        |next: &String| f.read(next).is_some_and(|now| without_empty_block(f, now) == left);
    match f.format {
        // Entries the user put into one line with others are no lines of their own.
        Format::Toml => Some(toml_cut(f, text, &ours))
            .filter(reads_the_same)
            .or_else(|| toml_removed(f, text, &ours).filter(reads_the_same)),
        Format::Json => json_cut(f, text, &ours).filter(reads_the_same),
    }
}

/// Whether the entry `name` is the one of Trunkr's tools, under its name now or its former one.
fn is_tools(name: &str, entry: &Value) -> bool {
    let args = entry.get("args").and_then(Value::as_array);
    [PLUGIN, names::OLD_TOOLS_PLUGIN].contains(&name)
        && entry.get("url").is_none()
        && args.is_some_and(|args| args.iter().map(Value::as_str).eq(SERVER_ARGS.map(Some)))
}

fn without_empty_block(f: &AgentFile, mut doc: Map<String, Value>) -> Map<String, Value> {
    if doc.get(f.block).and_then(Value::as_object).is_some_and(Map::is_empty) {
        doc.remove(f.block);
    }
    doc
}

/// `text` without the lines of `ours`, their tables and their keys. What closes such a table,
/// comments and blank lines, stays above the next one, and so does what stands above a key.
fn toml_cut(f: &AgentFile, text: &str, ours: &[String]) -> String {
    // The header of a table, read as a file of its own: whether it is of one of `ours`. One that
    // begins in the middle of something is a line of a text or a list.
    let header = |line: &str, at: usize| {
        let line = line.trim();
        let table = line.starts_with('[').then(|| line.parse::<DocumentMut>().ok()).flatten()?;
        text[..at].parse::<DocumentMut>().ok()?;
        let servers = table.get(f.block).and_then(Item::as_table_like);
        Some(ours.iter().any(|name| servers.is_some_and(|servers| servers.contains_key(name))))
    };
    let keys = key_lines(f, text, ours);
    let (mut out, mut held) = (String::with_capacity(text.len()), String::new());
    let (mut goes, mut next) = (false, 0);
    for line in text.split_inclusive('\n') {
        let at = next;
        next += line.len();
        if keys.iter().any(|lines| lines.contains(&at)) {
            continue;
        }
        match header(line, at) {
            Some(true) => {
                if held.contains('#') {
                    out.push_str(&held);
                }
                held.clear();
                goes = true;
                continue;
            }
            Some(false) => goes = false,
            None => {}
        }
        if !goes {
            out.push_str(&std::mem::take(&mut held));
            out.push_str(line);
        } else if line.trim().is_empty() || line.trim_start().starts_with('#') {
            held.push_str(line);
        } else {
            // It was in the middle of the entry.
            held.clear();
        }
    }
    out + &held
}

/// Where the lines of `ours` are that stand in keys and no table of their own: `git.command = …`,
/// `git = { … }`.
fn key_lines(f: &AgentFile, text: &str, ours: &[String]) -> Vec<Range<usize>> {
    let Ok(doc) = ImDocument::parse(text) else { return Vec::new() };
    let servers = doc.get(f.block).and_then(Item::as_table_like);
    let entries = ours.iter().filter_map(|name| servers?.get_key_value(name));
    let keys = entries.flat_map(|(key, entry)| match entry {
        Item::Value(value) => vec![(vec![key], value)],
        Item::Table(table) if table.is_dotted() => table.get_values(),
        _ => Vec::new(),
    });
    let lines = keys.filter_map(|(path, value)| {
        let (start, end) = (path.last()?.span()?.start, value.span()?.end);
        let from = text[..start].rfind('\n').map_or(0, |at| at + 1);
        Some(from..text[end..].find('\n').map_or(text.len(), |at| end + at + 1))
    });
    lines.collect()
}

fn toml_removed(f: &AgentFile, text: &str, ours: &[String]) -> Option<String> {
    let mut doc: DocumentMut = text.parse().ok()?;
    let servers = doc.get_mut(f.block)?.as_table_like_mut()?;
    for name in ours {
        servers.remove(name);
    }
    Some(doc.to_string())
}

/// `text` without the members `ours` of its servers, and without a list of servers they leave empty,
/// unless a comment of the user's is in that.
fn json_cut(f: &AgentFile, text: &str, ours: &[String]) -> Option<String> {
    let mut text = text.to_owned();
    // The members of the file, and which of them is the list.
    let block_of = |text: &str| {
        let all = members(text, text.find(|c: char| c != '\u{feff}')?)?;
        let block = all.iter().position(|member| member.key == f.block)?;
        Some((all, block))
    };
    for name in ours {
        let (all, block) = block_of(&text)?;
        let servers = members(&text, all[block].value)?;
        let entry = servers.iter().position(|member| member.key == *name)?;
        text = without_member(&text, &servers, entry);
    }
    let (all, block) = block_of(&text)?;
    let Member { start, value, end, .. } = all[block];
    let empty = members(&text, value)?.is_empty() && !text[start..end].contains('/');
    Some(if empty { without_member(&text, &all, block) } else { text })
}

/// A member of a JSON object: where it begins in the text, where its value does, and where it ends.
struct Member {
    key: String,
    start: usize,
    value: usize,
    end: usize,
}

/// `text` without `all[at]`, the comma that parted it from its neighbour, and the blanks before it.
fn without_member(text: &str, all: &[Member], at: usize) -> String {
    let Member { start, end, .. } = all[at];
    let from = text[..start].trim_end().len();
    let comma = past_blanks(text.as_bytes(), end);
    if text[comma..].starts_with(',') {
        return format!("{}{}{}", &text[..from], &text[end..comma], &text[comma + 1..]);
    }
    // The last one: the comma before it goes.
    let before = at.checked_sub(1).map(|at| past_blanks(text.as_bytes(), all[at].end));
    match before {
        Some(comma) => format!("{}{}{}", &text[..comma], &text[comma + 1..from], &text[end..]),
        None => format!("{}{}", &text[..from], &text[end..]),
    }
}

/// The members of the object that begins at `at` or behind the blanks there.
fn members(text: &str, at: usize) -> Option<Vec<Member>> {
    let b = text.as_bytes();
    let open = past_blanks(b, at);
    if b.get(open) != Some(&b'{') {
        return None;
    }
    let mut all = Vec::new();
    let mut at = past_blanks(b, open + 1);
    while *b.get(at)? != b'}' {
        let start = at;
        let named = past_string(b, start)?;
        let colon = past_blanks(b, named);
        if b.get(colon) != Some(&b':') {
            return None;
        }
        let value = past_blanks(b, colon + 1);
        let end = past_value(b, value)?;
        let key = serde_json::from_str(text.get(start..named)?).ok()?;
        all.push(Member { key, start, value, end });
        at = past_blanks(b, end);
        if b.get(at) == Some(&b',') {
            at = past_blanks(b, at + 1);
        }
    }
    Some(all)
}

/// The first place from `at` on that is neither a blank nor in a comment.
fn past_blanks(b: &[u8], mut at: usize) -> usize {
    loop {
        while b.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        let rest = b.get(at..).unwrap_or_default();
        let long = match rest {
            [b'/', b'/', ..] => rest.iter().position(|&c| c == b'\n'),
            [b'/', b'*', ..] => {
                rest[2..].windows(2).position(|end| end == b"*/").map(|end| end + 4)
            }
            _ => return at,
        };
        at += long.unwrap_or(rest.len());
    }
}

/// Behind the string that begins at `at`.
fn past_string(b: &[u8], at: usize) -> Option<usize> {
    let mut at = (b.get(at) == Some(&b'"')).then_some(at + 1)?;
    loop {
        match b.get(at)? {
            b'"' => return Some(at + 1),
            b'\\' => at += 2,
            _ => at += 1,
        }
    }
}

/// Behind the value that begins at `at`.
fn past_value(b: &[u8], mut at: usize) -> Option<usize> {
    let mut deep = 0usize;
    loop {
        match b.get(at)? {
            b'"' => at = past_string(b, at)?,
            b'{' | b'[' => (deep, at) = (deep + 1, at + 1),
            b'}' | b']' => (deep, at) = (deep.checked_sub(1)?, at + 1),
            b',' | b':' if deep > 0 => at += 1,
            // A number or a word.
            _ => {
                let more = |c: &u8| c.is_ascii_alphanumeric() || b"+-.".contains(c);
                let long = b[at..].iter().take_while(|c| more(c)).count();
                at += Some(long).filter(|&long| long > 0)?;
            }
        }
        if deep == 0 {
            return Some(at);
        }
        at = past_blanks(b, at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_tools::codex_config;
    use crate::mcp_targets::{file_of, written};

    const HELPER: &str = "/app/trunkr-askpass";

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    fn goes(program: &str) -> bool {
        program == HELPER
    }

    /// Codex's file is what it was before Trunkr wrote into it, to the last character.
    #[test]
    fn codexs_file_is_the_users_own_again() {
        let codex = file_of("codex").unwrap();
        let mine = "# my settings\nmodel = \"gpt-6\"   # the big one\nratio = 1.50\n\n\
                    [mcp_servers.mine]\ncommand = \"my-server\"\nargs = [\n  \"a\", # first\n]\n\n\
                    [mcp_servers.mine.env]\nA = '1'\n\n# the end\n";
        let tools = codex_config(mine, HELPER).unwrap().unwrap();
        let with = written(codex, &tools, HELPER, &ids(&["git", "time"])).unwrap().text.unwrap();
        assert_eq!(without_ours(codex, &with, goes).as_deref(), Some(mine));
        assert_eq!(without_ours(codex, mine, goes), None);
        // What the user wrote behind the entries stays, comments too, and so does an entry of a
        // Trunkr that is still there; what they added to one of these goes with it.
        let theirs = "\n# mine\n[profiles.fast]\nmodel = \"x\"\n";
        let added = with.clone() + "# slow\nstartup_timeout_sec = 9\n" + theirs;
        assert_eq!(without_ours(codex, &added, goes), Some(format!("{mine}{theirs}")));
        assert_eq!(without_ours(codex, &with, |program| program == "/other"), None);
        // As Windows' editors write it.
        let dos = with.replace('\n', "\r\n");
        assert_eq!(without_ours(codex, &dos, goes), Some(mine.replace('\n', "\r\n")));
    }

    /// A comment of the user's stays where they wrote it, however the entry below it is written, and
    /// a line of a text that reads like a header is none.
    #[test]
    fn the_users_comments_stay() {
        let codex = file_of("codex").unwrap();
        let run = |id: &str| {
            format!("command = \"{HELPER}\"\nargs = [\n  \"--mcp-run\", # x\n  \"{id}\",\n]\n")
        };
        let dotted = |at: &str, id: &str| {
            let run = run(id).replace("command", &format!("{at}{id}.command"));
            run.replace("args", &format!("{at}{id}.args"))
        };
        let line = format!("git = {{ command = \"{HELPER}\", args = [\"--mcp-run\", \"git\"] }}");
        let notes = "notes = \"\"\"\n[mcp_servers.git]\n# in the text\n\"\"\"\n";
        let mine = "[mcp_servers.mine]\ncommand = \"x\"\n";
        for (with, without) in [
            (
                format!("{notes}\n# keep me\n[mcp_servers.git]\n{}\n{mine}", run("git")),
                format!("{notes}\n# keep me\n\n{mine}"),
            ),
            (
                format!(
                    "[mcp_servers]\n# keep me\n{}# mine\nmine.command = \"x\"",
                    dotted("", "git")
                ),
                "[mcp_servers]\n# keep me\n# mine\nmine.command = \"x\"".to_owned(),
            ),
            (
                format!("# keep me\n{}\n# end", dotted("mcp_servers.", "git")),
                "# keep me\n\n# end".to_owned(),
            ),
            (
                format!("[mcp_servers]\n# keep me\n{line} # y"),
                "[mcp_servers]\n# keep me\n".to_owned(),
            ),
        ] {
            assert_eq!(without_ours(codex, &with, goes), Some(without.clone()), "{with}");
            let [with, without] = [with, without].map(|text| text.replace('\n', "\r\n"));
            assert_eq!(without_ours(codex, &with, goes), Some(without));
        }
        let gemini = file_of("gemini").unwrap();
        let git = format!(r#""git": {{"command": "{HELPER}", "args": ["--mcp-run", "git"]}}"#);
        for (with, without) in [
            (format!("\n    // mine\n    {git}\n  "), "\n    // mine\n  "),
            (format!("{git} /* mine */"), " /* mine */"),
            (format!("{git} /* mine */, \"mine\": {{}}"), " /* mine */ \"mine\": {}"),
        ] {
            let around = |servers: &str| format!("{{\n  \"mcpServers\": {{{servers}}}\n}}\n");
            let next = without_ours(gemini, &around(&with), goes);
            assert_eq!(next, Some(around(without)), "{with}");
        }
    }

    /// An entry the user wrote otherwise goes too; one that only looks like Trunkr's stays, and so
    /// does a file that does not parse.
    #[test]
    fn only_trunkrs_entries_go() {
        let codex = file_of("codex").unwrap();
        let line = "mcp_servers = { git = { command = \"/app/trunkr-askpass\", args = \
                    [\"--mcp-run\", \"git\"] }, mine = { command = \"x\" } }\nmodel = \"m\"\n";
        let next = without_ours(codex, line, goes).unwrap();
        let doc = codex.read(&next).unwrap();
        assert_eq!(codex.servers(&doc).map(|(name, _)| name).collect::<Vec<_>>(), ["mine"]);
        for stays in [
            "[mcp_servers.git]\ncommand = \"/app/trunkr-askpass\"\nargs = [\"--mcp-run\"]\n",
            "[mcp_servers.git]\ncommand = \"git-mcp\"\nargs = [\"--mcp-run\", \"git\"]\n",
            "[mcp_servers.mine]\ncommand = \"/app/trunkr-askpass\"\nargs = [\"--mcp\", \"stdio\"]\n",
            "[mcp_servers.git]\ncommand = \"/app/trunkr-askpass\"\nargs = [\"--mcp-run\", \"git\"",
        ] {
            assert_eq!(without_ours(codex, stays, goes), None, "{stays}");
        }
    }

    /// Gemini CLI's file keeps its comments, its commas and the way it is written.
    #[test]
    fn a_json_file_keeps_every_other_character() {
        let gemini = file_of("gemini").unwrap();
        let entry = |id: &str| {
            format!(
                r#""{id}": {{ "command": "{HELPER}", "args": ["--mcp-run", "{id}"], "n": -1.50e3 }}"#
            )
        };
        let (git, time) = (entry("git"), entry("time"));
        // The user's file, and with what of Trunkr's in it.
        let around = |servers: &str| {
            format!(
                "\u{feff}// mine {{\n{{\n  \"theme\": \"D\\\"ark\", /* \"mcpServers\": {{}} */\n  \
                 \"mcpServers\": {{{servers}\n  }},\n  \"last\": [1.50, true, null,],\n}}\n"
            )
        };
        let mine = "\n    // the first\n    \"mine\": {\"command\": \"x\", \"args\": [\"}\"]}";
        for (with, without) in [
            (format!("{mine},\n    {git},\n    {time}"), mine.to_owned()),
            (format!("{mine},\n    {git},\n    {time},"), format!("{mine},")),
            (format!("\n    {git},{mine},\n    {time}"), mine.to_owned()),
            (format!("{mine}, // more\n    {git}"), format!("{mine} // more")),
        ] {
            let (with, without) = (around(&with), around(&without));
            assert_eq!(without_ours(gemini, &with, goes).as_deref(), Some(&*without), "{with}");
        }
        // Without another server the list goes with the last of them.
        let alone = "{\n  \"theme\": \"Dark\"\n}\n";
        let with = written(gemini, alone, HELPER, &ids(&["git", "time"])).unwrap().text.unwrap();
        assert_eq!(without_ours(gemini, &with, goes).as_deref(), Some(alone));
        let new = written(gemini, "", HELPER, &ids(&["git"])).unwrap().text.unwrap();
        assert_eq!(without_ours(gemini, &new, goes).as_deref(), Some("{\n}\n"));
        // One line, and a comment that would swallow what follows: the first is cut, the second
        // is left as it is.
        let line = format!(r#"{{"mcpServers":{{{git},"mine":{{"command":"x"}}}}}}"#);
        let cut = r#"{"mcpServers":{"mine":{"command":"x"}}}"#;
        assert_eq!(without_ours(gemini, &line, goes).as_deref(), Some(cut));
        let swallows = format!("{{\"mcpServers\": {{ // mine\n{git}, \"mine\": {{}} }} }}");
        assert_eq!(without_ours(gemini, &swallows, goes), None);
        assert_eq!(without_ours(gemini, &with[..with.len() - 4], goes), None, "it does not parse");
    }
}
