//! "New worktree…": its dialog, and what opens in the new folder. The only place that makes one: a new
//! agent or terminal starts in the checkout it was asked for. The dialog closes at once; that git is
//! at work stands under the project in the sidebar ([`super::pending`]).

use std::path::Path;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, Div, Entity, FocusHandle, Focusable, SharedString, Subscription,
    WeakEntity, Window, div, prelude::*, px,
};
use trunkr_core::agents::AgentDef;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::git_names::{validate_branch_name, worktree_path, worktree_path_there};
use trunkr_core::home::same_path;
use trunkr_core::layout::PaneId;
use trunkr_core::projects::{
    Checkout, GitState, NEW_WORK, Place, Project, Setup, Topic, listing_key,
};
use trunkr_core::sftp::visible_name;
use trunkr_core::shell::PaneLaunch;
use trunkr_git::branches::{Branch, Branches};
use trunkr_git::run::Watch;
use trunkr_git::service::{Disk, Git, NewBranch, NewWorktree};
use trunkr_git::worktrees::{Entry, Named, bases, free_branch, named};
use trunkr_pulse::Agent;
use trunkr_pulse::handoff::with_first_words;
use trunkr_pulse::send::agent_line;
use trunkr_ui::text_input_actions::Enter;
use trunkr_ui::{
    AreaLook, Button, ButtonVariant, CardHandle, CardOptions, Checkbox, Problem, Select,
    SelectEvent, SelectLead, Size, TextArea, TextField, TextFieldEvent, TextFieldOptions, Tip,
    chrome, cut_text, flash_refused, hsla, open_card,
};

use super::clone::Stand;
use super::manage::REMOVED;
use super::pending::{Begin, Words};
use super::setup::Then;
use super::setup_form::{SetupForm, SetupOut};
use super::there::NOT_CONNECTED;
use super::{WINDOWS, agents_there, from_disk, on_disk, shown_folder_on, with_ui};
use crate::agents;
use crate::config::{self, AppConfig};
use crate::icons;
use crate::servers::{self, Link, Servers};
use crate::workspace::accounts::room_label;
use crate::workspace::git::service_on;
use crate::workspace::{Message, Workspace};

mod by_tool;
mod for_agent;

pub(in crate::workspace) use by_tool::AskedWorktree;
pub(in crate::workspace) use for_agent::{Plan, PlannedFor};

const WORDS: Words = Words {
    doing: "Creating",
    failed: "Not created",
    quit: "A worktree is being created and will be cancelled.",
};

const WIDTH: f32 = 560.0;
/// The room of the words before the fields.
const LABEL: f32 = 72.0;

/// What "Start" was the last time (`ui.newWorktreeAgent`), on this device: an agent's id, or one of
/// the two words below.
const LAST: &str = "newWorktreeAgent";
const TERMINAL: &str = "terminal";
const NOTHING: &str = "nothing";

const NO_COMMIT: &str = "This repository has no commit yet";
pub(super) const NO_GIT: &str = "git has no answer for this project";
/// The empty field of a branch the user has to name, and of one the agent gives its name.
const BRANCH: &str = "Branch name";
const BY_AGENT: &str = "Named by its agent";
const SETUP: &str = "Copied and run in every new worktree of this project";
/// The rows the message grows to.
const MESSAGE_ROWS: usize = 4;

/// What opens in the new folder.
#[derive(Clone, Copy)]
enum Start {
    Agent(&'static AgentDef),
    Terminal,
    Nothing,
}

impl Start {
    fn id(self) -> &'static str {
        match self {
            Start::Agent(def) => def.id,
            Start::Terminal => TERMINAL,
            Start::Nothing => NOTHING,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Start::Agent(def) => def.name,
            Start::Terminal => "Terminal",
            Start::Nothing => "Nothing",
        }
    }

    fn lead(self) -> SelectLead {
        match self {
            Start::Agent(def) => icons::agent_entry(def.id),
            Start::Terminal => icons::icon_entry(icons::SHELL),
            Start::Nothing => icons::icon_entry(icons::BRANCH),
        }
    }

    /// Whether it says what it works on, for a worktree on `disk` to be called by. From a server only
    /// Claude Code is heard ([`crate::workspace::titles`]).
    fn tells_its_topic(self, disk: &Disk) -> bool {
        let heard = |def: &AgentDef| *disk == Disk::Here || def.id == Agent::Claude.name();
        matches!(self, Start::Agent(def) if heard(def))
    }

    /// Whether it can be told something: its prompt is read off the screen before the Enter. Another
    /// agent may begin with a question, which that Enter would answer.
    fn takes_message(self) -> bool {
        matches!(self, Start::Agent(def) if def.prompt_ready)
    }
}

/// What the fields say.
#[derive(Clone)]
struct Form {
    /// Empty: its agent gives it a name.
    branch: String,
    /// The full name of the branch a new one starts from; `None`: the usual one.
    from: Option<String>,
    start: Option<Start>,
    /// The account its agent starts under, where that has several: an id, `""` for its own login.
    account: Option<String>,
    message: String,
    /// Whether it gets what its project's worktrees get ([`Setup`]).
    setup: bool,
}

/// What the dialog says of the project's [`Setup`].
struct SetupPart {
    /// What the user picked before; `None`: nobody asked them yet.
    kept: Option<Setup>,
    /// The form, to pick it: the first time, and after "Change…".
    form: Option<Entity<SetupForm>>,
    /// It shows whether it found something or not.
    changing: bool,
    /// This worktree gets it.
    on: bool,
    events: Option<Subscription>,
}

/// An agent with several accounts, and those a new pane of it can have, the default one first
/// ([`Workspace::accounts_to_start`]).
type Accounts = (&'static AgentDef, Vec<(String, String)>);

/// The branch of the new worktree, in the words of the dialog.
#[derive(Clone)]
enum Make {
    From(Branch),
    Local,
    Remote(String),
}

/// What git said of the repository as the dialog opened.
struct Repo {
    branches: Branches,
    /// Whether two of them cannot differ only in case.
    folds: bool,
    entries: Vec<Entry>,
}

fn look(git: &Git, root: &str) -> Result<Repo, String> {
    // First: it clears away the branch of one that a lost connection left half made.
    let entries = git.list_worktrees(root, &[])?.into_iter().map(|row| row.entry).collect();
    let branches = git.branches(root)?;
    Ok(Repo { branches, folds: git.folds_case(root), entries })
}

/// `refs/remotes/origin/x` as `origin/x`.
fn branch_label(branch: &Branch) -> String {
    match &branch.remote {
        Some(remote) => visible_name(&format!("{remote}/{}", branch.name)),
        None => visible_name(&branch.name),
    }
}

/// Why there can be no branch beside `there`, whose name is a part of it or the other way round.
fn barred_by(there: &Branch) -> String {
    format!("Not possible: \u{201c}{}\u{201d} is a branch", branch_label(there))
}

/// The folder of the worktree for `branch` beside the repository `main` on `disk`.
fn beside(disk: &Disk, main: &str, branch: &str) -> String {
    match disk {
        Disk::Here => worktree_path(Path::new(main), branch).to_string_lossy().into_owned(),
        Disk::Server(_) => worktree_path_there(main, branch),
    }
}

/// Whether the agent that starts in the new worktree of `project` gives it its name. Else its branch
/// stays the name.
fn is_named_later(form: &Form, project: &str) -> bool {
    let disk = on_disk(project).0;
    form.branch.is_empty() && form.start.is_some_and(|start| start.tells_its_topic(&disk))
}

/// What is wrong with branch name `typed`, whatever is typed after it: "fix/" is none yet, a blank
/// in it stays one.
fn wrong_so_far(typed: &str) -> Option<&'static str> {
    if typed.is_empty() { None } else { validate_branch_name(&format!("{typed}x")) }
}

/// The last part of path `folder`.
fn last_part(folder: &str) -> String {
    folder.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or_default().to_owned()
}

struct NewDialog {
    workspace: WeakEntity<Workspace>,
    /// One of its saved entries' ids: the project itself can change while this is open.
    project: String,
    root: String,
    /// The one the repository is on.
    disk: Disk,
    branch: Entity<TextField>,
    /// The branch while the user names none, once git answered.
    unnamed: String,
    /// `None` until git answered.
    repo: Option<Repo>,
    /// What a new branch can start from, and the control that says which. Not there without a commit.
    bases: Vec<Branch>,
    from: Option<Entity<Select>>,
    /// The base to begin with, by its full name.
    wanted: Option<String>,
    starts: Vec<Start>,
    start: Entity<Select>,
    accounts: Vec<Accounts>,
    /// Which of them, while the agent that starts has several.
    account: Option<Entity<Select>>,
    message: Entity<TextArea>,
    /// `None` on a server, where a worktree gets what git has.
    setup: Option<SetupPart>,
    /// Where the new folder goes.
    folder: String,
    /// The look at the disk for the name as it is typed now.
    looks: Watch,
    problem: Problem,
    /// Why git gave no answer, until it is asked again.
    unanswered: Option<String>,
    /// Enter came before git's answer.
    early: bool,
    /// The row this dialog is another try for.
    again: Option<u64>,
    card: Option<CardHandle>,
    _events: [Subscription; 3],
}

impl NewDialog {
    #[allow(clippy::too_many_arguments)]
    fn new(
        workspace: WeakEntity<Workspace>,
        (project, disk, root): (String, Disk, String),
        accounts: Vec<Accounts>,
        form: Form,
        (why, again): (Option<&str>, Option<u64>),
        (kept, agreed): (Option<Setup>, bool),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let opts =
            TextFieldOptions { initial: form.branch.clone().into(), ..TextFieldOptions::default() };
        let branch = cx.new(|cx| {
            let mut field = TextField::new(opts, cx);
            field.select_all(cx);
            field
        });
        let mut starts: Vec<Start> = match &disk {
            Disk::Here => {
                let agents = agents::to_start(cx).unwrap_or_default();
                agents.into_iter().map(Start::Agent).collect()
            }
            Disk::Server(id) => {
                let mut all = agents_there(servers::agents(id, cx).as_deref());
                all.retain(|(_, at)| at.is_some());
                let all = agents::default_first(all, |(def, _)| def.id, cx);
                all.into_iter().map(|(def, _)| Start::Agent(def)).collect()
            }
        };
        starts.extend([Start::Terminal, Start::Nothing]);
        let first = form.start.or_else(|| last_start(&starts, cx)).unwrap_or(starts[0]);
        let at = starts.iter().position(|start| start.id() == first.id()).unwrap_or(0);
        let labels = starts.iter().map(|start| start.label().into()).collect();
        let leads = starts.iter().map(|start| start.lead()).collect();
        let start = cx.new(|cx| Select::new(Size::Regular, labels, at, cx).with_leads(leads));
        let message = cx.new(|cx| {
            let mut area = TextArea::new(1, &form.message, cx)
                .look(AreaLook::Dialog)
                .wraps(cx)
                .grows(MESSAGE_ROWS);
            area.set_placeholder("Optional, typed into the agent".into(), cx);
            area
        });
        let events = [
            cx.subscribe_in(&branch, window, |this, _, event, window, cx| match event {
                TextFieldEvent::Changed => this.changed(cx),
                TextFieldEvent::Submit => this.submit(window, cx),
            }),
            cx.subscribe(&start, |this, _, _: &SelectEvent, cx| {
                this.list_accounts(None, cx);
                this.changed(cx);
            }),
            // The server is back: git is asked again.
            cx.observe_global_in::<Servers>(window, |this, window, cx| {
                let on =
                    matches!(&this.disk, Disk::Server(id) if servers::link(id, cx) == Link::On);
                if on && this.unanswered.is_some() {
                    this.ask_git(window, cx);
                }
            }),
        ];
        let mut problem = Problem::default();
        if let Some(why) = why {
            problem.set(why.to_owned());
        }
        let mut this = NewDialog {
            workspace,
            project,
            root,
            disk,
            branch,
            unnamed: String::new(),
            repo: None,
            bases: Vec::new(),
            from: None,
            wanted: form.from,
            starts,
            start,
            accounts,
            account: None,
            message,
            setup: None,
            folder: String::new(),
            looks: Watch::default(),
            problem,
            unanswered: None,
            early: false,
            again,
            card: None,
            _events: events,
        };
        if this.disk == Disk::Here {
            let ask = kept.is_none() || !agreed;
            let (changing, on) = (!agreed, form.setup);
            this.setup = Some(SetupPart { kept, form: None, changing, on, events: None });
            if ask {
                this.ask_setup(window, cx);
            }
        }
        this.list_accounts(form.account.as_deref(), cx);
        this.show_placeholder(cx);
        this.look_for_folder(cx);
        this.ask_git(window, cx);
        this
    }

    /// The form for what the worktrees of this project get, on what was picked before.
    fn ask_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (git, root) = (service_on(&self.disk, cx), self.root.clone());
        let Some(part) = &mut self.setup else { return };
        let kept = part.kept.clone();
        let form = cx.new(|cx| SetupForm::new(git, root, kept, window, cx));
        part.events =
            Some(cx.subscribe_in(&form, window, |this, form, out, window, cx| match out {
                SetupOut::Submit if !form.read(cx).is_composing(cx) => this.submit(window, cx),
                _ => cx.notify(),
            }));
        part.form = Some(form);
        cx.notify();
    }

    /// The form, while it shows.
    fn setup_form(&self, cx: &Context<Self>) -> Option<&Entity<SetupForm>> {
        let part = self.setup.as_ref()?;
        part.form.as_ref().filter(|form| part.changing || form.read(cx).has_something())
    }

    /// What the new worktree gets: the form to pick it, or what was picked in a line.
    fn render_setup(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(form) = self.setup_form(cx) {
            return Some(form.clone().into_any_element());
        }
        let part = self.setup.as_ref()?;
        let kept = part.kept.as_ref().filter(|kept| !kept.is_empty())?;
        let tick = Checkbox::new("worktree-setup", part.on).dense().cut(visible_name(&kept.line()));
        let tick = tick.on_toggle(cx.listener(|this, on: &bool, _, cx| {
            if let Some(part) = &mut this.setup {
                part.on = *on;
                cx.notify();
            }
        }));
        let change = Button::new("worktree-setup-change", "Change\u{2026}")
            .variant(ButtonVariant::Text)
            .on_press(cx.listener(|this, _, window, cx| {
                if let Some(part) = &mut this.setup {
                    (part.changing, part.on) = (true, true);
                }
                this.ask_setup(window, cx);
                if let Some(form) = this.setup_form(cx) {
                    window.focus(&form.focus_handle(cx), cx);
                }
            }));
        let row = div().flex().flex_1().min_w(px(0.0)).h(px(tokens::CTL_H)).items_center();
        let row = row.gap(px(tokens::SPACE_SM));
        let tick = div().debug_selector(|| "worktree-setup".into()).child(tick);
        let row = row.child(tick.flex_1().min_w(px(0.0)));
        let row = row.child(div().flex_none().mr(px(-8.0)).child(change));
        Some(field_row_with("Setup", SETUP, t).child(row).into_any_element())
    }

    /// The accounts of the agent that starts, if it has several.
    fn its_accounts(&self, cx: &Context<Self>) -> Option<&Accounts> {
        let Start::Agent(def) = self.started(cx) else { return None };
        self.accounts.iter().find(|(of, _)| of.id == def.id)
    }

    /// Another agent starts: its accounts to pick from, at `wanted` or its default one.
    fn list_accounts(&mut self, wanted: Option<&str>, cx: &mut Context<Self>) {
        let its = self.its_accounts(cx).map(|accounts| {
            let at = accounts.1.iter().position(|(id, _)| Some(id.as_str()) == wanted);
            let names = accounts.1.iter().map(|(_, name)| name.clone().into()).collect();
            (names, at.unwrap_or(0), rooms(accounts, cx))
        });
        self.account = its.map(|(names, at, rooms)| {
            cx.new(|cx| Select::new(Size::Regular, names, at, cx).with_ends(rooms))
        });
    }

    /// The plans of the accounts were read.
    fn plans_read(&self, cx: &mut Context<Self>) {
        let rooms = self.its_accounts(cx).map(|accounts| rooms(accounts, cx));
        if let Some((select, rooms)) = self.account.as_ref().zip(rooms) {
            select.update(cx, |select, cx| select.set_ends(rooms, cx));
        }
    }

    fn ask_git(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.unanswered = None;
        cx.notify();
        let (git, root) = (service_on(&self.disk, cx), self.root.clone());
        let look = cx.background_executor().spawn(async move { look(&git, &root) });
        cx.spawn_in(window, async move |this, cx| {
            let repo = look.await;
            let _ = this.update_in(cx, |this, window, cx| this.told(repo, window, cx));
        })
        .detach();
    }

    /// Git answered: the branches to start from, and a name none of them has.
    fn told(&mut self, repo: Result<Repo, String>, window: &mut Window, cx: &mut Context<Self>) {
        let early = std::mem::take(&mut self.early);
        let repo = match repo {
            Ok(repo) => repo,
            Err(why) => {
                self.unanswered = Some(why);
                return cx.notify();
            }
        };
        self.bases = bases(&repo.branches).into_iter().cloned().collect();
        if !self.bases.is_empty() {
            let wanted = |b: &Branch| Some(&b.full) == self.wanted.as_ref();
            let at = self.bases.iter().position(wanted).unwrap_or(0);
            let labels: Vec<SharedString> =
                self.bases.iter().map(|base| branch_label(base).into()).collect();
            self.from = Some(cx.new(|cx| {
                Select::new(Size::Regular, labels, at, cx).with_search("Search branches", cx)
            }));
        }
        // A folder keeps the name its branch had at first.
        let folders: Vec<String> =
            repo.entries.iter().map(|entry| last_part(&entry.path)).collect();
        let pending = |name: &str| {
            let folder = beside(&self.disk, &self.root, name);
            let folder = from_disk(&self.disk, &folder);
            let ws = self.workspace.upgrade().zip(folder);
            ws.is_some_and(|(ws, folder)| ws.read(cx).is_pending(&folder))
        };
        let used = |name: &str| folders.iter().any(|folder| folder == name) || pending(name);
        self.unnamed = free_branch(&repo.branches, used);
        self.repo = Some(repo);
        self.look_for_folder(cx);
        cx.notify();
        if early {
            self.submit(window, cx);
        }
    }

    fn typed(&self, cx: &Context<Self>) -> String {
        self.branch.read(cx).text(cx).trim().to_owned()
    }

    fn started(&self, cx: &Context<Self>) -> Start {
        self.starts[self.start.read(cx).selected()]
    }

    /// Whether the user leaves the name to the agent that starts there.
    fn is_unnamed(&self, cx: &Context<Self>) -> bool {
        matches!(self.started(cx), Start::Agent(_)) && self.typed(cx).is_empty()
    }

    /// The new worktree's branch, as far as it is known.
    fn name(&self, cx: &Context<Self>) -> String {
        if self.is_unnamed(cx) { self.unnamed.clone() } else { self.typed(cx) }
    }

    fn show_placeholder(&self, cx: &mut Context<Self>) {
        let agent = self.started(cx).tells_its_topic(&self.disk);
        let says = if agent { BY_AGENT } else { BRANCH };
        self.branch.update(cx, |field, cx| field.set_placeholder(says.into(), cx));
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.problem.clear();
        self.early = false;
        self.show_placeholder(cx);
        self.look_for_folder(cx);
        cx.notify();
    }

    /// Where the worktree for the typed name goes: the name's own folder at once, with a number once
    /// the disk said that there is something.
    fn look_for_folder(&mut self, cx: &mut Context<Self>) {
        // One for each key, and a server answers them one by one.
        std::mem::take(&mut self.looks).cancel();
        let name = self.name(cx);
        let entries = self.repo.as_ref().map(|repo| repo.entries.clone()).unwrap_or_default();
        let main = entries.first().map_or(self.root.as_str(), |main| &main.path);
        self.folder = beside(&self.disk, main, &name);
        if self.repo.is_none() || validate_branch_name(&name).is_some() {
            return;
        }
        let (watch, root, git) =
            (self.looks.clone(), self.root.clone(), service_on(&self.disk, cx));
        let asked = watch.clone();
        let look = cx
            .background_executor()
            .spawn(async move { git.free_worktree_dir(&root, &name, &entries, &asked) });
        cx.spawn(async move |this, cx| {
            // A server that does not say: the plain name stays.
            let Ok(folder) = look.await else { return };
            let _ = this.update(cx, |this, cx| {
                if !watch.cancelled() && this.folder != folder {
                    this.folder = folder;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// What its name leads to; `None` while that is not known, or for no name at all.
    fn leads_to(&self, cx: &Context<Self>) -> Option<Named<'_>> {
        let name = self.name(cx);
        let repo = self.repo.as_ref().filter(|_| validate_branch_name(&name).is_none())?;
        Some(named(&repo.branches, &name, repo.folds))
    }

    fn refuse(
        &mut self,
        why: impl Into<SharedString>,
        field: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.problem.set(why);
        window.focus(&field, cx);
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.branch.read(cx).focus_handle(cx);
        let (name, unnamed) = (self.name(cx), self.is_unnamed(cx));
        // Its agent's is known once git answered.
        let why = validate_branch_name(&name).filter(|_| !unnamed || self.repo.is_some());
        if let Some(why) = why {
            return self.refuse(why, field, window, cx);
        }
        let make = match self.leads_to(cx) {
            // Once git answered.
            None => {
                self.early = true;
                if self.unanswered.is_some() {
                    self.ask_git(window, cx);
                }
                return;
            }
            Some(Named::Open(folder)) => return self.show(folder.to_owned(), window, cx),
            Some(Named::Barred(there)) => {
                let why = barred_by(there);
                return self.refuse(why, field, window, cx);
            }
            Some(Named::Local(there)) => (there.name.clone(), Make::Local),
            Some(Named::Remote(there)) => {
                (name, Make::Remote(there.remote.clone().unwrap_or_default()))
            }
            Some(Named::New) => {
                let at = self.from.as_ref().map(|from| from.read(cx).selected());
                let Some(base) = at.and_then(|at| self.bases.get(at)) else { return };
                (name, Make::From(base.clone()))
            }
        };
        let (branch, make) = make;
        let Some(folder) = from_disk(&self.disk, &self.folder) else {
            return self.refuse("No folder can be called so", field, window, cx);
        };
        let busy = self.workspace.upgrade().is_some_and(|ws| ws.read(cx).is_pending(&folder));
        if busy {
            return self.refuse("It is being created already", field, window, cx);
        }
        let start = self.started(cx);
        let message = self.message.read(cx).text(cx).trim().to_owned();
        let from = match &make {
            Make::From(base) => Some(base.full.clone()),
            Make::Local | Make::Remote(_) => None,
        };
        // Tried again, an unnamed one is free to become another.
        let typed = if unnamed { String::new() } else { branch.clone() };
        let account = self.its_accounts(cx).zip(self.account.as_ref());
        let account = account.map(|((_, all), at)| all[at.read(cx).selected()].0.clone());
        let picked = self.setup_form(cx).map(|form| form.read(cx).setup(cx));
        let setup = self.setup.as_ref().is_none_or(|part| part.on);
        let form = Form { branch: typed, from, start: Some(start), account, message, setup };
        self.close(window, cx);
        let (project, again) = (self.project.clone(), self.again);
        let _ = self.workspace.update(cx, |ws, cx| {
            if let Some(key) = again {
                ws.drop_pending(key, cx);
            }
            if let Some((project, setup)) = ws.project_of_entry(&project).cloned().zip(picked) {
                ws.keep_setup(&project, setup, cx);
            }
            ws.create_worktree(project, folder, (branch, make), form, window, cx);
        });
    }

    /// The worktree that has the branch, in front.
    fn show(&mut self, folder: String, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
        let disk = self.disk.clone();
        let shown =
            self.workspace.update(cx, |ws, cx| ws.choose_checkout(&disk, &folder, window, cx));
        if !shown.unwrap_or(false) {
            let folder = shown_folder_on(&disk, &folder);
            flash_refused(window, cx, format!("It is checked out in {folder}"));
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(card) = self.card.take() {
            card.close(window, cx);
        }
    }

    fn has_no_commit(&self) -> bool {
        self.repo.is_some() && self.bases.is_empty()
    }

    /// The line under the name: what is wrong with it, else what will happen.
    fn line(&self, name: &str, leads: Option<Named>, t: &ChromeTheme) -> AnyElement {
        if let Some(why) = self.unanswered.clone().filter(|_| !self.problem.is_set()) {
            let mut problem = Problem::default();
            problem.set(why);
            return problem.line(t).into_any_element();
        }
        let says = match leads {
            _ if self.problem.is_set() => return self.problem.line(t).into_any_element(),
            None => match wrong_so_far(name) {
                Some(why) => {
                    let mut problem = Problem::default();
                    problem.set(why);
                    return problem.line(t).into_any_element();
                }
                None => String::new(),
            },
            _ if self.has_no_commit() => NO_COMMIT.into(),
            Some(Named::New) => return self.folder_line(t),
            Some(Named::Local(_)) => "Opens the branch you have".into(),
            Some(Named::Remote(there)) => format!("Opens {}", branch_label(there)),
            Some(Named::Open(_)) => "Open in another worktree already".into(),
            Some(Named::Barred(there)) => barred_by(there),
        };
        let line = Problem::default().line(t).text_color(hsla(t.text_faint));
        line.child(cut_text("worktree-line", says)).into_any_element()
    }

    /// Where the new worktree goes. A long path loses its start: the end is what is new.
    fn folder_line(&self, t: &ChromeTheme) -> AnyElement {
        let folder = shown_folder_on(&self.disk, &self.folder);
        let folder = cut_text("worktree-line", folder).text_ellipsis_start();
        let line = Problem::default().line(t).text_color(hsla(t.text_faint));
        line.flex().gap(px(tokens::SPACE_XS)).child("Folder").child(folder).into_any_element()
    }
}

/// A field's row in a dialog, before the field: the word for it, level with the field also when that
/// says something under itself.
fn field_row(label: &'static str, t: &ChromeTheme) -> Div {
    let label = field_label(t).child(label);
    div().flex().items_start().gap(px(tokens::SPACE_SM)).child(label)
}

/// [`field_row`] with what the field is for, on hover over its word.
pub(super) fn field_row_with(label: &'static str, tip: &'static str, t: &ChromeTheme) -> Div {
    let label = field_label(t).child(Tip::new(label, tip, div().child(label)));
    div().flex().items_start().gap(px(tokens::SPACE_SM)).child(label)
}

fn field_label(t: &ChromeTheme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(tokens::CTL_H))
        .w(px(LABEL))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_dim))
}

impl Render for NewDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let leads = self.leads_to(cx);
        let line = self.line(&self.name(cx), leads, &t);
        let empty = self.has_no_commit();
        let open = matches!(leads, Some(Named::Open(_)));
        let has_base = !empty && matches!(leads, None | Some(Named::New | Named::Barred(_)));
        let fill = |el: AnyElement| div().flex_1().min_w(px(0.0)).child(el);
        let from = match &self.from {
            Some(from) => from.clone().into_any_element(),
            // Its box is there at once and says what "Create" waits for.
            None => {
                let again = Button::new("worktree-again", "Try again")
                    .on_press(cx.listener(|this, _, window, cx| this.ask_git(window, cx)));
                let box_ = div().h(px(tokens::CTL_H)).flex().items_center();
                match self.unanswered.is_some() {
                    true => box_.child(again),
                    false => box_
                        .px(px(tokens::SPACE_MD))
                        .border_1()
                        .border_color(hsla(t.border_soft()))
                        .rounded(trunkr_ui::rpx(tokens::CTL_RADIUS))
                        .text_color(hsla(t.text_faint))
                        .when(!self.problem.is_set(), |d| d.child("Reading branches\u{2026}")),
                }
                .into_any_element()
            }
        };
        let from = has_base.then(|| field_row("From", &t).child(fill(from)));
        // Nothing starts in a worktree that is only shown.
        let start = fill(self.start.clone().into_any_element());
        let start = (!open).then(|| field_row("Start", &t).child(start));
        let account = self.account.clone().filter(|_| !open);
        let account =
            account.map(|account| field_row("Account", &t).child(fill(account.into_any_element())));
        let message = (!open && self.started(cx).takes_message()).then(|| {
            let area = self.message.clone().into_any_element();
            // One line in the end: Enter creates, as in the field above.
            let area = fill(area).capture_action(cx.listener(|this, _: &Enter, window, cx| {
                if !this.message.read(cx).is_composing(cx) {
                    cx.stop_propagation();
                    this.submit(window, cx);
                }
            }));
            field_row("Message", &t).child(area)
        });
        let setup = (!open).then(|| self.render_setup(&t, cx)).flatten();
        let cancel = Button::new("worktree-cancel", "Cancel")
            .size(Size::Regular)
            .on_press(cx.listener(|this, _, window, cx| this.close(window, cx)));
        let create = Button::new("worktree-create", if open { "Show it" } else { "Create" })
            .variant(ButtonVariant::Primary)
            .size(Size::Regular)
            .disabled(empty || self.repo.is_none())
            .on_press(cx.listener(|this, _, window, cx| this.submit(window, cx)));
        let create = if empty {
            Tip::new("worktree-create-tip", NO_COMMIT, create).into_any_element()
        } else {
            create.into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_SM))
            .child(field_row("Branch", &t).child(fill(self.branch.clone().into_any_element())))
            .child(div().ml(px(LABEL + tokens::SPACE_SM)).child(line))
            .children(from)
            .children(start)
            .children(account)
            .children(message)
            .children(setup)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(tokens::SPACE_SM))
                    .mt(px(tokens::SPACE_MD))
                    .child(cancel)
                    .child(create),
            )
    }
}

/// What was started the last time, else the agent a new pane gets.
fn last_start(starts: &[Start], cx: &gpui::App) -> Option<Start> {
    let config = &cx.try_global::<AppConfig>()?.0.config;
    let last = config.get("ui").and_then(|ui| ui.get(LAST)?.as_str());
    let last = last.and_then(|id| starts.iter().find(|start| start.id() == id)).copied();
    last.or_else(|| agents::default_agent(cx).map(Start::Agent))
}

/// What is left of the plan of each of `accounts`, as far as that is known.
fn rooms((def, all): &Accounts, cx: &gpui::App) -> Vec<Option<SharedString>> {
    let room = |(id, _): &(String, String)| {
        let own = Some(id.as_str()).filter(|id| !id.is_empty());
        room_label(def.id, own, None, cx).map(Into::into)
    };
    all.iter().map(room).collect()
}

/// What starts in a new worktree.
struct Opens {
    start: Start,
    account: Option<String>,
    /// Typed into the agent once it is ready.
    line: Option<String>,
    name: String,
}

/// The new worktree, with `files` of the main checkout; and what was wrong with those.
pub(super) fn make_with(
    git: &Git,
    root: &str,
    new: &NewBranch,
    files: &[String],
    watch: &Watch,
) -> Result<(NewWorktree, Option<String>), String> {
    let new = git.add_worktree(root, new, watch)?;
    let problem = match git.copy_ignored(root, &new.path, files, watch) {
        Ok(copied) => copied.problem(),
        Err(why) => Some(format!("Not copied. {why}")),
    };
    Ok((new, problem))
}

impl Workspace {
    /// The dialog for a new worktree of project `id`.
    pub(in crate::workspace) fn new_worktree(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        agents::look_if_old(cx);
        let (branch, message) = (String::new(), String::new());
        let form = Form { branch, from: None, start: None, account: None, message, setup: true };
        self.ask_worktree(id, form, None, None, window, cx);
    }

    /// Project `id` and the root of its repository, while the user trusts that.
    fn repository_of(&self, id: &str) -> Result<(Project, String), &'static str> {
        let project = self.project_of_entry(id).ok_or(REMOVED)?;
        if !self.is_reachable(&project.folder) {
            return Err(NOT_CONNECTED);
        }
        Ok((project.clone(), self.trusted_root(id).ok_or(NO_GIT)?))
    }

    /// The dialog on `form`, `why` the last try of it failed, and the row of that try.
    fn ask_worktree(
        &mut self,
        id: &str,
        form: Form,
        why: Option<&str>,
        again: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (project, root) = match self.repository_of(id) {
            Ok(there) => there,
            Err(why) => return flash_refused(window, cx, why),
        };
        let title = format!("New worktree \u{b7} {}", visible_name(&project.name));
        let (disk, _) = on_disk(&project.folder);
        // On a server an agent has the login it has there.
        let agents = Some(()).filter(|()| disk == Disk::Here).and_then(|()| agents::to_start(cx));
        let accounts = agents.into_iter().flatten().map(|def| (def, self.accounts_to_start(def)));
        let accounts: Vec<Accounts> = accounts.filter(|(_, all)| !all.is_empty()).collect();
        let several: Vec<_> =
            accounts.iter().filter_map(|(def, _)| Agent::from_name(def.id)).collect();
        let (at, this) = ((id.to_owned(), disk, root), cx.weak_entity());
        let setup = self.projects.kept.setup_of(&project).cloned();
        let agreed = setup.as_ref().is_none_or(|setup| config::confirmed(cx, &setup.run));
        let (tried, setup) = ((why, again), (setup, agreed));
        let dialog =
            cx.new(|cx| NewDialog::new(this, at, accounts, form, tried, setup, window, cx));
        for agent in several {
            let (dialog, window) = (dialog.downgrade(), window.window_handle());
            let then = move |_: &mut Self, _, _: &mut Window, cx: &mut Context<Self>| {
                let _ = dialog.update(cx, |dialog, cx| dialog.plans_read(cx));
            };
            self.read_plans(agent, None, window, |account, _| account.signed_in, then, cx);
        }
        let focus = dialog.read(cx).branch.focus_handle(cx);
        let opts = CardOptions {
            title: title.into(),
            content: dialog.clone().into(),
            focus,
            width: WIDTH,
            form: true,
            can_dismiss: None,
            close_button: true,
        };
        let card = open_card(window, cx, opts, |_, _| {});
        dialog.update(cx, |dialog, _| dialog.card = card);
    }

    /// Makes the worktree `form` asks for in project `id`, with a row under that meanwhile.
    fn create_worktree(
        &mut self,
        id: String,
        folder: String,
        (branch, make): (String, Make),
        form: Form,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (project, root) = match self.repository_of(&id) {
            Ok(there) => there,
            Err(why) => return flash_refused(window, cx, why),
        };
        if let Some(start) = form.start {
            config::update(cx, |c| with_ui(c, LAST, start.id()));
        }
        // Its row is to be seen.
        if self.projects.kept.is_folded(&project) {
            self.keep(|kept, _| kept.fold(&project, false), cx);
        }
        let again = form.clone();
        let unnamed = is_named_later(&form, &project.folder);
        let setup = self.setup_of(&project).filter(|_| form.setup);
        let files = setup.map(|setup| setup.files.clone()).unwrap_or_default();
        let command = self.setup_command(&project, cx).filter(|_| form.setup);
        let begin = Begin {
            name: if unnamed { NEW_WORK.to_owned() } else { branch.clone() },
            folder,
            project: Some(project.folder.clone()),
            words: &WORDS,
            percent: |_| None,
            again: Rc::new(move |ws, key, why, window, cx| {
                ws.ask_worktree(&id, again.clone(), Some(why), Some(key), window, cx)
            }),
        };
        let stand = self.stand();
        self.begin(
            begin,
            move |git, watch| {
                let new = match &make {
                    Make::From(base) => NewBranch::From { name: &branch, base },
                    Make::Local => NewBranch::Local { name: &branch },
                    Make::Remote(remote) => NewBranch::Remote { name: &branch, remote },
                };
                make_with(git, &root, &new, &files, watch)
            },
            move |ws, (new, problem), window, cx| {
                let made = (new, problem, command);
                ws.worktree_made(&project.folder, made, &form, &stand, window, cx)
            },
            window,
            cx,
        );
    }

    /// The new worktree is there: what was asked for starts in it, and the user is taken to it where
    /// they waited for it.
    fn worktree_made(
        &mut self,
        project: &str,
        (mut new, problem, command): (NewWorktree, Option<String>, Option<String>),
        form: &Form,
        stand: &Stand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let unnamed = is_named_later(form, project);
        let name = if unnamed { NEW_WORK.to_owned() } else { visible_name(&new.branch) };
        // The user's own word for it is the branch; without one its agent names both.
        let topic = Topic {
            branch: unnamed.then(|| new.branch.clone()),
            fixed: !unnamed,
            ..Topic::default()
        };
        let Some(place) = self.enter_made(project, &mut new, topic, cx) else {
            return self.say(Message::news(name, format!("Created. {REMOVED}")), cx);
        };
        let stayed = self.stayed(stand);
        let start = form.start.unwrap_or(Start::Nothing);
        let opens = Opens {
            start,
            account: form.account.clone(),
            line: agent_line(&form.message).filter(|_| start.takes_message()),
            name: name.clone(),
        };
        // An agent finds what it needs there once it starts; a terminal is the user's at once.
        let waits = command.is_some() && matches!(start, Start::Agent(_));
        let pane = (!waits).then(|| self.open_there(&opens, &place, stayed, window, cx)).flatten();
        if stayed && pane.is_none() {
            self.go_to_place(place.clone(), window, cx);
        }
        if let Some(command) = command {
            let at = place.clone();
            let then = waits.then(|| Then {
                who: start.label().into(),
                go: Box::new(move |ws, window, cx| ws.open_where_seen(&opens, &at, window, cx)),
            });
            self.begin_setup(place.clone(), name.clone(), command, then, window, cx);
        }
        self.save_session(|_, _| {}, cx);
        for note in new.note.into_iter().chain(problem) {
            self.say(Message::failed(name.clone(), note), cx);
        }
        if !stayed {
            let open = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                if ws.spot_of_place(&place).is_some() {
                    ws.go_to_place(place.clone(), window, cx);
                }
            };
            self.say(Message::news(name, "Created").action("Open", open), cx);
        }
    }

    /// The new worktree `new` gets its row, called as `topic` has it. `None`: its project is no more.
    fn enter_made(
        &mut self,
        project: &str,
        new: &mut NewWorktree,
        topic: Topic,
        cx: &mut Context<Self>,
    ) -> Option<Place> {
        if let Some(folder) = from_disk(&on_disk(project).0, &new.path) {
            new.path = folder;
        }
        // One in the same folder may have gone while nobody looked, with a message still written.
        self.forget_written(&new.path, cx);
        if !self.projects.built.iter().any(|p| same_path(&p.folder, project, WINDOWS)) {
            return None;
        }
        self.list_checkout(project, new, cx);
        self.keep(|kept, _| *kept.topic_mut(&new.path, WINDOWS) = topic, cx);
        Some(Place::here(project, &new.path))
    }

    /// What was asked for starts in the new worktree `place`, with the message for it.
    fn open_there(
        &mut self,
        opens: &Opens,
        place: &Place,
        front: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneId> {
        let start = (opens.start, opens.account.as_deref());
        let mut line = opens.line.clone();
        let launch = self.launch_in(start, place, cx)?;
        // One whose prompt nobody knows hears it on its start line.
        let told = match opens.start {
            Start::Agent(def) if !launch.chat && !def.prompt_ready => {
                let own = launch.start_command.clone().unwrap_or_default();
                let words = line.as_deref().filter(|_| self.launcher.may_run(&own));
                words.and_then(|words| with_first_words(def, &own, words)).map(|full| (own, full))
            }
            _ => None,
        };
        let pane = match told {
            Some((own, full)) => {
                line = None;
                let launch = PaneLaunch { start_command: Some(full.clone()), ..launch };
                let pane = self.start_once(&[full], window, cx, |ws, window, cx| {
                    ws.start_at(launch, place, front, window, cx)
                });
                // The words were this start's: a later one is the agent alone.
                if let Some(p) = self.panes.get_mut(&pane) {
                    p.agent.place.runs_once = p.launch.start_command.replace(own);
                }
                pane
            }
            None => self.start_at(launch, place, front, window, cx),
        };
        if let Some(line) = line {
            self.arm_brief(pane, opens.name.clone(), line, None, cx);
        }
        Some(pane)
    }

    /// [`Self::open_there`] after a while: in front where the user still looks at the empty worktree,
    /// and the keyboard stays where they type.
    fn open_where_seen(
        &mut self,
        opens: &Opens,
        place: &Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.spot_of_place(place).is_none() || self.is_ending(&place.folder) {
            return;
        }
        let looks = self.projects.chosen.as_ref().is_some_and(|at| at.same(place, WINDOWS))
            && self.page.is_none();
        let own = self.focus.is_focused(window) || self.empty_focus.contains_focused(window, cx);
        let typing = window.focused(cx).filter(|_| !own);
        self.open_there(opens, place, looks, window, cx);
        if let Some(typing) = typing.filter(|_| looks) {
            window.focus(&typing, cx);
        }
        self.save_session(|_, _| {}, cx);
    }

    /// The new worktree has its row at once; git's own word on it comes with the next listing.
    pub(super) fn list_checkout(
        &mut self,
        project: &str,
        new: &NewWorktree,
        cx: &mut Context<Self>,
    ) {
        let listing = self.projects.listings.get_mut(&listing_key(project, WINDOWS));
        if let Some(listing) = listing.filter(|listing| listing.state == GitState::Repo)
            && !listing.rows.iter().any(|row| same_path(&row.folder, &new.path, WINDOWS))
        {
            listing.rows.push(Checkout {
                folder: new.path.clone(),
                branch: Some(new.branch.clone()).filter(|branch| !branch.is_empty()),
                ..Checkout::default()
            });
        }
        self.refresh_projects(cx);
        self.project_changed(project, cx);
        cx.notify();
    }

    /// The agent `def` in a tab of its own in `place`, with `text` as its first message.
    pub(in crate::workspace) fn start_told(
        &mut self,
        def: &'static AgentDef,
        place: &Place,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = (Start::Agent(def), None);
        let Some(pane) = self.start_in(start, place, true, window, cx) else { return };
        if let Some(line) = agent_line(text) {
            self.arm_brief(pane, self.place_label(pane, cx), line, None, cx);
        }
        self.save_session(|_, _| {}, cx);
    }

    /// A tab with `start` (an agent under the picked `account`) in `place`, in front or behind what
    /// the user is at. Its pane; `None`: there is nothing to start.
    fn start_in(
        &mut self,
        (start, account): (Start, Option<&str>),
        place: &Place,
        front: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneId> {
        let launch = self.launch_in((start, account), place, cx)?;
        Some(self.start_at(launch, place, front, window, cx))
    }

    /// How `start` starts in `place`; `None`: nothing does.
    fn launch_in(
        &self,
        (start, account): (Start, Option<&str>),
        place: &Place,
        cx: &App,
    ) -> Option<PaneLaunch> {
        match start {
            Start::Agent(def) => {
                let account = self.account_to_start(def, account);
                Some(self.agent_in(def, account.as_deref(), place, cx))
            }
            Start::Terminal => Some(self.terminal_in(Some(place))),
            Start::Nothing => None,
        }
    }

    /// `launch` in a tab of its own in `place`: `front` as in [`Self::start_in`].
    fn start_at(
        &mut self,
        launch: PaneLaunch,
        place: &Place,
        front: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PaneId {
        if front {
            self.open_tab_at(launch, Some(place.clone()), window, cx);
            return self.active;
        }
        self.open_tab_behind(launch, Some(place.clone()), window, cx)
    }
}

#[cfg(test)]
pub(in crate::workspace::projects) mod tests {
    use gpui::{TestAppContext, VisualTestContext};
    use serde_json::json;
    use trunkr_core::shell::PaneLaunch;

    use super::*;
    use crate::agents::Agents;
    use crate::workspace::projects::clone::tests::{click, says, title, until};
    use crate::workspace::projects::tests::{
        change, folders, plain, real_repository, shown, tab, window,
    };

    /// A window on the project "Shop" in `shop`, whose last new worktree started `last`. Its tab is
    /// elsewhere.
    pub(in crate::workspace::projects) fn on<'a>(
        shop: &str,
        last: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        let shell = if cfg!(windows) { "cmd" } else { "sh" };
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop, "shell": shell,
            "startCommand": "echo shop", "grid": {"rows": 1, "cols": 1}}]);
        let (view, cx) = window(entries, vec![tab(1, "1", "/elsewhere", None)], cx);
        cx.update(|_, cx| config::update(cx, |c| with_ui(c, LAST, last)));
        cx.run_until_parked();
        (view, cx)
    }

    /// Opens the dialog of "Shop" and types `name` over the free one.
    pub(in crate::workspace::projects) fn ask(
        view: &Entity<Workspace>,
        name: &str,
        cx: &mut VisualTestContext,
    ) {
        change(view, cx, |ws, window, cx| ws.new_worktree("shop", window, cx));
        assert_eq!(title(view, cx).as_deref(), Some("New worktree \u{b7} Shop"));
        cx.simulate_input(name);
        cx.run_until_parked();
    }

    pub(in crate::workspace::projects) fn enter(cx: &mut VisualTestContext) {
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
    }

    /// The folder of the chosen project and of the checkout in it.
    pub(in crate::workspace::projects) fn chosen(
        view: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> Option<[String; 2]> {
        let place = cx.update(|_, cx| view.read(cx).chosen_place());
        place.map(|place| [place.project, place.folder])
    }

    pub(in crate::workspace::projects) fn all_made(ws: &Workspace) -> bool {
        ws.projects.pending.is_empty()
    }

    /// Whether the window shows a line that has `text` in it.
    pub(in crate::workspace::projects) fn has(text: &str, cx: &mut VisualTestContext) -> bool {
        shown(cx).iter().any(|line| line.contains(text))
    }

    /// The end of the path of the shop's worktree `name`.
    fn in_worktrees(name: &str) -> String {
        format!("shop.worktrees{}{name}", std::path::MAIN_SEPARATOR)
    }

    /// WHEN an agent whose prompt nobody knows starts with a message THEN that is on its start line, for
    /// this start alone, and none is waited for.
    #[gpui::test]
    fn an_agent_without_a_known_prompt_hears_it_at_its_start(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        let (view, cx) = on(shop, TERMINAL, cx);
        let starts = crate::workspace::failover::tests::noted_starts(&view, cx);
        let codex = trunkr_core::agents::find("codex").unwrap();
        let opens = Opens {
            start: Start::Agent(codex),
            account: None,
            line: Some("Read the brief".into()),
            name: "fix".into(),
        };
        change(&view, cx, |ws, window, cx| {
            let pane = ws.open_there(&opens, &Place::here(shop, shop), true, window, cx).unwrap();
            assert!(!ws.brief_pending(pane));
            let own = ws.panes[&pane].launch.start_command.clone().unwrap();
            assert!(own.starts_with("codex") && !own.contains("brief"), "{own}");
        });
        until(&view, cx, |_| !starts.lock().unwrap().is_empty());
        let lines = starts.lock().unwrap()[0].lines.clone();
        assert!(lines.last().is_some_and(|line| line.ends_with("\"Read the brief\"")), "{lines:?}");
    }

    /// The dialog closes at once, a row under the project says what git does, and then the user is in
    /// a terminal there, with the project's shell and without its start command. The next time the
    /// branch leads to that worktree.
    #[gpui::test]
    fn a_new_worktree_opens_in_its_project(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        real_repository(shop, true, cx);
        let (view, cx) = on(shop, TERMINAL, cx);
        ask(&view, "fix/login", cx);
        assert!(has(&in_worktrees("fix-login"), cx), "{:?}", shown(cx));
        assert!(!has("Message", cx), "a terminal is told nothing");
        assert!(cx.debug_bounds("button:dialog-close").is_some(), "no \u{d7}");
        enter(cx);
        assert_eq!(title(&view, cx), None, "the dialog stays while git works");
        assert_eq!(says(&view, cx), ["Creating\u{2026}"]);
        shown(cx);
        assert!(cx.debug_bounds("pending-1").is_some(), "it has no row");

        until(&view, cx, all_made);
        let [project, folder] = chosen(&view, cx).unwrap();
        assert_eq!((&project, &folder), (shop, &beside(&Disk::Here, shop, "fix/login")));
        assert_eq!(plain(&folder, &["branch", "--show-current"]), "fix/login");
        change(&view, cx, |ws, _, cx| {
            assert_eq!(ws.messages(), []);
            let launch = ws.workspace_launch(ws.active, cx);
            assert!(launch.shell.is_some() && launch.start_command.is_none());
            assert_eq!(ws.projects.built[0].checkouts.len(), 2);
        });

        change(&view, cx, |ws, window, cx| ws.close_pane(ws.active, window, cx));
        change(&view, cx, |ws, window, cx| ws.select_tab_of(1, window, cx));
        assert_eq!(chosen(&view, cx), None);
        ask(&view, "fix/login", cx);
        assert!(has("Open in another worktree already", cx) && has("Show it", cx));
        assert!(!has("Start", cx), "nothing starts in it");
        enter(cx);
        assert!(says(&view, cx).is_empty());
        assert_eq!(chosen(&view, cx), Some([project, folder]));
    }

    /// A worktree in the same folder went while Trunkr was closed. What was written for it is not the
    /// new one's.
    #[gpui::test]
    fn a_new_worktree_begins_with_nothing_written(cx: &mut TestAppContext) {
        use crate::workspace::projects::tests::window_in;
        use trunkr_git::drafts::{Commit, Drafts};
        let (root, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let [shop] = &folders(&root, ["shop"]);
        real_repository(shop, true, cx);
        let fix = beside(&Disk::Here, shop, "fix");
        let commit = |at: &String| Commit { root: at.clone(), text: "Old".into(), amend: None };
        let drafts = Drafts { commits: vec![commit(shop), commit(&fix)], ..Drafts::default() };
        std::fs::write(data.path().join("git-drafts.json"), drafts.to_json()).unwrap();
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop,
            "grid": {"rows": 1, "cols": 1}}]);
        let tabs = vec![tab(1, "1", "/elsewhere", None)];
        let (view, cx) = window_in(data.path(), entries, tabs, cx);
        cx.update(|_, cx| config::update(cx, |c| with_ui(c, LAST, NOTHING)));
        let written = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let git = view.read(cx).git_panel.as_ref().unwrap().read(cx);
                [shop, &fix].map(|folder| git.has_draft(folder))
            })
        };
        assert_eq!(written(cx), [true, true]);
        ask(&view, "fix", cx);
        enter(cx);
        until(&view, cx, all_made);
        assert_eq!(chosen(&view, cx), Some([shop.clone(), fix.clone()]));
        assert_eq!(written(cx), [true, false]);
    }

    /// Someone who went on elsewhere stays there; a message leads to the worktree.
    #[gpui::test]
    fn a_new_worktree_takes_nobody_away(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        real_repository(shop, true, cx);
        let (view, cx) = on(shop, NOTHING, cx);
        change(&view, cx, |ws, window, cx| {
            let place = Place::here(shop, shop);
            ws.go_to_place(place, window, cx);
        });
        ask(&view, "fix", cx);
        enter(cx);
        change(&view, cx, |ws, window, cx| ws.select_tab_of(1, window, cx));
        until(&view, cx, all_made);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!((ws.active, ws.tabs.count()), (1, 1));
            assert_eq!(ws.messages(), [("fix".to_owned(), "Created".to_owned())]);
            assert_eq!(ws.projects.built[0].checkouts[1].branch.as_deref(), Some("fix"));
        });
    }

    /// What the user typed for the agent waits for its prompt, and is on no command line.
    #[gpui::test]
    fn a_message_waits_for_the_agent(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        real_repository(shop, true, cx);
        // Not the installed one: this test starts no agent.
        let found = vec![(trunkr_core::agents::find("claude").unwrap(), "echo claude")];
        cx.update(|cx| cx.set_global(Agents { found, looked_at: Some(trunkr_ui::mono_ms()) }));
        let (view, cx) = on(shop, TERMINAL, cx);
        cx.update(|_, cx| config::update(cx, |c| with_ui(c, LAST, "claude")));
        ask(&view, "fix", cx);
        assert!(has("Message", cx));
        // From the name over "From" and "Start" to the message.
        cx.simulate_keystrokes("tab tab tab");
        cx.simulate_input("Fix the login");
        enter(cx);
        until(&view, cx, all_made);
        change(&view, cx, |ws, window, cx| {
            let lines: Vec<&str> = ws.briefs.iter().map(|brief| brief.line.as_str()).collect();
            assert_eq!(lines, ["Fix the login"]);
            let start = &ws.panes[&ws.active].launch.start_command;
            assert!(start.as_deref().is_some_and(|line| !line.contains("login")), "{start:?}");
            ws.close_pane(ws.active, window, cx);
        });
    }

    /// The agent of a new worktree runs under the account picked for it. Without several there is no
    /// such row.
    #[gpui::test]
    fn a_new_worktree_takes_an_account(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        real_repository(shop, true, cx);
        let found = vec![(trunkr_core::agents::find("claude").unwrap(), "echo claude")];
        cx.update(|cx| cx.set_global(Agents { found, looked_at: Some(trunkr_ui::mono_ms()) }));
        let (view, cx) = on(shop, "claude", cx);
        ask(&view, "fix", cx);
        assert!(!has("Account", cx), "{:?}", shown(cx));
        cx.simulate_keystrokes("escape");
        change(&view, cx, |ws, _, cx| {
            config::update(cx, |c| {
                let mut c = c.clone();
                let accounts = json!([{"id": "w", "name": "Work", "kind": "login"}]);
                c.insert("claudeAccounts".into(), accounts);
                c
            });
            ws.launcher.reload(&cx.global::<AppConfig>().0.config);
        });
        ask(&view, "fix", cx);
        let own = trunkr_core::own_login::OWN_LOGIN;
        assert!(has("Account", cx) && has(own, cx), "{:?}", shown(cx));
        // From the name over "From" and "Start"; the arrow picks the next one.
        cx.simulate_keystrokes("tab tab tab down");
        assert!(has("Work", cx), "{:?}", shown(cx));
        cx.simulate_keystrokes("shift-tab shift-tab shift-tab");
        enter(cx);
        until(&view, cx, all_made);
        change(&view, cx, |ws, window, cx| {
            let account = ws.panes[&ws.active].launch.account.clone();
            assert_eq!(account.as_deref(), Some("w"));
            ws.close_pane(ws.active, window, cx);
        });
    }

    /// Where the user is, in words, and the branch checked out there.
    fn called(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> (String, String) {
        let [_, folder] = chosen(view, cx).unwrap();
        let label = change(view, cx, |ws, _, cx| ws.place_label(ws.active, cx));
        (label, plain(&folder, &["branch", "--show-current"]))
    }

    /// Without a branch name the worktree is "New work" until its agent says what it works on: that
    /// is its name then, once, and its branch's. The user's own name stands over it.
    #[gpui::test]
    fn an_agent_names_its_worktree(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        real_repository(shop, true, cx);
        let found = vec![(trunkr_core::agents::find("claude").unwrap(), "echo claude")];
        cx.update(|cx| cx.set_global(Agents { found, looked_at: Some(trunkr_ui::mono_ms()) }));
        let (view, cx) = on(shop, "claude", cx);
        ask(&view, "", cx);
        assert!(has(BY_AGENT, cx) && has(&in_worktrees("work-1"), cx), "{:?}", shown(cx));
        enter(cx);
        assert!(has(NEW_WORK, cx) && !has("work-1", cx), "{:?}", shown(cx));
        until(&view, cx, all_made);
        let agent = cx.update(|_, cx| view.read(cx).active);
        change(&view, cx, |ws, _, cx| ws.converse(agent, "a", None, cx));
        assert!(has(NEW_WORK, cx), "{:?}", shown(cx));
        assert_eq!(called(&view, cx), ("Shop \u{b7} New work".into(), "work-1".into()));

        let named = |ws: &Workspace| ws.projects.kept.topics[0].1.branch.is_none();
        change(&view, cx, |ws, _, cx| ws.converse(agent, "a", Some("Fix the login"), cx));
        until(&view, cx, named);
        let (name, branch) = ("Shop \u{b7} Fix the login".to_owned(), "fix-the-login".to_owned());
        assert_eq!(called(&view, cx), (name.clone(), branch.clone()));
        let [_, folder] = chosen(&view, cx).unwrap();
        assert_eq!(folder, beside(&Disk::Here, shop, "work-1"), "programs run in it");

        // Neither a later title nor another agent changes it; its own word does.
        change(&view, cx, |ws, _, cx| ws.converse(agent, "a", Some("Write the tests"), cx));
        change(&view, cx, |ws, _, cx| ws.converse(agent, "b", Some("Cart"), cx));
        assert_eq!(called(&view, cx), (name.clone(), branch.clone()));
        change(&view, cx, |ws, _, cx| {
            ws.converse(agent, "a", None, cx);
            ws.name_pane_by(agent, "Login", "agent", Some("a"));
            ws.follow_topics(cx);
        });
        assert_eq!(called(&view, cx), ("Shop \u{b7} Login".into(), branch));

        // "Rename\u{2026}": the name in use to begin with, left alone it is nobody's, blank it is gone.
        let rename = |typed: Option<&str>, cx: &mut VisualTestContext| {
            change(&view, cx, |ws, window, cx| ws.ask_rename_checkout(&folder, window, cx));
            assert_eq!(title(&view, cx).as_deref(), Some("Rename worktree"));
            if let Some(typed) = typed {
                cx.simulate_keystrokes("backspace");
                cx.simulate_input(typed);
            }
            enter(cx);
            called(&view, cx).0
        };
        assert_eq!(rename(None, cx), "Shop \u{b7} Login");
        change(&view, cx, |ws, _, _| assert!(ws.projects.kept.names.is_empty()));
        assert_eq!(rename(Some("Mine"), cx), "Shop \u{b7} Mine");
        assert_eq!(rename(Some(""), cx), "Shop \u{b7} Login");

        // The folder is still called work-1. Nothing starts without a name but an agent.
        ask(&view, "", cx);
        assert!(has(&in_worktrees("work-2"), cx), "{:?}", shown(cx));
        cx.simulate_keystrokes("escape");
        cx.update(|_, cx| config::update(cx, |c| with_ui(c, LAST, NOTHING)));
        ask(&view, "", cx);
        assert!(has(BRANCH, cx) && !has(BY_AGENT, cx), "{:?}", shown(cx));
        enter(cx);
        assert!(has("Enter a branch name", cx), "{:?}", shown(cx));
        cx.simulate_keystrokes("escape");
        change(&view, cx, |ws, window, cx| ws.close_pane(agent, window, cx));
    }

    /// A branch the user typed is the worktree's name: no agent changes either. One made elsewhere
    /// takes the name of its first agent, and keeps its branch.
    #[gpui::test]
    fn a_branch_that_has_a_name_keeps_it(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        real_repository(shop, true, cx);
        let (view, cx) = on(shop, TERMINAL, cx);
        ask(&view, "fix/login", cx);
        enter(cx);
        until(&view, cx, all_made);
        change(&view, cx, |ws, _, cx| ws.converse(ws.active, "a", Some("Cart"), cx));
        assert_eq!(called(&view, cx), ("Shop \u{b7} fix/login".into(), "fix/login".into()));

        plain(shop, &["worktree", "add", "-q", "-b", "theirs", "../theirs"]);
        let theirs = Path::new(shop).with_file_name("theirs").to_string_lossy().into_owned();
        change(&view, cx, |ws, window, cx| {
            let launch = PaneLaunch { cwd: Some(theirs.clone().into()), ..PaneLaunch::default() };
            ws.open_tab_at(launch, None, window, cx);
            // Before git listed it.
            ws.converse(ws.active, "b", Some("Search"), cx);
            ws.look_at_projects(cx);
        });
        let listed = |ws: &Workspace| ws.projects.built[0].checkouts.len() == 3;
        until(&view, cx, listed);
        assert_eq!(called(&view, cx), ("Shop \u{b7} Search".into(), "theirs".into()));
        change(&view, cx, |ws, window, cx| ws.close_pane(ws.active, window, cx));
    }

    /// The branch a new one starts from is found by typing, with the app's own keys.
    #[gpui::test]
    fn the_base_is_found_by_typing(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        real_repository(shop, true, cx);
        plain(shop, &["branch", "release"]);
        plain(shop, &["commit", "-q", "--allow-empty", "-m", "second"]);
        let (view, cx) = on(shop, NOTHING, cx);
        ask(&view, "fix", cx);
        cx.simulate_keystrokes("tab enter");
        cx.simulate_input("rel");
        assert!(has("rel", cx) && says(&view, cx).is_empty());
        cx.simulate_keystrokes("escape");
        assert!(title(&view, cx).is_some(), "it closed the dialog with the list");
        enter(cx);
        cx.simulate_input("rel");
        enter(cx);
        assert!(says(&view, cx).is_empty(), "Enter was the dialog's");
        cx.simulate_keystrokes("shift-tab");
        enter(cx);
        until(&view, cx, all_made);
        let [_, folder] = chosen(&view, cx).unwrap();
        assert_eq!(plain(&folder, &["log", "--format=%s"]), "first");
    }

    /// Where git makes none the row says so, and a click on it is the dialog as it was filled in.
    #[gpui::test]
    fn a_failed_worktree_can_be_tried_again(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        real_repository(shop, true, cx);
        // As another git leaves it that writes the branch right now.
        let heads = Path::new(shop).join(".git").join("refs").join("heads");
        std::fs::write(heads.join("fix.lock"), "").unwrap();
        let (view, cx) = on(shop, NOTHING, cx);
        ask(&view, "fix", cx);
        enter(cx);
        until(&view, cx, |ws| ws.projects.pending.iter().all(|p| p.failed.is_some()));
        assert_eq!(says(&view, cx), ["Not created"]);
        assert_eq!(plain(shop, &["worktree", "list"]).lines().count(), 1);

        click("pending-1", cx);
        assert_eq!(title(&view, cx).as_deref(), Some("New worktree \u{b7} Shop"));
        assert!(shown(cx).iter().filter(|line| *line == "fix").count() > 1, "{:?}", shown(cx));
        cx.simulate_input("login");
        enter(cx);
        assert_eq!(says(&view, cx), ["Creating\u{2026}"], "the old row stayed, or none is there");
        until(&view, cx, all_made);
        assert_eq!(chosen(&view, cx).unwrap()[1], beside(&Disk::Here, shop, "login"));
    }

    /// git lists the new worktree while it still fills it: it has the row that says so, and no other.
    #[gpui::test]
    fn a_worktree_being_made_has_one_row(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop, signs] = &folders(&root, ["shop", "signs"]);
        real_repository(shop, true, cx);
        let signs = signs.replace('\\', "/");
        let wait = format!(
            "#!/bin/sh\ntouch '{signs}/begun'\ni=0\n\
             while [ ! -e '{signs}/go' ] && [ $i -lt 100 ]; do sleep 0.1; i=$((i+1)); done\n"
        );
        let hook = Path::new(shop).join(".git").join("hooks").join("post-checkout");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, wait).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let (view, cx) = on(shop, NOTHING, cx);
        ask(&view, "fix", cx);
        enter(cx);
        until(&view, cx, |_| Path::new(&signs).join("begun").exists());
        assert_eq!(plain(shop, &["worktree", "list"]).lines().count(), 2);
        change(&view, cx, |ws, _, cx| ws.look_at_project(shop, true, cx));
        assert_eq!(says(&view, cx), ["Creating\u{2026}"]);
        let checkouts = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).projects.built[0].checkouts.len())
        };
        assert_eq!(checkouts(cx), 1);
        std::fs::write(Path::new(&signs).join("go"), "").unwrap();
        until(&view, cx, all_made);
        assert_eq!(checkouts(cx), 2);
    }

    /// Of "fix" and "fix/login" git keeps one or the other: the dialog says so before git does.
    #[gpui::test]
    fn a_name_another_branch_bars_is_refused(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        real_repository(shop, true, cx);
        let (view, cx) = on(shop, NOTHING, cx);
        ask(&view, "main/x", cx);
        enter(cx);
        assert!(has("Not possible: \u{201c}main\u{201d} is a branch", cx));
        assert!(title(&view, cx).is_some() && says(&view, cx).is_empty());
    }

    /// What can be no name is said as it is typed, but not of one that is only begun.
    #[gpui::test]
    fn a_wrong_name_is_said_at_once(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        real_repository(shop, true, cx);
        let (view, cx) = on(shop, NOTHING, cx);
        ask(&view, "Cart", cx);
        for (more, why) in
            [(" ", None), ("totals", Some("A branch name has no spaces")), ("/", None)]
        {
            if more == "/" {
                cx.simulate_keystrokes("secondary-a");
                cx.simulate_input("cart");
            }
            cx.simulate_input(more);
            let said = shown(cx).into_iter().find(|line| line.contains("name"));
            assert_eq!(said.as_deref(), why, "{more:?}");
        }
        enter(cx);
        assert!(has(r#"Invalid "/" placement"#, cx), "{:?}", shown(cx));
    }

    /// There is nothing to start a branch from: the dialog says so, and makes none.
    #[gpui::test]
    fn a_repository_without_a_commit_gets_no_worktree(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        real_repository(shop, false, cx);
        let (view, cx) = on(shop, NOTHING, cx);
        ask(&view, "fix", cx);
        enter(cx);
        assert!(has(NO_COMMIT, cx) && !has("From", cx));
        assert!(title(&view, cx).is_some() && says(&view, cx).is_empty());
    }
}
