//! "Rename project": the name it goes by here and, each on a tick that is off to begin with, the one of its
//! folder and of its repository at GitHub. Beside a tick stands what that is called, and what it will be
//! while the user types; where the name does not do for it, the tick goes off and says why. What restarts
//! or ends with the folder stands below, as in the question ([`super::rows`]), which so has nothing left to
//! ask. The dialog stays until all of it is looked at and GitHub has agreed: until then nothing has changed.

use std::rc::Rc;

use gpui::{
    AnyElement, Entity, EventEmitter, Focusable as _, Subscription, Task, WeakEntity, relative,
};
use trunkr_core::motion::{Curve, Tween};
use trunkr_core::projects::{GitState, Project, written_alike};
use trunkr_git::github::{Repository, name_problem};
use trunkr_git::run::Watch;
use trunkr_ui::{
    Checkbox, TextField, TextFieldEvent, TextFieldOptions, mono_ms, motion, one_field, open_work,
};

use super::*;
use crate::workspace::git::service_on;
use crate::workspace::projects::manage::name_check;
use crate::workspace::projects::on_disk;

/// How long the user pauses in the name before its folder is looked at.
const PAUSE: Duration = Duration::from_millis(250);
/// What a tick means, when the pointer is on it.
const FOLDER_TOO: &str = "Its worktrees, conversations and notes go along";
const GITHUB_TOO: &str = "Its old address goes on working, but not that of a Pages site";
/// How tall a tick with what stands beside it is.
const TICK: f32 = 22.0;
/// How far the ticks go up into what stands below the field, where that says what it refuses.
const CLOSER: f32 = tokens::SPACE_SM;
/// How far the ring of a focused tick reaches out of it.
const RING: f32 = 6.0;

/// What gets the project's name too.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Folder,
    GitHub,
}

/// What stands beside a tick.
#[derive(Debug, PartialEq, Eq)]
struct Says {
    now: String,
    /// The name it gets.
    to: Option<String>,
    /// Why it cannot have that.
    why: Option<String>,
}

/// What a look at the folder found: why it cannot have the name that is typed, or what restarts and ends
/// with it, whatever it will be called.
type Looked = Result<(Found, Costs), String>;

struct Form {
    workspace: WeakEntity<Workspace>,
    /// The project, what it is called, and where it is.
    id: String,
    was: String,
    at: String,
    field: Entity<TextField>,
    /// Its folder can be renamed, by all that is known without a look.
    folder: bool,
    /// Its repository, once GitHub said that the user may rename it.
    repository: Option<Repository>,
    /// What the user ticked.
    wants: Vec<Part>,
    looked: Option<Looked>,
    /// How tall all below the field is.
    height: Tween,
    look: Task<()>,
    _asks: Task<()>,
    _typed: Subscription,
}

impl EventEmitter<()> for Form {}

/// Whether the folder of `project` is one that can get another name: on this device, and the checkout
/// itself, no folder in one or worktree beside it. `None`: the disk has to say.
fn is_own_folder(project: &Project) -> Option<bool> {
    let no = project.server().is_some()
        || is_network_path(&project.folder)
        || same_path(&project.folder, &home(), WINDOWS);
    match project.git {
        _ if no => Some(false),
        GitState::Repo => Some(project.checkouts.first().is_some_and(|it| it.main && !it.gone)),
        GitState::Folder => None,
        GitState::Unknown | GitState::Untrusted | GitState::Unsafe => Some(false),
    }
}

impl Form {
    fn new(
        workspace: WeakEntity<Workspace>,
        project: &Project,
        may: (bool, bool),
        cx: &mut Context<Self>,
    ) -> Form {
        let opts = TextFieldOptions {
            initial: project.name.clone().into(),
            placeholder: "Name".into(),
            ..TextFieldOptions::default()
        };
        let field = cx.new(|cx| {
            let mut field = TextField::new(opts, cx);
            field.select_all(cx);
            field
        });
        let typed = cx.subscribe(&field, |form: &mut Form, _, event, cx| {
            if matches!(event, TextFieldEvent::Changed) {
                form.look_after(PAUSE, cx);
                cx.notify();
            }
        });
        let own = is_own_folder(project).filter(|_| may.0);
        let mut form = Form {
            workspace,
            id: project.id.clone(),
            was: project.name.clone(),
            at: project.folder.clone(),
            field,
            folder: own == Some(true),
            repository: None,
            wants: Vec::new(),
            looked: None,
            height: Tween::at(0.0, Curve::EASE_OUT),
            look: Task::ready(()),
            _asks: Task::ready(()),
            _typed: typed,
        };
        form.height = Tween::at(form.tall(&[]), Curve::EASE_OUT);
        form._asks = form.ask(may.0 && own.is_none(), may.1, cx);
        form
    }

    /// Asks the disk whether it is a `plain` folder, and GitHub whether the user may rename its `repository`.
    fn ask(&self, plain: bool, repository: bool, cx: &mut Context<Self>) -> Task<()> {
        let (disk, folder) = on_disk(&self.at);
        if plain {
            let looks = cx.background_spawn(async move {
                // One in a repository would take that along.
                let own = |folder: &Path| folder.is_dir() && !folder.ancestors().any(has_git);
                own(Path::new(&folder))
            });
            return cx.spawn(async move |this, cx| {
                let own = looks.await;
                let _ = this.update(cx, |form, cx| {
                    form.folder = own;
                    cx.notify();
                });
            });
        }
        if !repository {
            return Task::ready(());
        }
        let (git, gh) = (service_on(&disk, cx), crate::git_panel::gh_on(&disk, cx));
        let asks = cx.background_spawn(async move {
            let at = git.repo_at(&folder).ok()?;
            gh.may_rename(&git, &at, &Watch::default()).ok()?
        });
        cx.spawn(async move |this, cx| {
            let own = asks.await;
            let _ = this.update(cx, |form, cx| {
                form.repository = own;
                cx.notify();
            });
        })
    }

    fn name(&self, cx: &App) -> String {
        self.field.read(cx).text(cx).trim().to_owned()
    }

    fn parts(&self) -> Vec<Part> {
        let folder = self.folder.then_some(Part::Folder);
        folder.into_iter().chain(self.repository.is_some().then_some(Part::GitHub)).collect()
    }

    fn now(&self, part: Part) -> &str {
        match part {
            Part::Folder => last_name(&self.at),
            Part::GitHub => self.repository.as_ref().map_or("", Repository::name),
        }
    }

    /// What `part` is called once the project is called `name`.
    fn own_name(&self, part: Part, name: &str) -> String {
        let own = written_alike(self.now(part), &self.was, name);
        match part {
            Part::Folder => own,
            // GitHub has no name with a space.
            Part::GitHub => own.split_whitespace().collect::<Vec<_>>().join("-"),
        }
    }

    fn says(&self, part: Part, name: &str) -> Says {
        let (now, own) = (self.now(part), self.own_name(part, name));
        let wanted = self.wants.contains(&part) && !own.is_empty() && own != now;
        let why = wanted.then(|| match part {
            Part::Folder => folder_name_problem(&own)
                .map(str::to_owned)
                .or_else(|| self.looked.as_ref().and_then(|looked| looked.as_ref().err().cloned())),
            Part::GitHub => name_problem(&own).map(str::to_owned),
        });
        let why = why.flatten();
        let to = (wanted && why.is_none()).then_some(own);
        Says { now: now.to_owned(), to, why }
    }

    /// What restarts and what ends, once that is known and the folder gets another name.
    fn costs(&self, name: &str) -> Vec<Row> {
        let Some(Ok((found, costs))) = &self.looked else { return Vec::new() };
        if self.says(Part::Folder, name).to.is_none() {
            return Vec::new();
        }
        let mut rows = rows(found, &Wish::default(), costs);
        rows.retain(|row| row.label != FOLDER);
        rows
    }

    /// Looks at the folder for the name as it is typed now, once that stands `still`.
    fn look_after(&mut self, still: Duration, cx: &mut Context<Self>) {
        let name = self.own_name(Part::Folder, &self.name(cx));
        let wanted = self.wants.contains(&Part::Folder)
            && name != last_name(&self.at)
            && folder_name_problem(&name).is_none();
        if !wanted {
            (self.look, self.looked) = (Task::ready(()), None);
            return;
        }
        // The name before this one could not be had.
        self.looked.take_if(|looked| looked.is_err());
        let wish = Wish { folder: self.at.clone(), name, ..Wish::default() };
        let workspace = self.workspace.clone();
        self.look = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(still).await;
            let Ok(look) = workspace.update(cx, |ws, cx| ws.look_and_count(wish, cx)) else {
                return;
            };
            let looked = look.await;
            let _ = this.update(cx, |form, cx| {
                form.looked = Some(looked);
                cx.notify();
            });
        });
    }

    fn toggle(&mut self, part: Part, window: &mut Window, cx: &mut Context<Self>) {
        // The name is typed on after a click, and Enter renames.
        if !window.last_input_was_keyboard() {
            let field = self.field.focus_handle(cx);
            window.focus(&field, cx);
        }
        match self.wants.iter().position(|it| *it == part) {
            Some(at) => drop(self.wants.remove(at)),
            None => self.wants.push(part),
        }
        if part == Part::Folder {
            self.looked = None;
            self.look_after(Duration::ZERO, cx);
        }
        cx.notify();
    }

    /// "Rename": what is ticked and can be, and the project's own name.
    fn submit(&mut self, card: CardHandle, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name(cx);
        let folder = self.says(Part::Folder, &name).to;
        let there = self.says(Part::GitHub, &name).to;
        let looked = self.looked.as_ref().and_then(|looked| looked.as_ref().ok());
        let agreed = looked.map(|(found, costs)| Agreed::to(&found.moves, *costs));
        let repository = self.repository.clone().zip(there.clone());
        let wish = Wish {
            folder: self.at.clone(),
            name: folder.clone().unwrap_or_else(|| name.clone()),
            called: Some((self.id.clone(), name.clone())),
            there: repository.map(|(repository, name)| There { repository, name, done: false }),
            card: Some(card.clone()),
            ..Wish::default()
        };
        let id = self.id.clone();
        let _ = self.workspace.update(cx, |ws, cx| {
            if folder.is_some() {
                card.working("Checking\u{2026}", cx);
                ws.rename_folder(wish, agreed, window, cx);
            } else if there.is_some() {
                ws.rename_repository(wish, window, cx);
            } else {
                card.close(window, cx);
                ws.rename_project(&id, &name, window, cx);
            }
        });
    }

    /// How tall the ticks are, with `rows` below them.
    fn tall(&self, rows: &[Row]) -> f32 {
        let ticks = self.parts().len() as f32;
        if ticks == 0.0 {
            return 0.0;
        }
        let ticks = ticks * TICK + (ticks - 1.0) * tokens::SPACE_XS + tokens::SPACE_LG - CLOSER;
        let lines = rows.len() as f32;
        let line = tokens::UI_FONT_SM * LINE;
        let rows = match rows.is_empty() {
            true => 0.0,
            false => lines * line + (lines - 1.0) * tokens::SPACE_XS + tokens::SPACE_LG,
        };
        ticks + rows
    }

    fn draw_tick(&self, part: Part, name: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = *chrome(cx);
        let (id, title, more) = match part {
            Part::Folder => ("rename-folder-too", "The folder too", FOLDER_TOO),
            Part::GitHub => ("rename-github-too", "On GitHub too", GITHUB_TOO),
        };
        let says = self.says(part, name);
        let on = self.wants.contains(&part) && says.why.is_none();
        let place = |name: &str| match part {
            Part::Folder => {
                let new = Moves::rename(&self.at, name, false, WINDOWS);
                shown_folder(&new.now(&self.at))
            }
            Part::GitHub => {
                let own = self.repository.as_ref().map(|it| it.called(name).arg());
                visible_name(&own.unwrap_or_default())
            }
        };
        let was = place(&says.now);
        let (text, tip, color) = match (&says.why, &says.to) {
            (Some(why), _) => (why.clone(), was, t.danger),
            (None, Some(to)) => (visible_name(to), format!("{}\nWas {was}", place(to)), t.text),
            (None, None) => (visible_name(&says.now), was, t.text_dim),
        };
        let tick = Checkbox::new(id, on)
            .title(title)
            .dense()
            .on_toggle(cx.listener(move |form, _, window, cx| form.toggle(part, window, cx)));
        let text = cut_text((id, 1usize), text).text_color(hsla(color));
        div()
            .debug_selector(move || id.into())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_LG))
            .h(px(TICK))
            .child(div().flex_none().child(Tip::new((id, 3usize), more, tick)))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .justify_end()
                    .min_w(px(0.0))
                    .text_size(px(tokens::UI_FONT_SM))
                    .child(Tip::new((id, 2usize), tip, text).min_w(px(0.0))),
            )
            .into_any_element()
    }
}

impl Render for Form {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.name(cx);
        let costs = self.costs(&name);
        let now = mono_ms();
        self.height.retarget(self.tall(&costs), now, motion::ms(cx, tokens::FADE_MS));
        let moving = self.height.moving(now);
        if moving {
            window.request_animation_frame();
        }
        let ticks = self.parts().into_iter().map(|part| {
            let tick = div().child(self.draw_tick(part, &name, cx));
            motion::fade_in(tick, ("rename-part", part as usize), cx)
        });
        let ticks: Vec<_> = ticks.collect();
        let rows = (!costs.is_empty()).then(|| {
            let rows = draw_rows(&costs, tokens::UI_FONT_SM, cx).mb(px(tokens::SPACE_LG));
            motion::fade_in(rows.debug_selector(|| "rename-costs".into()), "rename-costs", cx)
        });
        let below = div()
            .flex()
            .flex_col()
            .line_height(relative(LINE))
            // What it has room for on its way; the ring of a focused tick is not cut for that.
            .when(moving, |d| {
                d.h(px(self.height.value(now) + RING)).overflow_hidden().m(px(-RING)).p(px(RING))
            })
            .when(!ticks.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_none()
                        .flex_col()
                        .gap(px(tokens::SPACE_XS))
                        .mt(px(-CLOSER))
                        .mb(px(tokens::SPACE_LG))
                        .children(ticks),
                )
            })
            .children(rows);
        div().flex().flex_col().child(one_field(&self.field)).child(below)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Press {
    Cancel,
    Rename,
}

impl Workspace {
    /// Asks for a new name of project `id`, and what else is to have it: its saved tabs keep theirs.
    pub(in crate::workspace) fn ask_rename_project(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project_of_entry(id).cloned() else { return };
        let at = self.projects.built.iter().position(|it| it.id == project.id);
        let trouble = at.and_then(|at| self.trouble((at, 0)));
        let may = (trouble.is_none(), self.is_repo_in_reach(&project));
        let this = cx.weak_entity();
        let form = cx.new(|cx| Form::new(this, &project, may, cx));
        let field = form.read(cx).field.clone();
        let mut rename = Choice::new("Rename", ChoiceKind::Primary, Press::Rename);
        let check = name_check("project", &project.id, cx);
        let typed = field.clone();
        rename.validate = Some(Rc::new(move |window: &mut Window, cx: &mut App| {
            let text = typed.read(cx).text(cx);
            let wrong = check(text.trim()).err();
            wrong.map(|why| typed.update(cx, |field, cx| field.refuse(why, window, cx))).is_none()
        }));
        let cancel = Choice::new("Cancel", ChoiceKind::Normal, Press::Cancel);
        let mut opts = DialogOptions::new("Rename project", vec![cancel, rename]);
        opts.content = Some(form.clone().into());
        opts.focus_view = Some(field.focus_handle(cx));
        opts.field = Some(field);
        opts.close_button = true;
        let work = move |_: Press, card: CardHandle, window: &mut Window, cx: &mut App| {
            form.update(cx, |form, cx| form.submit(card, window, cx));
        };
        open_work(window, cx, opts, work, |_, _| {});
    }

    /// What a look at the folder of `wish` finds, and what restarts or ends in it now.
    fn look_and_count(
        &self,
        wish: Wish,
        cx: &mut Context<Self>,
    ) -> Task<Result<(Found, Costs), String>> {
        let (look, git) = (self.look_for(wish, cx), service(cx));
        let found = cx.background_spawn(async move { look.run(&git) });
        cx.spawn(async move |this, cx| {
            let found = found.await?;
            let count = |ws: &mut Self, cx: &mut Context<Self>| {
                ws.costs_of(&ws.panes_under(&found.moves), cx)
            };
            let costs = this.update(cx, count).map_err(|e| e.to_string())?;
            Ok((found, costs))
        })
    }
}

#[cfg(test)]
mod tests;
