//! "Clone a repository": its dialog, and the way of the new folder into the list of projects. The
//! dialog closes at once; how far the clone is stands in the sidebar ([`super::pending`]).

use std::path::Path;
use std::rc::Rc;

use gpui::{
    Context, Div, Entity, Focusable, PathPromptOptions, SharedString, Subscription, WeakEntity,
    Window, div, prelude::*, px,
};
use trunkr_config::repair::Config;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::folder_input::resolve_folder_input;
use trunkr_core::home::{same_path, short_path};
use trunkr_core::layout::PaneId;
use trunkr_core::path_links::is_network_path;
use trunkr_core::projects::{
    A_FOLDER, NO_FILES, Place, clone_address, folder_name_problem, free_folder, has_no_files,
    parent_of_newest, usual_folder,
};
use trunkr_core::sftp::visible_name;
use trunkr_core::workspaces;
use trunkr_git::clone::clone_percent;
use trunkr_ui::{
    Button, ButtonVariant, CardHandle, CardOptions, Problem, Size, TextField, TextFieldEvent,
    TextFieldOptions, chrome, hsla, open_card,
};

use super::pending::{Begin, Words};
use super::{WINDOWS, home, with_ui};
use crate::config::{self, AppConfig};
use crate::workspace::{CloneRepository, Message, Workspace};

const CLONE: Words = Words {
    doing: "Cloning",
    failed: "Not cloned",
    quit: "A clone is running and will be cancelled.",
};

/// Where the last clone went (`ui.cloneInto`), on this device: for while there is no project to put
/// the next one beside.
const INTO: &str = "cloneInto";

pub(super) const WIDTH: f32 = 560.0;
/// The room of the words before the fields.
pub(super) const LABEL: f32 = 72.0;

/// What the fields say.
#[derive(Clone, Default)]
pub(super) struct CloneForm {
    pub address: String,
    pub into: String,
    pub folder: String,
}

fn there_already(name: &str) -> SharedString {
    format!("\u{201c}{}\u{201d} is there already", visible_name(name)).into()
}

/// The folder a clone goes into when the user says nothing else.
fn usual_parent(
    config: &Config,
    projects: &[trunkr_core::projects::Project],
    home: &str,
) -> String {
    let kept = || config.get("ui")?.get(INTO)?.as_str().map(str::to_owned);
    let kept = || kept().filter(|into| !into.is_empty());
    let beside = parent_of_newest(config, projects, home, WINDOWS);
    beside.or_else(kept).unwrap_or_else(|| usual_folder(home))
}

/// A field's row in a dialog, before the field: the word for it, level with the field also when that
/// says something under itself.
pub(super) fn field_row(label: &'static str, t: &ChromeTheme) -> Div {
    let label = div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(tokens::CTL_H))
        .w(px(LABEL))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_dim))
        .child(label);
    div().flex().items_start().gap(px(tokens::SPACE_SM)).child(label)
}

struct CloneDialog {
    workspace: WeakEntity<Workspace>,
    address: Entity<TextField>,
    into: Entity<TextField>,
    folder: Entity<TextField>,
    home: String,
    /// The folder's name as it was filled in here: another one in the field is the user's.
    offered: String,
    /// The name that is taken, while the field has a free one for it.
    taken: Option<String>,
    /// Why the last try failed. What is wrong with a field, that field says.
    problem: Problem,
    /// Counts the looks at the disk: the answer of an older one is dropped.
    seq: u64,
    checking: bool,
    /// The folders something is being made in, whether they are on the disk yet or not.
    busy: Vec<String>,
    /// The row this dialog is another try for.
    again: Option<u64>,
    card: Option<CardHandle>,
    _events: [Subscription; 3],
}

impl CloneDialog {
    fn new(
        form: CloneForm,
        why: Option<&str>,
        again: Option<u64>,
        busy: Vec<String>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = |placeholder: &'static str, text: &str, cx: &mut Context<Self>| {
            let initial = text.to_owned().into();
            let opts =
                TextFieldOptions { placeholder: placeholder.into(), initial, ..Default::default() };
            cx.new(|cx| TextField::new(opts, cx))
        };
        let home = home();
        let address = field("https://github.com/owner/name.git", &form.address, cx);
        let into = field("Folder", &short_path(&form.into, &home, WINDOWS), cx);
        let folder = field("Name of the new folder", &form.folder, cx);
        let on = |field: &Entity<TextField>, window: &mut Window, cx: &mut Context<Self>| {
            cx.subscribe_in(field, window, |this, field, event, window, cx| match event {
                TextFieldEvent::Changed => this.changed(field.clone(), cx),
                TextFieldEvent::Submit => this.submit(window, cx),
            })
        };
        let events = [&address, &into, &folder].map(|field| on(field, window, cx));
        let mut problem = Problem::default();
        if let Some(why) = why {
            problem.set(why.to_owned());
        }
        let mut this = CloneDialog {
            workspace,
            address,
            into,
            folder,
            home,
            // What was typed there before stays, unless it is what the address says anyway.
            offered: clone_address(&form.address).map(|a| a.name).unwrap_or_default(),
            taken: None,
            problem,
            seq: 0,
            checking: false,
            busy,
            again,
            card: None,
            _events: events,
        };
        this.offer_folder(cx);
        this
    }

    fn text(&self, field: &Entity<TextField>, cx: &Context<Self>) -> String {
        field.read(cx).text(cx).trim().to_owned()
    }

    fn parent(&self, cx: &Context<Self>) -> Option<String> {
        resolve_folder_input(&self.text(&self.into, cx), &self.home, &self.home, WINDOWS)
    }

    /// Whether the user named the folder.
    fn named(&self, cx: &Context<Self>) -> bool {
        self.text(&self.folder, cx) != self.offered
    }

    fn changed(&mut self, field: Entity<TextField>, cx: &mut Context<Self>) {
        if self.checking {
            // Nothing begins that the fields no longer say.
            self.checking = false;
            self.seq += 1;
        }
        if field == self.folder && !self.named(cx) {
            return;
        }
        self.problem.clear();
        self.offer_folder(cx);
        cx.notify();
    }

    /// Fills in the folder's name from the address, or a free one beside it, until the user names
    /// it.
    fn offer_folder(&mut self, cx: &mut Context<Self>) {
        if self.named(cx) {
            self.taken = None;
            return;
        }
        let name = clone_address(&self.text(&self.address, cx)).map(|a| a.name).unwrap_or_default();
        self.taken = None;
        self.fill_folder(&name, cx);
        let parent = self.parent(cx).filter(|into| !is_network_path(into));
        let (Some(parent), false) = (parent, name.is_empty()) else { return };
        let look = self.look(parent, name.clone(), cx);
        self.seq += 1;
        let seq = self.seq;
        cx.spawn(async move |this, cx| {
            let (_, free) = look.await;
            let _ = this.update(cx, |this, cx| {
                if this.seq == seq && free != name && !this.named(cx) {
                    this.fill_folder(&free, cx);
                    this.taken = Some(name);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn fill_folder(&mut self, name: &str, cx: &mut Context<Self>) {
        self.offered = name.to_owned();
        if self.text(&self.folder, cx) != name {
            self.folder.update(cx, |field, cx| field.set_text(name, cx));
        }
    }

    /// Whether `parent` is a folder, and the first free name for `name` in it.
    fn look(&self, parent: String, name: String, cx: &Context<Self>) -> gpui::Task<(bool, String)> {
        let busy = self.busy.clone();
        cx.background_executor().spawn(async move {
            let parent = Path::new(&parent);
            let free = free_folder(&name, |name| {
                let folder = parent.join(name);
                let made = |busy: &String| same_path(busy, &folder.to_string_lossy(), WINDOWS);
                busy.iter().any(made) || folder.exists()
            });
            (parent.is_dir(), free)
        })
    }

    fn refuse(
        &mut self,
        why: impl Into<SharedString>,
        field: Entity<TextField>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        field.update(cx, |field, cx| field.refuse(why, window, cx));
        cx.notify();
    }

    /// The address is a folder of this device. "Add project" is the way for it, unless it is a
    /// repository without files, which is no project either.
    fn refuse_folder(
        &mut self,
        field: Entity<TextField>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder =
            resolve_folder_input(&self.text(&self.address, cx), &self.home, &self.home, WINDOWS);
        let look = cx.background_executor().spawn(async move {
            let folder = folder.filter(|folder| !is_network_path(folder));
            folder.is_some_and(|folder| has_no_files(Path::new(&folder)))
        });
        self.checking = true;
        self.seq += 1;
        let seq = self.seq;
        cx.spawn_in(window, async move |this, cx| {
            let bare = look.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.seq == seq {
                    this.checking = false;
                    this.refuse(if bare { NO_FILES } else { A_FOLDER }, field, window, cx);
                }
            });
        })
        .detach();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.checking {
            return;
        }
        self.problem.clear();
        let [address, into, folder] = [&self.address, &self.into, &self.folder].map(Entity::clone);
        for field in [&address, &into, &folder] {
            field.update(cx, |field, cx| field.accept(cx));
        }
        let typed = clone_address(&self.text(&self.address, cx));
        let to = match typed {
            Ok(to) => to.address,
            Err(why) if why == A_FOLDER => return self.refuse_folder(address, window, cx),
            Err(why) => return self.refuse(why, address, window, cx),
        };
        let Some(parent) = self.parent(cx) else {
            return self.refuse("Choose a folder", into, window, cx);
        };
        if is_network_path(&parent) {
            return self.refuse(
                concat!("Choose a folder on ", trunkr_core::here!()),
                into,
                window,
                cx,
            );
        }
        let name = self.text(&self.folder, cx);
        if let Some(why) = folder_name_problem(&name) {
            return self.refuse(why, folder, window, cx);
        }
        let full = cx.try_global::<AppConfig>().is_some_and(|c| workspaces::is_full(&c.0.config));
        if full {
            return self.refuse(workspaces::FULL, address, window, cx);
        }
        self.checking = true;
        self.seq += 1;
        let seq = self.seq;
        let look = self.look(parent.clone(), name.clone(), cx);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let (there, free) = look.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.seq != seq {
                    return;
                }
                this.checking = false;
                if !there {
                    return this.refuse("This folder does not exist", into, window, cx);
                }
                if free != name {
                    // The next try takes the free one, which stands there to be read first.
                    this.fill_folder(&free, cx);
                    this.taken = None;
                    return this.refuse(there_already(&name), folder, window, cx);
                }
                let form = CloneForm { address: to, into: parent, folder: name };
                this.close(window, cx);
                let again = this.again;
                let _ = this.workspace.update(cx, |ws, cx| {
                    if let Some(key) = again {
                        ws.drop_pending(key, cx);
                    }
                    ws.clone_into(form, window, cx);
                });
            });
        })
        .detach();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(card) = self.card.take() {
            card.close(window, cx);
        }
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Use this folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                let shown = short_path(&path.to_string_lossy(), &this.home, WINDOWS);
                this.into.update(cx, |field, cx| field.set_text(&shown, cx));
            });
        })
        .detach();
    }
}

impl Render for CloneDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let fill = |field: &Entity<TextField>| div().flex_1().min_w(px(0.0)).child(field.clone());
        let browse = Button::new("clone-browse", "Browse\u{2026}")
            .on_press(cx.listener(|this, _, window, cx| this.browse(window, cx)));
        // One line for both: what is wrong, else what was changed for the user.
        let note = self.taken.as_deref().filter(|_| !self.problem.is_set()).map(there_already);
        let line = match note {
            Some(note) => Problem::default().line(&t).text_color(hsla(t.text_faint)).child(note),
            None => self.problem.line(&t),
        };
        let cancel = Button::new("clone-cancel", "Cancel")
            .size(Size::Regular)
            .on_press(cx.listener(|this, _, window, cx| this.close(window, cx)));
        // Beside the word that this address cannot be cloned. After any other the next try may work.
        let address = self.text(&self.address, cx);
        let refused = self.address.read(cx).refused().is_some() && clone_address(&address).is_err();
        let start = Button::new("clone-start", "Clone")
            .variant(ButtonVariant::Primary)
            .size(Size::Regular)
            .disabled(self.checking || refused || address.is_empty())
            .on_press(cx.listener(|this, _, window, cx| this.submit(window, cx)));
        div()
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_SM))
            .child(field_row("Address", &t).child(fill(&self.address)))
            .child(field_row("Into", &t).child(fill(&self.into)).child(browse))
            .child(field_row("Folder", &t).child(fill(&self.folder)))
            .child(line.ml(px(LABEL + tokens::SPACE_SM)))
            .child(div().flex().justify_end().gap(px(10.0)).child(cancel).child(start))
    }
}

/// Where the user is, as a clone or a new worktree begins.
pub(super) struct Stand {
    at: u64,
    active: PaneId,
    page: bool,
    chosen: Option<Place>,
}

impl Workspace {
    pub(in crate::workspace) fn clone_repository(
        &mut self,
        _: &CloneRepository,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask_clone(CloneForm::default(), None, None, window, cx);
    }

    /// The dialog on `form`, `why` the last try of it failed, and the row of that try.
    pub(super) fn ask_clone(
        &mut self,
        mut form: CloneForm,
        why: Option<&str>,
        again: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if form.into.is_empty() {
            let none = Config::new();
            let config = cx.try_global::<AppConfig>().map_or(&none, |c| &c.0.config);
            form.into = usual_parent(config, &self.projects.built, &home());
        }
        if form.folder.is_empty() {
            form.folder = clone_address(&form.address).map(|a| a.name).unwrap_or_default();
        }
        let busy = self.projects.pending.iter().filter(|p| p.failed.is_none());
        let busy = busy.map(|pending| pending.begun.folder.clone()).collect();
        let this = cx.weak_entity();
        let dialog = cx.new(|cx| CloneDialog::new(form, why, again, busy, this, window, cx));
        let focus = dialog.read(cx).address.focus_handle(cx);
        let opts = CardOptions {
            title: "Clone a repository".into(),
            content: dialog.clone().into(),
            focus,
            width: WIDTH,
            form: true,
            can_dismiss: None,
            close_button: false,
        };
        let card = open_card(window, cx, opts, |_, _| {});
        dialog.update(cx, |dialog, _| dialog.card = card);
    }

    /// Clones what `form` says and makes a project of it.
    fn clone_into(&mut self, form: CloneForm, window: &mut Window, cx: &mut Context<Self>) {
        let folder = Path::new(&form.into).join(&form.folder).to_string_lossy().into_owned();
        config::update(cx, |c| with_ui(c, INTO, &form.into));
        let (again, work) = (form.clone(), form.clone());
        let begin = Begin {
            name: form.folder,
            folder,
            project: None,
            words: &CLONE,
            percent: clone_percent,
            again: Rc::new(move |ws, key, why, window, cx| {
                ws.ask_clone(again.clone(), Some(why), Some(key), window, cx)
            }),
        };
        let stand = self.stand();
        self.begin(
            begin,
            move |git, watch| git.clone_repo(&work.address, &work.into, &work.folder, watch),
            move |ws, folder, window, cx| ws.cloned(folder, &stand, window, cx),
            window,
            cx,
        );
    }

    /// The clone in `folder` is a project now. The user is taken to it where they waited for it.
    fn cloned(
        &mut self,
        folder: String,
        stand: &Stand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = Path::new(&folder).file_name().unwrap_or_default().to_string_lossy();
        let name = name.into_owned();
        if let Err(why) = self.add_entry(&folder, cx) {
            return self.say(Message::failed(name, why), cx);
        }
        let place = Place::here(&folder, &folder);
        if self.stayed(stand) {
            return self.go_to_place(place, window, cx);
        }
        let open = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            if ws.spot_of_place(&place).is_some() {
                ws.go_to_place(place.clone(), window, cx);
            }
        };
        self.say(Message::news(name, "Cloned").action("Open", open), cx);
    }

    pub(super) fn stand(&self) -> Stand {
        Stand {
            at: epoch_now_ms(),
            active: self.active,
            page: self.page.is_some(),
            chosen: self.projects.chosen.clone(),
        }
    }

    /// Whether the user still is where they were, and typed nothing there since.
    pub(super) fn stayed(&self, stand: &Stand) -> bool {
        let chosen = match (&self.projects.chosen, &stand.chosen) {
            (Some(now), Some(then)) => now.same(then, WINDOWS),
            (now, then) => now.is_none() && then.is_none(),
        };
        let typed = self.typed_at.get(&self.active).is_some_and(|at| *at >= stand.at);
        chosen && !typed && self.active == stand.active && self.page.is_some() == stand.page
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::fs;
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::{Duration, Instant};

    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use serde_json::{Value, json};
    use trunkr_config::repair::Platform;
    use trunkr_core::projects::GitState;
    use trunkr_git::run::{Call, Failed, Output};
    use trunkr_git::service::Git;
    use trunkr_git::trust::TrustStore;

    use super::*;
    use crate::workspace::projects::tests::{change, folders, shown, tab, window};

    const ADDRESS: &str = "https://example.test/acme/shop.git";
    /// More looks than any of these clones needs.
    const LOOKS: usize = 200;
    /// More time than anything [`until`] waits for needs, a real git on a busy machine too.
    const PATIENCE: Duration = Duration::from_secs(60);

    /// A git whose clones write a file, then wait to be cancelled or to be told how they end:
    /// `None` well, else with that line.
    fn git(cx: &mut TestAppContext) -> Sender<Option<&'static str>> {
        let (tell, told): (Sender<Option<&str>>, Receiver<Option<&str>>) = channel();
        let told = Mutex::new(told);
        let run = move |call: &Call| {
            let says = |code, stdout: String, stderr: &str| {
                Ok::<_, Failed>(Output { code, stdout, stderr: stderr.into(), ..Output::default() })
            };
            if let ["clone", .., folder] = call.args[2..] {
                fs::write(Path::new(folder).join("a.txt"), "a").unwrap();
                for _ in 0..LOOKS {
                    if call.watch.unwrap().cancelled() {
                        return Err(Failed::Cancelled);
                    }
                    match told.lock().unwrap().recv_timeout(Duration::from_millis(20)) {
                        Ok(None) => return says(0, String::new(), ""),
                        Ok(Some(line)) => return says(128, String::new(), line),
                        Err(_) => {}
                    }
                }
                panic!("nobody ended the clone");
            }
            match call.args[2] {
                "rev-parse" => says(0, format!("{}\ntrue\n", call.cwd), ""),
                "worktree" => {
                    let row =
                        format!("worktree {}\0HEAD abc1234\0branch refs/heads/main\0\0", call.cwd);
                    says(0, row, "")
                }
                _ => says(1, String::new(), ""),
            }
        };
        let git = Git::new(Box::new(run), TrustStore::open(None, Platform::current()));
        cx.update(|cx| crate::workspace::git::use_git(git, cx));
        tell
    }

    /// Lets the clock of the rows run until `done`.
    pub(in crate::workspace::projects) fn until(
        view: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        done: impl Fn(&Workspace) -> bool,
    ) {
        let start = Instant::now();
        while start.elapsed() < PATIENCE {
            if cx.update(|_, cx| done(view.read(cx))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
            cx.executor().advance_clock(Duration::from_millis(200));
            cx.run_until_parked();
        }
        panic!("it never came to it");
    }

    pub(in crate::workspace::projects) fn draw(cx: &mut VisualTestContext) {
        for _ in 0..2 {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        }
    }

    pub(in crate::workspace::projects) fn click(selector: &str, cx: &mut VisualTestContext) {
        draw(cx);
        let at = cx.debug_bounds(selector.to_owned().leak());
        let at = at.unwrap_or_else(|| panic!("no {selector}"));
        cx.simulate_click(at.center(), Modifiers::none());
        cx.run_until_parked();
    }

    /// Clones [`ADDRESS`] into `into` through the dialog.
    fn clone(view: &Entity<Workspace>, into: &str, cx: &mut VisualTestContext) {
        let form = CloneForm { into: into.to_owned(), ..CloneForm::default() };
        change(view, cx, |ws, window, cx| ws.ask_clone(form, None, None, window, cx));
        cx.simulate_input(ADDRESS);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
    }

    pub(in crate::workspace::projects) fn says(
        view: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> Vec<String> {
        cx.update(|_, cx| view.read(cx).projects.pending.iter().map(|p| p.says()).collect())
    }

    pub(in crate::workspace::projects) fn title(
        view: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> Option<SharedString> {
        cx.update(|_, cx| view.read(cx).overlay.read(cx).top_dialog_title(cx))
    }

    /// The clone has a row while it runs. Done it is a project the user vouched for, and they are
    /// in it, unless they went on elsewhere: then a message leads there. The next one goes beside
    /// it, under a free name.
    #[gpui::test]
    fn a_clone_becomes_a_project(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [code] = &folders(&root, ["code"]);
        let end = git(cx);
        let (view, cx) = window(json!([]), vec![tab(1, "1", "/elsewhere", None)], cx);
        clone(&view, code, cx);
        assert_eq!(title(&view, cx), None, "the dialog stays while it clones");
        assert_eq!(says(&view, cx), ["Cloning\u{2026}"]);
        draw(cx);
        assert!(cx.debug_bounds("pending-1").is_some(), "it has no row");
        cx.update(|_, cx| assert!(view.read(cx).projects.built.is_empty()));

        end.send(None).unwrap();
        until(&view, cx, |ws| ws.projects.pending.is_empty());
        let shop = Path::new(code).join("shop").to_string_lossy().into_owned();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let project = &ws.projects.built[0];
            assert_eq!((&project.name, &project.folder), (&"shop".to_owned(), &shop));
            assert_eq!(project.git, GitState::Repo);
            assert_eq!(ws.chosen_place().unwrap().folder, shop);
            assert!(ws.messages().is_empty());
        });

        change(&view, cx, |ws, window, cx| ws.clone_repository(&CloneRepository, window, cx));
        cx.simulate_input(ADDRESS);
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(says(&view, cx), ["Cloning\u{2026}"]);
        change(&view, cx, |ws, window, cx| ws.select_tab_of(1, window, cx));
        end.send(None).unwrap();
        until(&view, cx, |ws| ws.projects.pending.is_empty());
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.projects.built[1].folder, format!("{shop}-2"));
            assert_eq!(ws.active, 1, "it took the user away");
            assert_eq!(ws.messages(), [("shop-2".to_owned(), "Cloned".to_owned())]);
        });
    }

    /// Cancelled, nothing is left of it, in the list or on the disk. So it is after a quit, which
    /// says first that a clone runs.
    #[gpui::test]
    fn a_cancelled_clone_leaves_nothing(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [code] = &folders(&root, ["code"]);
        let _end = git(cx);
        let (view, cx) = window(json!([]), vec![tab(1, "1", "/elsewhere", None)], cx);
        let shop = Path::new(code).join("shop");
        clone(&view, code, cx);
        until(&view, cx, |_| shop.join("a.txt").exists());
        change(&view, cx, |ws, _, cx| ws.cancel_pending(1, cx));
        assert_eq!(says(&view, cx), ["Cancelling\u{2026}"]);
        until(&view, cx, |ws| ws.projects.pending.is_empty());
        assert!(!shop.exists());
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.projects.built.is_empty() && ws.messages().is_empty());
            assert_eq!(ws.with_pending(None, cx), None);
        });

        clone(&view, code, cx);
        until(&view, cx, |_| shop.join("a.txt").exists());
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.with_pending(None, cx).as_deref(), Some(CLONE.quit));
            let both = format!("An agent works. {}", CLONE.quit);
            assert_eq!(ws.with_pending(Some("An agent works.".into()), cx), Some(both));
        });
        crate::workspace::ssh_exit::wait_until_ended(&view, cx);
        assert!(!change(&view, cx, |ws, window, cx| ws.should_close(window, cx)));
        assert_eq!(title(&view, cx).as_deref(), Some("Quit Trunkr?"));
        cx.update(|_, cx| {
            let body = view.read(cx).overlay.read(cx).top_dialog_body(cx);
            assert_eq!(body.as_deref(), Some(CLONE.quit));
        });
        assert!(shop.exists(), "it is cancelled before the answer");
        change(&view, cx, |ws, _, cx| ws.flush(cx));
        assert!(!shop.exists(), "the quit left half a repository");
    }

    /// A clone that fails keeps its row and says why; a click on it is the dialog again, as it was
    /// filled in.
    #[gpui::test]
    fn a_failed_clone_can_be_tried_again(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [code] = &folders(&root, ["code"]);
        let end = git(cx);
        let (view, cx) = window(json!([]), vec![tab(1, "1", "/elsewhere", None)], cx);
        clone(&view, code, cx);
        end.send(Some("remote: Repository not found.\n")).unwrap();
        until(&view, cx, |ws| ws.projects.pending.iter().all(|p| p.failed.is_some()));
        assert_eq!(says(&view, cx), ["Not cloned"]);
        assert_eq!(fs::read_dir(code).unwrap().count(), 0);
        let why = "Not cloned. No repository at this address.";
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).messages(), [("shop".to_owned(), why.to_owned())]);
        });

        click("pending-1", cx);
        assert_eq!(title(&view, cx).as_deref(), Some("Clone a repository"));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(says(&view, cx), ["Cloning\u{2026}"], "the old row stayed, or none is there");
        cx.update(|_, cx| assert_eq!(view.read(cx).messages(), [], "it offers what is gone"));
        end.send(None).unwrap();
        until(&view, cx, |ws| ws.projects.pending.is_empty());
        cx.update(|_, cx| assert_eq!(view.read(cx).projects.built[0].name, "shop"));
    }

    /// Nothing begins with an address git may not have, in a folder that is not there, or on a full
    /// list.
    #[gpui::test]
    fn a_clone_that_cannot_work_does_not_begin(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [code, bare] = &folders(&root, ["code", "shop.git"]);
        for part in ["objects", "refs"] {
            fs::create_dir(Path::new(bare).join(part)).unwrap();
        }
        fs::write(Path::new(bare).join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let _end = git(cx);
        let (view, cx) = window(json!([]), vec![tab(1, "1", "/elsewhere", None)], cx);
        let tries = |address: &str, into: &str, cx: &mut VisualTestContext| {
            let form = CloneForm { address: address.into(), into: into.into(), folder: "x".into() };
            change(&view, cx, |ws, window, cx| ws.ask_clone(form, None, None, window, cx));
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            assert!(says(&view, cx).is_empty(), "{address} into {into}");
            assert_eq!(title(&view, cx).as_deref(), Some("Clone a repository"));
            let lines = shown(cx);
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            assert_eq!(title(&view, cx), None);
            lines
        };
        // A folder of this device: "Add project" takes it, unless it has no files to work on.
        for (folder, why) in [(code, A_FOLDER), (bare, NO_FILES)] {
            let lines = tries(folder, code, cx);
            assert!(lines.iter().any(|line| line == why), "{folder}: {lines:?}");
        }
        tries("ext::sh -c touch% /tmp/x", code, cx);
        tries("--upload-pack=x", code, cx);
        tries(ADDRESS, &format!("{code}x"), cx);
        let entry = |n: usize| json!({"id": format!("w{n}"), "name": format!("W{n}"), "rootCwd": format!("/w{n}")});
        let full: Vec<Value> = (0..workspaces::MAX_WORKSPACES).map(entry).collect();
        cx.update(|_, cx| {
            config::update(cx, |c| {
                let mut next = c.clone();
                next.insert("workspaces".into(), full.into());
                next
            })
        });
        tries(ADDRESS, code, cx);
        assert_eq!(fs::read_dir(code).unwrap().count(), 0);
    }
}
