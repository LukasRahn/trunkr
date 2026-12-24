//! The agent office (Electron's `src/shared/agent-office.ts` and the entries of
//! `src/renderer/office/office-menu.ts` at 1d9af70f): what each pane of a workspace is doing, as a
//! little pixel figure in an office. Pulse's status turns into an action the scene can draw, one
//! room per workspace. Where desks stand and how the page zooms is [`layout`], the picture
//! [`scene`], and that picture grown to the window's pixels [`picture`].

pub mod canvas;
pub mod layout;
pub mod picture;
pub mod scene;

use manifold_config::format::js_number;
use manifold_pulse::wait::wait_kind_of;
use manifold_pulse::{APPROVAL_LABEL, Key, PulseInfo, Status};
use std::collections::HashMap;

/// One figure's action. Each is its own drawing in the scene, so a new one here needs a drawing
/// there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// A pane with no Pulse at all (a plain shell, an SSH pane, a Claude pane whose hook has not
    /// reported yet): at its desk with a terminal on the screen.
    Terminal,
    Idle,
    Think,
    Type,
    Read,
    Shell,
    Tool,
    Web,
    Whiteboard,
    Meeting,
    Archive,
    Wave,
    Approval,
    Done,
    /// The shell exited: empty chair, monitor off.
    Away,
}

/// What the app hands in per pane. The pane name is ours; Pulse's strings are already cleaned.
#[derive(Clone, Copy, Debug)]
pub struct PaneInput<'a> {
    pub leaf_id: &'a str,
    pub name: &'a str,
    pub pulse: Option<&'a PulseInfo>,
    /// Done, and its pane looked at since: no ✓ over its head (#756).
    pub seen: bool,
}

/// One workspace's panes (or a plain tab's), in tab order.
#[derive(Clone, Debug)]
pub struct GroupInput<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub panes: Vec<PaneInput<'a>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub action: Action,
    /// The pane's Pulse colour (the sidebar dot's and the header's), grey without Pulse.
    pub color: u32,
    /// The tag under the name: the hook's detail, shortened; for a finished agent its turn
    /// duration.
    pub detail: Option<String>,
    /// Running subagents: one small figure each at the meeting table.
    pub minions: Vec<Minion>,
    /// The hover text: name, what it does, and the Pulse fields the tag has no room for.
    pub title: String,
    /// Blocked on the user: a permission prompt or a question.
    pub waiting: bool,
    /// Done, and its pane not looked at since: a ✓ floats over its head (#756).
    pub unseen: bool,
}

/// A subagent at the meeting table (#458).
#[derive(Clone, Debug, PartialEq)]
pub struct Minion {
    /// Stays while it runs, so its figure keeps its looks and walks off when it ends.
    pub id: String,
    /// Its type for its tag (`Explore`); empty: no tag.
    pub name: String,
    /// What it does, for its bubble.
    pub action: Action,
}

/// A workspace is a room of the office, in a colour of its own so a figure's room reads at a
/// glance.
#[derive(Clone, Debug, PartialEq)]
pub struct Room {
    pub id: String,
    pub name: String,
    pub color: u32,
    pub agents: Vec<Agent>,
}

/// Chars of `detail` the tag shows. A 160-char command would run under the neighbour's desk.
pub const DETAIL_MAX: usize = 26;

/// Room colours, by room index. Muted, so the figures and their Pulse colours stay the loud part.
pub const ROOM_COLORS: [u32; 8] =
    [0x5a4a7a, 0x3f6a7a, 0x7a5a3f, 0x3f7a58, 0x7a3f5a, 0x5f7a3f, 0x4a5a7a, 0x7a6a3f];

/// One office for every workspace: the headquarters.
pub const OFFICE_TITLE: &str = "Headquarters";

/// The table has six seats; more subagents would draw on top of each other.
const TABLE_SEATS: f64 = 6.0;

pub fn room_color(index: usize) -> u32 {
    ROOM_COLORS[index % ROOM_COLORS.len()]
}

/// The user's table, one row per working key. A key without a drawing of its own is the generic
/// busy figure, never nothing.
fn working_action(key: Option<Key>) -> Action {
    match key {
        Some(Key::Thinking) => Action::Think,
        Some(Key::Editing) => Action::Type,
        Some(Key::Reading) => Action::Read,
        Some(Key::Shell) => Action::Shell,
        Some(Key::Web) => Action::Web,
        Some(Key::Planning) => Action::Whiteboard,
        Some(Key::Subagent) => Action::Meeting,
        Some(Key::Compacting) => Action::Archive,
        _ => Action::Tool,
    }
}

/// Pulse → action, over the fine-grained key while working (editing, thinking and a shell look
/// different), over the coarse status otherwise. `needs_approval` wins over everything but a dead
/// shell: it is the one state where the user is the blocker.
pub fn action(pulse: Option<&PulseInfo>) -> Action {
    let Some(p) = pulse else { return Action::Terminal };
    if p.status == Status::Exited {
        return Action::Away;
    }
    if p.needs_approval {
        return Action::Approval;
    }
    match p.status {
        Status::Waiting => Action::Wave,
        Status::Done => Action::Done,
        Status::Working => working_action(p.key),
        Status::Idle | Status::Exited => Action::Idle,
    }
}

/// Running subagents, never negative or fractional: a forged line can carry any finite number.
fn subagents(p: &PulseInfo) -> f64 {
    if p.status == Status::Working { p.sub.unwrap_or(0.0).floor().max(0.0) } else { 0.0 }
}

/// Subagents at the meeting table, at most its six seats: the ones the line lists, then as many
/// unnamed ones as its count says (a line from Electron's copy of the hook lists none). The
/// `subagent` key with no count is still one.
pub fn minions(pulse: Option<&PulseInfo>) -> Vec<Minion> {
    let Some(p) = pulse.filter(|p| p.status == Status::Working) else { return Vec::new() };
    let count = subagents(p).min(TABLE_SEATS) as usize;
    let count = if p.key == Some(Key::Subagent) { count.max(1) } else { count };
    let listed = p.subs.iter().take(TABLE_SEATS as usize).map(|s| Minion {
        id: s.id.clone(),
        name: s.kind.clone(),
        action: working_action(s.key),
    });
    let mut out: Vec<Minion> = listed.collect();
    // `?` is no character of a listed id.
    let unnamed = (out.len()..count).map(|k| Minion {
        id: format!("?{k}"),
        name: String::new(),
        action: Action::Meeting,
    });
    out.extend(unnamed);
    out
}

fn short_detail(detail: Option<&str>) -> Option<String> {
    let d = detail?.trim();
    if d.is_empty() {
        return None;
    }
    if d.chars().count() <= DETAIL_MAX {
        return Some(d.to_string());
    }
    Some(d.chars().take(DETAIL_MAX - 1).chain(['\u{2026}']).collect())
}

/// The tag: the detail while working, the turn duration once done (what a finished figure gets
/// asked).
fn tag_detail(pulse: Option<&PulseInfo>) -> Option<String> {
    let p = pulse?;
    short_detail(if p.status == Status::Done { p.dur.as_deref() } else { p.detail.as_deref() })
}

/// Blocked on the user (Electron's `waitKindOf(...) !== null`): the one definition in
/// [`wait_kind_of`], which the inbox and the escalation ask too.
fn blocked(p: &PulseInfo) -> bool {
    wait_kind_of(Some(p)).is_some()
}

/// `name — what it does`, then every Pulse field the tag cannot carry. The detail is whole here:
/// the one place a long command is readable.
pub fn agent_title(name: &str, pulse: Option<&PulseInfo>) -> String {
    let Some(p) = pulse else { return format!("{name} \u{2014} Terminal") };
    let what = if p.needs_approval && p.status != Status::Exited {
        APPROVAL_LABEL
    } else {
        p.label.as_str()
    };
    let mut parts = vec![match p.detail.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        Some(d) => format!("{what} {d}"),
        None => what.to_string(),
    }];
    // Written as JavaScript writes the number: a forged count of 1e300 reads "1e+300".
    let sub = subagents(p);
    if sub > 0.0 {
        parts.push(format!("{} subagent{}", js_number(sub), if sub == 1.0 { "" } else { "s" }));
    }
    for field in [&p.model, &p.mode, &p.dur] {
        if let Some(f) = field.as_deref().filter(|f| !f.is_empty()) {
            parts.push(f.to_string());
        }
    }
    format!("{name} \u{2014} {}", parts.join(" \u{b7} "))
}

/// One room per group, in order; inside a room the panes keep theirs. A room's colour comes from
/// `color_slots` when the caller keeps one ([`layout::assign_stable`] per room id, so
/// a closing tab recolours no other room), by index otherwise.
pub fn build_model(
    groups: &[GroupInput],
    color_slots: Option<&HashMap<String, usize>>,
) -> Vec<Room> {
    groups
        .iter()
        .enumerate()
        .map(|(idx, g)| Room {
            id: g.id.to_string(),
            name: g.name.to_string(),
            color: room_color(color_slots.and_then(|s| s.get(g.id)).copied().unwrap_or(idx)),
            agents: g
                .panes
                .iter()
                .map(|p| Agent {
                    id: p.leaf_id.to_string(),
                    name: p.name.to_string(),
                    action: action(p.pulse),
                    color: p.pulse.map_or(Status::Idle.color(), PulseInfo::color),
                    detail: tag_detail(p.pulse),
                    minions: minions(p.pulse),
                    title: agent_title(p.name, p.pulse),
                    waiting: p.pulse.is_some_and(blocked),
                    unseen: action(p.pulse) == Action::Done && !p.seen,
                })
                .collect(),
        })
        .collect()
}

/// The figures waiting on the user, in room and desk order: the number on the waiting chip and in
/// the window title.
pub fn waiting(rooms: &[Room]) -> Vec<&str> {
    rooms.iter().flat_map(|r| &r.agents).filter(|a| a.waiting).map(|a| a.id.as_str()).collect()
}

/// One part of the header's pill (#756): how many agents are in a state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Count {
    /// For its mark and colour; `Waiting` stands for every agent blocked on the user.
    pub status: Status,
    pub text: String,
}

/// An agent's state as the pill counts it. A plain shell and an ended one are no agent at work.
fn state(a: &Agent) -> Option<Status> {
    if a.waiting {
        return Some(Status::Waiting);
    }
    match a.action {
        Action::Terminal | Action::Away => None,
        Action::Idle => Some(Status::Idle),
        Action::Done => Some(Status::Done),
        Action::Wave | Action::Approval => Some(Status::Waiting),
        Action::Think
        | Action::Type
        | Action::Read
        | Action::Shell
        | Action::Tool
        | Action::Web
        | Action::Whiteboard
        | Action::Meeting
        | Action::Archive => Some(Status::Working),
    }
}

/// The pill: working, needs you, done, idle, each with its count, leaving out a state with none.
pub fn counts(rooms: &[Room]) -> Vec<Count> {
    const PARTS: [(Status, &str); 4] = [
        (Status::Working, "working"),
        (Status::Waiting, "needs you"),
        (Status::Done, "done"),
        (Status::Idle, "idle"),
    ];
    let states: Vec<Status> = rooms.iter().flat_map(|r| &r.agents).filter_map(state).collect();
    PARTS
        .iter()
        .filter_map(|&(status, word)| {
            let n = states.iter().filter(|s| **s == status).count();
            (n > 0).then(|| Count { status, text: format!("{n} {word}") })
        })
        .collect()
}

/// The office window's title. The count goes first: a taskbar cuts a long title from the right.
pub fn window_title(waiting: usize) -> String {
    let title = format!("{OFFICE_TITLE} \u{2014} Manifold");
    if waiting > 0 { format!("({waiting}) {title}") } else { title }
}

/// Whether Esc may interrupt this pane's agent: only mid-turn and not blocked on the user. On a
/// permission prompt Esc declines it, on a question it dismisses it, at the prompt it throws away
/// what the user typed. Ask again at the click, on the pane as it is then.
pub fn can_interrupt(pulse: Option<&PulseInfo>) -> bool {
    pulse.is_some_and(|p| p.status == Status::Working && !blocked(p))
}

/// What a figure's right-click entry does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    Reply,
    Interrupt,
    GoToPane,
    TearOff,
    Close,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
    pub action: MenuAction,
    pub label: &'static str,
    pub disabled: bool,
    pub separator_before: bool,
}

/// What a figure's menu is built from, read off the live pane when the menu opens.
#[derive(Clone, Copy, Debug)]
pub struct Figure {
    /// Something in the pane would read a reply (typed at its prompt or queued). Not a plain shell,
    /// an ended session or an SSH pane.
    pub can_reply: bool,
    /// [`can_interrupt`]: what Interrupt is offered for.
    pub working: bool,
    /// Out in its own window: no Open in new window, no Close pane (the sidebar's pane menu rule).
    pub detached: bool,
}

/// Go to pane · Reply… · Interrupt · Open in new window · Close pane (#583). Reply… is always
/// listed and greyed out where nothing would read it, so it keeps its place; Interrupt only while
/// the agent works; Open in new window only with tearing off available. Close pane is set apart
/// and not red: it arms and wants a second press, as in the pane menu.
pub fn figure_menu(f: Figure, tear_off: bool) -> Vec<MenuItem> {
    let item = |action, label| MenuItem { action, label, disabled: false, separator_before: false };
    let mut items = vec![
        item(MenuAction::GoToPane, "Go to pane"),
        MenuItem { disabled: !f.can_reply, ..item(MenuAction::Reply, "Reply\u{2026}") },
    ];
    if f.working {
        items.push(item(MenuAction::Interrupt, "Interrupt"));
    }
    if f.detached {
        return items;
    }
    if tear_off {
        items.push(MenuItem {
            separator_before: true,
            ..item(MenuAction::TearOff, "Open in new window")
        });
    }
    items.push(MenuItem { separator_before: true, ..item(MenuAction::Close, "Close pane") });
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use manifold_pulse::Sub;

    fn working(key: Key) -> PulseInfo {
        PulseInfo {
            status: Status::Working,
            key: Some(key),
            label: key.name().into(),
            ..PulseInfo::default()
        }
    }

    fn with(mut p: PulseInfo, f: impl FnOnce(&mut PulseInfo)) -> PulseInfo {
        f(&mut p);
        p
    }

    fn status(status: Status, key: Option<Key>, label: &str) -> PulseInfo {
        PulseInfo { status, key, label: label.into(), ..PulseInfo::default() }
    }

    fn waiting_input() -> PulseInfo {
        status(Status::Waiting, Some(Key::Input), "Input")
    }

    fn approval() -> PulseInfo {
        with(waiting_input(), |p| p.needs_approval = true)
    }

    fn exited() -> PulseInfo {
        status(Status::Exited, None, "Exited")
    }

    fn done() -> PulseInfo {
        status(Status::Done, Some(Key::Done), "Done")
    }

    fn pane<'a>(leaf_id: &'a str, name: &'a str, pulse: Option<&'a PulseInfo>) -> PaneInput<'a> {
        PaneInput { leaf_id, name, pulse, seen: false }
    }

    /// One room's agents, for the per-pane assertions.
    fn one(panes: Vec<PaneInput>) -> Vec<Agent> {
        build_model(&[GroupInput { id: "w", name: "w", panes }], None).remove(0).agents
    }

    #[test]
    fn every_working_key_has_its_own_drawing() {
        // The whole point of the scene: these must not collapse into one "busy" figure.
        let rows = [
            (Key::Thinking, Action::Think),
            (Key::Editing, Action::Type),
            (Key::Reading, Action::Read),
            (Key::Shell, Action::Shell),
            (Key::Tool, Action::Tool),
            (Key::Mcp, Action::Tool),
            (Key::Skill, Action::Tool),
            (Key::Web, Action::Web),
            (Key::Planning, Action::Whiteboard),
            (Key::Subagent, Action::Meeting),
            (Key::Compacting, Action::Archive),
        ];
        for (key, want) in rows {
            assert_eq!(action(Some(&working(key))), want, "{key:?}");
        }
        let distinct: std::collections::HashSet<_> = rows.iter().map(|r| r.1).collect();
        assert_eq!(distinct.len(), 9);
    }

    #[test]
    fn the_other_buckets_come_from_the_coarse_status() {
        assert_eq!(action(Some(&waiting_input())), Action::Wave);
        assert_eq!(action(Some(&done())), Action::Done);
        assert_eq!(action(Some(&status(Status::Idle, Some(Key::Ready), "Ready"))), Action::Idle);
        assert_eq!(action(Some(&status(Status::Idle, Some(Key::Idle), "Idle"))), Action::Idle);
        assert_eq!(action(Some(&exited())), Action::Away);
    }

    #[test]
    fn no_pulse_is_a_plain_terminal_not_an_idle_agent() {
        assert_eq!(action(None), Action::Terminal);
    }

    #[test]
    fn approval_wins_over_waiting_but_not_over_a_dead_shell() {
        assert_eq!(action(Some(&approval())), Action::Approval);
        // Nothing can be approved in a pane whose process is gone.
        assert_eq!(action(Some(&with(exited(), |p| p.needs_approval = true))), Action::Away);
    }

    #[test]
    fn working_without_a_drawing_of_its_own_is_the_generic_busy_figure() {
        assert_eq!(action(Some(&status(Status::Working, None, "x"))), Action::Tool);
        assert_eq!(action(Some(&status(Status::Working, Some(Key::Done), "x"))), Action::Tool);
    }

    #[test]
    fn minions_count_sub_while_working_and_the_subagent_key_is_at_least_one() {
        let minions = |p: Option<&PulseInfo>| minions(p).len();
        let sub = |key, n| with(working(key), |p| p.sub = Some(n));
        assert_eq!(minions(Some(&sub(Key::Thinking, 3.0))), 3);
        assert_eq!(minions(Some(&working(Key::Subagent))), 1);
        assert_eq!(minions(Some(&sub(Key::Subagent, 2.0))), 2);
        assert_eq!(minions(Some(&working(Key::Editing))), 0);
        // A finished or waiting pane has no subagents at the table.
        assert_eq!(minions(Some(&with(done(), |p| p.sub = Some(4.0)))), 0);
        assert_eq!(minions(Some(&with(waiting_input(), |p| p.sub = Some(4.0)))), 0);
        assert_eq!(minions(None), 0);
        // A forged line can carry -5 or 1e9; neither may become a loop count in the scene.
        assert_eq!(minions(Some(&sub(Key::Thinking, -5.0))), 0);
        assert_eq!(minions(Some(&sub(Key::Thinking, 2.7))), 2);
        assert_eq!(minions(Some(&sub(Key::Thinking, 1e9))), 6);
        assert_eq!(minions(Some(&sub(Key::Subagent, -1.0))), 1);
    }

    #[test]
    fn listed_subagents_sit_with_their_type_and_what_they_do() {
        let listed = |id: &str, kind: &str, key| Sub { id: id.into(), kind: kind.into(), key };
        let p = with(working(Key::Shell), |p| {
            p.sub = Some(3.0);
            p.subs = vec![listed("a1", "Explore", Some(Key::Reading)), listed("a2", "", None)];
        });
        let got: Vec<(String, String, Action)> =
            minions(Some(&p)).into_iter().map(|m| (m.id, m.name, m.action)).collect();
        let want = [
            ("a1".into(), "Explore".into(), Action::Read),
            ("a2".into(), String::new(), Action::Tool),
            // The count says three: the third is unnamed.
            ("?2".into(), String::new(), Action::Meeting),
        ];
        assert_eq!(got, want);
        // Never more than the table's seats, whatever the list says.
        let many = with(working(Key::Shell), |p| {
            p.subs = (0..9).map(|n| listed(&format!("a{n}"), "", None)).collect();
        });
        assert_eq!(minions(Some(&many)).len(), 6);
        // Done: nobody at the table.
        assert!(minions(Some(&with(done(), |d| d.subs = p.subs.clone()))).is_empty());
    }

    #[test]
    fn the_model_keeps_input_order_and_carries_the_pulse_colour() {
        let editing = with(working(Key::Editing), |p| p.detail = Some("badge.ts".into()));
        let ask = approval();
        let m = one(vec![
            pane("b", "api", Some(&editing)),
            pane("a", "shell", None),
            pane("c", "ask", Some(&ask)),
        ]);
        assert_eq!(m.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["b", "a", "c"]);
        assert_eq!((m[0].name.as_str(), m[0].action), ("api", Action::Type));
        assert_eq!((m[0].detail.as_deref(), m[0].minions.len()), (Some("badge.ts"), 0));
        assert_eq!(m[0].color, Status::Working.color());
        assert_eq!(
            (m[1].action, m[1].color, m[1].detail.as_deref()),
            (Action::Terminal, Status::Idle.color(), None)
        );
        // The approval colour is the header's and the sidebar dot's.
        assert_eq!(m[2].color, ask.color());
    }

    #[test]
    fn one_room_per_group_in_order_each_in_its_own_colour() {
        let groups = [
            GroupInput { id: "ws-1", name: "Manifold", panes: vec![pane("a", "a", None)] },
            GroupInput { id: "tab:1", name: "Tab 2", panes: vec![] },
            GroupInput {
                id: "ws-2",
                name: "reels",
                panes: vec![pane("b", "b", None), pane("c", "c", None)],
            },
        ];
        let m = build_model(&groups, None);
        let rooms: Vec<_> =
            m.iter().map(|r| (r.id.as_str(), r.name.as_str(), r.agents.len())).collect();
        assert_eq!(rooms, [("ws-1", "Manifold", 1), ("tab:1", "Tab 2", 0), ("ws-2", "reels", 2)]);
        assert_eq!(
            m.iter().map(|r| r.color).collect::<Vec<_>>(),
            [room_color(0), room_color(1), room_color(2)]
        );
        assert!(m[0].color != m[1].color && m[1].color != m[2].color && m[0].color != m[2].color);
        // Room colours cycle past the palette.
        assert_eq!(room_color(ROOM_COLORS.len()), ROOM_COLORS[0]);
        assert_eq!(room_color(ROOM_COLORS.len() - 1), ROOM_COLORS[7]);
    }

    #[test]
    fn a_long_detail_is_shortened_and_a_blank_one_dropped() {
        let long = "npm run something-very-long --with --many --flags";
        let shell = |d: &str| with(working(Key::Shell), |p| p.detail = Some(d.into()));
        let (x, y) = (shell(long), shell("   "));
        let m = one(vec![pane("x", "x", Some(&x)), pane("y", "y", Some(&y))]);
        let tag = m[0].detail.as_deref().unwrap();
        assert_eq!(tag.chars().count(), DETAIL_MAX);
        assert!(tag.ends_with('\u{2026}') && tag.starts_with(&long[..10]));
        assert_eq!(m[1].detail, None);
        // Exactly at the cap: untouched, no ellipsis.
        let exact = shell(&"x".repeat(DETAIL_MAX));
        assert_eq!(one(vec![pane("z", "z", Some(&exact))])[0].detail, Some("x".repeat(DETAIL_MAX)));
    }

    #[test]
    fn a_cut_detail_never_splits_a_character() {
        let wide = with(working(Key::Shell), |p| p.detail = Some("\u{e4}".repeat(40)));
        let tag = one(vec![pane("x", "x", Some(&wide))])[0].detail.clone().unwrap();
        assert_eq!(tag, format!("{}\u{2026}", "\u{e4}".repeat(DETAIL_MAX - 1)));
        // Counted in characters, not UTF-16 units: Electron would keep only half of the emoji.
        let emoji = |d: String| with(working(Key::Shell), |p| p.detail = Some(d));
        let fits = format!("{}\u{1F600}\u{1F600}", "a".repeat(24));
        assert_eq!(one(vec![pane("y", "y", Some(&emoji(fits.clone())))])[0].detail, Some(fits));
        let long = emoji(format!("{}\u{1F600}\u{1F600}\u{1F600}", "a".repeat(24)));
        let tag = one(vec![pane("z", "z", Some(&long))])[0].detail.clone().unwrap();
        assert_eq!(tag, format!("{}\u{1F600}\u{2026}", "a".repeat(24)));
    }

    #[test]
    fn no_workspace_is_an_empty_office() {
        assert!(build_model(&[], None).is_empty());
        assert_eq!(OFFICE_TITLE, "Headquarters");
    }

    #[test]
    fn a_done_agent_shows_its_turn_duration() {
        let timed = with(done(), |p| p.dur = Some("4m12s".into()));
        assert_eq!(one(vec![pane("d", "d", Some(&timed))])[0].detail.as_deref(), Some("4m12s"));
        assert_eq!(one(vec![pane("e", "e", Some(&done()))])[0].detail, None);
        // Done, the tag is the duration or nothing: the turn's last detail is stale.
        let said = with(done(), |p| p.detail = Some("ran the tests".into()));
        assert_eq!(one(vec![pane("f", "f", Some(&said))])[0].detail, None);
    }

    #[test]
    fn the_title_counts_subagents_only_mid_turn_as_javascript_writes_the_number() {
        let thinking = |sub: f64| {
            with(working(Key::Thinking), |p| {
                p.label = "Thinking".into();
                p.sub = Some(sub);
            })
        };
        let title = |sub: f64| agent_title("z", Some(&thinking(sub)));
        assert_eq!(title(1.0), "z \u{2014} Thinking \u{b7} 1 subagent");
        assert_eq!(title(3.0), "z \u{2014} Thinking \u{b7} 3 subagents");
        // Electron's answers for a forged count past 2^53.
        assert_eq!(title(1e300), "z \u{2014} Thinking \u{b7} 1e+300 subagents");
        assert_eq!(
            title(2f64.powi(60)),
            "z \u{2014} Thinking \u{b7} 1152921504606847000 subagents"
        );
        // A question holds the turn: nothing runs, whatever the line still says.
        assert_eq!(
            agent_title("z", Some(&with(waiting_input(), |p| p.sub = Some(3.0)))),
            "z \u{2014} Input"
        );
        // A dead shell is not asking for approval.
        let gone = with(exited(), |p| p.needs_approval = true);
        assert_eq!(agent_title("z", Some(&gone)), "z \u{2014} Exited");
    }

    #[test]
    fn the_title_names_the_pane_what_it_does_and_the_rest_of_pulse() {
        let editing = with(working(Key::Editing), |p| {
            p.label = "Editing".into();
            p.detail = Some("office-scene.ts".into());
            p.model = Some("claude-opus-4-8".into());
            p.mode = Some("PLAN".into());
            p.dur = Some("1m4s".into());
        });
        assert_eq!(
            agent_title("Agent 1", Some(&editing)),
            "Agent 1 \u{2014} Editing office-scene.ts \u{b7} claude-opus-4-8 \u{b7} PLAN \u{b7} 1m4s"
        );
        let thinking = with(working(Key::Thinking), |p| p.label = "Thinking".into());
        assert_eq!(agent_title("Agent 2", Some(&thinking)), "Agent 2 \u{2014} Thinking");
        assert_eq!(agent_title("shell", None), "shell \u{2014} Terminal");
        assert_eq!(agent_title("x", Some(&exited())), "x \u{2014} Exited");
        // Approval is the one state whose label the hook does not carry.
        assert_eq!(agent_title("y", Some(&approval())), "y \u{2014} Needs approval");
        let subs = |key, label: &str, n| {
            with(working(key), |p| {
                p.label = label.into();
                p.sub = Some(n);
            })
        };
        assert_eq!(
            agent_title("z", Some(&subs(Key::Subagent, "Subagent", 3.0))),
            "z \u{2014} Subagent \u{b7} 3 subagents"
        );
        assert_eq!(
            agent_title("z", Some(&subs(Key::Thinking, "Thinking", 1.0))),
            "z \u{2014} Thinking \u{b7} 1 subagent"
        );
        // An empty mode says nothing, as JavaScript's `if (pulse.mode)`.
        let quiet = with(thinking, |p| p.mode = Some(String::new()));
        assert_eq!(agent_title("q", Some(&quiet)), "q \u{2014} Thinking");
    }

    #[test]
    fn every_agent_carries_that_title() {
        let shell = with(working(Key::Shell), |p| {
            p.label = "Shell".into();
            p.detail = Some("npm test".into());
        });
        assert_eq!(
            one(vec![pane("a", "Agent 1", Some(&shell))])[0].title,
            "Agent 1 \u{2014} Shell npm test"
        );
    }

    #[test]
    fn room_colours_come_from_the_slot_map_so_a_closed_tab_recolours_nobody() {
        let groups = [
            GroupInput { id: "a", name: "a", panes: vec![] },
            GroupInput { id: "c", name: "c", panes: vec![] },
        ];
        let colors =
            |slots| build_model(&groups, slots).iter().map(|r| r.color).collect::<Vec<_>>();
        assert_eq!(colors(None), [room_color(0), room_color(1)]);
        // 'c' keeps the third colour it had before 'b' closed.
        let slots = HashMap::from([("a".to_string(), 0), ("c".to_string(), 2)]);
        assert_eq!(colors(Some(&slots)), [room_color(0), room_color(2)]);
    }

    #[test]
    fn a_figure_waits_on_a_permission_prompt_or_a_question() {
        let (appr, ask, done) = (approval(), waiting_input(), done());
        // An approval prompt can be up while the turn still reads as working: it waits too.
        let busy_appr = with(working(Key::Shell), |p| p.needs_approval = true);
        let busy = working(Key::Editing);
        let idle = status(Status::Idle, Some(Key::Ready), "Ready");
        let gone = exited();
        let m = one(vec![
            pane("appr", "a", Some(&appr)),
            pane("ask", "b", Some(&ask)),
            pane("busy-appr", "c", Some(&busy_appr)),
            pane("busy", "d", Some(&busy)),
            pane("done", "e", Some(&done)),
            pane("idle", "f", Some(&idle)),
            pane("gone", "g", Some(&gone)),
            pane("shell", "h", None),
        ]);
        let waits: Vec<_> = m.iter().filter(|a| a.waiting).map(|a| a.id.as_str()).collect();
        assert_eq!(waits, ["appr", "ask", "busy-appr"]);
    }

    #[test]
    fn waiting_lists_every_room_in_room_and_desk_order() {
        let (busy, ask, appr) = (working(Key::Editing), waiting_input(), approval());
        let groups = [
            GroupInput {
                id: "r1",
                name: "r1",
                panes: vec![pane("x", "x", Some(&busy)), pane("y", "y", Some(&ask))],
            },
            GroupInput { id: "r2", name: "r2", panes: vec![] },
            GroupInput { id: "r3", name: "r3", panes: vec![pane("z", "z", Some(&appr))] },
        ];
        assert_eq!(waiting(&build_model(&groups, None)), ["y", "z"]);
        assert!(waiting(&[]).is_empty());
    }

    #[test]
    fn the_pill_counts_the_agents_by_state_and_leaves_out_a_state_with_none() {
        let (busy, think, ask, appr, fin) =
            (working(Key::Editing), working(Key::Thinking), waiting_input(), approval(), done());
        let busy_appr = with(working(Key::Shell), |p| p.needs_approval = true);
        let ready = status(Status::Idle, Some(Key::Ready), "Ready");
        let gone = exited();
        let groups = [
            GroupInput {
                id: "r1",
                name: "r1",
                panes: vec![
                    pane("a", "a", Some(&busy)),
                    pane("b", "b", Some(&ask)),
                    pane("c", "c", Some(&fin)),
                    pane("d", "d", None),
                ],
            },
            GroupInput {
                id: "r2",
                name: "r2",
                panes: vec![
                    pane("e", "e", Some(&think)),
                    pane("f", "f", Some(&appr)),
                    pane("g", "g", Some(&busy_appr)),
                    pane("h", "h", Some(&ready)),
                    pane("i", "i", Some(&gone)),
                ],
            },
        ];
        let parts = counts(&build_model(&groups, None));
        let texts: Vec<&str> = parts.iter().map(|c| c.text.as_str()).collect();
        // A prompt up mid-turn needs the user, not working; a plain and an ended shell count not.
        assert_eq!(texts, ["2 working", "3 needs you", "1 done", "1 idle"]);
        let statuses: Vec<Status> = parts.iter().map(|c| c.status).collect();
        assert_eq!(statuses, [Status::Working, Status::Waiting, Status::Done, Status::Idle]);
        // Only the states some agent is in.
        let few = one(vec![pane("a", "a", Some(&fin)), pane("b", "b", None)]);
        let few = counts(&[Room { id: "r".into(), name: "r".into(), color: 0, agents: few }]);
        assert_eq!(few, [Count { status: Status::Done, text: "1 done".into() }]);
        assert!(counts(&[]).is_empty());
    }

    #[test]
    fn a_done_agent_is_unseen_until_its_pane_is_looked_at() {
        let (fin, busy) = (done(), working(Key::Editing));
        let m = one(vec![
            pane("new", "a", Some(&fin)),
            PaneInput { seen: true, ..pane("seen", "b", Some(&fin)) },
            pane("busy", "c", Some(&busy)),
            pane("shell", "d", None),
        ]);
        let unseen: Vec<_> = m.iter().filter(|a| a.unseen).map(|a| a.id.as_str()).collect();
        assert_eq!(unseen, ["new"]);
        // An approval prompt over a Done line is no finished turn.
        let appr = with(done(), |p| p.needs_approval = true);
        assert!(!one(vec![pane("x", "x", Some(&appr))])[0].unseen);
    }

    #[test]
    fn the_window_title_carries_the_count_first() {
        assert_eq!(window_title(0), "Headquarters \u{2014} Manifold");
        assert_eq!(window_title(1), "(1) Headquarters \u{2014} Manifold");
        assert_eq!(window_title(2), "(2) Headquarters \u{2014} Manifold");
    }

    #[test]
    fn interrupt_only_for_an_agent_mid_turn_that_nothing_blocks() {
        for key in [Key::Thinking, Key::Editing, Key::Shell, Key::Subagent, Key::Compacting] {
            assert!(can_interrupt(Some(&working(key))), "{key:?}");
        }
        // Esc on a permission prompt declines it, on a question dismisses it.
        assert!(!can_interrupt(Some(&with(working(Key::Shell), |p| p.needs_approval = true))));
        assert!(!can_interrupt(Some(&approval())));
        assert!(!can_interrupt(Some(&waiting_input())));
        // At its prompt, finished, ended or gone, Esc interrupts nothing.
        assert!(!can_interrupt(Some(&done())));
        assert!(!can_interrupt(Some(&status(Status::Idle, Some(Key::Ready), "Ready"))));
        assert!(!can_interrupt(Some(&status(Status::Idle, Some(Key::Idle), "Idle"))));
        assert!(!can_interrupt(Some(&exited())));
        assert!(!can_interrupt(None));
    }

    fn labels(items: &[MenuItem]) -> Vec<&str> {
        items.iter().map(|i| i.label).collect()
    }

    const AT_PROMPT: Figure = Figure { can_reply: true, working: false, detached: false };

    #[test]
    fn a_docked_agent_at_its_prompt_gets_reply_go_and_the_pane_half() {
        let items = figure_menu(AT_PROMPT, true);
        assert_eq!(
            labels(&items),
            ["Go to pane", "Reply\u{2026}", "Open in new window", "Close pane"]
        );
        assert!(!items[1].disabled);
        let actions: Vec<_> = items.iter().map(|i| i.action).collect();
        assert_eq!(
            actions,
            [MenuAction::GoToPane, MenuAction::Reply, MenuAction::TearOff, MenuAction::Close]
        );
    }

    #[test]
    fn interrupt_is_listed_only_while_the_agent_works() {
        let busy = Figure { working: true, ..AT_PROMPT };
        assert_eq!(
            labels(&figure_menu(busy, true)),
            ["Go to pane", "Reply\u{2026}", "Interrupt", "Open in new window", "Close pane"]
        );
        assert!(!labels(&figure_menu(AT_PROMPT, true)).contains(&"Interrupt"));
        assert_eq!(figure_menu(busy, true)[2].action, MenuAction::Interrupt);
    }

    #[test]
    fn reply_stays_listed_but_greyed_out_where_nothing_would_read_it() {
        let items = figure_menu(Figure { can_reply: false, ..AT_PROMPT }, true);
        assert_eq!((items[1].action, items[1].disabled), (MenuAction::Reply, true));
    }

    #[test]
    fn close_pane_and_the_window_row_are_set_apart() {
        let items = figure_menu(AT_PROMPT, true);
        assert!(items.last().unwrap().separator_before);
        assert!(items[2].separator_before);
    }

    #[test]
    fn the_pane_half_follows_the_sidebars_pane_menu() {
        // A pane already in its own window gets neither; without tearing off no Open in new window.
        let out = Figure { detached: true, ..AT_PROMPT };
        assert_eq!(labels(&figure_menu(out, true)), ["Go to pane", "Reply\u{2026}"]);
        assert_eq!(labels(&figure_menu(out, false)), ["Go to pane", "Reply\u{2026}"]);
        assert_eq!(
            labels(&figure_menu(AT_PROMPT, false)),
            ["Go to pane", "Reply\u{2026}", "Close pane"]
        );
    }
}
