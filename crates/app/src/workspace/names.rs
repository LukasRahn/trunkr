//! What a pane and a tab are called, for every place that says it: the sidebar, the strip, the
//! headers, Ctrl+K, the bell, messages, cards, a torn-off window, and the agents' tools.
//!
//! A pane goes by the name somebody gave it: the title of its tab, where it is alone in it, then its
//! own, from its user, its agent (`name_pane`), the title of the conversation in it or the server it
//! is on ([`trunkr_core::layout::given_name`]). Without one it goes by what it is: an agent by its
//! product, a shell by the command it runs or by itself, a page by its title. Those that read the same
//! in one checkout are counted from the second on ([`Numbers`]). What a pane runs can change at any
//! time, so agents call it by its handle ([`Workspace::pane_handle`]).

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{App, Context, SharedString};
use trunkr_core::agent_tools::title_pane_name;
use trunkr_core::agents::{AGENTS, of_line};
use trunkr_core::browser_pane::is_browser_leaf;
use trunkr_core::layout::{self, PaneId, given_name, number_of};
use trunkr_core::pane_names::{clamp_pane_name, free_pane_name, handle};
use trunkr_core::shell::ShellKind;
use trunkr_core::tree::{Node, all_leaves, id_of};
use trunkr_core::window_layout::{Block, is_block_leaf, pane_block};

use super::Workspace;

/// How many former names of a pane its agents still find it by.
const FORMER: usize = 8;

/// A shell at rest, by the name it goes by. `own`: the user's own shell, where the kind leaves it
/// to the system.
pub(super) fn shell_name(kind: ShellKind, own: impl FnOnce() -> PathBuf) -> SharedString {
    match kind {
        ShellKind::System if !cfg!(windows) => {
            own().file_name().unwrap_or_default().to_string_lossy().into_owned().into()
        }
        ShellKind::System | ShellKind::Pwsh | ShellKind::Powershell => "PowerShell".into(),
        ShellKind::Cmd => "Command Prompt".into(),
        ShellKind::Wsl => "WSL".into(),
        ShellKind::Zsh | ShellKind::Bash | ShellKind::Sh | ShellKind::Fish => kind.as_str().into(),
    }
}

/// `label` and the number at its end that tells it from others of that name, " (2)", or "".
pub(super) fn split_number(label: &str) -> (&str, &str) {
    let digits = |(_, n): (&str, &str)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
    let open =
        label.strip_suffix(')').and_then(|rest| rest.rsplit_once(" (").filter(|&at| digits(at)));
    label.split_at(open.map_or(label.len(), |(own, _)| own.len()))
}

fn same(a: &str, b: &str) -> bool {
    a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
}

/// Whether a pane with leaf `leaf` shows a block, and which one this version knows.
fn block_of(leaf: Option<&Node>) -> Option<Option<Block>> {
    leaf.filter(|leaf| is_block_leaf(leaf)).map(pane_block)
}

/// Which of the panes that read the same in one checkout is which: "PowerShell", "PowerShell (2)".
/// One keeps its number while another has one too, so no name changes because a pane opens, and a
/// shell has its own again once its command is over. The last one of a name is the first again.
#[derive(Default)]
pub(super) struct Numbers(HashMap<PaneId, Held>);

#[derive(Default)]
struct Held {
    /// The folder of the checkout it counts in; empty for the tabs of none.
    place: String,
    /// The numbers it has, by the name each goes with: of now, and at rest.
    names: Vec<(SharedString, u32)>,
}

/// A pane among those it stands beside.
struct Beside {
    pane: PaneId,
    name: SharedString,
    /// Somebody gave it the name: it has no number, and nobody else goes by the name alone.
    given: bool,
    /// What it is called once its command is over.
    at_rest: Option<SharedString>,
}

impl Beside {
    fn reads(&self, name: &str) -> bool {
        same(&self.name, name)
    }
}

impl Numbers {
    fn of(&self, pane: PaneId, place: &str, name: &str) -> Option<u32> {
        let held = self.0.get(&pane).filter(|held| held.place == place)?;
        held.names.iter().find(|(own, _)| same(own, name)).map(|(_, n)| *n)
    }

    /// Counts the panes of the checkout at `place`, in the order the sidebar has them.
    fn count(&mut self, place: &str, panes: &[Beside]) {
        self.0.retain(|id, held| held.place != place || panes.iter().any(|p| p.pane == *id));
        for p in panes {
            let held = self.0.entry(p.pane).or_default();
            if held.place != place {
                *held = Held { place: place.to_owned(), names: Vec::new() };
            }
            let at_rest = |name: &str| p.at_rest.as_ref().is_some_and(|rest| same(rest, name));
            held.names.retain(|(name, _)| !p.given && same(name, &p.name) || at_rest(name));
        }
        for p in panes.iter().filter(|p| !p.given) {
            let another = |q: &Beside| {
                q.pane != p.pane && (q.reads(&p.name) || self.of(q.pane, place, &p.name).is_some())
            };
            if !panes.iter().any(another)
                && let Some(held) = self.0.get_mut(&p.pane)
            {
                held.names.retain(|(name, _)| !same(name, &p.name));
            }
            if self.of(p.pane, place, &p.name).is_some() {
                continue;
            }
            let given = panes.iter().any(|other| other.given && other.reads(&p.name));
            let taken = |n| {
                n == 1 && given || panes.iter().any(|q| self.of(q.pane, place, &p.name) == Some(n))
            };
            let n = (1..).find(|&n| !taken(n)).unwrap_or(1);
            self.0.entry(p.pane).or_default().names.push((p.name.clone(), n));
        }
    }
}

impl Workspace {
    /// Pane `pane`'s leaf, in its tab or in the window of its own it is out in.
    pub(super) fn leaf(&self, pane: PaneId) -> Option<&Node> {
        self.tabs.leaf(pane).or_else(|| self.detached_leaf(pane))
    }

    /// The name somebody gave pane `pane`.
    pub(super) fn given_name(&self, pane: PaneId) -> Option<&str> {
        given_name(self.leaf(pane)?)
    }

    /// Every pane of the window but `pane`, by its leaf.
    pub(super) fn leaves_but(&self, pane: PaneId) -> impl Iterator<Item = (PaneId, &Node)> {
        let torn_off = self.detached.panes.values().map(|d| &d.leaf);
        let leaves = self.tabs.iter().flat_map(all_leaves).chain(torn_off);
        let id = |leaf: &Node| layout::pane_of(id_of(leaf));
        leaves.filter_map(move |leaf| Some((id(leaf)?, leaf))).filter(move |(id, _)| *id != pane)
    }

    /// The panes of tab `index` by their leaves, those out in windows of their own too.
    fn leaves_in_tab(&self, index: usize) -> impl Iterator<Item = (PaneId, &Node)> {
        let key = self.tabs.tab_key(index);
        let out = self.detached.panes.iter().filter(move |(_, d)| key == Some(d.tab));
        let leaves = self.tabs.tab(index).map(|tab| all_leaves(&tab.tree)).unwrap_or_default();
        let there = leaves.into_iter().filter_map(|l| Some((layout::pane_of(id_of(l))?, l)));
        there.chain(out.map(|(&id, d)| (id, &d.leaf)))
    }

    /// Whether `pane` shows a block, and which one this version knows, wherever the pane is.
    fn shows_block(&self, pane: PaneId) -> Option<Option<Block>> {
        block_of(self.leaf(pane))
    }

    /// What pane `pane` with leaf `leaf` is, for one nobody named.
    fn by_itself(&self, pane: PaneId, leaf: Option<&Node>, cx: &App) -> SharedString {
        if let Some(block) = block_of(leaf) {
            return block.map_or("Terminal", Block::name).into();
        }
        if leaf.is_some_and(is_browser_leaf) {
            return self.page_name(pane, cx);
        }
        if let Some(agent) = self.agent_of(pane, cx) {
            return agent.name.into();
        }
        let Some(p) = self.panes.get(&pane) else { return "Terminal".into() };
        match p.view.read(cx).command() {
            // Typed at the prompt: it says so itself in a moment.
            Some(command) => of_line(&command).map_or(command, |agent| agent.name.into()),
            None => p.shell.clone(),
        }
    }

    /// The name pane `pane` goes by where somebody gave it one: the title of the tab it is alone in,
    /// else its own. A block is what it shows, whatever its leaf says.
    pub(super) fn somebodys_name(&self, pane: PaneId) -> Option<&str> {
        if let Some(index) = self.titled_alone(pane) {
            return self.tabs.given_title(index);
        }
        let leaf = self.leaf(pane)?;
        given_name(leaf).filter(|_| block_of(Some(leaf)).is_none())
    }

    /// The tab pane `pane` is alone in, where that has a title of its own.
    fn titled_alone(&self, pane: PaneId) -> Option<usize> {
        let index = self.tab_index_of_pane(pane)?;
        self.tabs.given_title(index)?;
        (self.leaves_in_tab(index).count() == 1).then_some(index)
    }

    /// What pane `pane` is, with its number while another one of its checkout reads the same.
    ///
    /// Every row, tab and header asks in every frame: the first one of a name is known at once.
    fn numbered(&self, pane: PaneId, cx: &App) -> SharedString {
        let label = self.by_itself(pane, self.leaf(pane), cx);
        let block = self.shows_block(pane).is_some();
        let Some(index) = self.tab_index_of_pane(pane).filter(|_| !block) else { return label };
        let spot = self.spot_of_tab(index);
        let checkout = spot.and_then(|(p, c)| self.projects.built.get(p)?.checkouts.get(c));
        let place = checkout.map_or("", |checkout| checkout.folder.as_str());
        if self.numbers.borrow().of(pane, place, &label) == Some(1) {
            return label;
        }
        let tabs = (0..self.tabs.count()).filter(|&tab| self.spot_of_tab(tab) == spot);
        let panes = tabs.flat_map(|tab| self.leaves_in_tab(tab));
        let beside: Vec<Beside> = panes.map(|(id, leaf)| self.beside(id, leaf, cx)).collect();
        let mut numbers = self.numbers.borrow_mut();
        numbers.count(place, &beside);
        let another = beside.iter().any(|other| other.pane != pane && other.reads(&label));
        match numbers.of(pane, place, &label).filter(|_| another) {
            None | Some(1) => label,
            Some(n) => format!("{label} ({n})").into(),
        }
    }

    fn beside(&self, pane: PaneId, leaf: &Node, cx: &App) -> Beside {
        let given = self.somebodys_name(pane);
        Beside {
            pane,
            given: given.is_some() || block_of(Some(leaf)).is_some(),
            name: match given {
                Some(name) => name.to_owned().into(),
                None => self.by_itself(pane, Some(leaf), cx),
            },
            at_rest: self.panes.get(&pane).map(|p| p.shell.clone()),
        }
    }

    /// What pane `pane` is called wherever the user reads it.
    pub(super) fn pane_label(&self, pane: PaneId, cx: &App) -> SharedString {
        let given = self.somebodys_name(pane).map(|name| name.to_owned().into());
        given.unwrap_or_else(|| self.numbered(pane, cx))
    }

    /// What tab `index` is called: as somebody titled it, else as its only pane, or its first one.
    pub(super) fn tab_label(&self, index: usize, cx: &App) -> SharedString {
        if let Some(title) = self.tabs.given_title(index) {
            return title.to_owned().into();
        }
        match self.panes_in_tab(index).first() {
            Some(&first) => self.pane_label(first, cx),
            None => self.tabs.title(index).to_owned().into(),
        }
    }

    /// Whether pane `pane` goes by the title of the page in it.
    fn goes_by_page(&self, pane: PaneId) -> bool {
        self.is_browser(pane) && self.somebodys_name(pane).is_none()
    }

    /// As [`Self::pane_label`], for an agent. A page's title is what the page says, and tells what
    /// the user looks at: an agent hears of it through `read_page` alone.
    pub(super) fn label_for_agents(&self, pane: PaneId, cx: &App) -> String {
        match self.goes_by_page(pane) {
            true => self.pane_handle(pane, cx),
            false => self.pane_label(pane, cx).to_string(),
        }
    }

    /// As [`Self::tab_label`], for an agent.
    pub(super) fn tab_label_for_agents(&self, index: usize, cx: &App) -> String {
        let first = self.panes_in_tab(index).first().copied();
        let page = first.filter(|_| self.tabs.given_title(index).is_none());
        match page.filter(|&pane| self.goes_by_page(pane)) {
            Some(page) => self.pane_handle(page, cx),
            None => self.tab_label(index, cx).to_string(),
        }
    }

    /// What kind of pane `pane` is, in the handle of one nobody named.
    fn kind(&self, pane: PaneId, cx: &App) -> &'static str {
        match self.shows_block(pane) {
            Some(block) => block.map_or("Terminal", Block::name),
            None if self.leaf(pane).is_some_and(is_browser_leaf) => "Page",
            None => self.agent_of(pane, cx).map_or("Terminal", |agent| agent.name),
        }
    }

    /// What agents call pane `pane` by: no other pane of the window has it, and it does not follow
    /// what the pane runs.
    pub(super) fn pane_handle(&self, pane: PaneId, cx: &App) -> String {
        let Some(leaf) = self.leaf(pane) else { return String::new() };
        let given = given_name(leaf).filter(|_| self.shows_block(pane).is_none());
        let alone = given.is_some_and(|name| !self.name_taken(pane, name, cx));
        handle(given, alone, self.kind(pane, cx), number_of(leaf).unwrap_or(pane))
    }

    /// What a card calls pane `pane`: what its header does, or its handle where somebody gave
    /// another pane the same name.
    pub(super) fn name_on_card(&self, pane: PaneId, cx: &App) -> String {
        let label = self.pane_label(pane, cx);
        match self.given_name(pane) {
            Some(own) if *own == *label => self.pane_handle(pane, cx),
            _ => label.to_string(),
        }
    }

    /// Whether another pane than `pane` is called `name`, whatever its case: its own name, or the
    /// handle of one nobody named.
    pub(super) fn name_taken(&self, pane: PaneId, name: &str, cx: &App) -> bool {
        self.leaves_but(pane).any(|(other, leaf)| match given_name(leaf) {
            Some(given) => same(given, name),
            None => number_of(leaf)
                .is_some_and(|n| same(&handle(None, false, self.kind(other, cx), n), name)),
        })
    }

    /// Pane `pane` gets `name` from `by`, for the conversation `sid` where it is about one
    /// (`Tabs::rename_by`), wherever the pane is. Whether anything changed.
    pub(super) fn name_pane_by(
        &mut self,
        pane: PaneId,
        name: &str,
        by: &str,
        sid: Option<&str>,
    ) -> bool {
        let was = self.given_name(pane).map(str::to_owned);
        let mut changed = false;
        self.edit_leaf(pane, |tabs| changed = tabs.rename_by(pane, name, by, sid));
        self.was_called(pane, was);
        changed
    }

    /// Takes pane `pane`'s name away. Whether it had one.
    pub(super) fn unname_pane(&mut self, pane: PaneId) -> bool {
        let was = self.given_name(pane).map(str::to_owned);
        let mut changed = false;
        self.edit_leaf(pane, |tabs| changed = tabs.unname(pane));
        self.was_called(pane, was);
        changed
    }

    /// The user names pane `pane`: blank, it goes back to what it is called by itself. Alone in a tab
    /// with a title, the two have one name.
    pub(super) fn rename_pane(&mut self, pane: PaneId, typed: &str, cx: &mut Context<Self>) {
        let titled = self.titled_alone(pane);
        if let Some(index) = titled.filter(|_| typed.trim().is_empty()) {
            self.tabs.untitle(index);
        }
        if titled.is_some() && !typed.trim().is_empty() {
            self.rename_workspace_tab(pane, &clamp_pane_name(typed), cx);
        } else if !typed.trim().is_empty() {
            self.name_pane_by(pane, typed, "user", None);
        } else if self.unname_pane(pane) {
            let server = self.panes.get(&pane).and_then(|p| p.named_after()).map(str::to_owned);
            self.edit_leaf(pane, |tabs| {
                tabs.name_by_server(pane, server.as_deref());
            });
            self.name_from_title(pane);
        }
        cx.notify();
    }

    /// Pane `pane` started: a name that was about a conversation holds only where that one goes on.
    /// `attached`: its program ran on, and its conversation is not over because it is not known. Nor is
    /// one on a server, whose terminal says itself what became of it.
    pub(super) fn name_at_start(&mut self, pane: PaneId, attached: bool, cx: &mut Context<Self>) {
        let Some(p) = self.panes.get(&pane) else { return };
        let on = p.agent.conversation().map(|(_, id)| id);
        let there = p.launch.ssh_session.is_some();
        if on.is_some() || !attached && !there {
            self.name_is_about(pane, on.as_deref());
        }
        self.look_for_title(pane, cx);
    }

    /// Pane `pane` is in conversation `on` now, or in none: a name that was about another one goes,
    /// a title it was given before its conversation began is this one's. A name without a
    /// conversation that an agent gave the pane from outside stays.
    pub(super) fn name_is_about(&mut self, pane: PaneId, on: Option<&str>) {
        let own = self.panes.get_mut(&pane);
        let own = own.is_some_and(|p| std::mem::take(&mut p.agent.named_itself));
        let Some(leaf) = self.leaf(pane) else { return };
        let own = own && layout::named_by(leaf) == Some("agent");
        let titled = layout::named_by(leaf) == Some("title");
        let about = layout::named_in(leaf).map(str::to_owned);
        let name = given_name(leaf).unwrap_or_default().to_owned();
        match (about, on) {
            (Some(about), Some(on)) if about == on => {}
            (Some(_), _) => {
                self.unname_pane(pane);
            }
            (None, Some(on)) if titled => {
                self.name_pane_by(pane, &name, "title", Some(on));
            }
            (None, Some(on)) if own => {
                self.name_pane_by(pane, &name, "agent", Some(on));
            }
            (None, None) if titled || own => {
                self.unname_pane(pane);
            }
            (None, _) => {}
        }
    }

    /// Pane `pane` is named after the title of the conversation it is in, unless the user named it
    /// or that conversation's agent did. Whether its name changed.
    pub(super) fn name_from_title(&mut self, pane: PaneId) -> bool {
        let Some(agent) = self.panes.get(&pane).map(|p| &p.agent) else { return false };
        let Some(((_, sid), title)) = agent.conversation().zip(agent.title.as_deref()) else {
            return false;
        };
        let Some(name) = title_pane_name(title) else { return false };
        let Some(leaf) = self.leaf(pane) else { return false };
        let given = given_name(leaf);
        let agents = given.is_some() && layout::named_by(leaf) == Some("agent");
        // "Fix login (2)" stays that while its title does.
        let has = given.is_some_and(|given| {
            let rest = given.strip_prefix(name.as_str());
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(" ("))
        });
        if agents || layout::user_named(leaf) || has && layout::named_by(leaf) == Some("title") {
            return false;
        }
        let name = free_pane_name(&name, |name| self.name_taken_by_name(pane, name));
        self.name_pane_by(pane, &name, "title", Some(&sid))
    }

    /// Whether another pane than `pane` was given the name `name`, whatever its case.
    fn name_taken_by_name(&self, pane: PaneId, name: &str) -> bool {
        self.leaves_but(pane).filter_map(|(_, leaf)| given_name(leaf)).any(|n| same(n, name))
    }

    /// Keeps the name pane `pane` had: an agent that knows it by that one still finds it.
    fn was_called(&mut self, pane: PaneId, was: Option<String>) {
        let Some(was) = was.filter(|was| self.given_name(pane) != Some(was)) else { return };
        let former = self.former_names.entry(pane).or_default();
        former.retain(|name| *name != was);
        former.push(was);
        former.drain(..former.len().saturating_sub(FORMER));
    }

    /// The one of `panes` that `wanted` calls: by its handle, its name, the name the asking pane
    /// `asker` started it under, its number whatever runs in it by now, a name it had, or as the
    /// user reads it. `Err`: none, or several (`true`).
    pub(super) fn called(
        &self,
        asker: PaneId,
        panes: &[PaneId],
        wanted: &str,
        cx: &App,
    ) -> Result<PaneId, bool> {
        let wanted = wanted.trim();
        let number = wanted.rsplit_once(' ').and_then(|(_, n)| n.parse::<u64>().ok());
        let own = |pane: PaneId| {
            let started = self.started.get(&pane).filter(|s| s.by == asker);
            started.is_some_and(|s| same(&s.given, wanted))
        };
        let numbered = |pane: PaneId| {
            let of = self.leaf(pane).and_then(number_of).filter(|n| Some(*n) == number);
            let kind = wanted.rsplit_once(' ').map_or("", |(kind, _)| kind);
            let known = same(kind, "Terminal")
                || same(kind, self.kind(pane, cx))
                || AGENTS.iter().any(|agent| same(kind, agent.name));
            of.is_some() && known
        };
        let former = |pane: PaneId| {
            let names = self.former_names.get(&pane);
            names.is_some_and(|names| names.iter().any(|name| same(name, wanted)))
        };
        let ways: [&dyn Fn(PaneId) -> bool; 7] = [
            &|pane| self.pane_handle(pane, cx) == wanted,
            &|pane| same(&self.pane_handle(pane, cx), wanted),
            &|pane| self.given_name(pane).is_some_and(|name| same(name, wanted)),
            &own,
            &numbered,
            &former,
            &|pane| same(&self.pane_label(pane, cx), wanted),
        ];
        for way in ways {
            let mut found = panes.iter().copied().filter(|&pane| way(pane));
            if let Some(first) = found.next() {
                return if found.next().is_some() { Err(true) } else { Ok(first) };
            }
        }
        Err(false)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use trunkr_core::layout::Dir;
    use trunkr_core::shell::PaneLaunch;
    use trunkr_pulse::{Agent, PulseInfo, Status};

    use super::*;

    #[test]
    fn only_a_number_at_the_end_is_one() {
        for (label, want) in [
            ("PowerShell (2)", ("PowerShell", " (2)")),
            ("a (1) (12)", ("a (1)", " (12)")),
            ("PowerShell", ("PowerShell", "")),
            ("Fix (login)", ("Fix (login)", "")),
            ("Fix ()", ("Fix ()", "")),
            ("Fix(2)", ("Fix(2)", "")),
            ("\u{e4} (2) b", ("\u{e4} (2) b", "")),
            ("", ("", "")),
        ] {
            assert_eq!(split_number(label), want, "{label:?}");
        }
    }
    use crate::pane::Shell;
    use crate::workspace::projects::tests::change;

    /// A window of one tab with the panes 1 to 3, whose shells run.
    fn window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.executor().allow_parking();
        change(&view, cx, |ws, window, cx| {
            for pane in 1..=3 {
                let launch = PaneLaunch::default();
                if pane > 1 {
                    assert!(ws.tabs.split(pane - 1, Dir::Row, pane, &launch));
                }
                start(ws, pane, None, window, cx);
            }
        });
        (view, cx)
    }

    /// Pane `pane` starts, going on with conversation `on`.
    fn start(
        ws: &mut Workspace,
        pane: PaneId,
        on: Option<&str>,
        window: &mut gpui::Window,
        cx: &mut Context<Workspace>,
    ) {
        let (shell, runs) = Shell::silent("");
        std::mem::forget(runs);
        let on = on.and_then(|id| trunkr_pulse::agent_session::Thread::new(Agent::Claude, id));
        let launch = PaneLaunch { shell: Some(SHELL.0.into()), ..PaneLaunch::default() };
        ws.new_pane(pane, shell.resumed(on), launch, window, cx);
    }

    /// A shell of this system, and what a pane at its prompt is called.
    const SHELL: (&str, &str) =
        if cfg!(windows) { ("cmd", "Command Prompt") } else { ("bash", "bash") };

    fn labels(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        change(view, cx, |ws, _, cx| {
            (1..=3).map(|pane| ws.pane_label(pane, cx).to_string()).collect()
        })
    }

    fn handles(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        change(view, cx, |ws, _, cx| (1..=3).map(|pane| ws.pane_handle(pane, cx)).collect())
    }

    fn runs(
        view: &Entity<Workspace>,
        pane: PaneId,
        command: Option<&str>,
        cx: &mut VisualTestContext,
    ) {
        change(view, cx, |ws, _, cx| {
            let pane = ws.panes[&pane].view.clone();
            pane.update(cx, |pane, cx| pane.runs_for_test(command, cx));
        });
    }

    fn runs_none(ws: &mut Workspace, pane: PaneId, cx: &mut Context<Workspace>) {
        let pane = ws.panes[&pane].view.clone();
        pane.update(cx, |pane, cx| pane.runs_for_test(None, cx));
    }

    /// WHEN another shell is picked for new terminals and the app is started anew THEN a terminal that
    /// ran on is called by the shell it runs, and counts as that one.
    #[gpui::test]
    fn a_terminal_that_ran_on_is_called_by_the_shell_it_runs(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let (program, name) = match cfg!(windows) {
            true => ("C:/Windows/System32/WindowsPowerShell/v1.0/powershell.exe", "PowerShell"),
            false => ("/usr/bin/fish", "fish"),
        };
        let launch = PaneLaunch { shell: Some(SHELL.0.into()), ..PaneLaunch::default() };
        change(&view, cx, |ws, window, cx| {
            ws.new_pane(2, Shell::kept_for_test(program), launch.clone(), window, cx);
            ws.new_pane(3, Shell::kept_for_test("C:/Windows/wsl.exe"), launch, window, cx);
            assert!(ws.in_wsl(3, cx) && !ws.in_wsl(2, cx));
        });
        let second = &labels(&view, cx)[1];
        assert_eq!(second, name);
    }

    /// A terminal that comes back with its tab is called by the shell of its project, which the
    /// start knows only once the panes are there.
    #[gpui::test]
    fn a_terminal_that_comes_back_is_called_by_its_projects_shell(cx: &mut TestAppContext) {
        use crate::workspace::projects::tests::tab;
        let (shell, name) = if cfg!(windows) { SHELL } else { ("fish", "fish") };
        let entry = serde_json::json!({"id": "a", "name": "A", "rootCwd": "/a", "shell": shell});
        let system = trunkr_config::repair::Platform::current();
        let mut file = trunkr_config::store::ConfigFile::detached(system);
        file.config.insert("workspaces".into(), serde_json::json!([entry]));
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(crate::config::AppConfig(file));
        });
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let tabs = layout::Tabs::from_session(vec![tab(1, "Tab 1", "/a", None)], 0).unwrap();
            let (silent, runs) = Shell::silent("");
            std::mem::forget(runs);
            let shells = vec![(1, PaneLaunch::default(), silent)];
            Workspace::new(tabs, shells, launcher, false, window, cx)
        });
        assert_eq!(change(&view, cx, |ws, _, cx| ws.pane_label(1, cx)), name);
    }

    /// Nobody named it: a shell goes by what it runs, else by itself, an agent by its product, and
    /// those that read the same are counted from the second on. The handle agents call it by says
    /// none of that.
    #[gpui::test]
    fn a_pane_is_called_by_what_it_is(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let numbered = |n: u64| format!("{} ({n})", SHELL.1);
        assert_eq!(labels(&view, cx), [SHELL.1.into(), numbered(2), numbered(3)]);
        let plain = [1, 2, 3].map(|n| format!("Terminal {n}"));
        assert_eq!(handles(&view, cx), plain);
        let tab = |cx: &mut VisualTestContext| change(&view, cx, |ws, _, cx| ws.tab_label(0, cx));
        assert_eq!(tab(cx), SHELL.1);

        runs(&view, 1, Some("npm run dev"), cx);
        runs(&view, 2, Some("codex"), cx);
        assert_eq!(labels(&view, cx), ["npm run dev", "Codex", SHELL.1], "the only one");
        assert_eq!(handles(&view, cx), plain, "a command changed what agents call it");
        assert_eq!(tab(cx), "npm run dev");
        runs(&view, 1, None, cx);
        change(&view, cx, |ws, _, cx| {
            let info = PulseInfo { status: Status::Idle, ..PulseInfo::default() };
            let pane = ws.panes[&2].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(info, cx));
        });
        assert_eq!(labels(&view, cx), [SHELL.1.into(), "Claude Code".into(), numbered(3)]);
        assert_eq!(handles(&view, cx)[1], "Claude Code 2");
        // By what it was called before too, by its name, and never by one that two have.
        change(&view, cx, |ws, _, cx| {
            let called = |name: &str| ws.called(1, &[1, 2, 3], name, cx);
            for name in ["terminal 2", "Claude Code 2", "claude code"] {
                assert_eq!(called(name), Ok(2), "{name}");
            }
            assert_eq!(called(SHELL.1), Ok(1));
            assert_eq!(called(&numbered(3)), Ok(3));
            assert_eq!(called("Terminal 4"), Err(false));
            assert!(
                ws.name_taken(1, "claude code 2", cx) && !ws.name_taken(2, "claude code 2", cx)
            );
        });
    }

    /// Two tabs of one checkout stand under each other in the sidebar and beside each other in the
    /// strip: what reads the same there has its number too.
    #[gpui::test]
    fn two_tabs_of_one_checkout_never_read_the_same(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let tab = |index, cx: &mut VisualTestContext| {
            change(&view, cx, |ws, _, cx| ws.tab_label(index, cx).to_string())
        };
        change(&view, cx, |ws, window, cx| {
            ws.tabs.open_tab(4, &PaneLaunch::default());
            start(ws, 4, None, window, cx);
        });
        let fourth = format!("{} (4)", SHELL.1);
        assert_eq!(tab(1, cx), fourth);
        for pane in 1..=3 {
            runs(&view, pane, Some("npm run dev"), cx);
        }
        assert_eq!(tab(1, cx), SHELL.1, "no other reads so");
        runs(&view, 4, Some("npm run dev"), cx);
        assert_eq!(tab(1, cx), "npm run dev (4)");
        // A new one takes the first number nobody has.
        change(&view, cx, |ws, window, cx| {
            ws.close_pane(2, window, cx);
            runs_none(ws, 4, cx);
            ws.tabs.open_tab(5, &PaneLaunch::default());
            start(ws, 5, None, window, cx);
        });
        assert_eq!((tab(1, cx), tab(2, cx)), (fourth, format!("{} (2)", SHELL.1)));
        // The last one has no number, and stays the first when another comes.
        change(&view, cx, |ws, window, cx| {
            [1, 3, 5].into_iter().for_each(|pane| ws.close_pane(pane, window, cx));
        });
        assert_eq!(tab(0, cx), SHELL.1);
        change(&view, cx, |ws, window, cx| {
            ws.tabs.open_tab(6, &PaneLaunch::default());
            start(ws, 6, None, window, cx);
        });
        assert_eq!((tab(0, cx), tab(1, cx)), (SHELL.1.into(), format!("{} (2)", SHELL.1)));
    }

    /// A pane alone in a tab with a title has that one name everywhere, whichever of the two the user
    /// renames, and keeps it once another one stands beside it.
    #[gpui::test]
    fn a_pane_alone_in_a_named_tab_has_its_name(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        change(&view, cx, |ws, window, cx| {
            ws.tabs.open_tab(4, &PaneLaunch::default());
            start(ws, 4, None, window, cx);
            let names = |ws: &Workspace, cx: &App| [ws.pane_label(4, cx), ws.tab_label(1, cx)];
            ws.rename_workspace_tab(4, "Logs", cx);
            assert_eq!(names(ws, cx), ["Logs"; 2]);
            ws.rename_pane(4, "Tests", cx);
            assert_eq!(names(ws, cx), ["Tests"; 2]);
            // As a saved tab opens: with a title its pane has not heard of.
            ws.unname_pane(4);
            assert_eq!(names(ws, cx), ["Tests"; 2]);
            ws.tabs.split(4, Dir::Row, 5, &PaneLaunch::default());
            start(ws, 5, None, window, cx);
            assert_eq!(names(ws, cx), ["Tests"; 2], "a pane beside it");
            assert_ne!(ws.pane_label(5, cx), "Tests");
            ws.close_pane(5, window, cx);
            ws.rename_pane(4, "", cx);
            assert!(names(ws, cx).iter().all(|name| name.starts_with(SHELL.1)));
        });
    }

    /// A pane in a window of its own is still one of its tab's: its number stays.
    #[gpui::test]
    fn a_pane_in_a_window_of_its_own_keeps_its_number(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        crate::workspace::tearoff::tests::tear_off(&view, 2, cx);
        let numbered = |n: u64| format!("{} ({n})", SHELL.1);
        assert_eq!(labels(&view, cx), [SHELL.1.into(), numbered(2), numbered(3)]);
    }

    /// The user's name stands over all others; an empty one brings back what the pane is called by
    /// itself. A field left as it was claims nothing.
    #[gpui::test]
    fn the_users_name_stands_over_all_others(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        change(&view, cx, |ws, _, cx| ws.converse(1, "a", Some("Fix login"), cx));
        change(&view, cx, |ws, _, cx| ws.converse(2, "b", Some("Fix login"), cx));
        assert_eq!(labels(&view, cx)[..2], ["Fix login", "Fix login (2)"]);
        assert_eq!(handles(&view, cx), ["Fix login", "Fix login (2)", "Terminal 3"]);
        let field = |typed: &str, cx: &mut VisualTestContext| {
            change(&view, cx, |ws, window, cx| ws.begin_rename(1, window, cx));
            change(&view, cx, |ws, _, cx| {
                let field = ws.renaming.as_ref().unwrap().field.clone();
                let shown = field.read(cx).text(cx).to_string();
                let commit = trunkr_ui::InlineEditEvent::Commit(typed.to_owned());
                field.update(cx, |_, cx| cx.emit(commit));
                shown
            })
        };
        assert_eq!(field("Fix login", cx), "Fix login");
        change(&view, cx, |ws, _, _| assert!(!ws.tabs.user_named(1), "left as it was"));
        field("Mine", cx);
        change(&view, cx, |ws, _, cx| ws.converse(1, "a", Some("Login fixed"), cx));
        assert_eq!(labels(&view, cx)[0], "Mine");
        // An agent that knows it by the name before still finds it.
        change(&view, cx, |ws, _, cx| {
            assert_eq!(ws.called(2, &[1, 2, 3], "Fix login", cx), Ok(1));
        });
        assert_eq!(field("  ", cx), "Mine");
        assert_eq!(labels(&view, cx)[0], "Login fixed");
    }

    /// A name that is about a conversation goes with it: at a new one, at its end, and at a start
    /// that does not go on with it. One an agent gave the pane from outside stays.
    #[gpui::test]
    fn a_name_goes_with_its_conversation(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let named = |cx: &mut VisualTestContext| {
            let name = |ws: &mut Workspace| ws.given_name(1).map(str::to_owned);
            change(&view, cx, |ws, _, _| name(ws))
        };
        change(&view, cx, |ws, _, cx| {
            // What a hand-off gives its new agent, before that has begun.
            ws.name_pane_by(1, "Checkout", "title", None);
            ws.converse(1, "a", None, cx);
        });
        assert_eq!(named(cx).as_deref(), Some("Checkout"));
        change(&view, cx, |ws, _, cx| ws.converse(1, "b", None, cx));
        assert_eq!(named(cx), None, "another conversation");
        change(&view, cx, |ws, _, cx| ws.converse(1, "b", Some("Fix login"), cx));
        change(&view, cx, |ws, window, cx| start(ws, 1, Some("b"), window, cx));
        assert_eq!(named(cx).as_deref(), Some("Fix login"), "it goes on");
        change(&view, cx, |ws, window, cx| start(ws, 1, None, window, cx));
        assert_eq!(named(cx), None, "it does not");
        change(&view, cx, |ws, _, cx| {
            ws.converse(1, "c", Some("Cart"), cx);
            ws.set_conversation(1, None, None, cx);
        });
        assert_eq!(named(cx), None, "it ended");

        change(&view, cx, |ws, _, _| ws.name_pane_by(1, "Backend", "agent", None));
        change(&view, cx, |ws, _, cx| {
            ws.converse(1, "d", Some("Cart"), cx);
            ws.set_conversation(1, None, None, cx);
        });
        change(&view, cx, |ws, window, cx| start(ws, 1, None, window, cx));
        assert_eq!(named(cx).as_deref(), Some("Backend"));
    }
}
