//! "New worktree…": its dialog, and what opens in the new folder. The only place that makes one: a new
//! agent or terminal starts in the checkout it was asked for. The dialog closes at once; that git is
//! at work stands under the project in the sidebar ([`super::pending`]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    AnyElement, Context, Entity, FocusHandle, Focusable, SharedString, Subscription, WeakEntity,
    Window, div, prelude::*, px,
};
use trunkr_core::agents::AgentDef;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::git_names::{validate_branch_name, worktree_path};
use trunkr_core::home::same_path;
use trunkr_core::layout::PaneId;
use trunkr_core::projects::{Checkout, GitState, Place, Project, listing_key};
use trunkr_core::sftp::visible_name;
use trunkr_core::shell::PaneLaunch;
use trunkr_git::branches::{Branch, Branches};
use trunkr_git::service::{Git, NewBranch, NewWorktree, free_worktree_dir};
use trunkr_git::worktrees::{Entry, Named, bases, free_branch, named};
use trunkr_pulse::send::agent_line;
use trunkr_ui::text_input_actions::Enter;
use trunkr_ui::{
    AreaLook, Button, ButtonVariant, CardHandle, CardOptions, Problem, Select, SelectEvent, Size,
    TextArea, TextField, TextFieldEvent, TextFieldOptions, Tip, chrome, cut_text, flash_refused,
    hsla, open_card,
};

use super::clone::{LABEL, Stand, WIDTH, field_row};
use super::manage::REMOVED;
use super::pending::{Begin, Words};
use super::{WINDOWS, with_ui};
use crate::config::{self, AppConfig};
use crate::workspace::git::service;
use crate::workspace::{Message, Workspace};

const WORDS: Words = Words {
    doing: "Creating",
    failed: "Not created",
    quit: "A worktree is being created and will be cancelled.",
};

/// What "Start" was the last time (`ui.newWorktreeAgent`), on this device: an agent's id, or one of
/// the two words below.
const LAST: &str = "newWorktreeAgent";
const TERMINAL: &str = "terminal";
const NOTHING: &str = "nothing";

const NO_COMMIT: &str = "This repository has no commit yet";
pub(super) const NO_GIT: &str = "git has no answer for this project";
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

    /// Whether it can be told something: its prompt is read off the screen before the Enter. Another
    /// agent may begin with a question, which that Enter would answer.
    fn takes_message(self) -> bool {
        matches!(self, Start::Agent(def) if def.prompt_ready)
    }
}

/// What the fields say.
#[derive(Clone)]
struct Form {
    /// Empty: a free name is offered.
    branch: String,
    /// The full name of the branch a new one starts from; `None`: the usual one.
    from: Option<String>,
    start: Option<Start>,
    message: String,
}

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
    entries: Vec<Entry>,
}

fn look(git: &Git, root: &str) -> Result<Repo, String> {
    let branches = git.branches(root)?;
    let entries = git.list_worktrees(root, &[])?.into_iter().map(|row| row.entry).collect();
    Ok(Repo { branches, entries })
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

/// A worktree's folder as a dialog says it: `shop.worktrees/fix`.
pub(super) fn short(folder: &str) -> String {
    let parts: Vec<&str> = folder.split(['/', '\\']).filter(|part| !part.is_empty()).collect();
    visible_name(&parts[parts.len().saturating_sub(2)..].join("/"))
}

struct NewDialog {
    workspace: WeakEntity<Workspace>,
    /// One of its saved entries' ids: the project itself can change while this is open.
    project: String,
    root: String,
    branch: Entity<TextField>,
    /// The name filled in here: another one in the field is the user's.
    offered: String,
    /// The names the panes have.
    used: HashSet<String>,
    seed: f64,
    /// `None` until git answered.
    repo: Option<Repo>,
    /// What a new branch can start from, and the control that says which. Not there without a commit.
    bases: Vec<Branch>,
    from: Option<Entity<Select>>,
    /// The base to begin with, by its full name.
    wanted: Option<String>,
    starts: Vec<Start>,
    start: Entity<Select>,
    message: Entity<TextArea>,
    /// Where the new folder goes.
    folder: String,
    /// Counts the looks at the disk: the answer of an older one is dropped.
    seq: u64,
    problem: Problem,
    /// Enter came before git's answer.
    early: bool,
    /// The row this dialog is another try for.
    again: Option<u64>,
    card: Option<CardHandle>,
    _events: [Subscription; 2],
}

impl NewDialog {
    #[allow(clippy::too_many_arguments)]
    fn new(
        workspace: WeakEntity<Workspace>,
        (project, root): (String, String),
        form: Form,
        why: Option<&str>,
        again: Option<u64>,
        used: HashSet<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let seed = (crate::name_seed() % 1_000_003) as f64 / 1_000_003.0;
        let offered = if form.branch.is_empty() {
            free_branch(used.clone(), &Branches::default(), seed)
        } else {
            form.branch.clone()
        };
        let opts = TextFieldOptions {
            placeholder: "Branch name".into(),
            initial: offered.clone().into(),
            ..TextFieldOptions::default()
        };
        let branch = cx.new(|cx| {
            let mut field = TextField::new(opts, cx);
            field.select_all(cx);
            field
        });
        let mut starts: Vec<Start> =
            crate::agents::found(cx).iter().map(|(def, _)| Start::Agent(def)).collect();
        starts.extend([Start::Terminal, Start::Nothing]);
        let first = form.start.or_else(|| last_start(&starts, cx)).unwrap_or(starts[0]);
        let at = starts.iter().position(|start| start.id() == first.id()).unwrap_or(0);
        let labels = starts.iter().map(|start| start.label().into()).collect();
        let start = cx.new(|cx| Select::new(Size::Regular, labels, at, cx));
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
            cx.subscribe(&start, |_, _, _: &SelectEvent, cx| cx.notify()),
        ];
        let mut problem = Problem::default();
        if let Some(why) = why {
            problem.set(why.to_owned());
        }
        let mut this = NewDialog {
            workspace,
            project,
            root,
            branch,
            offered,
            used,
            seed,
            repo: None,
            bases: Vec::new(),
            from: None,
            wanted: form.from,
            starts,
            start,
            message,
            folder: String::new(),
            seq: 0,
            problem,
            early: false,
            again,
            card: None,
            _events: events,
        };
        this.look_for_folder(cx);
        this.ask_git(window, cx);
        this
    }

    fn ask_git(&self, window: &Window, cx: &mut Context<Self>) {
        let (git, root) = (service(cx), self.root.clone());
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
                self.problem.set(why);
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
        // The offered name, as long as it is that and nobody asked for just that one.
        if self.again.is_none() && self.typed(cx) == self.offered {
            let free = free_branch(self.used.clone(), &repo.branches, self.seed);
            if free != self.offered {
                self.offered = free.clone();
                self.branch.update(cx, |field, cx| {
                    field.set_text(&free, cx);
                    field.select_all(cx);
                });
            }
        }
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

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.problem.clear();
        self.early = false;
        self.look_for_folder(cx);
        cx.notify();
    }

    /// Where the worktree for the typed name goes: the name's own folder at once, with a number once
    /// the disk said that there is something.
    fn look_for_folder(&mut self, cx: &mut Context<Self>) {
        self.seq += 1;
        let name = self.typed(cx);
        let entries = self.repo.as_ref().map(|repo| repo.entries.clone()).unwrap_or_default();
        let main = entries.first().map_or(self.root.as_str(), |main| &main.path);
        self.folder = worktree_path(Path::new(main), &name).to_string_lossy().into_owned();
        if self.repo.is_none() || validate_branch_name(&name).is_some() {
            return;
        }
        let (seq, root) = (self.seq, self.root.clone());
        let look = cx
            .background_executor()
            .spawn(async move { free_worktree_dir(&root, &name, &entries) });
        cx.spawn(async move |this, cx| {
            let folder = look.await;
            let _ = this.update(cx, |this, cx| {
                if this.seq == seq && this.folder != folder {
                    this.folder = folder;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// What the typed name leads to; `None` while that is not known, or for no name at all.
    fn leads_to(&self, cx: &Context<Self>) -> Option<Named<'_>> {
        let name = self.typed(cx);
        let repo = self.repo.as_ref().filter(|_| validate_branch_name(&name).is_none())?;
        Some(named(&repo.branches, &name))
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
        let name = self.typed(cx);
        if let Some(why) = validate_branch_name(&name) {
            return self.refuse(why, field, window, cx);
        }
        let make = match self.leads_to(cx) {
            // Once git answered.
            None => return self.early = true,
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
        let folder = self.folder.clone();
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
        let form = Form { branch, from, start: Some(start), message };
        self.close(window, cx);
        let (project, again) = (self.project.clone(), self.again);
        let _ = self.workspace.update(cx, |ws, cx| {
            if let Some(key) = again {
                ws.drop_pending(key, cx);
            }
            ws.create_worktree(project, folder, make, form, window, cx);
        });
    }

    /// The worktree that has the branch, in front.
    fn show(&mut self, folder: String, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
        let shown = self.workspace.update(cx, |ws, cx| ws.choose_checkout(&folder, window, cx));
        if !shown.unwrap_or(false) {
            let folder = visible_name(&folder);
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
    fn line(&self, leads: Option<Named>, t: &ChromeTheme) -> AnyElement {
        let says = match leads {
            _ if self.problem.is_set() => return self.problem.line(t).into_any_element(),
            None => String::new(),
            _ if self.has_no_commit() => NO_COMMIT.into(),
            Some(Named::New) => format!("Folder {}", short(&self.folder)),
            Some(Named::Local(_)) => "Opens the branch you have".into(),
            Some(Named::Remote(there)) => format!("Opens {}", branch_label(there)),
            Some(Named::Open(_)) => "Open in another worktree already".into(),
            Some(Named::Barred(there)) => barred_by(there),
        };
        let line = Problem::default().line(t).text_color(hsla(t.text_faint));
        line.child(cut_text("worktree-line", says)).into_any_element()
    }
}

impl Render for NewDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let leads = self.leads_to(cx);
        let line = self.line(leads, &t);
        let empty = self.has_no_commit();
        let open = matches!(leads, Some(Named::Open(_)));
        let has_base = !empty && matches!(leads, None | Some(Named::New | Named::Barred(_)));
        let fill = |el: AnyElement| div().flex_1().min_w(px(0.0)).child(el);
        let from = match &self.from {
            Some(from) => from.clone().into_any_element(),
            None => div().h(px(tokens::CTL_H)).into_any_element(),
        };
        let from = has_base.then(|| field_row("From", &t).child(fill(from)));
        // Nothing starts in a worktree that is only shown.
        let start = fill(self.start.clone().into_any_element());
        let start = (!open).then(|| field_row("Start", &t).child(start));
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
            .children(message)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(10.0))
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
    last.or_else(|| crate::agents::default_agent(cx).map(Start::Agent))
}

impl Workspace {
    /// The dialog for a new worktree of project `id`.
    pub(in crate::workspace) fn new_worktree(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::agents::look_if_old(cx);
        let form = Form { branch: String::new(), from: None, start: None, message: String::new() };
        self.ask_worktree(id, form, None, None, window, cx);
    }

    /// Project `id` and the root of its repository, while the user trusts that.
    fn repository_of(&self, id: &str) -> Result<(Project, String), &'static str> {
        let project = self.project_of_entry(id).ok_or(REMOVED)?;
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
        let (at, used, this) = ((id.to_owned(), root), self.tabs.used_names(), cx.weak_entity());
        let dialog = cx.new(|cx| NewDialog::new(this, at, form, why, again, used, window, cx));
        let focus = dialog.read(cx).branch.focus_handle(cx);
        let opts = CardOptions {
            title: title.into(),
            content: dialog.clone().into(),
            focus,
            width: WIDTH,
            can_dismiss: None,
            close_button: false,
        };
        let card = open_card(window, cx, opts, |_, _| {});
        dialog.update(cx, |dialog, _| dialog.card = card);
    }

    /// Makes the worktree `form` asks for in project `id`, with a row under that meanwhile.
    fn create_worktree(
        &mut self,
        id: String,
        folder: String,
        make: Make,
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
            self.fold_project(&id, cx);
        }
        let (again, name) = (form.clone(), form.branch.clone());
        let begin = Begin {
            name: name.clone(),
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
                    Make::From(base) => NewBranch::From { name: &name, base },
                    Make::Local => NewBranch::Local { name: &name },
                    Make::Remote(remote) => NewBranch::Remote { name: &name, remote },
                };
                git.add_worktree(&root, &new, watch)
            },
            move |ws, new, window, cx| {
                ws.worktree_made(&project.folder, new, &form, &stand, window, cx)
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
        new: NewWorktree,
        form: &Form,
        stand: &Stand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = visible_name(&new.branch);
        if !self.projects.built.iter().any(|p| same_path(&p.folder, project, WINDOWS)) {
            return self.say(Message::news(name, format!("Created. {REMOVED}")), cx);
        }
        self.list_checkout(project, &new, cx);
        let place = Place::here(project, &new.path);
        let stayed = self.stayed(stand);
        let start = form.start.unwrap_or(Start::Nothing);
        let pane = self.start_in(start, &place, stayed, window, cx);
        if stayed && pane.is_none() {
            self.go_to_place(place.clone(), window, cx);
        }
        let line = agent_line(&form.message).filter(|_| start.takes_message());
        if let (Some(pane), Some(line)) = (pane, line) {
            self.arm_brief(pane, name.clone(), line, None, window, cx);
        }
        if let Some(note) = new.note {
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

    /// The new worktree has its row at once; git's own word on it comes with the next listing.
    fn list_checkout(&mut self, project: &str, new: &NewWorktree, cx: &mut Context<Self>) {
        let listing = self.projects.listings.get_mut(&listing_key(project, WINDOWS));
        if let Some(listing) = listing.filter(|listing| listing.state == GitState::Repo)
            && !listing.rows.iter().any(|row| same_path(&row.folder, &new.path, WINDOWS))
        {
            listing.rows.push(Checkout {
                folder: new.path.clone(),
                branch: Some(new.branch.clone()),
                ..Checkout::default()
            });
        }
        self.refresh_projects(cx);
        self.project_changed(project, cx);
        cx.notify();
    }

    /// A tab with `start` in `place`, in front or behind what the user is at. Its pane; `None`: there
    /// is nothing to start.
    fn start_in(
        &mut self,
        start: Start,
        place: &Place,
        front: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneId> {
        let folder = PathBuf::from(&place.folder);
        let launch = match start {
            Start::Agent(def) => {
                let account = self.launcher.default_account(def.id);
                self.launcher.agent_launch(def, account.as_deref(), &folder)
            }
            Start::Terminal => PaneLaunch { cwd: Some(folder), ..self.launcher.fresh() },
            Start::Nothing => return None,
        };
        if front {
            self.open_tab_at(launch, Some(place.clone()), window, cx);
            return Some(self.active);
        }
        let shown = (self.tabs.count() > 0).then(|| self.tabs.active_index());
        let id = self.open_tab_behind(launch, Some(place.clone()), window, cx);
        match shown {
            Some(shown) => self.tabs.select(shown),
            None => self.active = id,
        }
        Some(id)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};
    use serde_json::json;

    use super::*;
    use crate::agents::Agents;
    use crate::workspace::projects::clone::tests::{click, says, title, until};
    use crate::workspace::projects::tests::{
        change, folders, plain, real_repository, shown, tab, window,
    };

    /// A window on the project "Shop" in `shop`, whose last new worktree started `last`. Its tab is
    /// elsewhere.
    fn on<'a>(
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
    fn ask(view: &Entity<Workspace>, name: &str, cx: &mut VisualTestContext) {
        change(view, cx, |ws, window, cx| ws.new_worktree("shop", window, cx));
        assert_eq!(title(view, cx).as_deref(), Some("New worktree \u{b7} Shop"));
        cx.simulate_input(name);
        cx.run_until_parked();
    }

    fn enter(cx: &mut VisualTestContext) {
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
    }

    /// The folder of the chosen project and of the checkout in it.
    fn chosen(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<[String; 2]> {
        let place = cx.update(|_, cx| view.read(cx).chosen_place());
        place.map(|place| [place.project, place.folder])
    }

    fn all_made(ws: &Workspace) -> bool {
        ws.projects.pending.is_empty()
    }

    /// Whether the window shows a line that has `text` in it.
    fn has(text: &str, cx: &mut VisualTestContext) -> bool {
        shown(cx).iter().any(|line| line.contains(text))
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
        assert!(has("Folder shop.worktrees/fix-login", cx), "{:?}", shown(cx));
        assert!(!has("Message", cx), "a terminal is told nothing");
        enter(cx);
        assert_eq!(title(&view, cx), None, "the dialog stays while git works");
        assert_eq!(says(&view, cx), ["Creating\u{2026}"]);
        shown(cx);
        assert!(cx.debug_bounds("pending-1").is_some(), "it has no row");

        until(&view, cx, all_made);
        let [project, folder] = chosen(&view, cx).unwrap();
        assert_eq!((&project, short(&folder)), (shop, "shop.worktrees/fix-login".into()));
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
        assert_eq!(short(&chosen(&view, cx).unwrap()[1]), "shop.worktrees/login");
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
