//! What a new worktree gets before its agent starts ([`Setup`]): the files its project named, copied
//! while the worktree is made, and one command of the user's, run once in it. The worktree's row says
//! how far the command is. One that fails keeps the worktree, and the agent starts all the same: the
//! row says so until somebody looked at what the command wrote ([`super::setup_output`]).
//!
//! The command runs only once the user agreed to it on this device
//! ([`trunkr_core::confirmed_commands`]): where a new worktree is made, or in the project's own form.

use std::path::Path;
use std::sync::mpsc::{TryRecvError, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gpui::{Context, SharedString, Window};
use trunkr_core::folder_move::Moves;
use trunkr_core::home::same_path;
use trunkr_core::projects::setup::short_name;
use trunkr_core::projects::{Place, Project, Setup, checkout_name, launch_of, listing_key};
use trunkr_core::sftp::visible_name;
use trunkr_core::shell::PaneLaunch;
use trunkr_git::checks::duration;
use trunkr_git::run::{Failed, Watch};
use trunkr_git::service::Disk;
use trunkr_git::task::{Written, run_task};
use trunkr_ui::flash_refused;

use super::{WINDOWS, on_disk};
use crate::config::{self, AppConfig};
use crate::workspace::git::service_on;
use crate::workspace::parts::Part;
use crate::workspace::{Message, Workspace};

/// How often a command is looked at, and how often its row says a new time.
const LOOK: Duration = Duration::from_millis(200);
const SAYS: Duration = Duration::from_secs(1);
/// What a quit says of it.
const QUIT: &str = "The setup of a worktree is running and will be cancelled.";
/// The word at the end of a row whose setup failed.
pub(in crate::workspace) const FAILED: &str = "Setup failed";
/// The menu of a project, and the title of its form.
pub(in crate::workspace) const WORKTREE_SETUP: &str = "Worktree setup";

type Go = Box<dyn FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

/// What waits for the end of a setup.
pub(super) struct Then {
    /// What starts then: "Claude Code".
    pub who: SharedString,
    pub go: Go,
}

/// How a command stands.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum State {
    Runs,
    Done(Duration),
    /// Why, in a few words.
    Failed(String, Duration),
    /// By the user.
    Cancelled(Duration),
}

/// The last command that ran as the setup of a worktree.
pub(in crate::workspace) struct Run {
    key: u64,
    /// The worktree, and the project it is of.
    place: Place,
    name: String,
    pub(super) command: String,
    began: Instant,
    pub(super) state: State,
    pub(super) written: Written,
    watch: Watch,
    thread: Option<JoinHandle<()>>,
    then: Option<Then>,
    /// Nobody looked at why it failed.
    unseen: bool,
    /// The message that told of it.
    told: Option<u64>,
}

impl Run {
    pub(super) fn is_in(&self, moves: &Moves) -> bool {
        moves.to(&self.place.folder).is_some()
    }

    pub(super) fn move_folders(&mut self, moves: &Moves) {
        self.place = moves.place(&self.place);
    }

    pub(super) fn runs(&self) -> bool {
        self.state == State::Runs
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }

    /// `npm ci · 24 s`
    fn says(&self) -> String {
        let name = visible_name(&short_name(&self.command));
        if self.watch.cancelled() {
            return "Cancelling\u{2026}".into();
        }
        format!("{name} \u{b7} {}", duration(self.began.elapsed().as_secs()))
    }

    /// `Claude Code starts when npm ci is done`
    pub(super) fn waits(&self) -> Option<String> {
        let who = &self.then.as_ref()?.who;
        Some(format!("{who} starts when {} is done", visible_name(&short_name(&self.command))))
    }

    /// How it stands, for the head of its output.
    pub(super) fn stands(&self) -> String {
        match &self.state {
            State::Runs if self.watch.cancelled() => "Cancelling\u{2026}".into(),
            State::Runs => format!("Running \u{b7} {}", duration(self.began.elapsed().as_secs())),
            State::Done(took) => format!("Done in {}", duration(took.as_secs().max(1))),
            State::Failed(why, took) => {
                format!("Failed after {}: {why}", duration(took.as_secs().max(1)))
            }
            State::Cancelled(took) => {
                format!("Cancelled after {}", duration(took.as_secs().max(1)))
            }
        }
    }
}

/// Why a command came to nothing; `None`: it did not.
fn why(ended: Result<i32, Failed>) -> Option<String> {
    let line = match ended {
        Ok(0) => return None,
        Ok(code) => return Some(format!("exit code {code}")),
        Err(Failed::Spawn | Failed::Broken | Failed::Held) => "it did not start",
        Err(Failed::TimedOut) => "it took over an hour",
        Err(Failed::Cancelled | Failed::NoFolder | Failed::Lost) => "it was ended",
    };
    Some(line.into())
}

impl Workspace {
    fn setup_run_mut(&mut self, folder: &str) -> Option<&mut Run> {
        self.projects.setups.iter_mut().find(|run| same_path(&run.place.folder, folder, WINDOWS))
    }

    pub(super) fn setup_run(&self, folder: &str) -> Option<&Run> {
        self.projects.setups.iter().find(|run| same_path(&run.place.folder, folder, WINDOWS))
    }

    /// Whether the setup of the worktree in `folder` runs.
    pub(in crate::workspace) fn is_setting_up(&self, folder: &str) -> bool {
        self.setup_run(folder).is_some_and(Run::runs)
    }

    /// What the row of the worktree in `folder` says of a setup that runs, and what its tooltip adds.
    pub(in crate::workspace) fn setup_says(&self, folder: &str) -> Option<(String, Vec<String>)> {
        let run = self.setup_run(folder).filter(|run| run.runs())?;
        let mut more = vec![visible_name(&run.command)];
        more.extend(Some(run.written.last()).filter(|line| !line.is_empty()));
        more.extend(run.waits());
        Some((run.says(), more))
    }

    /// Whether the setup of the worktree in `folder` failed, and nobody looked at why.
    pub(in crate::workspace) fn setup_failed(&self, folder: &str) -> Option<String> {
        let run = self.setup_run(folder).filter(|run| run.unseen)?;
        matches!(run.state, State::Failed(..))
            .then(|| format!("{}: {}", visible_name(&run.command), run.stands()))
    }

    /// What waits for the setup in `folder`: "Claude Code".
    pub(in crate::workspace) fn starts_after_setup(&self, folder: &str) -> Option<SharedString> {
        let run = self.setup_run(folder).filter(|run| run.runs())?;
        run.then.as_ref().map(|then| then.who.clone())
    }

    pub(in crate::workspace) fn has_setup_output(&self, folder: &str) -> bool {
        self.setup_run(folder).is_some()
    }

    /// Whether the worktrees of project `at` get something.
    pub(in crate::workspace) fn has_setup(&self, at: usize) -> bool {
        let project = &self.projects.built[at];
        self.setup_of(project).is_some_and(|setup| !setup.is_empty())
            && self.trusted_root(&project.id).is_some()
    }

    /// What this device's user picked for new worktrees of `project`.
    pub(super) fn setup_of(&self, project: &Project) -> Option<&Setup> {
        self.projects.kept.setup_of(project).filter(|_| project.server().is_none())
    }

    /// Keeps `setup` for new worktrees of `project`. The user saw its command and pressed the button:
    /// it runs from now on.
    pub(super) fn keep_setup(&mut self, project: &Project, setup: Setup, cx: &mut Context<Self>) {
        self.confirm_commands([setup.run.as_str()], cx);
        if self.projects.kept.setup_of(project) != Some(&setup) {
            self.keep(|kept, _| kept.set_setup(project, setup), cx);
        }
    }

    /// The command that is still to run in a new worktree of `project`: one the user agreed to.
    pub(super) fn setup_command(&self, project: &Project, cx: &gpui::App) -> Option<String> {
        let run = &self.setup_of(project)?.run;
        (!run.is_empty() && config::confirmed(cx, run)).then(|| run.clone())
    }

    /// What a new worktree of `project` gets that an agent asks for: the files, and the command only
    /// where the user agreed to it.
    pub(super) fn setup_agreed(&self, project: &Project, cx: &gpui::App) -> Setup {
        let kept = self.setup_of(project).cloned().unwrap_or_default();
        Setup { run: self.setup_command(project, cx).unwrap_or_default(), ..kept }
    }

    /// Runs `command` in the worktree `place`, then what waits for it. One that runs there already goes
    /// on, and takes over what waits.
    pub(super) fn begin_setup(
        &mut self,
        place: Place,
        name: String,
        command: String,
        then: Option<Then>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(run) = self.setup_run_mut(&place.folder).filter(|run| run.runs()) {
            run.then = then.or(run.then.take());
            return;
        }
        self.forget_setup(&place.folder, cx);
        let (once, env) = self.launcher.once(self.shell_of(&place, cx), &command);
        let (written, watch) = (Written::default(), Watch::default());
        let (tell, told) = channel();
        let (to, watched, cwd) = (written.clone(), watch.clone(), on_disk(&place.folder).1);
        let thread = thread::spawn(move || {
            let ended = run_task(Path::new(&once.file), &cwd, &watched, &to, |cmd| {
                cmd.args(&once.args);
                #[cfg(windows)]
                if let Some(raw) = &once.raw {
                    std::os::windows::process::CommandExt::raw_arg(cmd, raw);
                }
                for (key, value) in env {
                    match value {
                        Some(value) => cmd.env(key, value),
                        None => cmd.env_remove(key),
                    };
                }
            });
            let _ = tell.send(ended);
        });
        self.projects.last_pending += 1;
        let key = self.projects.last_pending;
        self.projects.setups.push(Run {
            key,
            place,
            name,
            command,
            began: Instant::now(),
            state: State::Runs,
            written,
            watch,
            thread: Some(thread),
            then,
            unseen: false,
            told: None,
        });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let mut said = Instant::now();
            let ended = loop {
                cx.background_executor().timer(LOOK).await;
                match told.try_recv() {
                    Ok(ended) => break ended,
                    Err(TryRecvError::Disconnected) => break Err(Failed::Broken),
                    Err(TryRecvError::Empty) => {}
                }
                if said.elapsed() >= SAYS {
                    said = Instant::now();
                    if this.update(cx, |ws, cx| ws.setup_goes_on(key, cx)).is_err() {
                        return;
                    }
                }
            };
            let mut end = Some(|ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                ws.end_setup(key, ended, window, cx)
            });
            // In the window that asked, or in the other one where that closed meanwhile.
            let _ = cx.update(|window, cx| {
                this.update(cx, |ws, cx| end.take().map(|end| end(ws, window, cx)))
            });
            if let Some(end) = end {
                let _ = this.update_in(cx, end);
            }
        })
        .detach();
    }

    /// The shell a terminal of `place` has.
    fn shell_of(&self, place: &Place, cx: &gpui::App) -> trunkr_core::shell::ShellKind {
        let project = self.spot_of_place(place).map(|spot| &self.projects.built[spot.0]);
        let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
        let of = project.zip(config).map(|(project, config)| {
            launch_of(config, Some(project.id.as_str()), &project.entries)
        });
        self.launcher.shell_kind(&PaneLaunch::default(), &of.unwrap_or_default())
    }

    /// Another second: its row says the time, and the empty view too where that shows it.
    fn setup_goes_on(&mut self, key: u64, cx: &mut Context<Self>) {
        let Some(run) = self.projects.setups.iter().find(|run| run.key == key) else { return };
        let here = |chosen: &Place| same_path(&chosen.folder, &run.place.folder, WINDOWS);
        if self.projects.chosen.as_ref().is_some_and(here) && self.page.is_none() {
            return cx.notify();
        }
        self.notify_part(Part::Sidebar, cx);
    }

    fn end_setup(
        &mut self,
        key: u64,
        ended: Result<i32, Failed>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let Some(at) = self.projects.setups.iter().position(|run| run.key == key) else { return };
        let run = &mut self.projects.setups[at];
        run.thread = None;
        let took = run.began.elapsed();
        let (then, folder, project) =
            (run.then.take(), run.place.folder.clone(), run.place.project.clone());
        match why(ended) {
            _ if run.watch.cancelled() => run.state = State::Cancelled(took),
            None => run.state = State::Done(took),
            Some(why) => {
                run.state = State::Failed(why, took);
                run.unseen = true;
                let line = format!("{FAILED}: {}", visible_name(&short_name(&run.command)));
                let at = folder.clone();
                let said = Message::failed(run.name.clone(), line);
                let said = match run.written.last() {
                    last if last.is_empty() => said,
                    last => said.why(last),
                };
                let show = move |ws: &mut Self, w: &mut Window, cx: &mut Context<Self>| {
                    ws.show_setup_output(&at, w, cx)
                };
                let told = self.put(said.action("Show output", show), cx);
                if let Some(run) = self.setup_run_mut(&folder) {
                    run.told = Some(told);
                }
            }
        }
        if self.quit.under_way {
            return;
        }
        self.work_moved(Some(&folder));
        self.project_changed(&project, cx);
        if let Some(then) = then {
            (then.go)(self, window, cx);
        }
    }

    /// Somebody read why it failed: its row is quiet again, and so is the message.
    pub(super) fn setup_was_seen(&mut self, folder: &str, cx: &mut Context<Self>) {
        let Some(run) = self.setup_run_mut(folder) else { return };
        run.unseen = false;
        if let Some(told) = run.told.take() {
            self.take_message(told, cx);
        }
        cx.notify();
    }

    /// Ends the setup in `folder`; what waits for it starts then.
    pub(in crate::workspace) fn cancel_setup(&mut self, folder: &str, cx: &mut Context<Self>) {
        if let Some(run) = self.setup_run_mut(folder) {
            run.watch.cancel();
            cx.notify();
        }
    }

    /// What waits for the setup in `folder` starts now, and the setup goes on.
    pub(in crate::workspace) fn skip_setup(
        &mut self,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(then) = self.setup_run_mut(folder).and_then(|run| run.then.take()) {
            (then.go)(self, window, cx);
            cx.notify();
        }
    }

    /// The worktree in `folder` is gone, or its setup begins once more.
    pub(super) fn forget_setup(&mut self, folder: &str, cx: &mut Context<Self>) {
        let Some(run) = self.setup_run_mut(folder) else { return };
        run.watch.cancel();
        let (key, told) = (run.key, run.told.take());
        self.projects.setups.retain(|run| run.key != key);
        if let Some(told) = told {
            self.take_message(told, cx);
        }
    }

    /// "Run setup" on a worktree that is there: the files it lacks, then the command.
    pub(in crate::workspace) fn run_setup(
        &mut self,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(spot) = self.spot_of_folder(folder) else { return };
        let project = self.projects.built[spot.0].clone();
        let (Some(place), Some(setup)) = (self.place_at(spot), self.setup_of(&project).cloned())
        else {
            return;
        };
        if self.is_setting_up(folder) || self.is_ending(folder) {
            return;
        }
        if !config::confirmed(cx, &setup.run) {
            return self.ask_setup(&project.id, window, cx);
        }
        let name = checkout_name(&project.checkouts[spot.1], false).unwrap_or_default();
        let name = visible_name(&name);
        let Some(root) = self.trusted_root(&project.id) else {
            return flash_refused(window, cx, super::new_worktree::NO_GIT);
        };
        let (git, to) = (service_on(&Disk::Here, cx), on_disk(&place.folder).1);
        let copy = cx
            .background_executor()
            .spawn(async move { git.copy_ignored(&root, &to, &setup.files, &Watch::default()) });
        cx.spawn_in(window, async move |this, cx| {
            let copied = copy.await;
            let _ = this.update_in(cx, |ws, window, cx| {
                let problem = match copied {
                    Ok(copied) => copied.problem(),
                    Err(why) => Some(format!("Not copied. {why}")),
                };
                let copied = problem.is_none();
                if let Some(problem) = problem {
                    ws.say(Message::failed(name.clone(), problem), cx);
                }
                if !setup.run.is_empty() {
                    ws.begin_setup(place, name, setup.run, None, window, cx);
                } else if copied {
                    trunkr_ui::flash(window, cx, "Files copied");
                }
            });
        })
        .detach();
    }

    /// The command that ran last in `folder`, once more.
    pub(super) fn repeat_setup(
        &mut self,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.setup_run(folder).filter(|run| !run.runs()) else { return };
        let (place, name, command) = (run.place.clone(), run.name.clone(), run.command.clone());
        if self.spot_of_place(&place).is_none() || self.is_ending(folder) {
            return flash_refused(window, cx, "The worktree is gone");
        }
        self.begin_setup(place, name, command, None, window, cx);
    }

    /// What a quit says of the setups it ends.
    pub(super) fn quit_says_setup(&self) -> Option<&'static str> {
        self.projects.setups.iter().any(Run::runs).then_some(QUIT)
    }

    /// Ends every setup; whether all have ended.
    pub(super) fn end_setups(&self) {
        self.projects.setups.iter().for_each(|run| run.watch.cancel());
    }

    pub(super) fn setups_are_over(&self) -> bool {
        let over = |run: &Run| run.thread.as_ref().is_none_or(JoinHandle::is_finished);
        self.projects.setups.iter().all(over)
    }

    /// Forgets the setups of worktrees that are gone.
    pub(super) fn prune_setups(&mut self) {
        let key = |folder: &str| listing_key(folder, WINDOWS);
        let rows = self.projects.built.iter().flat_map(|p| &p.checkouts);
        let rows: std::collections::HashSet<String> = rows.map(|row| key(&row.folder)).collect();
        self.projects.setups.retain(|run| run.runs() || rows.contains(&key(&run.place.folder)));
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gpui::{Entity, TestAppContext, VisualTestContext};
    use trunkr_ui::motion::{self, Mode, Motion};

    use super::*;
    use crate::agents::Agents;
    use crate::workspace::projects::clone::tests::{click, title, until};
    use crate::workspace::projects::new_worktree::tests::{all_made, ask, chosen, enter, has, on};
    use crate::workspace::projects::tests::{change, folders, plain, real_repository, shown};

    /// A repository "shop" whose git ignores its `.env` and its `notes.txt`.
    fn shop(root: &tempfile::TempDir, cx: &mut TestAppContext) -> String {
        let [shop] = folders(root, ["shop"]);
        real_repository(&shop, true, cx);
        let at = |name: &str| PathBuf::from(&shop).join(name);
        std::fs::write(at(".gitignore"), ".env\nnotes.txt\nmade.txt\n").unwrap();
        plain(&shop, &["add", "."]);
        plain(&shop, &["commit", "-qm", "ignore"]);
        std::fs::write(at(".env"), "KEY=1\n").unwrap();
        std::fs::write(at("notes.txt"), "mine\n").unwrap();
        shop
    }

    /// `run` is what new worktrees of the shop run, agreed to.
    fn runs(view: &Entity<Workspace>, run: &str, cx: &mut VisualTestContext) {
        let setup = Setup::new([], run);
        change(view, cx, |ws, _, cx| {
            let project = ws.projects.built[0].clone();
            ws.keep_setup(&project, setup, cx);
        });
    }

    /// "Claude Code" starts with a harmless word, not the installed one.
    fn claude(cx: &mut TestAppContext) {
        let found = vec![(trunkr_core::agents::find("claude").unwrap(), "echo claude")];
        cx.update(|cx| cx.set_global(Agents { found, looked_at: Some(trunkr_ui::mono_ms()) }));
    }

    /// A command that waits for the file `go`, and then writes one of its own.
    fn waits_for(go: &std::path::Path) -> String {
        let go = go.display();
        match cfg!(windows) {
            true => format!(
                "(for /l %i in (1,1,100) do @if not exist \"{go}\" ping -n 2 127.0.0.1 >nul) & \
                 echo set> made.txt"
            ),
            false => format!(
                "i=0; while [ ! -e '{go}' ] && [ $i -lt 100 ]; do sleep 0.1; i=$((i+1)); done; \
                 echo set > made.txt"
            ),
        }
    }

    /// The first time the dialog finds what a worktree would lack and offers it, ticked; the next one
    /// has it in a line, which one tick leaves out.
    #[gpui::test]
    fn the_first_worktree_asks_what_the_next_ones_get(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let shop = shop(&root, cx);
        let (view, cx) = on(&shop, "nothing", cx);
        ask(&view, "one", cx);
        assert!(has("Copy files", cx) && has(".env", cx), "{:?}", shown(cx));
        assert!(!has("notes.txt", cx) && has("1 more", cx), "{:?}", shown(cx));
        enter(cx);
        until(&view, cx, all_made);
        let one = PathBuf::from(&chosen(&view, cx).unwrap()[1]);
        assert_eq!(std::fs::read_to_string(one.join(".env")).unwrap(), "KEY=1\n");
        assert!(!one.join("notes.txt").exists());
        assert_eq!(plain(&one.to_string_lossy(), &["status", "--porcelain"]), "");

        ask(&view, "two", cx);
        assert!(has("Setup", cx) && !has("Copy files", cx), "{:?}", shown(cx));
        let row = cx.debug_bounds("worktree-setup").unwrap();
        let tick = gpui::point(row.left() + gpui::px(8.0), row.center().y);
        cx.simulate_click(tick, gpui::Modifiers::none());
        click("button:worktree-create", cx);
        until(&view, cx, all_made);
        let two = PathBuf::from(&chosen(&view, cx).unwrap()[1]);
        assert!(two != one && !two.join(".env").exists(), "it was copied all the same");
    }

    /// The command runs in the new worktree before its agent starts there. Its row says so meanwhile.
    #[gpui::test]
    fn an_agent_waits_for_the_setup(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let shop = shop(&root, cx);
        claude(cx);
        let (view, cx) = on(&shop, "claude", cx);
        let go = PathBuf::from(&shop).with_file_name("go");
        let renamed = Moves::rename(&shop, "store", true, WINDOWS);
        runs(&view, &waits_for(&go), cx);
        ask(&view, "fix", cx);
        enter(cx);
        until(&view, cx, all_made);
        let folder = chosen(&view, cx).unwrap()[1].clone();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.is_setting_up(&folder) && ws.on_empty_place(), "the agent did not wait");
            assert_eq!(ws.quit_says_setup(), Some(QUIT));
            assert!(ws.is_at_work_in(&renamed, cx), "its folder would go from under the command");
        });
        assert!(has("Start Claude Code now", cx), "{:?}", shown(cx));
        std::fs::write(&go, "").unwrap();
        until(&view, cx, |ws| !ws.on_empty_place());
        assert!(PathBuf::from(&folder).join("made.txt").is_file(), "it started before the setup");
        change(&view, cx, |ws, window, cx| {
            assert!(!ws.is_setting_up(&folder) && ws.messages().is_empty());
            assert!(!ws.is_at_work_in(&renamed, cx));
            ws.close_pane(ws.active, window, cx);
        });
    }

    /// A setup that fails keeps the worktree and says so at its row, which leads to what the command
    /// wrote; once that was looked at the row is quiet again.
    #[gpui::test]
    fn a_failed_setup_says_so_in_its_row(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let shop = shop(&root, cx);
        let (view, cx) = on(&shop, "nothing", cx);
        // A message is gone at once.
        cx.update(|_, cx| motion::set(cx, Motion { mode: Mode::Off, ..Motion::default() }));
        runs(&view, "echo no such package& exit 3", cx);
        if !cfg!(windows) {
            runs(&view, "echo no such package; exit 3", cx);
        }
        ask(&view, "fix", cx);
        enter(cx);
        until(&view, cx, all_made);
        let folder = chosen(&view, cx).unwrap()[1].clone();
        until(&view, cx, |ws| !ws.is_setting_up(&folder));
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.setup_failed(&folder).is_some_and(|why| why.contains("exit code 3")));
            assert_eq!(ws.messages(), [("fix".to_owned(), "Setup failed: echo no".to_owned())]);
        });
        assert!(has(FAILED, cx), "{:?}", shown(cx));
        change(&view, cx, |ws, window, cx| ws.show_setup_output(&folder, window, cx));
        assert_eq!(title(&view, cx).as_deref(), Some("Worktree setup \u{b7} fix"));
        assert!(has("no such package", cx) && has("exit code 3", cx), "{:?}", shown(cx));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.setup_failed(&folder).is_none() && ws.messages().is_empty());
        });
        assert!(!has(FAILED, cx), "{:?}", shown(cx));
    }

    /// One the user cancels is no failure: nothing at its row, and its output leads to another go.
    #[gpui::test]
    fn a_cancelled_setup_can_run_again(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let shop = shop(&root, cx);
        let (view, cx) = on(&shop, "nothing", cx);
        let go = PathBuf::from(&shop).with_file_name("go");
        runs(&view, &waits_for(&go), cx);
        ask(&view, "fix", cx);
        enter(cx);
        until(&view, cx, all_made);
        let folder = chosen(&view, cx).unwrap()[1].clone();
        change(&view, cx, |ws, window, cx| ws.show_setup_output(&folder, window, cx));
        click("button:setup-cancel", cx);
        until(&view, cx, |ws| !ws.is_setting_up(&folder));
        assert!(has("Cancelled after", cx), "{:?}", shown(cx));
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.setup_failed(&folder).is_none() && ws.messages().is_empty());
        });
        let made = PathBuf::from(&folder).join("made.txt");
        assert!(!made.exists(), "it went on");
        std::fs::write(&go, "").unwrap();
        click("button:setup-again", cx);
        until(&view, cx, |ws| !ws.is_setting_up(&folder));
        assert!(made.is_file() && has("Done in", cx), "{:?}", shown(cx));
    }

    /// Nothing runs that the user did not agree to on this device: the dialog asks again.
    #[gpui::test]
    fn a_command_from_elsewhere_does_not_run(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let shop = shop(&root, cx);
        let (view, cx) = on(&shop, "nothing", cx);
        change(&view, cx, |ws, _, cx| {
            let project = ws.projects.built[0].clone();
            let setup = Setup::new([], "echo theirs> made.txt");
            ws.keep(|kept, _| kept.set_setup(&project, setup), cx);
            assert_eq!(ws.setup_command(&project, cx), None);
        });
        ask(&view, "fix", cx);
        assert!(has("Run once", cx) && has("echo theirs> made.txt", cx), "{:?}", shown(cx));
    }
}
