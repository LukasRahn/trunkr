//! What a pane and a tab are called, for every place that says it: the sidebar, the strip, the
//! headers, Ctrl+K, messages, cards, a torn-off window, and the agents' tools.
//!
//! A pane goes by the name somebody gave it: its user, its agent (`name_pane`), the title of the
//! conversation in it, the server it is on ([`trunkr_core::layout::given_name`]). Without one it goes
//! by what it is: an agent by its product, a shell by the command it runs or by itself, a page by
//! its title. That can change at any time, and two panes can be the same, so agents call a pane by
//! its handle ([`Workspace::pane_handle`]).

use gpui::{App, Context, SharedString};
use trunkr_core::agent_tools::title_pane_name;
use trunkr_core::agents::{AGENTS, of_line};
use trunkr_core::browser_pane::is_browser_leaf;
use trunkr_core::layout::{self, PaneId, and_more, given_name, number_of};
use trunkr_core::pane_names::{free_pane_name, handle};
use trunkr_core::shell::ShellKind;
use trunkr_core::tree::{Node, all_leaves, id_of};
use trunkr_core::window_layout::{Block, is_block_leaf, pane_block};

use super::Workspace;

/// How many former names of a pane its agents still find it by.
const FORMER: usize = 8;

/// A shell at rest, by the name it goes by. `login`: the user's own shell, where the kind leaves it
/// to the system.
pub(super) fn shell_name(kind: ShellKind, login: Option<&str>) -> SharedString {
    let own = || login.and_then(|path| path.rsplit('/').next()).filter(|name| !name.is_empty());
    match kind {
        ShellKind::System if !cfg!(windows) => own().unwrap_or("zsh").to_owned().into(),
        ShellKind::System | ShellKind::Pwsh | ShellKind::Powershell => "PowerShell".into(),
        ShellKind::Cmd => "Command Prompt".into(),
        ShellKind::Wsl => "WSL".into(),
        ShellKind::Zsh | ShellKind::Bash | ShellKind::Sh | ShellKind::Fish => kind.as_str().into(),
    }
}

fn same(a: &str, b: &str) -> bool {
    a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
}

/// Whether a pane with leaf `leaf` shows a block, and which one this version knows.
fn block_of(leaf: Option<&Node>) -> Option<Option<Block>> {
    leaf.filter(|leaf| is_block_leaf(leaf)).map(pane_block)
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

    /// What pane `pane` with leaf `leaf` is called, without a number where another one beside it is
    /// the same.
    fn plain_label(&self, pane: PaneId, leaf: Option<&Node>, cx: &App) -> SharedString {
        // A block is what it shows, whatever its leaf says.
        let given = leaf.and_then(given_name).filter(|_| block_of(leaf).is_none());
        given.map_or_else(|| self.by_itself(pane, leaf, cx), |name| name.to_owned().into())
    }

    /// What pane `pane` is called wherever the user reads it. Two under one checkout in the sidebar
    /// that nobody named and that would read the same have their number, which is the one in their
    /// handle.
    ///
    /// Every row, tab and header asks in every frame, so the window's panes are gone through once.
    pub(super) fn pane_label(&self, pane: PaneId, cx: &App) -> SharedString {
        let leaf = self.leaf(pane);
        let label = self.plain_label(pane, leaf, cx);
        if leaf.and_then(given_name).is_some() || block_of(leaf).is_some() {
            return label;
        }
        let twin = |own: usize| {
            let reads_the_same = |tab: usize| {
                self.leaves_in_tab(tab).any(|(other, leaf)| {
                    other != pane && same(&self.plain_label(other, Some(leaf), cx), &label)
                })
            };
            // Where a tab belongs costs more to ask than what its panes are called.
            let beside = |tab: usize| tab == own || self.spot_of_tab(tab) == self.spot_of_tab(own);
            (0..self.tabs.count()).any(|tab| reads_the_same(tab) && beside(tab))
        };
        match leaf.and_then(number_of).filter(|_| self.tab_index_of_pane(pane).is_some_and(twin)) {
            Some(number) => format!("{label} {number}").into(),
            None => label,
        }
    }

    /// What pane `pane`'s row in the sidebar says, and all of it where that is less. The rows of a
    /// worktree stand below what is worked on there: a pane of that name says who works on it.
    /// Another one that would read the same has its number, here only, so nobody's name moves.
    pub(super) fn row_label(&self, pane: PaneId, cx: &App) -> (SharedString, Option<SharedString>) {
        let label = self.pane_label(pane, cx);
        let says_so = |pane: PaneId| {
            // The user's own word stands, whatever it says.
            let leaf = self.leaf(pane).filter(|leaf| !layout::user_named(leaf))?;
            let given = given_name(leaf)?;
            let spot = self.spot_of_tab(self.tab_index_of_pane(pane)?).filter(|spot| spot.1 > 0)?;
            let checkout = &self.projects.built.get(spot.0)?.checkouts[spot.1];
            checkout.name.as_deref().filter(|name| same(name, given)).map(|_| spot)
        };
        if says_so(pane).is_some() {
            return (self.by_itself(pane, self.leaf(pane), cx), Some(label));
        }
        let spot = self.tab_index_of_pane(pane).and_then(|index| self.spot_of_tab(index));
        let reads_the_same = |other: PaneId, leaf: &Node| {
            says_so(other) == spot && same(&self.by_itself(other, Some(leaf), cx), &label)
        };
        let number = self.leaf(pane).filter(|leaf| given_name(leaf).is_none()).and_then(number_of);
        match number.filter(|_| spot.is_some_and(|spot| spot.1 > 0)) {
            Some(number) if self.leaves_but(pane).any(|(id, leaf)| reads_the_same(id, leaf)) => {
                (format!("{label} {number}").into(), None)
            }
            _ => (label, None),
        }
    }

    /// What tab `index` is called: as somebody titled it, else as its only pane, or after its first
    /// one, "Web +1" with one more in it.
    pub(super) fn tab_label(&self, index: usize, cx: &App) -> SharedString {
        if let Some(title) = self.tabs.given_title(index) {
            return title.to_owned().into();
        }
        // Those out in windows of their own are not in it, unless all of them are.
        let there = self.tabs.tab(index).map_or(0, |tab| layout::panes(&tab.tree).len());
        match self.panes_in_tab(index)[..] {
            [only] => self.pane_label(only, cx),
            [first, ..] => {
                let first = self.plain_label(first, self.leaf(first), cx);
                and_more(&first, there.max(1)).into_owned().into()
            }
            [] => self.tabs.title(index).to_owned().into(),
        }
    }

    /// Whether pane `pane` goes by the title of the page in it.
    fn goes_by_page(&self, pane: PaneId) -> bool {
        self.is_browser(pane) && self.given_name(pane).is_none()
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
            Some(page) => {
                let there = self.tabs.tab(index).map_or(0, |tab| layout::panes(&tab.tree).len());
                and_more(&self.pane_handle(page, cx), there.max(1)).into_owned()
            }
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
        match self.given_name(pane) {
            Some(_) => self.pane_handle(pane, cx),
            None => self.pane_label(pane, cx).to_string(),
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

    /// The user names pane `pane`: blank, it goes back to what it is called by itself.
    pub(super) fn rename_pane(&mut self, pane: PaneId, typed: &str, cx: &mut Context<Self>) {
        if !typed.trim().is_empty() {
            self.name_pane_by(pane, typed, "user", None);
        } else if self.unname_pane(pane) {
            let p = self.panes.get(&pane);
            let server = p.filter(|p| p.launch.ssh.is_some()).and_then(|p| p.ssh_label.clone());
            self.edit_leaf(pane, |tabs| {
                tabs.name_by_server(pane, server.as_deref());
            });
            self.name_from_title(pane);
        }
        cx.notify();
    }

    /// Pane `pane` started: a name that was about a conversation holds only where that one goes on.
    /// `attached`: its program ran on, and its conversation is not over because it is not known.
    pub(super) fn name_at_start(&mut self, pane: PaneId, attached: bool, cx: &mut Context<Self>) {
        let Some(p) = self.panes.get(&pane) else { return };
        let on = p.agent.remembered.as_ref().map(|thread| thread.id.clone());
        if on.is_some() || !attached {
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
        let Some((thread, title)) = agent.remembered.as_ref().zip(agent.title.as_deref()) else {
            return false;
        };
        let (Some(name), sid) = (title_pane_name(title), thread.id.clone()) else { return false };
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
                    assert!(ws.tabs.split(1, Dir::Row, pane, &launch));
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

    /// Nobody named it: a shell goes by what it runs, else by itself, an agent by its product, and
    /// two that would read the same have a number. The handle agents call it by says none of that.
    #[gpui::test]
    fn a_pane_is_called_by_what_it_is(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let numbered = |n: u64| format!("{} {n}", SHELL.1);
        assert_eq!(labels(&view, cx), [1, 2, 3].map(numbered));
        let plain = [1, 2, 3].map(|n| format!("Terminal {n}"));
        assert_eq!(handles(&view, cx), plain);
        let tab = |cx: &mut VisualTestContext| change(&view, cx, |ws, _, cx| ws.tab_label(0, cx));
        assert_eq!(tab(cx), format!("{} +2", SHELL.1));

        runs(&view, 1, Some("npm run dev"), cx);
        runs(&view, 2, Some("codex"), cx);
        assert_eq!(labels(&view, cx), ["npm run dev", "Codex", SHELL.1]);
        assert_eq!(handles(&view, cx), plain, "a command changed what agents call it");
        assert_eq!(tab(cx), "npm run dev +2");
        runs(&view, 1, None, cx);
        change(&view, cx, |ws, _, cx| {
            let info = PulseInfo { status: Status::Idle, ..PulseInfo::default() };
            let pane = ws.panes[&2].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(info, cx));
        });
        assert_eq!(labels(&view, cx), [numbered(1), "Claude Code".into(), numbered(3)]);
        assert_eq!(handles(&view, cx)[1], "Claude Code 2");
        // By what it was called before too, by its name, and never by one that two have.
        change(&view, cx, |ws, _, cx| {
            let called = |name: &str| ws.called(1, &[1, 2, 3], name, cx);
            for name in ["terminal 2", "Claude Code 2", "claude code"] {
                assert_eq!(called(name), Ok(2), "{name}");
            }
            assert_eq!(called(SHELL.1), Err(false));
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
        assert_eq!(tab(1, cx), format!("{} 4", SHELL.1));
        for pane in 1..=3 {
            runs(&view, pane, Some("npm run dev"), cx);
        }
        assert_eq!(tab(1, cx), SHELL.1);
        runs(&view, 4, Some("npm run dev"), cx);
        assert_eq!(tab(1, cx), "npm run dev 4");
    }

    /// A pane in a window of its own is still one of its tab's: its number stays, while the tab
    /// counts only those in it.
    #[gpui::test]
    fn a_pane_in_a_window_of_its_own_keeps_its_number(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        crate::workspace::tearoff::tests::tear_off(&view, 2, cx);
        assert_eq!(labels(&view, cx), [1, 2, 3].map(|n| format!("{} {n}", SHELL.1)));
        let tab = change(&view, cx, |ws, _, cx| ws.tab_label(0, cx));
        assert_eq!(tab, format!("{} +1", SHELL.1));
    }

    /// The user's name stands over all others; an empty one brings back what the pane is called by
    /// itself. A field left as it was claims nothing.
    #[gpui::test]
    fn the_users_name_stands_over_all_others(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        change(&view, cx, |ws, _, cx| ws.converse(1, "a", Some("Fix login"), cx));
        change(&view, cx, |ws, _, cx| ws.converse(2, "b", Some("Fix login"), cx));
        assert_eq!(labels(&view, cx), ["Fix login", "Fix login (2)", SHELL.1]);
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
