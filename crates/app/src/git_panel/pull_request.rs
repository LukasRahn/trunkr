//! The pull request of the branch checked out: how far it is, its checks, and the way to merge it, or
//! the form for a new one.
//!
//! A view of its own, as the history is. The panel tells it what is checked out and whether somebody
//! looks ([`PullRequests::follow`]); it asks GitHub itself, through `gh` and off the UI thread, no more
//! often than [`Pace`] says and never while nobody looks. What it says stays on screen until the next
//! answer. What touches the repository or an agent is the panel's ([`PullOut`]): a push before a new
//! pull request, a log over the panes, a text into an agent's prompt.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Bounds, ClickEvent, ClipboardItem, Context, Div, Entity, EventEmitter,
    FocusHandle, Focusable, FontWeight, Global, KeyBinding, KeyDownEvent, MouseButton,
    MouseDownEvent, Pixels, Point, ScrollHandle, SharedString, Subscription, WeakEntity, Window,
    actions, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::layout::PaneId;
use trunkr_core::placement::Align;
use trunkr_core::sftp::visible_name;
use trunkr_git::checks::{Check, Job, Log, State, Tally, duration};
use trunkr_git::drafts::Pull;
use trunkr_git::folder_move::join;
use trunkr_git::github::{
    Ask, Blank, Found, Gh, Merge, Moves, New, Pace, PullRequest, Renamed, STILL_CHECKING, Shown,
    Stage, Taken, Trouble, Way, installed,
};
use trunkr_git::graph::Oid;
use trunkr_git::notes::same_checkout;
use trunkr_git::pulls::RowPull;
use trunkr_git::remote::{Standing, There};
use trunkr_git::run::{Watch, gh_program};
use trunkr_git::service::{Disk, Git, RepoAt};
use trunkr_git::steps;
use trunkr_git::talk::Line;
use trunkr_ui::{
    AreaLook, Button, ButtonVariant, Checkbox, ChoiceKind, DialogOptions, MenuFamily, MenuItem,
    Pressed, ReadText, ScrollArea, Size, TextArea, TextField, TextFieldEvent, TextFieldOptions,
    Tip, chrome, cut_text, flash, flash_by, flash_refused, flash_result, hsla, menu_anchor,
    mono_ms, motion, open_dropdown, open_menu, pressable,
};

use super::message::{FOOT, NO_FOOT};
use super::moved::under;
use super::next::Until;
use super::{GitPanel, Job as Step, PATIENCE, Part, Shows, middle, notes, running};
use crate::account::clock_label;
use crate::chat_pane::rich::Texts;
use crate::folder_move::is_under_way;
use crate::icons::{self, icon};
use crate::list_keys::{asks_for_menu, off_row};
use crate::pane::open_link;
use crate::workspace::onboarding::probe;
use crate::workspace::side_panel::DocEvent;
use crate::workspace::{BUTTON, ROW, git_on, nav_button, row_button, swap};

mod draw;
pub(super) mod log;
mod talk;
mod write;

use talk::{Heard, Unfolded};
use write::Writing;

actions!(git_pull_request, [Create, Leave]);

const CONTEXT: &str = "GitPullRequest";

/// Ctrl+Enter in the form makes the pull request, Esc goes back to the panes. Bound with the app's own
/// keys (`bind_all_keys`).
pub(super) fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    let mut all =
        vec![KeyBinding::new("secondary-enter", Create, c), KeyBinding::new("escape", Leave, c)];
    all.extend(log::bindings());
    all
}

/// Where gh is told of.
const GET_GH: &str = "https://cli.github.com";

/// How many branches keep what GitHub said of them, so that going back to one shows it at once.
const KEPT: usize = 24;

struct GhService(Arc<Gh>);

impl Global for GhService {}

/// `run` in place of the gh of this computer.
#[cfg(test)]
pub(crate) fn use_gh(run: trunkr_git::run::Run, cx: &mut App) {
    cx.set_global(GhService(Arc::new(Gh::new(run, "."))));
}

/// GitHub, asked through the gh of this computer. It runs in the app's own folder.
fn gh_service(cx: &mut App) -> Arc<Gh> {
    if !cx.has_global::<GhService>() {
        let folder = crate::config::data_dir(cx).unwrap_or_else(std::env::temp_dir);
        let gh = Gh::new(installed(find_gh), &folder.to_string_lossy());
        cx.set_global(GhService(Arc::new(gh)));
    }
    cx.global::<GhService>().0.clone()
}

/// The gh of the disk a checkout is on.
pub(crate) fn gh_on(disk: &Disk, cx: &mut App) -> Arc<Gh> {
    match disk {
        Disk::Here => gh_service(cx),
        Disk::Server(profile) => crate::servers::gh(profile, cx),
    }
}

/// The gh to ask. A check run in a home of its own never starts the one of this computer, whose
/// sign-in is in the system's keyring and so not a part of any home: it names one with `TRUNKR_GH`,
/// and gives it a token to use in place of that.
fn find_gh() -> Option<PathBuf> {
    let var = std::env::var_os;
    if cfg!(test) {
        return None;
    }
    if trunkr_config::paths::replaced_home().is_some() {
        return var("TRUNKR_GH").filter(|_| var("GH_TOKEN").is_some()).map(PathBuf::from);
    }
    gh_program(var("PATH"), var("ProgramFiles"))
}

/// Whether a command for gh is of use on this computer.
fn has_gh() -> bool {
    cfg!(test) || find_gh().is_some()
}

/// Where the panel looks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Here {
    pub(super) at: RepoAt,
    /// What the server it is on is called. `None`: it is here.
    pub(super) server: Option<String>,
    /// `None`: a detached HEAD.
    pub(super) branch: Option<String>,
    /// The commit it is at. `None`: there is none yet.
    pub(super) head: Option<String>,
    pub(super) standing: Standing,
}

/// A branch of a checkout, by [`RepoAt::key`] and its name.
pub(super) type Key = (String, String);

/// A branch something is done for, and the disk its checkout is on: that one's gh does it, whatever
/// is on screen by then.
pub(super) type Target = (Key, Disk);

impl Here {
    fn key(&self) -> Option<Key> {
        Some((self.at.key(), self.branch.clone()?))
    }

    /// How many commits of the branch are not at its remote.
    fn to_push(&self) -> u32 {
        let target = self.standing.target.as_ref();
        target.and_then(|target| target.apart).map_or(0, |apart| apart.ahead)
    }

    fn ask(&self) -> Option<Ask> {
        self.standing.branch.as_ref()?;
        let (at, standing) = (self.at.clone(), self.standing.clone());
        Some(Ask { at, standing, head: self.head.clone()? })
    }
}

/// What the view asks of the panel.
pub(super) enum PullOut {
    /// Publish the branch, or push what is new on it.
    Push,
    /// The same, and then go on with a new pull request ([`PullRequests::pushed`]).
    PushFirst(Target),
    /// The log of a check, over the panes.
    Log(Box<PullRequest>, Check),
    /// Which agent is meant? Then [`PullRequests::gather`].
    Agent,
    /// What somebody wrote, for the agent that is meant.
    Say(String),
    /// Where a comment stands, and its page.
    Line(Line, Option<String>),
    /// Into the agent's prompt.
    Tell(PaneId, String),
    /// A step begins: what went wrong before is over.
    Begins,
    /// A step worked. `here`: the branch it was for is still the one on screen.
    Worked {
        what: &'static str,
        said: String,
        here: bool,
    },
    Failed {
        what: &'static str,
        why: String,
        here: bool,
    },
    /// A pull request was merged from here.
    Merged {
        of: Key,
        said: String,
        here: bool,
    },
    /// "Finish": what is left to do here for one that was merged.
    Finish(Key, RowPull),
    /// "Update from main": takes in what is new there.
    Update(There),
    /// What the repository's remotes go by now.
    Names(RepoAt, Vec<Renamed>),
    /// The keyboard goes back to the panes.
    Leave,
    /// What GitHub has for a branch now, for the row of its checkout.
    Read(Key, RowPull),
}

/// What runs for a branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Does {
    Push,
    Create,
    Merge,
    Finish,
    Again(u64),
    Logs,
}

/// A pull request to be made, as the user left it. What they wrote outlasts the app
/// ([`PullRequests::written`]).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Form {
    new: New,
    /// The user changed the title or the text: no proposal goes over it.
    own: bool,
}

/// What is known of one branch.
#[derive(Default)]
struct Kept {
    found: Option<Found>,
    /// Why the last question got no answer. What was found before stays.
    trouble: Option<Trouble>,
    form: Option<Form>,
    does: Option<Does>,
    /// Something was committed or pushed since: what was found does not hold for that.
    moved: bool,
    /// What was written at its pull request.
    heard: Heard,
}

impl Kept {
    fn shown(&self) -> Option<&Shown> {
        match &self.found {
            Some(Found::Pull(shown)) => Some(shown),
            _ => None,
        }
    }

    fn blank(&self) -> Option<&Blank> {
        match &self.found {
            Some(Found::None(blank)) => Some(blank),
            _ => None,
        }
    }

    /// Takes an answer, and says what it means for the next question.
    fn take(&mut self, found: Result<Found, Trouble>) -> Moves {
        self.moved = false;
        let found = match found {
            Ok(found) => found,
            Err(trouble) => {
                // The user has something to do first. Anything else passes.
                let stays =
                    matches!(trouble, Trouble::Offline | Trouble::Limited(_) | Trouble::Failed(_));
                if !stays {
                    self.found = None;
                }
                self.trouble = Some(trouble);
                return Moves::default();
            }
        };
        let changed = self.found.as_ref() != Some(&found);
        let mut moves = Moves { changed, ..Moves::default() };
        match &found {
            Found::Pull(shown) => {
                (moves.unsettled, moves.runs) = (shown.pull.is_unsettled(), shown.pull.runs());
                if shown.pull.stage == Stage::Open {
                    self.form = None;
                }
            }
            Found::None(blank) => self.propose(blank),
            Found::NoGitHub | Found::Default | Found::Unpublished => {}
        }
        (self.found, self.trouble) = (Some(found), None);
        moves
    }

    /// The form says what the commits say, until the user writes something else.
    fn propose(&mut self, blank: &Blank) {
        let last = self.form.take();
        let base = last.as_ref().map(|form| form.new.base.clone());
        let base = base.filter(|base| blank.bases.contains(base));
        let new = New {
            title: visible_name(&blank.proposal.title),
            text: blank.proposal.text.clone(),
            base: base.unwrap_or_else(|| blank.rules.default_branch.clone()),
            draft: last.as_ref().is_some_and(|form| form.new.draft),
        };
        self.form = Some(match last {
            Some(form) if form.own => Form { new: New { base: new.base, ..form.new }, own: true },
            _ => Form { new, own: false },
        });
    }
}

pub(super) struct PullRequests {
    /// Knows the agents of the checkout.
    panel: WeakEntity<GitPanel>,
    focus: FocusHandle,
    here: Option<Here>,
    /// Somebody looks at it.
    shown: bool,
    kept: HashMap<Key, Kept>,
    pace: Pace,
    /// Counts the branches shown: an answer about an earlier one is dropped.
    epoch: u64,
    /// Ends the question that runs.
    watch: Watch,
    /// The user asked for it.
    by_hand: bool,
    /// "Reading…" is said by now.
    slow: bool,
    /// This computer has no gh, as the last look at a project that is not on GitHub found.
    no_gh: bool,
    /// The checks that passed are listed.
    all: bool,
    /// The part itself is on screen, and what is unfolded of the talk in it.
    reads: bool,
    unfolded: Unfolded,
    texts: Rc<RefCell<Texts>>,
    writing: Option<Writing>,
    /// The check whose log was opened last.
    opened: Option<FocusHandle>,
    title: Entity<TextField>,
    text: Entity<TextArea>,
    /// Where the button for the agent was painted last.
    tell_at: Rc<Cell<Bounds<Pixels>>>,
    scroll: ScrollHandle,
    _typed: [Subscription; 2],
}

impl EventEmitter<PullOut> for PullRequests {}

impl PullRequests {
    /// `begun`: what was written in the last run ([`Self::written`]).
    pub(super) fn new(
        panel: WeakEntity<GitPanel>,
        begun: Vec<Pull>,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = cx.new(|cx| {
            TextField::new(TextFieldOptions { size: Size::Compact, ..Default::default() }, cx)
        });
        let text =
            cx.new(|cx| TextArea::new(ROWS, "", cx).look(AreaLook::Panel).wraps(cx).grows(14));
        let typed = |this: &mut Self, event: &TextFieldEvent, cx: &mut Context<Self>| {
            if *event == TextFieldEvent::Changed {
                this.typed(cx);
            }
        };
        let typed = [
            cx.subscribe(&title, move |this, _, event, cx| typed(this, event, cx)),
            cx.subscribe(&text, move |this, _, event, cx| typed(this, event, cx)),
        ];
        PullRequests {
            panel,
            focus: cx.focus_handle(),
            here: None,
            shown: false,
            kept: begun
                .into_iter()
                .map(|Pull { root, branch, new }| {
                    let form = Some(Form { new, own: true });
                    ((root, branch), Kept { form, ..Kept::default() })
                })
                .collect(),
            pace: Pace::default(),
            epoch: 0,
            watch: Watch::default(),
            by_hand: false,
            slow: false,
            no_gh: false,
            all: false,
            reads: false,
            unfolded: Unfolded::new(),
            texts: Rc::default(),
            writing: None,
            opened: None,
            title,
            text,
            tell_at: Rc::default(),
            scroll: ScrollHandle::new(),
            _typed: typed,
        }
    }

    /// What the user wrote and did not create yet.
    pub(super) fn written(&self) -> Vec<Pull> {
        let pull = |((root, branch), kept): (&Key, &Kept)| {
            let new = kept.form.as_ref().filter(|form| form.own)?.new.clone();
            let empty = new.title.is_empty() && new.text.is_empty();
            (!empty).then(|| Pull { root: root.clone(), branch: branch.clone(), new })
        };
        self.kept.iter().filter_map(pull).collect()
    }

    /// The checkout `root` is gone.
    pub(super) fn forget(&mut self, root: &str) {
        self.kept.retain(|(key, _), _| !same_checkout(key, root));
    }

    /// `pull` is written on, unless there is another one by now.
    pub(super) fn go_on(&mut self, pull: Pull) {
        let Pull { root, branch, new } = pull;
        let kept = self.kept.entry((root, branch)).or_default();
        kept.form.get_or_insert(Form { new, own: true });
    }

    pub(super) fn focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Where the keyboard goes on after a log: at the check it is of, while that is listed.
    pub(super) fn keys_at(&self, window: &Window) -> FocusHandle {
        let listed = |check: &&FocusHandle| self.focus.contains(check, window);
        self.opened.as_ref().filter(listed).unwrap_or(&self.focus).clone()
    }

    /// The branch on screen.
    fn key(&self) -> Option<Key> {
        self.here.as_ref()?.key()
    }

    fn now(&self) -> Option<&Kept> {
        self.kept.get(&self.key()?)
    }

    /// What GitHub said of the branch on screen. That it has none is over once it was pushed, though
    /// the next answer is still on its way.
    fn found(&self) -> Option<&Found> {
        let to = self.here.as_ref()?.standing.target.as_ref();
        let there = to.is_some_and(|to| to.apart.is_some());
        self.now()?.found.as_ref().filter(|found| !there || **found != Found::Unpublished)
    }

    /// The branch an open pull request goes into, as it is known here.
    pub(super) fn goes_to(&self) -> Option<String> {
        let shown = self.now()?.shown().filter(|shown| shown.pull.stage == Stage::Open)?;
        Some(shown.from.as_ref()?.full.clone())
    }

    /// What the one button of the changes goes by.
    pub(super) fn known(&self) -> steps::Pull {
        match self.now().and_then(|kept| kept.found.as_ref()) {
            None => steps::Pull::Unknown,
            Some(Found::NoGitHub) => steps::Pull::Never,
            Some(Found::Default) => steps::Pull::Default,
            Some(Found::None(_) | Found::Unpublished) => steps::Pull::Possible,
            Some(Found::Pull(shown)) => match shown.pull.stage {
                Stage::Open => steps::Pull::Open(shown.pull.number),
                Stage::Merged => steps::Pull::Merged(shown.pull.number),
                // Another one can be made.
                Stage::Closed => steps::Pull::Possible,
            },
        }
    }

    fn does(&self) -> Option<Does> {
        self.now()?.does
    }

    /// What is checked out, as the panel read it last; `None` while there is nothing. `shown`:
    /// somebody looks at it, with the window in front.
    pub(super) fn follow(&mut self, here: Option<Here>, shown: bool, cx: &mut Context<Self>) {
        let came_up = shown && !self.shown;
        self.shown = shown;
        if self.here != here {
            let key = here.as_ref().and_then(Here::key);
            if self.key() != key {
                self.epoch += 1;
                self.watch.cancel();
                self.pace.forget();
                (self.by_hand, self.slow, self.all) = (false, false, false);
                self.unfolded.clear();
                self.opened = None;
                self.scroll = ScrollHandle::new();
                self.here = here;
                self.keep(key);
                self.show_form(cx);
            } else {
                // Somebody committed or pushed.
                let is_at =
                    |here: &Option<Here>| here.as_ref().map(|it| (it.head.clone(), it.to_push()));
                let moved = is_at(&self.here) != is_at(&here);
                self.here = here;
                if let Some(kept) = key.and_then(|key| self.kept.get_mut(&key)) {
                    kept.moved |= moved;
                }
                self.pace.hint();
            }
            cx.notify();
        }
        if came_up {
            self.pace.show(mono_ms());
        }
        self.poke(cx);
    }

    /// What is asked here ends, and nothing it says counts.
    pub(super) fn let_go(&mut self) {
        self.epoch += 1;
        self.watch.cancel();
        self.pace.forget();
        (self.by_hand, self.slow) = (false, false);
    }

    /// The folders have the names `moves` gives them.
    pub(super) fn move_folders(&mut self, moves: &trunkr_core::folder_move::Moves) {
        if let Some(here) = &mut self.here {
            here.at = here.at.moved(moves);
        }
        let now = |(root, branch): &Key| (moves.now(root), branch.clone());
        under(&mut self.kept, now, |kept, left| {
            match (&mut kept.form, left.form.filter(|form| form.own)) {
                (Some(form), Some(left)) if form.own => join(&mut form.new.text, &left.new.text),
                (form, Some(left)) => *form = Some(left),
                (_, None) => {}
            }
        });
    }

    /// Room for one more branch. One the user wrote something for stays.
    fn keep(&mut self, key: Option<Key>) {
        let Some(key) = key else { return };
        if self.kept.len() >= KEPT && !self.kept.contains_key(&key) {
            let idle = |kept: &Kept| {
                kept.does.is_none() && !kept.form.as_ref().is_some_and(|form| form.own)
            };
            let one = self.kept.iter().find(|(_, kept)| idle(kept)).map(|(key, _)| key.clone());
            one.and_then(|one| self.kept.remove(&one));
        }
        self.kept.entry(key).or_default();
    }

    /// An agent stopped working: it may have made a pull request, or answered a review.
    pub(super) fn hint(&mut self, cx: &mut Context<Self>) {
        self.pace.hint();
        self.poke(cx);
    }

    /// Whether GitHub is asked right now because the user wanted it.
    pub(super) fn is_asked(&self) -> bool {
        self.by_hand
    }

    /// ⟳ and "Try again".
    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(here) = &self.here {
            gh_on(&here.at.disk, cx).ask_hosts_again();
        }
        self.by_hand = true;
        self.hear_again();
        self.hint(cx);
        cx.notify();
    }

    /// Asks GitHub when that is due.
    pub(super) fn poke(&mut self, cx: &mut Context<Self>) {
        let ask = self.here.as_ref().filter(|_| self.shown).and_then(Here::ask);
        let (Some(ask), Some(key)) = (ask, self.key()) else { return };
        let waits = ask.at.disk == Disk::Here && is_under_way(&ask.at.root, cx);
        if waits || !self.pace.due(mono_ms()) {
            return;
        }
        self.watch = Watch::default();
        let last = self.now().and_then(Kept::shown).map(|shown| shown.pull.clone());
        let (gh, git) = (gh_on(&ask.at.disk, cx), git_on(&ask.at.disk, cx));
        let (watch, epoch) = (self.watch.clone(), self.epoch);
        let found = cx.background_executor().spawn(async move {
            let found = gh.look(&git, &ask, last.as_ref(), &watch);
            let nowhere = found == Ok(Found::NoGitHub) && !ask.standing.has_remote();
            let no_gh = nowhere && ask.at.disk == Disk::Here && !has_gh();
            (found, no_gh, gh.renamed(&git, &ask.at), ask.at)
        });
        cx.spawn(async move |this, cx| {
            let (found, no_gh, names, at) = found.await;
            let _ = this.update(cx, |this, cx| {
                cx.emit(PullOut::Names(at, names));
                if this.epoch == epoch {
                    this.no_gh = no_gh;
                    this.take(key, found, cx);
                }
            });
        })
        .detach();
        if self.found().is_some() || self.now().is_some_and(|kept| kept.trouble.is_some()) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = this.update(cx, |this, cx| {
                if this.epoch == epoch {
                    this.slow = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// An answer about the branch on screen.
    fn take(&mut self, key: Key, found: Result<Found, Trouble>, cx: &mut Context<Self>) {
        self.by_hand = false;
        let moves = self.kept.entry(key.clone()).or_default().take(found);
        self.pace.answered(mono_ms(), moves);
        self.tell_row(key, cx);
        self.show_form(cx);
        cx.notify();
        self.hear(cx);
        self.poke(cx);
    }

    fn tell_row(&self, key: Key, cx: &mut Context<Self>) {
        let shown = self.kept.get(&key).and_then(Kept::shown);
        if let Some(pull) = shown.map(|shown| RowPull::from(&shown.pull)) {
            cx.emit(PullOut::Read(key, pull));
        }
    }

    /// The form of the branch on screen in the fields.
    fn show_form(&mut self, cx: &mut Context<Self>) {
        let new = self.now().and_then(|kept| kept.form.as_ref()).map(|form| &form.new);
        let (title, text) =
            new.map(|new| (new.title.clone(), new.text.clone())).unwrap_or_default();
        if self.title.read(cx).text(cx) != title {
            self.title.update(cx, |field, cx| field.set_text(&title, cx));
        }
        if self.text.read(cx).text(cx) != text {
            self.text.update(cx, |area, cx| area.set_text(&text, cx));
        }
        self.title.update(cx, |field, cx| field.set_invalid(false, cx));
    }

    fn form(&mut self) -> Option<&mut Form> {
        let key = self.key()?;
        self.kept.get_mut(&key)?.form.as_mut()
    }

    fn typed(&mut self, cx: &mut Context<Self>) {
        let title = self.title.read(cx).text(cx).to_string();
        let text = self.text.read(cx).text(cx).to_string();
        let Some(form) = self.form() else { return };
        // The app's own text comes by here too.
        if (&form.new.title, &form.new.text) != (&title, &text) {
            (form.new.title, form.new.text, form.own) = (title, text, true);
            self.title.update(cx, |field, cx| field.set_invalid(false, cx));
        }
        cx.notify();
    }

    /// Into which branch.
    fn choose_base(&mut self, base: String, cx: &mut Context<Self>) {
        let ask = self.here.as_ref().and_then(Here::ask);
        let (Some(form), Some(ask)) = (self.form(), ask) else { return };
        form.new.base = base.clone();
        cx.notify();
        let (Some(key), Some(blank)) = (self.key(), self.now().and_then(Kept::blank)) else {
            return;
        };
        // What it would bring is another list of commits now.
        let (remote, epoch) = (blank.base.remote.clone(), self.epoch);
        let git = git_on(&ask.at.disk, cx);
        let branch = ask.standing.branch.clone().unwrap_or_default();
        let into = base.clone();
        let proposal = cx
            .background_executor()
            .spawn(async move { git.proposal(&ask.at, &remote, &into, &branch) });
        cx.spawn(async move |this, cx| {
            let Ok(proposal) = proposal.await else { return };
            let _ = this.update(cx, |this, cx| {
                let Some(kept) = this.kept.get_mut(&key).filter(|_| this.epoch == epoch) else {
                    return;
                };
                let still = kept.form.as_ref().is_some_and(|form| form.new.base == base);
                let Some(Found::None(blank)) = kept.found.as_mut().filter(|_| still) else {
                    return;
                };
                blank.proposal = proposal;
                let blank = blank.clone();
                kept.propose(&blank);
                this.show_form(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The branch on screen.
    fn target(&self) -> Option<Target> {
        let here = self.here.as_ref()?;
        Some((here.key()?, here.at.disk.clone()))
    }

    /// Runs `work` at GitHub for the branch `key`, one step at a time for each. `done` gets what it
    /// brought, and whether that branch is still the one on screen.
    fn start<T: Send + 'static>(
        &mut self,
        (key, disk): Target,
        does: Does,
        what: &'static str,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Gh) -> Result<T, Trouble> + Send + 'static,
        done: impl FnOnce(&mut Self, &Key, T, bool, &mut Context<Self>) + 'static,
    ) {
        let gh = gh_on(&disk, cx);
        self.kept.entry(key.clone()).or_default().does = Some(does);
        cx.emit(PullOut::Begins);
        cx.notify();
        let answer = cx.background_executor().spawn(async move { work(&gh) });
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                let here = this.key().as_ref() == Some(&key);
                if let Some(kept) = this.kept.get_mut(&key) {
                    kept.does = None;
                }
                match answer {
                    Ok(answer) => done(this, &key, answer, here, cx),
                    Err(why) => {
                        let why = why.line();
                        cx.emit(PullOut::Failed { what, why, here });
                    }
                }
                if here {
                    this.hint(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn create_by_key(&mut self, _: &Create, window: &mut Window, cx: &mut Context<Self>) {
        self.create(window, cx);
    }

    /// "Create pull request": what is not pushed yet goes first.
    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(here), Some(target), None) = (&self.here, self.target(), self.does()) else {
            return;
        };
        let to_push = here.to_push();
        let Some(kept) = self.kept.get_mut(&target.0).filter(|kept| kept.blank().is_some()) else {
            return;
        };
        let Some(form) = &kept.form else { return };
        if form.new.title.trim().is_empty() {
            self.title.update(cx, |field, cx| field.set_invalid(true, cx));
            window.focus(&self.title.focus_handle(cx), cx);
            return;
        }
        self.stop_writing();
        let Some(kept) = self.kept.get_mut(&target.0) else { return };
        if to_push == 0 {
            return self.make(target, cx);
        }
        kept.does = Some(Does::Push);
        cx.notify();
        cx.emit(PullOut::PushFirst(target));
    }

    /// The push for a new pull request is over.
    pub(super) fn pushed(&mut self, target: Target, worked: bool, cx: &mut Context<Self>) {
        let kept = self.kept.get_mut(&target.0);
        if let Some(kept) = kept.filter(|kept| kept.does == Some(Does::Push)) {
            kept.does = None;
            if worked {
                self.make(target, cx);
            }
        }
        cx.notify();
    }

    fn make(&mut self, target: Target, cx: &mut Context<Self>) {
        let Some(kept) = self.kept.get(&target.0) else { return };
        let (Some(blank), Some(form)) = (kept.blank().cloned(), kept.form.clone()) else { return };
        let New { title, text, base, draft } = form.new;
        let new = New { title: title.trim().to_owned(), text, base, draft };
        let rules = blank.rules.clone();
        let work = move |gh: &Gh| gh.create(&blank, &new, &Watch::default());
        self.start(
            target,
            Does::Create,
            "Pull request",
            cx,
            work,
            move |this, key, pull, here, cx| {
                let said = format!("Created #{}", pull.number);
                if let Some(kept) = this.kept.get_mut(key) {
                    kept.take(Ok(Found::Pull(Box::new(Shown { pull, rules, from: None }))));
                }
                this.tell_row(key.clone(), cx);
                cx.emit(PullOut::Worked { what: "Pull request", said, here });
            },
        );
    }

    /// "Merge": the ways the repository allows.
    fn merge_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shown) = self.now().and_then(Kept::shown) else { return };
        let item = |&way: &Way| {
            let (this, key) = (cx.weak_entity(), self.key());
            let item = MenuItem::item(way_name(way), move |window, cx| {
                let _ = this.update(cx, |this, cx| {
                    // The tab may have gone along with an agent to another branch.
                    if this.key() == key {
                        this.ask_merge(way, window, cx)
                    }
                });
            });
            item.icon(match way {
                Way::Squash => icons::PIECE,
                Way::Merge => icons::GIT_PULL,
                Way::Rebase => icons::UP,
            })
        };
        let items = shown.rules.ways.iter().map(item).collect();
        open_dropdown(window, cx, MenuFamily::Floating, at, items);
    }

    /// Asks about the pull request as it is on screen, and merges that one.
    fn ask_merge(&mut self, way: Way, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(target), None) = (self.target(), self.does()) else { return };
        let Some(pull) = self.now().and_then(Kept::shown).map(|shown| shown.pull.clone()) else {
            return;
        };
        let name = way_name(way);
        let title = format!("{name} #{}?", pull.number);
        let into = format!("Goes into {}.", visible_name(&pull.base));
        let body = match pull.doubts() {
            Some(doubts) => format!("{into} {doubts}"),
            None => into,
        };
        let question = DialogOptions::yes_no(title, body, (name, ChoiceKind::Primary), "Cancel");
        let this = cx.weak_entity();
        let _ = self.panel.update(cx, |panel, cx| {
            panel.ask(question, window, cx, move |yes, _, cx| {
                if yes {
                    let _ = this.update(cx, |this, cx| this.merge(target, pull, way, cx));
                }
            })
        });
    }

    fn merge(&mut self, target: Target, pull: PullRequest, way: Way, cx: &mut Context<Self>) {
        if self.kept.get(&target.0).is_none_or(|kept| kept.does.is_some()) {
            return;
        }
        let (number, base) = (pull.number, visible_name(&pull.base));
        let work = move |gh: &Gh| gh.merge(&pull, way);
        self.start(target, Does::Merge, "Merge", cx, work, move |this, key, taken, here, cx| {
            // Until GitHub is asked again: no "Open" beside the word that it is merged.
            let kept = this.kept.get_mut(key).and_then(|kept| kept.found.as_mut());
            if let (Taken::Merged, Some(Found::Pull(shown))) = (&taken, kept) {
                shown.pull.stage = Stage::Merged;
                this.tell_row(key.clone(), cx);
            }
            let said = match taken {
                Taken::Merged => {
                    let said = format!("Merged #{number} into {base}");
                    return cx.emit(PullOut::Merged { of: key.clone(), said, here });
                }
                Taken::Queued => format!("Sent #{number} to the merge queue"),
                Taken::Sent => format!("Sent #{number} to GitHub"),
            };
            cx.emit(PullOut::Worked { what: "Pull request", said, here })
        });
    }

    /// "Ready for review".
    fn finish(&mut self, cx: &mut Context<Self>) {
        let (Some(target), None) = (self.target(), self.does()) else { return };
        let Some(shown) = self.now().and_then(Kept::shown) else { return };
        let pull = shown.pull.clone();
        let work = move |gh: &Gh| gh.finish_draft(&pull);
        self.start(target, Does::Finish, "Pull request", cx, work, move |_, _, (), here, cx| {
            let said = "Ready for review".to_owned();
            cx.emit(PullOut::Worked { what: "Pull request", said, here })
        });
    }

    /// Runs again what failed in the run of `job`.
    pub(super) fn again(&mut self, pull: &PullRequest, job: Job, cx: &mut Context<Self>) {
        let (Some(target), None) = (self.target(), self.does()) else { return };
        let repository = pull.repository.clone();
        let work = move |gh: &Gh| gh.run_again(&repository, job);
        self.start(target, Does::Again(job.run), "Checks", cx, work, move |_, _, (), here, cx| {
            let said = "Runs again".to_owned();
            cx.emit(PullOut::Worked { what: "Checks", said, here })
        });
    }

    /// Fetches the logs of the checks that failed, for the agent in `pane`.
    pub(super) fn gather(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let (Some(target), None) = (self.target(), self.does()) else { return };
        let Some(pull) = self.now().and_then(Kept::shown).map(|shown| shown.pull.clone()) else {
            return;
        };
        let work = move |gh: &Gh| gh.told(&pull, &Watch::default());
        self.start(target, Does::Logs, "Send failures", cx, work, move |_, _, text, _, cx| {
            cx.emit(PullOut::Tell(pane, text))
        });
    }

    /// Where the text for the agent was asked for.
    pub(super) fn tell_at(&self) -> Bounds<Pixels> {
        self.tell_at.get()
    }

    /// A press on a check: the log of one that failed here, else its page.
    fn open_check(&mut self, check: &Check, window: &Window, cx: &mut Context<Self>) {
        let Some(shown) = self.now().and_then(Kept::shown) else { return };
        match (&check.page, check.job) {
            (_, Some(_)) if check.state == State::Failed => {
                let log = PullOut::Log(Box::new(shown.pull.clone()), check.clone());
                self.opened = window.focused(cx);
                cx.emit(log)
            }
            (Some(page), _) => open_link(page, cx),
            (None, _) => {}
        }
    }

    fn check_menu(
        &mut self,
        check: Check,
        at: impl Into<trunkr_ui::Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(shown) = self.now().and_then(Kept::shown) else { return };
        let mut items = Vec::new();
        if let (Some(job), State::Failed) = (check.job, check.state) {
            let (this, own) = (cx.weak_entity(), check.clone());
            let log = MenuItem::item("Open log", move |window, cx| {
                let _ = this.update(cx, |this, cx| this.open_check(&own, window, cx));
            });
            items.push(log.icon(icons::NOTE));
            let (this, pull) = (cx.weak_entity(), shown.pull.clone());
            let again = MenuItem::item(AGAIN, move |_, cx| {
                let _ = this.update(cx, |this, cx| this.again(&pull, job, cx));
            });
            items.push(again.icon(icons::RELOAD));
        }
        if let Some(page) = check.page.clone() {
            let page = MenuItem::item("Open in the browser", move |_, cx| open_link(&page, cx));
            items.push(page.icon(icons::OUTSIDE));
        }
        let name = check.name.clone();
        let copy = MenuItem::item("Copy name", move |window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(name.clone()));
            flash(window, cx, "Copied");
        });
        items.push(copy.icon(icons::COPY));
        open_menu(window, cx, MenuFamily::Floating, at, items);
    }

    fn leave(&mut self, _: &Leave, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(PullOut::Leave);
    }
}

/// The rows its text has at least, the button in it counted as one.
const ROWS: usize = 5;

/// What fails in a run is run again together.
const AGAIN: &str = "Run failed jobs again";

fn way_name(way: Way) -> &'static str {
    match way {
        Way::Squash => "Squash and merge",
        Way::Merge => "Merge",
        Way::Rebase => "Rebase and merge",
    }
}

/// What the panel does for the pull request, and for the log of one of its checks.
impl GitPanel {
    pub(super) fn follow_pulls(&mut self, cx: &mut Context<Self>) {
        let here = self.open().map(|open| {
            let status = &open.changes.status;
            Here {
                at: open.at.clone(),
                server: match &open.at.disk {
                    Disk::Here => None,
                    Disk::Server(profile) => crate::servers::name(profile, cx),
                },
                branch: status.branch.clone(),
                head: Oid::parse(&status.oid).map(|id| id.to_string()),
                standing: open.standing.clone(),
            }
        });
        // Among the changes the button leads on to it, once the branch is at the remote.
        let there = here.as_ref().is_some_and(|here| here.standing.is_pushed());
        let looks = self.part == Part::PullRequest || self.part == Part::Changes && there;
        let shown = looks && self.in_panel && self.front;
        let reads = self.part == Part::PullRequest;
        self.pulls.update(cx, |pulls, cx| {
            pulls.follow(here, shown, cx);
            pulls.listen(reads, cx)
        });
    }

    /// Whether the pull request of the checkout it is at is on screen.
    pub(crate) fn shows_pull(&self) -> bool {
        self.part == Part::PullRequest && self.in_panel && self.front
    }

    pub(super) fn hear_pull(&mut self, out: &PullOut, window: &mut Window, cx: &mut Context<Self>) {
        match out {
            PullOut::Push => self.push(window, cx),
            PullOut::PushFirst(target) => self.push_first(target.clone(), window, cx),
            PullOut::Log(pull, check) => self.show_log((**pull).clone(), check.clone(), cx),
            PullOut::Agent => self.with_agent(open_dropdown, window, cx, |this, pane, _, cx| {
                this.pulls.update(cx, |pulls, cx| pulls.gather(pane, cx))
            }),
            PullOut::Say(text) => {
                let text = text.clone();
                self.with_agent(open_dropdown, window, cx, move |this, pane, window, cx| {
                    let said = this.put(pane, &text, window, cx);
                    flash_result(window, cx, said)
                })
            }
            PullOut::Line(line, page) => self.show_said_line(line, page.as_deref(), window, cx),
            PullOut::Tell(pane, text) => {
                let said = self.put(*pane, text, window, cx);
                let at = self.pulls.read(cx).tell_at();
                let own = |said: &str| said.to_owned();
                flash_by(window, cx, at, said.map(own).map_err(own));
            }
            PullOut::Begins => {
                self.word = None;
                cx.notify();
            }
            PullOut::Worked { what, said, here } => {
                self.worked(what, said.clone(), *here, window, cx)
            }
            PullOut::Failed { what, why, here } => {
                self.failed(what, why.clone(), *here, window, cx);
                cx.notify();
            }
            PullOut::Merged { of: (root, branch), said, here } => {
                // Where its row tells of it, one word is enough.
                let told = self.workspace.update(cx, |ws, _| ws.tells_of_pull(root, branch));
                if *here && self.in_panel || !told.unwrap_or(false) {
                    self.worked("Pull request", said.clone(), *here, window, cx);
                }
            }
            PullOut::Update(from) => self.update_from(from.clone(), window, cx),
            PullOut::Finish((root, branch), pull) => {
                let is_here = |open: &&super::Open| {
                    open.at.key() == *root && open.standing.branch.as_ref() == Some(branch)
                };
                if self.open().filter(is_here).is_some() {
                    self.finish_pull(pull.clone(), window, cx);
                }
            }
            PullOut::Read((root, branch), pull) => {
                let of = (root.clone(), branch.clone());
                let shown = self.shows_pull() && self.pulls.read(cx).key() == Some(of);
                let _ = self.workspace.update(cx, |ws, cx| {
                    ws.pull_was_read(root, branch, pull.clone(), shown, cx);
                });
            }
            PullOut::Names(at, names) => {
                let _ = self.workspace.update(cx, |ws, cx| ws.heard_names(at, names.clone(), cx));
            }
            PullOut::Leave => {
                let workspace = self.workspace.clone();
                window.defer(cx, move |window, cx| {
                    let _ = workspace.update(cx, |ws, cx| ws.keys_to_panes(window, cx));
                });
            }
        }
    }

    /// Pushes the branch for a new pull request, which is made once that worked.
    fn push_first(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.may_change(window, cx).filter(|at| at.key() == target.0.0);
        let standing = self.open().map(|open| open.standing.clone()).unwrap_or_default();
        let (Some(at), Some(to), Some(branch)) = (at, standing.target, standing.branch) else {
            return self.pulls.update(cx, |pulls, cx| pulls.pushed(target, false, cx));
        };
        let (watch, set_upstream) = (Watch::default(), standing.set_upstream);
        let job = Step::watched(Shows::Line, "Pushing\u{2026}", &watch);
        let work = move |git: &Git, at: &RepoAt| git.push(at, &branch, &to, set_upstream, &watch);
        self.run(at.clone(), job, window, cx, work, move |this, done, here, window, cx| {
            this.pulls.update(cx, |pulls, cx| pulls.pushed(target, done.is_ok(), cx));
            match done {
                Ok(_) => this.heard_from(&at),
                Err(why) => this.failed_until(Until::Pushed, "Push", why, here, window, cx),
            }
        });
    }

    /// Opens the log of a check, in the diff's place.
    fn show_log(&mut self, pull: PullRequest, check: Check, cx: &mut Context<Self>) {
        let Some(disk) = self.checkout().map(|at| at.disk.clone()) else { return };
        let named = self.log.update(cx, |log, cx| log.open(disk, pull, check, cx));
        let Some((title, tip)) = named else { return };
        if self.doc.read(cx).is_open() {
            self.doc.update(cx, |doc, cx| doc.close(cx));
            self.mark_file(cx);
        }
        self.shows_log = true;
        cx.emit(DocEvent::Open { title, tip, unsaved: false, front: true });
        cx.notify();
    }

    pub(super) fn hear_log(
        &mut self,
        out: &log::LogOut,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match out {
            log::LogOut::Close => self.close_diff(cx),
            log::LogOut::Again(pull, job) => {
                self.pulls.update(cx, |pulls, cx| pulls.again(pull, *job, cx))
            }
            log::LogOut::Agent => {
                self.with_agent(open_dropdown, window, cx, |this, pane, window, cx| {
                    let Some(text) = this.log.read(cx).told() else { return };
                    match this.put(pane, &text, window, cx) {
                        Ok(said) => flash(window, cx, said),
                        Err(why) => flash_refused(window, cx, why),
                    }
                })
            }
        }
    }
}
