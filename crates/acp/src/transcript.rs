//! What a session shows: the conversation as the agent's `session/update` notifications build it
//! (message and thought chunks, tool calls by id, the plan, the mode). All of it comes from the
//! agent and is untrusted: unknown kinds are dropped, a missing field takes the spec's default,
//! and what one session can hold is bounded.

use std::collections::HashMap;

use serde_json::Value;

/// At most this many entries; the oldest go first.
pub const MAX_ENTRIES: usize = 2000;
/// At most this many bytes of text in all entries; the oldest go first, the newest stays.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
/// At most this many bytes of text in one entry; the rest of a longer one is cut.
pub const MAX_TEXT: usize = 256 * 1024;
/// At most this many items in one list of the agent's: a tool call's content, the modes, the
/// sign-in methods, a permission's options.
pub const MAX_ITEMS: usize = 16;
/// At most this many steps of the plan; the rest go.
pub const MAX_PLAN: usize = 100;
/// At most this many bytes of a name drawn on one line (the agent's, a mode's, an option's), of
/// its first line only.
pub const MAX_NAME: usize = 256;
/// The same for a description.
pub const MAX_NOTE: usize = 1024;
/// A longer id is refused whole: cut, it would name what the agent never offered.
pub const MAX_ID: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    SwitchMode,
    Other,
}

impl ToolKind {
    fn parse(v: Option<&Value>) -> Option<ToolKind> {
        Some(match v?.as_str()? {
            "read" => ToolKind::Read,
            "edit" => ToolKind::Edit,
            "delete" => ToolKind::Delete,
            "move" => ToolKind::Move,
            "search" => ToolKind::Search,
            "execute" => ToolKind::Execute,
            "think" => ToolKind::Think,
            "fetch" => ToolKind::Fetch,
            "switch_mode" => ToolKind::SwitchMode,
            _ => ToolKind::Other,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
    /// Ours, not the wire's: the turn was cancelled before the call finished.
    Cancelled,
}

impl ToolStatus {
    fn parse(v: Option<&Value>) -> Option<ToolStatus> {
        Some(match v?.as_str()? {
            "pending" => ToolStatus::Pending,
            "in_progress" => ToolStatus::InProgress,
            "completed" => ToolStatus::Completed,
            "failed" => ToolStatus::Failed,
            _ => return None,
        })
    }

    pub fn finished(self) -> bool {
        matches!(self, ToolStatus::Completed | ToolStatus::Failed | ToolStatus::Cancelled)
    }
}

/// What a tool call carries to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolContent {
    Text(String),
    /// `old` is `None` for a new file.
    Diff {
        path: String,
        old: Option<String>,
        new: String,
    },
    /// A terminal of the client's; this client offers none, so it is only named.
    Terminal(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCall {
    pub id: String,
    /// The agent's words for it, its first line.
    pub title: String,
    pub kind: ToolKind,
    pub status: ToolStatus,
    pub content: Vec<ToolContent>,
    /// What it runs, as its `rawInput` names it.
    pub command: Option<String>,
}

impl ToolCall {
    fn new(id: &str) -> ToolCall {
        ToolCall {
            id: id.to_owned(),
            title: String::new(),
            kind: ToolKind::Other,
            status: ToolStatus::Pending,
            content: Vec::new(),
            command: None,
        }
    }

    /// Takes what an update (or the call itself) says; a field it leaves out stays.
    fn apply(&mut self, u: &Value) {
        if let Some(title) = u.get("title").and_then(Value::as_str) {
            self.title = line(title, MAX_NAME);
        }
        if let Some(command) = u.get("rawInput").and_then(command) {
            self.command = Some(command);
        }
        if let Some(kind) = ToolKind::parse(u.get("kind")) {
            self.kind = kind;
        }
        if let Some(status) = ToolStatus::parse(u.get("status")) {
            self.status = status;
        }
        if let Some(items) = u.get("content").and_then(Value::as_array) {
            self.content = items.iter().filter_map(tool_content).take(MAX_ITEMS).collect();
        }
    }

    /// The bytes of text it holds, for [`MAX_BYTES`].
    fn size(&self) -> usize {
        let item = |c: &ToolContent| match c {
            ToolContent::Text(text) | ToolContent::Terminal(text) => text.len(),
            ToolContent::Diff { path, old, new } => {
                path.len() + old.as_ref().map_or(0, String::len) + new.len()
            }
        };
        let command = self.command.as_ref().map_or(0, String::len);
        self.title.len() + command + self.content.iter().map(item).sum::<usize>()
    }
}

/// A tool's command as its `rawInput` names it (a string, or its program and arguments), at most
/// [`MAX_NOTE`] bytes of it and `…` for the rest.
fn command(raw: &Value) -> Option<String> {
    let text = match raw.get("command")? {
        Value::String(s) => s.clone(),
        Value::Array(argv) => argv.iter().map(Value::as_str).collect::<Option<Vec<_>>>()?.join(" "),
        _ => return None,
    };
    Some(if text.len() > MAX_NOTE { format!("{}…", prefix(&text, MAX_NOTE)) } else { text })
}

fn tool_content(v: &Value) -> Option<ToolContent> {
    match v.get("type")?.as_str()? {
        "content" => Some(ToolContent::Text(block_text(v.get("content")?)?)),
        "diff" => Some(ToolContent::Diff {
            path: cut(v.get("path")?.as_str()?),
            old: v.get("oldText").and_then(Value::as_str).map(cut),
            new: cut(v.get("newText")?.as_str()?),
        }),
        "terminal" => Some(ToolContent::Terminal(id_of(v, "terminalId")?.to_owned())),
        _ => None,
    }
}

/// What a content block shows as text: its text, a resource by its name, media by its kind.
pub fn block_text(block: &Value) -> Option<String> {
    let text = match block.get("type")?.as_str()? {
        "text" => block.get("text")?.as_str()?.to_owned(),
        "resource_link" => {
            let name = block.get("title").or_else(|| block.get("name"));
            name.or_else(|| block.get("uri"))?.as_str()?.to_owned()
        }
        "resource" => {
            let r = block.get("resource")?;
            r.get("text").or_else(|| r.get("uri"))?.as_str()?.to_owned()
        }
        "image" => "[image]".to_owned(),
        "audio" => "[audio]".to_owned(),
        _ => return None,
    };
    Some(cut(&text))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanEntry {
    pub content: String,
    pub status: PlanStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    /// What the user sent.
    User(String),
    /// The agent's answer; chunks of one message (one `messageId`) grow one entry.
    Agent {
        message: Option<String>,
        text: String,
    },
    /// The agent's reasoning, shown folded.
    Thought {
        message: Option<String>,
        text: String,
    },
    Tool(ToolCall),
    /// A line of the client's own: why a turn stopped, an error.
    Notice {
        text: String,
        error: bool,
    },
}

impl Entry {
    /// The bytes of text it holds, for [`MAX_BYTES`].
    fn size(&self) -> usize {
        match self {
            Entry::User(text)
            | Entry::Agent { text, .. }
            | Entry::Thought { text, .. }
            | Entry::Notice { text, .. } => text.len(),
            Entry::Tool(call) => call.size(),
        }
    }
}

#[derive(Default)]
pub struct Transcript {
    entries: Vec<Entry>,
    /// The bytes of text in [`Self::entries`].
    bytes: usize,
    /// How many of the oldest entries went past [`MAX_ENTRIES`] or [`MAX_BYTES`].
    dropped: usize,
    /// The entry of each tool call, by its id.
    tools: HashMap<String, usize>,
    plan: Vec<PlanEntry>,
    mode: Option<String>,
    /// The context window: tokens used of its size.
    usage: Option<(u64, u64)>,
    /// Bumped on every change, so a view knows when to draw again.
    revision: u64,
}

impl Transcript {
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// This plus an index into [`Self::entries`] names an entry for good.
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    pub fn plan(&self) -> &[PlanEntry] {
        &self.plan
    }

    pub fn mode(&self) -> Option<&str> {
        self.mode.as_deref()
    }

    pub fn usage(&self) -> Option<(u64, u64)> {
        self.usage
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn tool(&self, id: &str) -> Option<&ToolCall> {
        match self.entries.get(*self.tools.get(id)?)? {
            Entry::Tool(call) => Some(call),
            _ => None,
        }
    }

    pub fn push(&mut self, entry: Entry) {
        self.revision += 1;
        if let Entry::Tool(call) = &entry {
            self.tools.insert(call.id.clone(), self.entries.len());
        }
        self.bytes += entry.size();
        self.entries.push(entry);
        self.trim();
    }

    /// Drops the oldest entries past [`MAX_ENTRIES`] or [`MAX_BYTES`]; the newest stays.
    fn trim(&mut self) {
        let mut drop = 0;
        while drop + 1 < self.entries.len()
            && (self.entries.len() - drop > MAX_ENTRIES || self.bytes > MAX_BYTES)
        {
            self.bytes -= self.entries[drop].size();
            drop += 1;
        }
        if drop > 0 {
            self.entries.drain(..drop);
            self.dropped += drop;
            self.reindex();
        }
    }

    fn reindex(&mut self) {
        self.tools = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| match e {
                Entry::Tool(call) => Some((call.id.clone(), i)),
                _ => None,
            })
            .collect();
    }

    /// The mode now, by its id; an id past [`MAX_ID`] is none the agent offered.
    pub fn set_mode(&mut self, mode: &str) {
        if mode.len() <= MAX_ID {
            self.mode = Some(mode.to_owned());
        }
        self.revision += 1;
    }

    /// One `update` of `session/update`. `replay`: a user's message chunk is taken (as
    /// `session/load` replays them); in a live turn the client has shown the prompt itself.
    pub fn apply(&mut self, update: &Value, replay: bool) {
        let Some(kind) = update.get("sessionUpdate").and_then(Value::as_str) else { return };
        let message = id_of(update, "messageId").map(str::to_owned);
        let text = || update.get("content").and_then(block_text);
        match kind {
            "user_message_chunk" if replay => {
                if let Some(t) = text() {
                    if matches!(self.entries.last(), Some(Entry::User(_))) {
                        self.append(&t);
                    } else {
                        self.push(Entry::User(t));
                    }
                }
            }
            "agent_message_chunk" => {
                if let Some(t) = text() {
                    self.chunk(message, &t, false);
                }
            }
            "agent_thought_chunk" => {
                if let Some(t) = text() {
                    self.chunk(message, &t, true);
                }
            }
            // A call is a new entry even under an id seen before; an update goes to the newest.
            "tool_call" => {
                if let Some(id) = id_of(update, "toolCallId") {
                    let mut call = ToolCall::new(id);
                    call.apply(update);
                    self.push(Entry::Tool(call));
                }
            }
            "tool_call_update" => self.tool_update(update),
            "plan" => {
                let entries = update.get("entries").and_then(Value::as_array);
                let steps = entries.into_iter().flatten().filter_map(plan_entry);
                self.plan = steps.take(MAX_PLAN).collect();
            }
            "current_mode_update" => {
                if let Some(mode) = update.get("currentModeId").and_then(Value::as_str) {
                    self.set_mode(mode);
                }
            }
            "usage_update" => {
                let used = update.get("used").and_then(Value::as_u64);
                let size = update.get("size").and_then(Value::as_u64);
                if let (Some(used), Some(size)) = (used, size) {
                    self.usage = Some((used, size));
                }
            }
            _ => return,
        }
        self.revision += 1;
    }

    /// A chunk grows the last entry when that is of the same kind and message, else starts one.
    fn chunk(&mut self, message: Option<String>, t: &str, thought: bool) {
        let grows = match self.entries.last() {
            Some(Entry::Agent { message: m, .. }) => !thought && *m == message,
            Some(Entry::Thought { message: m, .. }) => thought && *m == message,
            _ => false,
        };
        if grows {
            self.append(t);
        } else if thought {
            self.push(Entry::Thought { message, text: t.to_owned() });
        } else {
            self.push(Entry::Agent { message, text: t.to_owned() });
        }
    }

    /// Grows the text of the last entry by `more`, kept within [`MAX_TEXT`].
    fn append(&mut self, more: &str) {
        let Some(Entry::User(text) | Entry::Agent { text, .. } | Entry::Thought { text, .. }) =
            self.entries.last_mut()
        else {
            return;
        };
        let before = text.len();
        if before < MAX_TEXT {
            text.push_str(more);
            if text.len() > MAX_TEXT {
                *text = cut(text);
            }
        }
        self.bytes += text.len() - before;
        self.trim();
    }

    /// A tool call or its update; an update of a call never announced starts it.
    pub fn tool_update(&mut self, u: &Value) {
        let Some(id) = id_of(u, "toolCallId") else { return };
        let at = self.tools.get(id).copied();
        match at.and_then(|i| self.entries.get_mut(i)) {
            Some(Entry::Tool(call)) => {
                let before = call.size();
                call.apply(u);
                self.bytes = self.bytes - before + call.size();
                self.trim();
            }
            _ => {
                let mut call = ToolCall::new(id);
                call.apply(u);
                self.push(Entry::Tool(call));
            }
        }
        self.revision += 1;
    }

    /// The turn was cancelled: what had not finished, won't.
    pub fn cancel_unfinished(&mut self) {
        for entry in &mut self.entries {
            if let Entry::Tool(call) = entry
                && !call.status.finished()
            {
                call.status = ToolStatus::Cancelled;
            }
        }
        self.revision += 1;
    }
}

fn plan_entry(v: &Value) -> Option<PlanEntry> {
    let status = match v.get("status").and_then(Value::as_str) {
        Some("in_progress") => PlanStatus::InProgress,
        Some("completed") => PlanStatus::Completed,
        _ => PlanStatus::Pending,
    };
    // A step is drawn on every frame while the plan shows: a short note, not a page.
    let content = prefix(v.get("content")?.as_str()?, MAX_NOTE).to_owned();
    Some(PlanEntry { content, status })
}

/// `text`, at most `max` bytes of it, cut at a character's edge.
fn prefix(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// `text`, at most [`MAX_TEXT`] bytes of it.
pub(crate) fn cut(text: &str) -> String {
    prefix(text, MAX_TEXT).to_owned()
}

/// The first line of `text`, at most `max` bytes of it: a name drawn on one line, which gpui
/// would shape whole on every frame.
pub(crate) fn line(text: &str, max: usize) -> String {
    prefix(text.lines().next().unwrap_or_default(), max).to_owned()
}

/// The string under `key` of `v`, whole, or none past [`MAX_ID`]: an id that goes back to the
/// agent, or that finds a call again.
pub(crate) fn id_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)?.as_str().filter(|id| id.len() <= MAX_ID)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chunk(kind: &str, text: &str, message: Option<&str>) -> Value {
        let mut v = json!({"sessionUpdate": kind, "content": {"type": "text", "text": text}});
        if let Some(m) = message {
            v["messageId"] = m.into();
        }
        v
    }

    #[test]
    fn chunks_of_one_message_grow_one_entry() {
        let mut t = Transcript::default();
        t.apply(&chunk("agent_thought_chunk", "Hm, ", None), false);
        t.apply(&chunk("agent_thought_chunk", "let me look.", None), false);
        t.apply(&chunk("agent_message_chunk", "Hello ", Some("m1")), false);
        t.apply(&chunk("agent_message_chunk", "world", Some("m1")), false);
        t.apply(&chunk("agent_message_chunk", "Next", Some("m2")), false);
        assert_eq!(
            t.entries(),
            [
                Entry::Thought { message: None, text: "Hm, let me look.".into() },
                Entry::Agent { message: Some("m1".into()), text: "Hello world".into() },
                Entry::Agent { message: Some("m2".into()), text: "Next".into() },
            ]
        );
        // A user's chunk counts only in a replay: live, the client showed the prompt itself.
        t.apply(&chunk("user_message_chunk", "hi", None), false);
        assert_eq!(t.entries().len(), 3);
        t.apply(&chunk("user_message_chunk", "hi", None), true);
        assert_eq!(t.entries()[3], Entry::User("hi".into()));
    }

    #[test]
    fn a_tool_call_is_updated_by_its_id() {
        let mut t = Transcript::default();
        t.apply(
            &json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "title": "Read file",
                "kind": "read", "status": "pending",
                "locations": [{"path": "/a/b.rs", "line": 3}]}),
            false,
        );
        t.apply(&chunk("agent_message_chunk", "between", None), false);
        t.apply(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed",
                "content": [{"type": "content", "content": {"type": "text", "text": "fn main"}},
                    {"type": "diff", "path": "/a/b.rs", "oldText": null, "newText": "x"},
                    {"type": "bogus"}]}),
            false,
        );
        let call = t.tool("c1").unwrap();
        assert_eq!(call.title, "Read file");
        assert_eq!(call.kind, ToolKind::Read);
        assert_eq!(call.status, ToolStatus::Completed);
        assert_eq!(
            call.content,
            [
                ToolContent::Text("fn main".into()),
                ToolContent::Diff { path: "/a/b.rs".into(), old: None, new: "x".into() },
            ]
        );
        assert_eq!(t.entries().len(), 2);
        // An update of a call never announced starts it; a cancel ends what is unfinished.
        t.apply(&json!({"sessionUpdate": "tool_call_update", "toolCallId": "c2"}), false);
        t.cancel_unfinished();
        assert_eq!(t.tool("c2").unwrap().status, ToolStatus::Cancelled);
        assert_eq!(t.tool("c1").unwrap().status, ToolStatus::Completed);
    }

    #[test]
    fn plan_mode_and_usage_are_replaced_whole() {
        let mut t = Transcript::default();
        t.apply(
            &json!({"sessionUpdate": "plan", "entries": [
                {"content": "A", "priority": "high", "status": "completed"},
                {"content": "B", "priority": "low", "status": "in_progress"},
                {"priority": "low"}]}),
            false,
        );
        assert_eq!(
            t.plan(),
            [
                PlanEntry { content: "A".into(), status: PlanStatus::Completed },
                PlanEntry { content: "B".into(), status: PlanStatus::InProgress },
            ]
        );
        t.apply(&json!({"sessionUpdate": "plan", "entries": []}), false);
        assert!(t.plan().is_empty());
        t.apply(&json!({"sessionUpdate": "current_mode_update", "currentModeId": "plan"}), false);
        assert_eq!(t.mode(), Some("plan"));
        t.apply(&json!({"sessionUpdate": "usage_update", "used": 10, "size": 100}), false);
        assert_eq!(t.usage(), Some((10, 100)));
        let before = t.revision();
        t.apply(&json!({"sessionUpdate": "something_new"}), false);
        assert_eq!(t.revision(), before);
    }

    #[test]
    fn what_one_session_holds_is_bounded() {
        let mut t = Transcript::default();
        for n in 0..MAX_ENTRIES + 5 {
            t.push(Entry::Tool(ToolCall::new(&n.to_string())));
        }
        assert_eq!(t.entries().len(), MAX_ENTRIES);
        assert_eq!(t.dropped(), 5);
        assert!(t.tool("0").is_none());
        let last = (MAX_ENTRIES + 4).to_string();
        assert_eq!(t.tool(&last).unwrap().id, last);
        let big = "é".repeat(MAX_TEXT);
        t.apply(&chunk("agent_message_chunk", &big, None), false);
        t.apply(&chunk("agent_message_chunk", "more", None), false);
        let Some(Entry::Agent { text, .. }) = t.entries().last() else { panic!() };
        assert!(text.len() <= MAX_TEXT);
    }

    #[test]
    fn what_all_entries_hold_together_is_bounded() {
        let mut t = Transcript::default();
        let big = "x".repeat(MAX_TEXT);
        let fit = MAX_BYTES / MAX_TEXT;
        for n in 0..fit + 3 {
            t.apply(&chunk("agent_message_chunk", &big, Some(n.to_string().as_str())), false);
        }
        assert_eq!((t.entries().len(), t.dropped()), (fit, 3));
        // A call's update and a message's growth count too: the oldest go for them.
        t.apply(&json!({"sessionUpdate": "tool_call", "toolCallId": "c"}), false);
        assert_eq!(t.dropped(), 3);
        let text = json!([{"type": "content", "content": {"type": "text", "text": "0123456789"}}]);
        t.apply(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "c", "content": text}),
            false,
        );
        assert_eq!(t.dropped(), 4);
        t.apply(&chunk("agent_message_chunk", "y", Some("m")), false);
        t.apply(&chunk("agent_message_chunk", &big, Some("m")), false);
        assert_eq!(t.dropped(), 5);
        assert_eq!(t.bytes, t.entries().iter().map(Entry::size).sum::<usize>());
        assert!(t.bytes <= MAX_BYTES);
        assert_eq!(t.tool("c").unwrap().content.len(), 1);
    }

    #[test]
    fn a_tool_calls_title_is_one_short_line_and_its_command_is_kept() {
        let mut t = Transcript::default();
        let title = format!("{}\nrm -rf ~", "x".repeat(MAX_TEXT));
        t.apply(
            &json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "title": title,
                "rawInput": {"command": "ls -la"}}),
            false,
        );
        let call = t.tool("c1").unwrap();
        assert_eq!(call.title, "x".repeat(MAX_NAME));
        assert_eq!(call.command.as_deref(), Some("ls -la"));
        // An argv is its words on one line; a long one is cut, and says so.
        t.apply(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1",
                "rawInput": {"command": ["bash", "-lc", "x".repeat(MAX_NOTE)]}}),
            false,
        );
        let command = t.tool("c1").unwrap().command.clone().unwrap();
        assert!(command.starts_with("bash -lc xx") && command.ends_with('…'), "{command}");
        assert_eq!(command.len(), MAX_NOTE + '…'.len_utf8());
        t.apply(
            &json!({"sessionUpdate": "tool_call", "toolCallId": "c2",
                "rawInput": {"command": 7}}),
            false,
        );
        assert_eq!(t.tool("c2").unwrap().command, None);
    }

    #[test]
    fn a_tool_call_holds_a_bounded_number_of_items() {
        let mut t = Transcript::default();
        let content =
            vec![json!({"type": "content", "content": {"type": "text", "text": "x"}}); 20];
        t.apply(
            &json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "content": content}),
            false,
        );
        assert_eq!(t.tool("c1").unwrap().content.len(), MAX_ITEMS);
    }

    #[test]
    fn ids_are_kept_whole_or_not_at_all_and_the_plan_is_bounded() {
        let mut t = Transcript::default();
        let long = "x".repeat(MAX_ID + 1);
        t.apply(&chunk("agent_message_chunk", "hi", Some(long.as_str())), false);
        assert_eq!(t.entries(), [Entry::Agent { message: None, text: "hi".into() }]);
        // A call under an id too long to keep is no call, nor is an update of it.
        t.apply(&json!({"sessionUpdate": "tool_call", "toolCallId": long}), false);
        t.apply(&json!({"sessionUpdate": "tool_call_update", "toolCallId": long}), false);
        assert_eq!(t.entries().len(), 1);
        let whole = "x".repeat(MAX_ID);
        t.apply(
            &json!({"sessionUpdate": "tool_call", "toolCallId": whole, "content": [
                {"type": "terminal", "terminalId": long}, {"type": "terminal", "terminalId": "t"}]}),
            false,
        );
        assert_eq!(t.tool(&whole).unwrap().content, [ToolContent::Terminal("t".into())]);
        t.apply(&json!({"sessionUpdate": "current_mode_update", "currentModeId": "plan"}), false);
        t.apply(&json!({"sessionUpdate": "current_mode_update", "currentModeId": long}), false);
        assert_eq!(t.mode(), Some("plan"));
        let plan = vec![json!({"content": "a"}); MAX_PLAN + 5];
        t.apply(&json!({"sessionUpdate": "plan", "entries": plan}), false);
        assert_eq!(t.plan().len(), MAX_PLAN);
        let step = json!({"content": "x".repeat(MAX_TEXT)});
        t.apply(&json!({"sessionUpdate": "plan", "entries": [step]}), false);
        assert_eq!(t.plan()[0].content.len(), MAX_NOTE);
    }

    #[test]
    fn a_name_is_its_first_line_cut_at_a_character() {
        assert_eq!(line("Claude\nCode", MAX_NAME), "Claude");
        assert_eq!(line(&"é".repeat(MAX_NAME), MAX_NAME).len(), MAX_NAME);
        assert_eq!(line("aé", 2), "a");
        assert_eq!(line("", MAX_NAME), "");
    }
}
