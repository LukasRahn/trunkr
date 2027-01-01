//! A project's folder gets another name, with all that hangs on it: a look that changes nothing, the
//! question that says what restarts and what ends, and then, while the panes in it rest
//! ([`crate::workspace::failover::rest`]), the rename itself ([`crate::folder_move`]). The panes come back
//! where they were, in the folder as it is called now or as it was called before: nothing is ever in
//! between. A quit or a crash in the middle is finished by the next start.
//!
//! It is the folder of the repository that is renamed, whichever of its checkouts or the folders in it the
//! project is on, and the one its worktrees lie in goes along. Where the repository gets another name at
//! GitHub with it ([`at_github`]), that comes before anything here is touched: GitHub may refuse.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Context, IntoElement, SharedString, Window, div, prelude::*, px};
use trunkr_askpass::peer;
use trunkr_config::repair::Config;
use trunkr_core::chrome::tokens;
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::dialog::{Ends, Running};
use trunkr_core::folder_move::{Journal, Moves, Past};
use trunkr_core::git_names::worktrees_folder;
use trunkr_core::home::{inside, same_path};
use trunkr_core::layout::PaneId;
use trunkr_core::path_links::{is_network_path, too_long_to_start_in};
use trunkr_core::projects::{self, Project, folder_name_problem, free_name, names};
use trunkr_core::sftp::visible_name;
use trunkr_core::shell::PaneLaunch;
use trunkr_git::folder_move::{Held, linked_worktrees};
use trunkr_git::github::{ELSEWHERE, Readdress, Renamed};
use trunkr_git::service::{Git, NoRepo, NoRoot, RepoAt};
use trunkr_process::holds::{Holder, who_stands_in};
use trunkr_pulse::agent_session::Thread;
use trunkr_pulse::carry::folder::{Bucket, Left};
use trunkr_ui::{
    CardHandle, Choice, ChoiceKind, DialogOptions, Tip, chrome, cut_text, flash_refused, hsla,
    open_dialog,
};

use super::moved::new_names;
use super::new_worktree::NO_GIT;
use super::{Projects, WINDOWS, home, shown_folder};
use crate::config::{self, AppConfig};
use crate::folder_move::{
    self, CutOff, Done, Rename, Why, has_git, is_in_the_way, is_under_way, names_in, set_under_way,
};
use crate::workspace::failover::Continue;
use crate::workspace::failover::rest::{Ending, Rested};
use crate::workspace::git::service;
use crate::workspace::{Message, Workspace};

mod at_github;
mod dialog;

use at_github::There;

/// How long a look takes before the row says that there is one.
const QUIET: Duration = Duration::from_millis(300);
const WIDTH: f32 = 500.0;
/// What a row of the question calls what it is about: as wide for all.
const LABEL: f32 = 64.0;
/// How tall its lines are, by their letters.
const LINE: f32 = 1.5;
const FOLDER: &str = "Folder";
const GITHUB: &str = "GitHub";
const ADDRESS: &str = "Address";
const BUSY: &str = "Another folder is being renamed";
pub(super) const RENAMING: &str = "It is being renamed";

/// A folder that is to get another name.
#[derive(Clone, Default)]
pub(in crate::workspace) struct Wish {
    /// A folder of the repository, or the plain folder itself.
    pub folder: String,
    pub name: String,
    /// The new names of its remotes, which their addresses follow.
    pub addresses: Vec<Renamed>,
    /// The name its project gets with it, by the project's id. `None`: it goes on being called as the
    /// folder is, where it was.
    pub called: Option<(String, String)>,
    /// The name its repository gets at GitHub, before the folder does.
    pub there: Option<There>,
    /// It takes one back.
    pub back: Option<Back>,
    /// The dialog that waits for it, where what is in the way is said while it is open.
    pub card: Option<CardHandle>,
}

impl Wish {
    /// GitHub has the repository's new name.
    fn is_there(&self) -> bool {
        self.there.as_ref().is_some_and(|there| there.done)
    }

    /// `why` it cannot be, for the dialog that waits. Whether there is one.
    fn fails(&self, why: &str, window: &mut Window, cx: &mut App) -> bool {
        let card = self.card.as_ref().filter(|card| card.is_open(cx));
        card.map(|card| card.fail(why.to_owned(), window, cx)).is_some()
    }
}

/// What an Undo puts back beside the names.
#[derive(Clone)]
pub(in crate::workspace) struct Back {
    went: Vec<Bucket>,
    addresses: Vec<Readdress>,
}

/// What a look at the disk goes by.
struct Look {
    wish: Wish,
    /// The folders of the projects on this device.
    projects: Vec<String>,
    /// What must not lie in the folder: the app's own data and the app itself.
    apart: Vec<PathBuf>,
    /// The programs that end with the panes, by process and start. `None`: nobody asks who else is there.
    ours: Option<Vec<(u32, u64)>>,
}

/// A folder that can get its name.
#[derive(Clone)]
struct Found {
    moves: Moves,
    /// `None`: a plain folder.
    at: Option<RepoAt>,
    worktrees: usize,
    /// The programs of others that stand in it.
    held: Vec<Holder>,
    /// It has packages that name its path.
    packages: bool,
}

/// The rename that is under way.
pub(super) struct Renaming {
    folder: String,
    stage: Stage,
}

enum Stage {
    /// Looked at; `says`: for long enough that its row says so.
    Looking { says: bool },
    /// GitHub is asked for its repository's name.
    AtGitHub,
    /// The panes in it rest.
    Moving { moves: Moves, rested: Vec<Rested> },
}

/// What restarts with the rename, and what of it does not come back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Costs {
    runs: Running,
    ends: Ends,
    /// The commands that a pane starts with, and so starts once more.
    again: usize,
}

impl Costs {
    /// Whether more is lost than the user `agreed` to: a command started since, or a prompt typed.
    fn is_more_than(&self, agreed: &Costs) -> bool {
        let lost = |it: &Costs| [it.ends.open, it.ends.commands, it.ends.unsent, it.ends.unknown];
        self.runs.count() > agreed.runs.count()
            || lost(self).iter().zip(lost(agreed)).any(|(now, was)| *now > was)
    }

    /// Whether something does not come back. An agent that is cut off at work goes on.
    fn loses(&self) -> bool {
        let Ends { open, commands, unsent, unknown, .. } = self.ends;
        open + commands + unsent + unknown > 0
    }
}

fn last_name(folder: &str) -> &str {
    let name = |c| c == '/' || (WINDOWS && c == '\\');
    folder.trim_end_matches(name).rsplit(name).next().unwrap_or(folder)
}

/// What `project` is called once its folder is `new`: as that, where it was called as its folder is. `None`:
/// it keeps the name the user gave it.
pub(super) fn name_after(project: &Project, new: &str, cx: &App) -> Option<String> {
    let (old, new) = (last_name(&project.folder), last_name(new));
    if project.name != old || old == new {
        return None;
    }
    let config = &cx.try_global::<AppConfig>()?.0.config;
    let taken = names(config, Some(&project.id));
    let taken: Vec<&str> = taken.iter().map(String::as_str).collect();
    Some(free_name(new, &taken))
}

/// Why git does not say what `folder` is.
fn no_repo(why: NoRepo) -> String {
    match why {
        NoRepo::No(why) => why.message().to_owned(),
        NoRepo::Untrusted { .. } => NO_GIT.to_owned(),
        NoRepo::OldGit => "It needs git 2.31 or newer".to_owned(),
    }
}

impl Look {
    /// `Err`: why the folder keeps its name, in one line. Blocks.
    fn run(self, git: &Git) -> Result<Found, String> {
        let Look { wish, projects, apart, ours } = self;
        let Wish { folder, name, .. } = wish;
        if let Some(why) = folder_name_problem(&name) {
            return Err(why.into());
        }
        if is_network_path(&folder) {
            return Err("It is on a network drive".into());
        }
        if !Path::new(&folder).exists() {
            return Err("It is not there".into());
        }
        let at = match git.repo_at(&folder) {
            Ok(at) => Some(at),
            Err(NoRepo::No(NoRoot::NotRepo | NoRoot::Bare)) if !has_git(Path::new(&folder)) => None,
            Err(why) => return Err(no_repo(why)),
        };
        // Of a linked worktree it is the repository's own checkout.
        let at = match at {
            Some(at) if at.git_dir != at.common_dir => {
                let main = at.common_dir.parent().filter(|_| at.common_dir.ends_with(".git"));
                let main = main.ok_or("Its git files are in another folder")?;
                Some(git.repo_at(&main.to_string_lossy()).map_err(no_repo)?)
            }
            at => at,
        };
        let folder = at.as_ref().map_or(folder, |at| at.root.clone());
        // Spelled as the list has it.
        let own = projects.iter().find(|project| same_path(project, &folder, WINDOWS));
        let system = if WINDOWS { folder.replace('/', "\\") } else { folder };
        let folder = own.cloned().unwrap_or(system);
        if !projects.iter().any(|project| inside(project, &folder, WINDOWS)) {
            return Err("Its main checkout is not in the list".into());
        }
        if let Some(at) = &at {
            git.can_move(at)?;
        }
        let path = Path::new(&folder);
        if path.file_name().is_none() {
            return Err("It is a whole drive".into());
        }
        if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) {
            let link = path.exists();
            return Err(if link { "It is a link to a folder" } else { "It is not there" }.into());
        }
        if inside(&home(), &folder, WINDOWS) {
            return Err("Your home folder is in it".into());
        }
        if apart.iter().any(|own| inside(&own.to_string_lossy(), &folder, WINDOWS)) {
            return Err("Trunkr itself is in it".into());
        }
        if last_name(&folder) == name {
            return Err("It is called that already".into());
        }
        // A repository without a worktree has no such folder, and an Undo of the last one's removal makes
        // it again: under the new name, where that is not another's.
        let (its, new) = (worktrees_folder(path), worktrees_folder(&path.with_file_name(&name)));
        let beside = its.is_dir() || at.is_some() && fs::symlink_metadata(new).is_err();
        let moves = Moves::rename(&folder, &name, beside, WINDOWS);
        let taken = |(old, new): &(String, String)| is_in_the_way(Path::new(old), Path::new(new));
        if let Some((_, new)) = moves.folders().find(taken) {
            return Err(format!("{} is there already", visible_name(last_name(&new))));
        }
        // Of a plain folder those of the repositories in it.
        let within = git.within(&moves, &projects);
        git.can_move_within(&within)?;
        let linked: Vec<String> = linked_worktrees(path)
            .into_iter()
            .map(|it| it.folder)
            .filter(|it| Path::new(it).is_dir())
            .chain(within.into_iter().flat_map(|it| it.linked))
            .collect();
        let old = || std::iter::once(&folder).chain(&linked);
        if old().filter_map(|it| moves.to(it)).any(|it| too_long_to_start_in(&it)) {
            return Err("Its path would be too long".into());
        }
        let folders: Vec<PathBuf> = moves.folders().map(|(old, _)| old.into()).collect();
        let held = ours.map(|ours| {
            let ours: HashSet<u32> =
                peer::trees(&ours, Instant::now()).into_iter().map(|(pid, _)| pid).collect();
            who_stands_in(&folders, &|pid| ours.contains(&pid))
        });
        // They keep whole paths.
        let packages = [".venv", "venv", "node_modules/.pnpm"];
        let has = |it: &String| packages.iter().any(|own| Path::new(it).join(own).is_dir());
        Ok(Found {
            worktrees: linked.iter().filter(|it| moves.to(it).is_some()).count(),
            held: held.unwrap_or_default(),
            packages: old().filter(|it| moves.to(it).is_some()).any(has),
            moves,
            at,
        })
    }
}

/// "Visual Studio Code", or with how many others; `None`: nobody knows who.
fn who(holders: &[Holder]) -> Option<String> {
    let mut names: Vec<&str> = holders.iter().map(|it| &*it.name).collect();
    names.sort_unstable();
    names.dedup();
    let first = visible_name(names.first()?);
    Some(match names.len() - 1 {
        0 => first,
        n => format!("{first} and {n} more"),
    })
}

fn open_in(who: &str) -> String {
    format!("It is open in {who}")
}

fn count(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

/// "Folder, address and 3 agents"
fn listed(mut parts: Vec<String>) -> String {
    let last = parts.pop().unwrap_or_default();
    if parts.is_empty() { last } else { format!("{} and {last}", parts.join(", ")) }
}

/// A line of the question.
struct Row {
    label: &'static str,
    text: String,
    tip: String,
    tone: Tone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Plain,
    /// It adds to the line above.
    Quiet,
    /// It is in the way, or lost.
    Bad,
}

/// What the question says.
fn rows(found: &Found, wish: &Wish, costs: &Costs) -> Vec<Row> {
    let row = |label, text, tip| Row { label, text, tip, tone: Tone::Plain };
    let was = |now: &str, was: &str| format!("{now}\nWas {was}");
    let mut rows = Vec::new();
    if let Some(who) = who(&found.held) {
        let tip: Vec<String> =
            found.held.iter().map(|it| format!("{} ({})", it.name, it.pid)).collect();
        rows.push(Row { tone: Tone::Bad, ..row("Open in", who, tip.join("\n")) });
        return rows;
    }
    let mut folders = found.moves.folders();
    let (old, new) = folders.next().unwrap_or_default();
    let (old, new) = (shown_folder(&old), shown_folder(&new));
    let tip = was(&new, &old);
    rows.push(row(FOLDER, new, tip));
    // The way back puts the ones of before there.
    let addresses = wish.addresses.iter().map(|it| match wish.back {
        Some(_) => (visible_name(&it.from.arg()), visible_name(&it.to.arg())),
        None => (visible_name(&it.to.arg()), visible_name(&it.from.arg())),
    });
    let addresses: Vec<(String, String)> = addresses.collect();
    if let Some(there) = &wish.there {
        // Its address goes with it.
        let (now, before) = (there.renamed().shown(), there.repository.shown());
        rows.push(row(GITHUB, now.clone(), was(&now, &before)));
    } else if let Some((now, _)) = addresses.first() {
        let tip: Vec<String> = addresses.iter().map(|(now, before)| was(now, before)).collect();
        rows.push(row(ADDRESS, now.clone(), tip.join("\n")));
    }
    if found.worktrees > 0 {
        let folder = folders.next().map(|(_, new)| shown_folder(&new)).unwrap_or_default();
        rows.push(row("Along", count(found.worktrees, "worktree"), folder));
    }
    let Costs { runs, ends, again } = costs;
    if let Some(said) = runs.said() {
        let starts = if *again == 1 { "starts" } else { "start" };
        let tip = [
            (runs.agents > ends.open, "Agents go on with their conversation".to_owned()),
            (runs.terminals > 0, "What a terminal shows is gone".to_owned()),
            (*again > 0, format!("{} {starts} again", count(*again, "command"))),
        ];
        rows.push(row("Restarts", said, lines(tip)));
    }
    let by_itself = match ends.working {
        1 => "1 at work goes on by itself".to_owned(),
        n => format!("{n} at work go on by themselves"),
    };
    let asks = if ends.waiting == 1 { "asks" } else { "ask" };
    let on = [
        (ends.working > 0, by_itself),
        (ends.waiting > 0, format!("{} {asks} you again", ends.waiting)),
    ];
    let on = lines(on).replace('\n', ", ");
    if !on.is_empty() {
        rows.push(Row { tone: Tone::Quiet, ..row("", on, String::new()) });
    }
    let lost = [
        (ends.open, count(ends.open, "conversation"), "Its agent does not keep the conversation"),
        (
            ends.commands,
            count(ends.commands, "command"),
            "A command in a terminal does not start again",
        ),
        (ends.unsent, count(ends.unsent, "typed prompt"), "A prompt that was not sent is lost"),
        (ends.unknown, "what runs in WSL".to_owned(), "Trunkr cannot look into WSL"),
    ];
    let lost: Vec<_> = lost.into_iter().filter(|(n, ..)| *n > 0).collect();
    if !lost.is_empty() {
        let tip = lines(lost.iter().map(|(_, _, tip)| (true, (*tip).to_owned())));
        let text = listed(lost.into_iter().map(|(_, text, _)| text).collect());
        rows.push(Row { tone: Tone::Bad, ..row("Ends", text, tip) });
    }
    rows
}

/// Those of `all` that hold, one below the other.
fn lines(all: impl IntoIterator<Item = (bool, String)>) -> String {
    let all = all.into_iter().filter(|(holds, _)| *holds).map(|(_, line)| line);
    all.collect::<Vec<_>>().join("\n")
}

/// `rows`, one below the other, in letters of `size`.
fn draw_rows(rows: &[Row], size: f32, cx: &App) -> gpui::Div {
    let t = *chrome(cx);
    let line = |(at, row): (usize, &Row)| {
        let id = |of: &str| SharedString::from(format!("rename-{of}-{at}"));
        let color = match row.tone {
            Tone::Plain => t.text,
            Tone::Quiet => t.text_dim,
            Tone::Bad => t.danger,
        };
        let text = cut_text(id("text"), row.text.clone()).text_color(hsla(color));
        let text = match row.tip.is_empty() {
            false => Tip::new(id("tip"), row.tip.clone(), text).into_any_element(),
            true => text.into_any_element(),
        };
        let label = div().flex_none().w(px(LABEL)).child(row.label);
        div()
            .flex()
            .min_w(px(0.0))
            .child(label.text_color(hsla(t.text_dim)))
            .child(div().flex_1().min_w(px(0.0)).child(text))
    };
    div()
        .flex()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .text_size(px(size))
        .line_height(gpui::relative(LINE))
        .children(rows.iter().enumerate().map(line))
}

/// The text of the question.
struct Question(Vec<Row>);

impl Render for Question {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        draw_rows(&self.0, tokens::UI_FONT_MD, cx).mb(px(tokens::SPACE_LG))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    Rename,
    Again,
    Address,
    No,
}

/// What became of the rename once everything in the window followed.
struct Settled {
    addresses: Result<Vec<Readdress>, String>,
}

impl Projects {
    /// What the row of the project on `folder` says while it gets another name.
    pub(in crate::workspace) fn rename_says(&self, folder: &str) -> Option<&'static str> {
        let Renaming { folder: about, stage } = self.renaming.as_ref()?;
        match stage {
            Stage::Looking { says } => {
                (*says && same_path(about, folder, WINDOWS)).then_some("Checking\u{2026}")
            }
            Stage::AtGitHub => same_path(about, folder, WINDOWS).then_some("Renaming\u{2026}"),
            Stage::Moving { moves, .. } => moves.to(folder).map(|_| "Renaming\u{2026}"),
        }
    }
}

impl Workspace {
    /// Whether the folder of the repository in `folder` can be called `name`, by the disk alone: for an
    /// offer, which nobody asked for. Runs apart from the UI's thread.
    pub(super) fn can_be_called(
        &self,
        wish: Wish,
        cx: &mut Context<Self>,
    ) -> gpui::Task<Result<(), String>> {
        let (look, git) = (Look { ours: None, ..self.look_for(wish, cx) }, service(cx));
        cx.background_spawn(async move { look.run(&git).map(|_| ()) })
    }

    fn look_for(&self, wish: Wish, cx: &App) -> Look {
        let here = self.projects.built.iter().filter(|project| project.server().is_none());
        // A chat's agent that ran on without the app is below its holder, not below the app.
        let programs = self.panes.values().filter_map(|pane| pane.view.read(cx).program_pid(cx));
        // Its own process has its git below it.
        let programs = programs.chain([std::process::id()]).filter_map(peer::root);
        let apart = [config::data_dir(cx), std::env::current_exe().ok()];
        Look {
            wish,
            projects: here.map(|project| project.folder.clone()).collect(),
            apart: apart.into_iter().flatten().collect(),
            ours: Some(programs.collect()),
        }
    }

    /// Looks at the folder of `wish`, and asks. It goes at once where nothing more is lost than the user
    /// `agreed` to.
    pub(in crate::workspace) fn rename_folder(
        &mut self,
        wish: Wish,
        agreed: Option<Agreed>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.projects.renaming.is_some() {
            if !wish.fails(BUSY, window, cx) {
                flash_refused(window, cx, BUSY);
            }
            return;
        }
        let folder = wish.folder.clone();
        let stage = Stage::Looking { says: false };
        self.projects.renaming = Some(Renaming { folder: folder.clone(), stage });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(QUIET).await;
            let _ = this.update(cx, |ws, cx| {
                if let Some(Renaming { folder: about, stage: Stage::Looking { says } }) =
                    &mut ws.projects.renaming
                    && *about == folder
                {
                    *says = true;
                    cx.notify();
                }
            });
        })
        .detach();
        let look = self.look_for(wish.clone(), cx);
        self.in_background(
            window,
            cx,
            move |git| look.run(git),
            move |ws, found, window, cx| {
                ws.projects.renaming = None;
                cx.notify();
                let found = match found {
                    Ok(found) if ws.is_at_work_in(&found.moves, cx) => {
                        Err("Something is still being done in it".to_owned())
                    }
                    found => found,
                };
                match found {
                    Ok(found) => ws.rename_or_ask(wish, found, agreed, window, cx),
                    Err(why) if wish.fails(&why, window, cx) => {}
                    Err(why) => ws.keeps_its_name(&wish, why, false, cx),
                }
            },
        );
    }

    fn rename_or_ask(
        &mut self,
        mut wish: Wish,
        found: Found,
        agreed: Option<Agreed>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let costs = self.costs_of(&self.panes_under(&found.moves), cx);
        let goes = match &agreed {
            Some(agreed) => agreed.is_still(&found.moves, &costs),
            // An Undo asks only about what would be lost.
            None if wish.back.is_some() => !costs.loses(),
            // The dialog was faster than what it has to say.
            None => wish.card.is_some() && costs == Costs::default(),
        };
        if let Some(who) = who(&found.held)
            && wish.fails(&open_in(&who), window, cx)
        {
            return;
        }
        if !goes || !found.held.is_empty() {
            if let Some(card) = wish.card.take() {
                card.close(window, cx);
            }
            return self.ask_rename_folder(wish, found, costs, window, cx);
        }
        let agreed = Agreed::to(&found.moves, costs);
        if wish.there.as_ref().is_some_and(|there| !there.done) {
            return self.rename_there_first(wish, agreed, window, cx);
        }
        if let Some(card) = wish.card.take() {
            card.close(window, cx);
        }
        self.rename_now(wish, found, window, cx);
    }

    fn ask_rename_folder(
        &mut self,
        wish: Wish,
        found: Found,
        costs: Costs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let old = found.moves.folders().next().unwrap_or_default().0;
        let back = if wish.back.is_some() { "back " } else { "" };
        let (old, new) = (visible_name(last_name(&old)), visible_name(&wish.name));
        let title = format!("Rename \u{201c}{old}\u{201d} {back}to \u{201c}{new}\u{201d}?");
        let choice = |label: &'static str, kind, answer| Choice::new(label, kind, answer);
        let mut choices = vec![choice("Cancel", ChoiceKind::Normal, Answer::No)];
        if self.has_address(&wish) {
            choices.push(choice("Only the address", ChoiceKind::Normal, Answer::Address));
        }
        if found.held.is_empty() {
            let kind = if costs.loses() { ChoiceKind::Danger } else { ChoiceKind::Primary };
            choices.push(choice("Rename", kind, Answer::Rename));
        } else {
            choices.push(choice("Try again", ChoiceKind::Primary, Answer::Again));
        }
        let rows = rows(&found, &wish, &costs);
        let mut opts = DialogOptions::new(title, choices);
        opts.content = Some(cx.new(|_| Question(rows)).into());
        opts.width = WIDTH;
        let this = cx.weak_entity();
        open_dialog(window, cx, opts, move |answer, window, cx| {
            let agreed = Agreed::to(&found.moves, costs);
            let _ = this.update(cx, |ws, cx| match answer {
                Answer::Rename => ws.rename_folder(wish, Some(agreed), window, cx),
                Answer::Again => ws.rename_folder(wish, None, window, cx),
                Answer::Address => ws.only_the_address(&wish, window, cx),
                // GitHub does not take it back for that.
                Answer::No if wish.is_there() => ws.only_there(&wish, cx),
                Answer::No => {}
            });
        });
    }

    /// The panes with something that runs in one of the folders of `moves`: they started there, or their
    /// shell or agent went there. Whatever window or project they are in.
    fn panes_under(&self, moves: &Moves) -> Vec<PaneId> {
        let there = |path: &Path| moves.to(&path.to_string_lossy()).is_some();
        let concerned = |(id, pane): (&PaneId, &crate::workspace::Pane)| {
            let folders = [pane.launch.cwd.as_deref(), Some(&pane.cwd), pane.git.reported()];
            let now = self.pane_folder(*id);
            pane.launch.ssh.is_none()
                && !self.no_shell(*id)
                && self.is_live(*id)
                && folders.into_iter().flatten().chain(now.as_deref()).any(there)
        };
        let mut panes: Vec<PaneId> =
            self.panes.iter().filter(|pane| concerned(*pane)).map(|(id, _)| *id).collect();
        panes.sort_unstable();
        panes
    }

    fn costs_of(&self, panes: &[PaneId], cx: &App) -> Costs {
        let mut ends = self.ends_in(panes, cx);
        // What waits in a chat stays in it.
        let chat = |pane: &PaneId| {
            self.panes.get(pane).is_some_and(|it| it.view.read(cx).chat().is_some())
        };
        let terminals: Vec<PaneId> = panes.iter().filter(|pane| !chat(pane)).copied().collect();
        // An agent at work goes on, and the words that wait in its prompt do not.
        let unsent =
            |pane: &&PaneId| self.panes.get(pane).is_some_and(|it| it.view.read(cx).has_unsent());
        ends.unsent = terminals.iter().filter(unsent).count();
        let own = |pane: &PaneId| {
            let pane = self.panes.get(pane).filter(|it| it.held.is_none());
            pane.is_some_and(|it| it.launch.start_command.is_some())
        };
        let own: Vec<PaneId> = terminals.into_iter().filter(own).collect();
        let again = self.ends_in(&own, cx).commands;
        ends.commands = ends.commands.saturating_sub(again);
        // One whose conversation is not kept does not go on with it, whatever it is at.
        let forgets = |pane: &&PaneId| {
            self.panes
                .get(pane)
                .is_some_and(|it| it.agent.remembered.is_none() && it.agent.waits.is_none())
        };
        for pane in panes.iter().filter(forgets) {
            let Ends { working, waiting, .. } = self.ends_in(&[*pane], cx);
            ends.working -= working;
            ends.waiting -= waiting;
            ends.open += working + waiting;
        }
        Costs { runs: self.running_in(panes, cx), ends, again }
    }

    /// Whether the message about its new name offers to change the address alone.
    fn has_address(&self, wish: &Wish) -> bool {
        !wish.addresses.is_empty() && wish.back.is_none() && wish.there.is_none()
    }

    /// The addresses of `wish` follow, and its folder keeps its name.
    fn only_the_address(&mut self, wish: &Wish, window: &mut Window, cx: &mut Context<Self>) {
        let (disk, folder) = super::on_disk(&wish.folder);
        let find = move |git: &Git| git.repo_at(&folder).map(|at| at.repository());
        self.in_background_on(
            &disk,
            window,
            cx,
            find,
            |ws, repository, window, cx| match repository {
                Ok(repository) => ws.follow_names(&repository, window, cx),
                Err(why) => flash_refused(window, cx, no_repo(why)),
            },
        );
    }

    /// Nothing was renamed here, and `why`; `again`: another try may do.
    fn keeps_its_name(&mut self, wish: &Wish, why: String, again: bool, cx: &mut Context<Self>) {
        let name = visible_name(last_name(&wish.folder));
        let did = if wish.is_there() { "Only renamed on GitHub" } else { "Not renamed" };
        self.say_kept(wish, Message::failed(name, format!("{did}. {why}")), again, cx);
    }

    fn say_kept(&mut self, wish: &Wish, said: Message, again: bool, cx: &mut Context<Self>) {
        let (own, address) = (wish.folder_alone(), wish.clone());
        if wish.is_there() {
            self.only_there(wish, cx);
        }
        let retry = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            ws.rename_folder(own.clone(), None, window, cx)
        };
        let only = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            ws.only_the_address(&address, window, cx)
        };
        let said = match (again, self.has_address(wish)) {
            (true, true) => said.action("Try again", retry).or("Only the address", only),
            (true, false) => said.action("Try again", retry),
            (false, true) => said.action("Only the address", only),
            (false, false) => said,
        };
        self.say(said, cx);
    }

    /// The panes in the folders rest, and the folders get their names.
    fn rename_now(
        &mut self,
        wish: Wish,
        found: Found,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let moves = found.moves.clone();
        let git = service(cx);
        let held = git.hold(&moves);
        set_under_way(Some(&moves), cx);
        self.projects.watch.let_go(&moves);
        if let Some(panel) = self.git_panel.clone() {
            panel.update(cx, |panel, cx| panel.let_go(&moves, cx));
        }
        if let Some(files) = self.files.clone() {
            files.update(cx, |files, _| files.let_go(&moves));
        }
        leave_folder(&moves, cx);
        let mut ending = Ending::now();
        let panes = self.panes_under(&moves);
        let known = self.folders_known(&moves, cx);
        let rested: Vec<Rested> = panes
            .iter()
            .filter_map(|&pane| self.rest_pane(pane, &mut ending, window, cx))
            .collect();
        let agents = rested.iter().filter(|it| it.has_conversation()).count();
        let stage = Stage::Moving { moves: moves.clone(), rested };
        self.projects.renaming = Some(Renaming { folder: wish.folder.clone(), stage });
        cx.notify();
        let empty = Config::new();
        let config = cx.try_global::<AppConfig>().map_or(&empty, |c| &c.0.config);
        let journal = Journal {
            called: self.called_as(&moves, &wish, cx).map(|(id, _, name)| (id, name)),
            moves,
            renamed: false,
            picked: false,
            addresses: wish.addresses.iter().map(Renamed::to_kept).collect(),
            at_ms: epoch_now_ms(),
        };
        let rename = Rename {
            git,
            data: config::data_dir(cx),
            kept: self.launcher.kept(config),
            past: Past::load(config, WINDOWS),
            journal,
            known,
            undo: wish.back.iter().flat_map(|back| back.went.clone()).collect(),
            sync: crate::sync::manager(cx),
            number: None,
            instead: None,
        };
        let work = move |_: &Git| {
            ending.wait();
            let done = rename.run();
            (rename, done)
        };
        self.in_background(window, cx, work, move |ws, (rename, done), window, cx| match done {
            Ok(done) => ws.renamed(wish, found, (rename, done, held), agents, window, cx),
            Err(why) => {
                drop(held);
                ws.not_renamed(&wish, why, cx);
            }
        });
    }

    /// Every folder in those of `moves` that the app knows of.
    pub(super) fn folders_known(&self, moves: &Moves, cx: &App) -> Vec<String> {
        let mut known = Vec::new();
        if let Some(config) = cx.try_global::<AppConfig>() {
            config.0.config.values().for_each(|value| names_in(value, moves, &mut known));
        }
        let checkouts = self.projects.built.iter().flat_map(|project| &project.checkouts);
        known.extend(checkouts.map(|checkout| checkout.folder.clone()));
        let panes = self.panes.iter().filter(|(_, pane)| pane.launch.ssh.is_none());
        for (&id, pane) in panes {
            let folders = [Some(pane.cwd.clone()), pane.launch.cwd.clone(), self.pane_folder(id)];
            let folders = folders.into_iter().flatten();
            known.extend(folders.map(|folder| folder.to_string_lossy().into_owned()));
        }
        known.retain(|folder| moves.to(folder).is_some());
        known.sort_unstable();
        known.dedup();
        known
    }

    /// The folders have their names: the config and all of the window follow in one go, and then what was
    /// written for them on the disk.
    fn renamed(
        &mut self,
        wish: Wish,
        found: Found,
        (rename, done, held): (Rename, Done, Held),
        agents: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Done { moves, carried, unlinked, .. } = done;
        let called = self.called_as(&moves, &wish, cx);
        let at_ms = rename.journal.at_ms;
        let saved = config::update_saved(cx, |config| {
            let mut config = config.clone();
            folder_move::follow_in(&mut config, &moves);
            Past::note(&mut config, &moves, at_ms);
            match &called {
                Some((id, _, new)) => projects::rename_project(&config, id, new),
                None => config,
            }
        });
        self.move_panes(&moves);
        let names = Arc::new(new_names(&moves, &carried.buckets));
        let texts = self.move_folders(&moves, &names, window, cx);
        let at = found.at.as_ref().map(|at| at.moved(&moves));
        let renamed = wish.addresses.clone();
        let back = wish.back.as_ref().map(|back| back.addresses.clone());
        let own = moves.clone();
        // On the disk, or there is no config that names it.
        let saved = matches!(saved, Ok(true)) || !cx.has_global::<AppConfig>();
        let work = move |git: &Git| {
            let saved = texts.are_saved() && saved;
            // Its addresses are git's to change.
            drop(held);
            let addresses = match (&at, back) {
                (Some(at), Some(back)) => git.set_addresses(at, &back).map(|()| Vec::new()),
                (Some(at), None) => follow_addresses(git, at, &renamed),
                (None, _) => Ok(Vec::new()),
            };
            match saved {
                true => rename.settle(&own),
                // The next start does it once more, from what the disk has.
                false => rename.leave(&own),
            }
            Settled { addresses }
        };
        let went = names.clone();
        self.in_background(window, cx, work, move |ws, settled, _, cx| {
            let gone = crate::sync::run(cx, move |sync| sync.memory_went(&|path| went.notes(path)));
            gone.detach();
            let said = After {
                wish,
                moves: moves.clone(),
                went: carried.buckets,
                left: carried.left,
                unlinked,
                addresses: settled.addresses,
                // Their folder may have been held where it was: they still are its worktrees.
                worktrees: if moves == found.moves { found.worktrees } else { 0 },
                packages: found.packages,
                project: called.map(|(id, was, _)| (id, was)),
                at: found.at,
                agents,
            };
            ws.end_rename(move |path| moves.path(path), cx, move |ws, cx| ws.say_renamed(said, cx));
        });
    }

    /// The project that gets another name with the folder, its name, and the one it has from now on: that of
    /// `wish`, or the folder's, where it was called as the folder is. Another name the user gave it stays.
    fn called_as(&self, moves: &Moves, wish: &Wish, cx: &App) -> Option<(String, String, String)> {
        if let Some((id, name)) = &wish.called {
            let project = self.project_of_entry(id)?;
            return Some((project.id.clone(), project.name.clone(), name.clone()));
        }
        let (old, new) = moves.folders().next()?;
        let project = self.projects.built.iter().find(|it| same_path(&it.folder, &old, WINDOWS))?;
        let name = name_after(project, &new, cx).filter(|_| wish.back.is_none())?;
        Some((project.id.clone(), project.name.clone(), name))
    }

    /// Everything is as it was: the panes go on where they were.
    fn not_renamed(&mut self, wish: &Wish, why: Why, cx: &mut Context<Self>) {
        let wish = wish.clone();
        self.end_rename(Path::to_path_buf, cx, move |ws, cx| match why {
            Why::Held(holders) => {
                let line = match who(&holders) {
                    Some(who) => open_in(&who),
                    None => "Another program has it open".to_owned(),
                };
                if wish.is_there() {
                    return ws.keeps_its_name(&wish, line, true, cx);
                }
                let said = Message::failed("The folder is in use", line);
                ws.say_kept(&wish, said, true, cx);
            }
            Why::Taken => {
                let why = format!("{} is there already", visible_name(&wish.name));
                ws.keeps_its_name(&wish, why, false, cx);
            }
            Why::Said(why) => ws.keeps_its_name(&wish, visible_name(&why), true, cx),
        });
    }

    /// The rename is over, one way or the other: the panes start again, in the folders that `now` says,
    /// and everything that waited reads anew. `then` once they do.
    fn end_rename(
        &mut self,
        now: impl Fn(&Path) -> PathBuf + Send + 'static,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        set_under_way(None, cx);
        let Some(Renaming { folder, stage }) = self.projects.renaming.take() else { return };
        let rested = match stage {
            Stage::Moving { rested, .. } => rested,
            Stage::Looking { .. } | Stage::AtGitHub => Vec::new(),
        };
        let folder = now(Path::new(&folder)).to_string_lossy().into_owned();
        self.look_anew(&folder, cx);
        cx.notify();
        self.wake_panes(rested, now, cx, move |ws, _, cx| then(ws, cx));
    }

    fn say_renamed(&mut self, after: After, cx: &mut Context<Self>) {
        let After { wish, moves, went, left, unlinked, addresses, at, .. } = &after;
        let undoes = wish.back.is_some();
        // The address has the new name now, or the old one again, which GitHub may not.
        if let Some(at) = at.as_ref().map(|at| at.moved(moves)) {
            if undoes && !wish.addresses.is_empty() && !wish.is_there() {
                self.heard_names(&at, wish.addresses.clone(), cx);
            } else if wish.is_there() || addresses.as_ref().is_ok_and(|new| !new.is_empty()) {
                self.names_followed(&at.repository(), cx);
            }
        }
        self.tell_git_panel(cx);
        let (old, new) = moves.folders().next().unwrap_or_default();
        let name = visible_name(last_name(&new));
        for (failed, why) in [
            (unlinked.is_some(), unlinked.clone().unwrap_or_default()),
            (addresses.is_err(), addresses.as_ref().err().cloned().unwrap_or_default()),
        ] {
            if failed {
                let line = why.lines().next().unwrap_or_default();
                self.say(Message::failed(name.clone(), visible_name(line)), cx);
            }
        }
        if !left.is_none() {
            self.say_left(&name, *left, moves.clone(), true, cx);
        }
        if undoes {
            return;
        }
        let there = wish.there.as_ref().map(There::undo);
        let back = Wish {
            folder: new,
            name: last_name(&old).to_owned(),
            addresses: match addresses {
                // They follow GitHub back.
                _ if there.is_some() => wish.addresses.iter().map(Renamed::undo).collect(),
                Ok(changed) if !changed.is_empty() => wish.addresses.clone(),
                _ => Vec::new(),
            },
            called: after.project.clone(),
            there,
            back: Some(Back {
                went: went.clone(),
                addresses: addresses.iter().flatten().map(Readdress::undo).collect(),
            }),
            card: None,
        };
        let called = wish.called.as_ref().map_or(name, |(_, called)| visible_name(called));
        let said =
            Message::news(format!("Renamed to {called}"), after.line()).sign(crate::icons::PENCIL);
        let undo = said
            .action("Undo", move |ws, window, cx| ws.rename_folder(back.clone(), None, window, cx));
        self.say(undo, cx);
    }

    /// Some conversations or notes are still under the old name: whole, and found there by a second try.
    pub(super) fn say_left(
        &mut self,
        name: &str,
        left: Left,
        moves: Moves,
        same: bool,
        cx: &mut Context<Self>,
    ) {
        let all = [(left.conversations, "conversation"), (left.notes, "note")];
        let all = all.into_iter().filter(|(n, _)| *n > 0).map(|(n, one)| count(n, one));
        let line = format!("{} stayed behind", listed(all.collect()));
        let title = visible_name(last_name(name));
        let said = Message::failed(title.clone(), line);
        let again = said.action("Try again", move |ws, window, cx| {
            let Some(config) = cx.try_global::<AppConfig>().map(|c| &c.0.config) else { return };
            let (kept, past) = (ws.launcher.kept(config), folder_move::past(cx));
            let sync = crate::sync::manager(cx);
            // They are known by the names of before.
            let known: Vec<String> = ws.folders_known(&moves.back(), cx);
            let known: Vec<String> = known.iter().map(|it| moves.back().now(it)).collect();
            let (own, title) = (moves.clone(), title.clone());
            let carry = move || kept.follow(&own, &known, &past, &[], same).left;
            let work = move |_: &Git| folder_move::between_rounds(sync.as_deref(), carry);
            let moves = moves.clone();
            ws.in_background(window, cx, work, move |ws, left, _, cx| {
                if !left.is_none() {
                    ws.say_left(&title, left, moves, same, cx);
                }
            });
        });
        self.say(again, cx);
    }

    /// `launch`, the conversation it goes on with and the one that waits, for the pane `pane` that is about
    /// to start. `None`: its folder is getting another name, and it starts with the others there.
    pub(in crate::workspace) fn after_rename(
        &mut self,
        pane: PaneId,
        (launch, on, waits): (PaneLaunch, Option<Continue>, Option<Thread>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(PaneLaunch, Option<Continue>, Option<Thread>)> {
        let there = |folder: &Path| is_under_way(&folder.to_string_lossy(), cx);
        let own = launch.cwd.as_deref().filter(|_| launch.ssh.is_none());
        let waits_there =
            own.is_some_and(there) || on.as_ref().and_then(Continue::folder).is_some_and(there);
        if !waits_there || self.projects.renaming.is_none() {
            return Some((launch, on, waits));
        }
        let rests = self.rest_start(pane, launch, on, waits, window, cx);
        if let Some(Renaming { stage: Stage::Moving { rested, .. }, .. }) =
            &mut self.projects.renaming
        {
            rested.extend(rests);
        }
        None
    }

    /// The config of a start had a rename in it that was cut off: `ended`, what became of it.
    pub(crate) fn tell_cut_off(&mut self, ended: Vec<CutOff>, cx: &mut Context<Self>) {
        for end in ended {
            let (CutOff::Finished(moves) | CutOff::Found(moves) | CutOff::Unclear(moves)) = &end;
            if !matches!(end, CutOff::Unclear(_)) {
                let names = new_names(moves, &[]);
                crate::sync::run(cx, move |sync| sync.memory_went(&|path| names.notes(path)))
                    .detach();
            }
            let finished = match end {
                // It is where they said.
                CutOff::Found(_) => continue,
                CutOff::Finished(_) => true,
                CutOff::Unclear(_) => false,
            };
            let (old, new) = moves.folders().next().unwrap_or_default();
            let (old, new) = (visible_name(last_name(&old)), visible_name(last_name(&new)));
            let said = if finished {
                Message::news(format!("Renamed to {new}"), "It was cut off, and is finished now")
            } else {
                let line = format!("{old} and {new} are both there. Nothing was changed");
                Message::failed("A rename was cut off", line)
            };
            self.say(said, cx);
        }
    }
}

/// What the user agreed to: that these folders get another name, which one is the [`Wish`]'s, and what that
/// ends.
#[derive(Clone)]
pub(in crate::workspace) struct Agreed {
    folders: Vec<String>,
    costs: Costs,
}

impl Agreed {
    fn to(moves: &Moves, costs: Costs) -> Agreed {
        Agreed { folders: moves.folders().map(|(old, _)| old).collect(), costs }
    }

    /// Whether no more than that is in `moves` and `costs`.
    fn is_still(&self, moves: &Moves, costs: &Costs) -> bool {
        moves.folders().all(|(old, _)| self.folders.contains(&old))
            && !costs.is_more_than(&self.costs)
    }
}

/// What there is to say of a rename that is done.
struct After {
    wish: Wish,
    moves: Moves,
    went: Vec<Bucket>,
    left: Left,
    unlinked: Option<String>,
    addresses: Result<Vec<Readdress>, String>,
    worktrees: usize,
    packages: bool,
    project: Option<(String, String)>,
    /// Its repository, as it was called before.
    at: Option<RepoAt>,
    agents: usize,
}

impl After {
    /// "2 worktrees and 3 agents went along": what the user named themselves is known to them. Without any,
    /// "Folder and address went along".
    fn line(&self) -> String {
        let there = self.wish.is_there();
        let address = !there && self.addresses.as_ref().is_ok_and(|new| !new.is_empty());
        let mut parts = Vec::new();
        parts.extend((self.worktrees > 0).then(|| count(self.worktrees, "worktree")));
        parts.extend((self.agents > 0).then(|| count(self.agents, "agent")));
        let line = match (parts.is_empty(), there, address) {
            (false, ..) => format!("{} went along", listed(parts)),
            (true, true, _) => "Folder and repository went along".to_owned(),
            (true, false, true) => "Folder and address went along".to_owned(),
            (true, false, false) => "The folder has its new name".to_owned(),
        };
        match self.packages {
            true => format!("{line}. Install its packages again"),
            false => line,
        }
    }
}

/// The addresses of `at` follow the new names of its remotes. What to put back.
fn follow_addresses(git: &Git, at: &RepoAt, renamed: &[Renamed]) -> Result<Vec<Readdress>, String> {
    if renamed.is_empty() {
        return Ok(Vec::new());
    }
    let addresses = git.old_addresses(at, renamed)?;
    if addresses.is_empty() {
        return Err(ELSEWHERE.to_owned());
    }
    git.set_addresses(at, &addresses)?;
    Ok(addresses)
}

/// The app itself may have been started in one of the folders, which would keep it from its name.
fn leave_folder(moves: &Moves, cx: &App) {
    let Ok(at) = std::env::current_dir() else { return };
    // Whatever is named from there would be lost.
    let whole = config::data_dir(cx).is_none_or(|data| data.is_absolute());
    if whole && moves.to(&at.to_string_lossy()).is_some() {
        let _ = std::env::set_current_dir(home());
    }
}

#[cfg(test)]
pub(super) mod tests;
