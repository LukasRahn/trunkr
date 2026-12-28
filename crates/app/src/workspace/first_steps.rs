//! The introduction: a page over the whole body that comes up at the first start on a new computer.
//! On its left one question at a time, on its right a small Trunkr window that wears every answer at
//! once and lights up what the question is about ([`preview`]). Its steps, and how far this device
//! got, are `trunkr_core::first_steps`.
//!
//! It has no settings of its own: a step shows Settings' own rows, which save as they are changed.
//! Any step can be passed over, and whatever leads away from the page (a tab, Home) ends it. After the
//! last step comes the tour ([`super::tour`]). The account menu, Ctrl+K and Settings open it again.

use gpui::{
    AnyElement, App, Context, Div, Entity, FocusHandle, Focusable, FontWeight, ScrollHandle,
    SharedString, Stateful, Subscription, WeakEntity, Window, actions, div, prelude::*, px,
};
use serde_json::{Value, json};
use trunkr_account::AuthStatus;
use trunkr_account::copy::{Mode, SyncShown};
use trunkr_core::agents::{AGENTS, AgentDef, install_page};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::first_steps::{self, DONE, KEY, Step};
use trunkr_core::flags::Flags;
use trunkr_core::theme_file::Palette;
use trunkr_ui::{
    Button, ButtonVariant, Pressed, ScrollArea, Size, chrome, cut_text, hsla, pressable,
    tabbing_in, ui_font,
};

use super::messages::Message;
use super::settings::{self, ThemePick, card, heading, note_row, row_box};
use super::{AddProject, AddServerProject, CloneRepository, Workspace};
use crate::agents::Agents;
use crate::config::{self, AppConfig};
use crate::icons::{self, icon};
use preview::Part;

mod preview;

actions!(workspace, [ShowFirstSteps]);

/// The question's column, the small window beside it, and the gap between them.
const ASKS: f32 = 480.0;
const SHOWS: f32 = 440.0;
const GAP: f32 = 56.0;
/// Without room for both, the question stands alone.
const BOTH: f32 = 1000.0;
/// The most themes in a row.
const TILES: usize = 4;
/// The height of a row that is one of several to pick from, and the room of a mode's name.
const CHOICE_H: f32 = 38.0;
const MODE_W: f32 = 140.0;

/// What an account is for: a mark, its name and a line.
const GAINS: [(&[u8], &str, &str); 3] = [
    (
        icons::DEVICES,
        "We sync your setup for you",
        "Settings, projects, servers and Claude logins, on every computer.",
    ),
    (icons::LOCK, "Only you can read it", "Encrypted here, with a passphrase we never see."),
    (icons::FOLDER, "Your files stay where they are", "Code and terminals are not part of it."),
];
/// A theme's tile: the width it does not go under, and its picture's height.
const TILE_W: f32 = 104.0;
const TILE_H: f32 = 58.0;

/// What Basics explains: the part it lights up, its name and a line.
const BASICS: [(Part, &str, &str); 3] = [
    (Part::Project, "A project is a folder", "Yours, on this computer or a server."),
    (
        Part::Branch,
        "A worktree is a second copy",
        "On a branch of its own, so each agent has its own files.",
    ),
    (Part::Pane, "A pane is what runs", "Agents, terminals and pages, side by side."),
];

pub(super) struct FirstSteps {
    workspace: WeakEntity<Workspace>,
    step: Step,
    /// It came up by itself: how far the user got is kept until they are through.
    kept: bool,
    focus: FocusHandle,
    /// The main button, which has the keyboard as a step comes up: Enter goes on.
    main: FocusHandle,
    scroll: ScrollHandle,
    /// Which of [`BASICS`] is lit.
    basic: usize,
    /// When "Check again" was pressed (`trunkr_ui::mono_ms`).
    asked_at: u64,
    /// How many clones ran already as Project came up.
    clones: usize,
    /// What it draws changed elsewhere: the agents found, a setting.
    _changed: [Subscription; 2],
}

impl Focusable for FirstSteps {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.main.clone()
    }
}

/// `ui.firstSteps` set and saved at once.
fn keep(at: &'static str, cx: &mut App) {
    config::update(cx, |c| {
        let mut next = c.clone();
        let ui = next.entry("ui").or_insert_with(|| json!({}));
        if let Some(ui) = ui.as_object_mut() {
            ui.insert(KEY.to_owned(), at.into());
        }
        next
    });
}

impl Workspace {
    /// A start on a new computer, or on one the introduction was left open on: it comes up.
    pub(super) fn begin_first_steps(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ui = cx.try_global::<AppConfig>().and_then(|c| c.0.config.get("ui"));
        let fresh = super::onboarding::fresh_install(cx);
        if let Some(step) = first_steps::at_launch(ui.unwrap_or(&Value::Null), fresh) {
            self.open_first_steps(step, true, window, cx);
        }
    }

    /// The introduction again, from its first step.
    pub(super) fn show_first_steps(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.first_steps.clone().filter(|_| self.on_first_steps()) {
            Some(view) => view.update(cx, |view, cx| view.go(Step::Look, window, cx)),
            None => self.open_first_steps(Step::Look, false, window, cx),
        }
    }

    fn open_first_steps(
        &mut self,
        step: Step,
        kept: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_page();
        self.end_tour(window, cx);
        let workspace = cx.weak_entity();
        let view = cx.new(|cx| FirstSteps {
            workspace,
            step,
            kept,
            focus: cx.focus_handle(),
            main: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
            basic: 0,
            asked_at: 0,
            clones: 0,
            _changed: [
                cx.observe_global::<Agents>(|_, cx| cx.notify()),
                cx.observe_global::<AppConfig>(|_, cx| cx.notify()),
            ],
        });
        self.page = Some(view.clone().into());
        self.first_steps = Some(view.clone());
        // It reads the workspace, which is being updated now.
        window.defer(cx, move |window, cx| {
            view.update(cx, |view, cx| view.go(step, window, cx));
        });
        cx.notify();
    }

    /// Whether the introduction is the page that shows.
    pub(super) fn on_first_steps(&self) -> bool {
        let id = self.first_steps.as_ref().map(Entity::entity_id);
        id.is_some() && self.page.as_ref().map(gpui::AnyView::entity_id) == id
    }

    /// Whether the cat sits on the small window now, so that there is one of her.
    pub(super) fn cat_on_first_steps(&self, window: &Window) -> bool {
        self.on_first_steps() && shows_window(window)
    }

    /// Asked with every frame: once something else shows in its place, the introduction is over. From
    /// its last step the tour follows, unless the user went to another page than Home. A clone that began there shows its progress in the sidebar, so
    /// that ends it too.
    pub(super) fn follow_first_steps(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = &self.first_steps else { return };
        let FirstSteps { step, kept, clones, .. } = *view.read(cx);
        let last = step == Step::Project;
        if self.on_first_steps() {
            if last && self.clones_running() > clones {
                cx.defer_in(window, |ws, window, cx| {
                    if ws.on_first_steps() {
                        ws.end_first_steps(window, cx);
                    }
                });
            }
            return;
        }
        self.first_steps = None;
        cx.defer_in(window, move |ws, window, cx| {
            if kept {
                keep(DONE, cx);
            }
            if last && (ws.page.is_none() || ws.on_home()) {
                ws.tour_here(window, cx);
            }
        });
    }

    fn clones_running(&self) -> usize {
        self.projects.pending.iter().filter(|p| p.failed.is_none()).count()
    }

    /// Off the page: to what is open, else Home.
    fn end_first_steps(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.count() > 0 || self.on_empty_place() {
            self.resume(window, cx);
        } else {
            self.show_home(window, cx);
        }
    }

    fn skip_first_steps(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_first_steps(window, cx);
        self.say(Message::news("First steps", "Later in the account menu"), cx);
    }
}

impl FirstSteps {
    fn go(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        self.step = step;
        if self.kept {
            keep(step.id(), cx);
        }
        match step {
            Step::Agent => crate::agents::look_if_old(cx),
            Step::Project => {
                let clones = self.workspace.read_with(cx, |ws, _| ws.clones_running());
                self.clones = clones.unwrap_or_default();
            }
            _ => {}
        }
        self.scroll.set_offset(gpui::Point::default());
        window.focus(&self.main, cx);
        cx.notify();
    }

    /// `run` in the workspace, once this view's own update is over.
    fn in_window(
        &self,
        run: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) {
        let ws = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            let _ = ws.update(cx, |ws, cx| run(ws, window, cx));
        });
    }

    fn on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.step.next() {
            Some(next) => self.go(next, window, cx),
            None => self.in_window(Workspace::end_first_steps, window, cx),
        }
    }

    // ---- The frame around a step ----------------------------------------------------------------

    /// How far it is: a bar for each step, which a click goes to.
    fn progress(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let bars = Step::ALL.map(|step| {
            let id = ("first-step", step.index());
            let past = step.index() <= self.step.index();
            let colour = if past { t.accent } else { t.bg_active };
            let bar = div()
                .id(id)
                .debug_selector(move || format!("first-step-{}", step.id()))
                .w(px(32.0))
                .py(px(8.0))
                .child(div().h(px(4.0)).rounded_full().bg(hsla(colour)));
            pressable(
                id,
                bar,
                tokens::RADIUS_XS,
                cx.listener(move |this, _: &Pressed, window, cx| this.go(step, window, cx)),
            )
        });
        div().flex().flex_none().gap(px(6.0)).children(bars)
    }

    /// Skip, Back and the main button; on the first step the way in for whoever has an account, as
    /// that brings the rest along.
    fn foot(&self, cx: &mut Context<Self>) -> Div {
        let step = self.step;
        let quiet = |id: &'static str, label: &'static str| {
            Button::new(id, label).variant(ButtonVariant::Ghost)
        };
        let back = step.back().map(|back| {
            quiet("first-steps-back", "Back")
                .on_press(cx.listener(move |this, _, window, cx| this.go(back, window, cx)))
        });
        let skip = step.next().map(|_| {
            quiet("first-steps-skip", "Skip the rest").on_press(cx.listener(
                |this, _, window, cx| this.in_window(Workspace::skip_first_steps, window, cx),
            ))
        });
        let known = (step == Step::Look && !signed_in(cx)).then(|| {
            Button::new("first-steps-known", "I have an account")
                .variant(ButtonVariant::Link)
                .on_press(|_, window, cx| crate::account_card::open(Mode::Login, window, cx))
        });
        let main = match step {
            Step::Account if !signed_in(cx) => "Not now",
            Step::Project if self.project(cx).is_some() => "Done",
            Step::Project => "Later",
            _ => "Continue",
        };
        let main = Button::new("first-steps-main", main)
            .variant(ButtonVariant::Primary)
            .focus_handle(&self.main)
            .on_press(cx.listener(|this, _, window, cx| this.on(window, cx)));
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .pt(px(tokens::SPACE_LG))
            // As wide as what is over it, which leaves the scrollbar its room.
            .pr(px(trunkr_ui::GUTTER))
            .children(known)
            .child(div().flex_1())
            .children(skip)
            .children(back)
            .child(main)
    }

    fn body(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        match self.step {
            Step::Look => self.look(t, cx),
            Step::Basics => self.basics(t, cx),
            Step::Agent => self.agent(t, cx),
            Step::Away => self.away(t, cx),
            Step::Account => account(t, cx),
            Step::Project => self.ways(t, cx),
        }
    }

    /// What the small window lights up.
    fn lit(&self) -> Option<Part> {
        match self.step {
            Step::Look => None,
            Step::Basics => Some(BASICS[self.basic].0),
            Step::Agent => Some(Part::Pane),
            Step::Away => Some(Part::Bell),
            Step::Account => Some(Part::Account),
            Step::Project => Some(Part::Project),
        }
    }

    // ---- The steps ------------------------------------------------------------------------------

    /// Every theme as a small window in its colours, and what else the window looks like.
    fn look(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let (themes, now) = settings::theme_rows(cx);
        let mut tiles = div().flex().flex_wrap().gap(px(tokens::SPACE_MD));
        for (i, (name, pick)) in themes.iter().enumerate() {
            let Some(palette) = settings::colours(pick, cx) else { continue };
            let name = settings::short(name, settings::group_of(pick, cx));
            tiles = tiles.child(self.tile(i, name, pick.clone(), &palette, i == now, t));
        }
        // The last row's tiles are as wide as the others'.
        tiles = tiles.children(
            (1..TILES)
                .map(|_| div().flex_1().min_w(px(TILE_W)).max_w(px(TILE_W * 1.4)).px(px(4.0))),
        );
        let mut rows = vec![settings::font_row(t, cx)];
        let cat = Flags::this_build().title_bar_cat;
        if cat {
            rows.push(settings::cat_row(cx));
        }
        let more = if cat { "Text and cat" } else { "Text" };
        div().child(tiles).child(heading(more, false, t)).child(card(rows, t))
    }

    fn tile(
        &self,
        i: usize,
        name: SharedString,
        pick: ThemePick,
        palette: &Palette,
        on: bool,
        t: &ChromeTheme,
    ) -> impl IntoElement + use<> {
        let workspace = self.workspace.clone();
        let line = if on { t.ring() } else { t.border };
        let tile = div()
            .id(("first-steps-theme", i))
            .debug_selector(move || format!("first-steps-theme-{i}"))
            .flex_1()
            .min_w(px(TILE_W))
            .max_w(px(TILE_W * 1.4))
            .p(px(4.0))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
            .child(
                div()
                    .relative()
                    .h(px(TILE_H))
                    .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
                    .overflow_hidden()
                    .border_2()
                    .border_color(hsla(line))
                    .child(little_window(palette))
                    .children(on.then(|| {
                        let ink = hsla(palette.chrome.text);
                        let check = icon(icons::CHECK, 14.0).text_color(ink);
                        div().absolute().right(px(6.0)).bottom(px(5.0)).child(check)
                    })),
            )
            .child(
                div()
                    .mt(px(6.0))
                    .px(px(2.0))
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(if on { t.text } else { t.text_dim }))
                    .child(cut_text(("first-steps-theme-name", i), name)),
            );
        pressable(("first-steps-theme", i), tile, tokens::RADIUS_MD, move |_, _, cx| {
            settings::use_theme(pick.clone(), &workspace, cx)
        })
    }

    /// What there is, in three lines: the one that is pressed lights up in the small window.
    fn basics(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let rows = BASICS.iter().enumerate().map(|(i, (_, name, line))| {
            let on = i == self.basic;
            let row = row_box()
                .id(("first-steps-basic", i))
                .debug_selector(move || format!("first-steps-basic-{i}"))
                .when(on, |d| d.bg(hsla(t.bg_active)))
                .when(!on, |d| d.hover(|s| s.bg(hsla(t.hover_on(t.bg_elev)))))
                .child(two_lines(name, line, t));
            let light = cx.listener(move |this, _: &Pressed, _, cx| {
                this.basic = i;
                cx.notify();
            });
            pressable(("first-steps-basic", i), row, tokens::RADIUS_MD, light).into_any_element()
        });
        div().child(card(rows.collect(), t))
    }

    /// What tells the user of an agent that waits, and what goes on once the window is closed.
    fn away(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let alerts = card(settings::alert_rows(&self.workspace, cx), t);
        let keeps = settings::keeps_terminals(cx).then(|| {
            div()
                .child(heading("When you close the window", false, t))
                .child(card(vec![settings::keep_row(t, cx)], t))
        });
        div().child(alerts).children(keeps)
    }

    /// The agents found here, of which one is the default, and those that can be got.
    fn agent(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let looked_at = cx.try_global::<Agents>().and_then(|agents| agents.looked_at);
        let looks = looked_at.is_none_or(|at| at < self.asked_at);
        let found: Vec<&'static AgentDef> =
            crate::agents::found(cx).iter().map(|(def, _)| *def).collect();
        let default = crate::agents::default_agent(cx).map(|def| def.id);
        let freedom = crate::agents::found(cx).iter().find(|(def, _)| default == Some(def.id));
        // How much it may do without asking, as its own settings have it.
        let freedom = freedom.map(|(def, command)| {
            let modes = settings::freedoms(def, cx).into_iter();
            modes.map(|mode| freedom_row(def, command, mode, t)).collect::<Vec<_>>()
        });
        let freedom = freedom.filter(|rows| !rows.is_empty());
        let mut rows: Vec<AnyElement> =
            found.iter().map(|def| agent_row(def, default == Some(def.id), t)).collect();
        if found.is_empty() {
            let none = if looked_at.is_none() {
                "Looking for agents\u{2026}"
            } else {
                "None found here. Trunkr is a terminal without one too."
            };
            rows.push(note_row(none, t));
        }
        let missing: Vec<AnyElement> = AGENTS
            .iter()
            .filter(|def| found.iter().all(|here| here.id != def.id))
            .filter_map(|def| Some((def, install_page(def.id)?)))
            .map(|(def, page)| {
                let name = div().flex_1().text_color(hsla(t.text_dim)).child(def.name);
                row_box()
                    .gap(px(tokens::SPACE_MD))
                    .text_size(px(tokens::UI_FONT_MD))
                    .child(icons::agent_mark(def.id, tokens::ICON, t.text_dim))
                    .child(name)
                    .child(settings::install_link(def, page, t))
                    .into_any_element()
            })
            .collect();
        let again = Button::new("first-steps-look", "Check again")
            .size(Size::Compact)
            .busy(looks)
            .disabled(looks)
            .on_press(cx.listener(|this, _, _, cx| {
                this.asked_at = trunkr_ui::mono_ms();
                crate::agents::look(cx);
                cx.notify();
            }));
        let get = div()
            .flex()
            .items_end()
            .justify_between()
            .child(heading("Not installed", false, t))
            .child(div().pb(px(tokens::SPACE_SM)).child(again));
        div()
            .child(card(rows, t))
            .children(freedom.map(|rows| {
                let title = heading("What it may do without asking", false, t);
                div().child(title).child(card(rows, t))
            }))
            .when(!missing.is_empty(), |d| d.child(get).child(card(missing, t)))
    }

    /// What the user's last project is called, once there is one.
    fn project(&self, cx: &App) -> Option<String> {
        self.workspace.upgrade()?.read(cx).projects.built.last().map(|p| p.name.clone())
    }

    /// The ways to a first project.
    fn ways(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let way = |id: &'static str,
                   glyph,
                   name: &'static str,
                   line,
                   action: fn() -> Box<dyn gpui::Action>| {
            let row = row_box()
                .id(id)
                .debug_selector(move || id.into())
                .hover(|s| s.bg(hsla(t.hover_on(t.bg_elev))))
                .child(icon(glyph, 18.0).text_color(hsla(t.text_dim)))
                .child(two_lines(name, line, t))
                .child(icon(icons::RIGHT, tokens::ICON).text_color(hsla(t.text_faint)));
            pressable(id, row, tokens::RADIUS_MD, move |_, window, cx| {
                window.dispatch_action(action(), cx)
            })
            .into_any_element()
        };
        let here = concat!("A folder on ", trunkr_core::here!());
        let rows = vec![
            way("first-steps-folder", icons::FOLDER, "Add a folder", here, || Box::new(AddProject)),
            way(
                "first-steps-clone",
                icons::BRANCH,
                "Clone a repository",
                "From an address",
                || Box::new(CloneRepository),
            ),
            way("first-steps-server", icons::SERVER, "Folder on a server", "Over SSH", || {
                Box::new(AddServerProject)
            }),
        ];
        let there = self.project(cx).is_some().then(|| {
            div()
                .mt(px(tokens::SPACE_LG))
                .text_size(px(tokens::UI_FONT_MD))
                .text_color(hsla(t.text_dim))
                .child("You have projects here already.")
        });
        div().child(card(rows, t)).children(there)
    }
}

impl Render for FirstSteps {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let step = self.step;
        let title = div()
            .child(
                div()
                    .text_size(px(tokens::UI_FONT_LG * 1.8))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(step.title()),
            )
            .child(
                div()
                    .mt(px(tokens::SPACE_XS))
                    .mb(px(tokens::SPACE_XL))
                    .text_size(px(tokens::UI_FONT_MD))
                    .text_color(hsla(t.text_dim))
                    .child(step.line()),
            );
        // Each step fades in as it comes up.
        let body = div().pb(px(tokens::SPACE_LG)).child(title).child(self.body(&t, cx));
        let body = trunkr_ui::motion::fade_in(body, ("first-steps-body", step.index()), cx);
        let body = ScrollArea::new("first-steps-scroll", &self.scroll).stable_gutter().child(body);
        let asks = div()
            .flex_1()
            .min_w(px(0.0))
            .max_w(px(ASKS))
            .flex()
            .flex_col()
            .child(self.progress(&t, cx))
            .child(div().flex_1().min_h(px(0.0)).mt(px(tokens::SPACE_LG)).child(body))
            .child(self.foot(cx));
        let shows = shows_window(window).then(|| {
            let small = preview::window(self.lit(), self.project(cx), &t, cx);
            div().flex_none().w(px(SHOWS)).flex().flex_col().justify_center().child(small)
        });
        tabbing_in(div(), "FirstSteps", &self.focus)
            .track_focus(&self.focus)
            .debug_selector(|| "first-steps".into())
            // A press leaves the keyboard where it is: Enter still goes on.
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .size_full()
            .flex()
            .justify_center()
            .gap(px(GAP))
            .px(px(tokens::SPACE_XL))
            .pt(px(tokens::SPACE_XL * 1.5))
            .pb(px(tokens::SPACE_XL))
            .bg(hsla(t.ground))
            .font_family(ui_font())
            .text_color(hsla(t.text))
            .child(asks)
            .children(shows)
    }
}

/// Whether the small window is beside the question.
fn shows_window(window: &Window) -> bool {
    f32::from(window.viewport_size().width) >= BOTH
}

/// A row's name and the line under it.
fn two_lines(name: &'static str, line: &'static str, t: &ChromeTheme) -> Div {
    div()
        .flex_1()
        .min_w(px(0.0))
        .child(div().text_size(px(tokens::UI_FONT_MD)).child(name))
        .child(div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_dim)).child(line))
}

fn signed_in(cx: &App) -> bool {
    crate::account::state(cx).status != AuthStatus::LoggedOut
}

/// What an account is for, and the ways in, or who is signed in and what their sync needs.
fn account(t: &ChromeTheme, cx: &App) -> Div {
    let gains = GAINS.map(|(glyph, name, line)| {
        let mark = icon(glyph, 20.0).text_color(hsla(t.text_dim));
        row_box().child(mark).child(two_lines(name, line, t)).into_any_element()
    });
    let gains = card(gains.into(), t);
    let account = div().mt(px(tokens::SPACE_SM)).child(account_row(t, cx));
    div().child(gains).child(account)
}

fn account_row(t: &ChromeTheme, cx: &App) -> Div {
    let says = |text: SharedString, t: &ChromeTheme| {
        div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_dim)).child(text)
    };
    if !signed_in(cx) {
        let open = |mode| {
            move |_: &Pressed, window: &mut Window, cx: &mut App| {
                crate::account_card::open(mode, window, cx)
            }
        };
        let create =
            Button::new("first-steps-register", "Create account").on_press(open(Mode::Register));
        let sign_in = Button::new("first-steps-sign-in", "Sign in").on_press(open(Mode::Login));
        let row = row_box().child(icon(icons::PERSON, 20.0).text_color(hsla(t.text_dim)));
        let row = row
            .child(div().flex_1().child("Trunkr account"))
            .child(create)
            .child(sign_in)
            .text_size(px(tokens::UI_FONT_MD));
        return card(vec![row.into_any_element()], t);
    }
    let m = crate::account::button_model(cx);
    let avatar = crate::account::avatar(m.initial, None, 32.0, tokens::UI_FONT_MD, t);
    let who = div()
        .flex_1()
        .min_w(px(0.0))
        .child(cut_text("first-steps-who", m.name).text_size(px(tokens::UI_FONT_MD)))
        .child(says(m.sub.into(), t));
    let sync = match crate::sync::shown(cx) {
        Some(SyncShown::Locked) => Some(
            Button::new("first-steps-unlock", "Unlock sync\u{2026}")
                .on_press(|_, window, cx| crate::sync_dialogs::unlock(window, cx)),
        ),
        None if crate::sync::state(cx).is_some() => Some(
            // Whether the account has a vault already only the Sync page can find out.
            Button::new("first-steps-sync", "Sync settings").on_press(|_, window, cx| {
                window.dispatch_action(Box::new(settings::OpenSyncSettings), cx)
            }),
        ),
        _ => None,
    };
    let row = row_box().child(avatar).child(who).children(sync);
    card(vec![row.into_any_element()], t)
}

/// `palette` as a window with a sidebar and a terminal in it.
fn little_window(palette: &Palette) -> Div {
    let (c, term) = (&palette.chrome, &palette.terminal);
    let bar = |w: f32, colour: gpui::Hsla| {
        div().h(px(4.0)).w(px(w)).rounded(trunkr_ui::rpx(2.0)).bg(colour)
    };
    let ink = |colour: trunkr_core::palette::Rgb| hsla(Rgba::hex(colour.to_hex()));
    let side = div()
        .flex_none()
        .w(px(34.0))
        .p(px(6.0))
        .flex()
        .flex_col()
        .gap(px(5.0))
        .rounded(trunkr_ui::rpx(4.0))
        .bg(hsla(c.bg))
        .child(bar(20.0, hsla(c.text)))
        .child(bar(14.0, hsla(c.text_faint)))
        .child(bar(18.0, hsla(c.text_faint)));
    let pane = div()
        .flex_1()
        .p(px(7.0))
        .flex()
        .flex_col()
        .gap(px(5.0))
        .rounded(trunkr_ui::rpx(4.0))
        .bg(ink(term.background))
        .child(
            div()
                .flex()
                .gap(px(4.0))
                .child(bar(12.0, ink(term.ansi[2])))
                .child(bar(26.0, ink(term.foreground))),
        )
        .child(bar(38.0, ink(term.ansi[4])))
        .child(bar(24.0, ink(term.ansi[3])))
        .child(bar(32.0, ink(term.ansi[5])))
        .child(bar(6.0, hsla(c.accent)));
    div()
        .size_full()
        .flex()
        .gap(px(4.0))
        .p(px(5.0))
        // Inside the frame's corners, which cut nothing off.
        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM - 2.0))
        .bg(hsla(c.ground))
        .child(side)
        .child(pane)
}

/// A row of which one is picked, with its dot.
fn choice(id: &SharedString, on: bool, t: &ChromeTheme) -> Stateful<Div> {
    let selector = id.to_string();
    let dot = div()
        .flex_none()
        .size(px(16.0))
        .rounded_full()
        .border_1()
        .border_color(hsla(if on { t.accent } else { t.field_line() }))
        .flex()
        .items_center()
        .justify_center()
        .when(on, |d| d.child(div().size(px(8.0)).rounded_full().bg(hsla(t.accent))));
    row_box()
        .id(id.clone())
        .debug_selector(move || selector)
        .min_h(px(CHOICE_H))
        .py(px(tokens::SPACE_XS))
        .gap(px(tokens::SPACE_MD))
        .text_size(px(tokens::UI_FONT_MD))
        .hover(|s| s.bg(hsla(t.hover_on(t.bg_elev))))
        .child(dot)
}

/// A mode `def` can work in: a press picks it, one that asks for nothing any more after a question.
fn freedom_row(
    def: &'static AgentDef,
    command: &'static str,
    of: settings::Freedom,
    t: &ChromeTheme,
) -> AnyElement {
    let own = if of.mode.is_empty() { "default" } else { of.mode };
    let id = SharedString::from(format!("first-steps-mode-{own}"));
    let line = div()
        .flex_1()
        .min_w(px(0.0))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(if of.warns { t.warning } else { t.text_dim }))
        .child(cut_text(SharedString::from(format!("{id}-line")), of.line));
    let row =
        choice(&id, of.on, t).child(div().flex_none().w(px(MODE_W)).child(of.name)).child(line);
    pressable(id, row, tokens::RADIUS_MD, move |_, window, cx| {
        settings::choose_mode(def, command, of.mode, window, cx, |_| {})
    })
    .into_any_element()
}

/// An agent found here: a press makes it the one new panes start with.
fn agent_row(def: &'static AgentDef, on: bool, t: &ChromeTheme) -> AnyElement {
    let id = SharedString::from(format!("first-steps-agent-{}", def.id));
    let row = choice(&id, on, t)
        .child(icons::agent_mark(def.id, 18.0, icons::agent_colour(def.id, t)))
        .child(div().flex_1().child(def.name));
    pressable(id, row, tokens::RADIUS_MD, move |_, _, cx| {
        config::set_setting(cx, "defaultAgent", json!(def.id))
    })
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::super::areas::tests::draw;
    use super::super::onboarding::{bare_window, window_on};
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext, size};
    use trunkr_config::paths::CONFIG_FILE;
    use trunkr_config::repair::Platform;

    /// The app's own start on the data folder `dir`.
    fn start<'a>(
        dir: &std::path::Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        cx.update(trunkr_ui::init);
        let file = config::load_from(dir, Platform::current());
        let (view, cx) = window_on(file, true, cx);
        cx.simulate_resize(size(px(1200.0), px(860.0)));
        draw(cx);
        (view, cx)
    }

    fn step(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Step> {
        cx.update(|_, cx| {
            let ws = view.read(cx);
            ws.first_steps.as_ref().filter(|_| ws.on_first_steps()).map(|v| v.read(cx).step)
        })
    }

    fn tour_is_up(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| view.read(cx).tour_focus().is_some())
    }

    /// `ui.firstSteps` as the file on the disk has it.
    fn kept(dir: &std::path::Path) -> Value {
        let text = std::fs::read_to_string(dir.join(CONFIG_FILE)).unwrap_or_default();
        serde_json::from_str::<Value>(&text).unwrap_or_default()["ui"][KEY].clone()
    }

    fn press(at: &'static str, cx: &mut VisualTestContext) {
        let bounds = cx.debug_bounds(at).unwrap_or_else(|| panic!("{at} is not drawn"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        draw(cx);
        draw(cx);
    }

    /// WHEN the app starts on a new computer THEN the introduction is up, Enter goes from step to
    /// step, and past the last one the first tab and the tour come; it never comes by itself again.
    #[gpui::test]
    fn enter_leads_a_new_user_through_every_step(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = start(dir.path(), cx);
        for at in Step::ALL {
            assert_eq!(step(&view, cx), Some(at));
            assert_eq!(kept(dir.path()), at.id());
            assert!(cx.debug_bounds("area-left").is_none(), "the sidebar is beside it");
            cx.simulate_keystrokes("enter");
            draw(cx);
            draw(cx);
        }
        assert_eq!(step(&view, cx), None);
        assert_eq!(kept(dir.path()), DONE);
        assert!(cx.update(|_, cx| view.read(cx).page.is_none()));
        assert!(tour_is_up(&view, cx));
    }

    /// WHEN a computer has a config already, from before the introduction, THEN nothing comes up.
    #[gpui::test]
    fn an_update_brings_no_introduction(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), r#"{"ui": {"sidebarWidth": 300}}"#).unwrap();
        let (view, cx) = start(dir.path(), cx);
        assert_eq!(step(&view, cx), None);
        assert!(!tour_is_up(&view, cx));
        assert_eq!(kept(dir.path()), Value::Null);
    }

    /// WHEN the app was closed in the middle THEN the next start goes on there; WHEN the rest is
    /// skipped THEN it is over, without a tour, and a message says where it is.
    #[gpui::test]
    fn it_goes_on_where_it_was_left_and_can_be_skipped(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), r#"{"ui": {"firstSteps": "away"}}"#).unwrap();
        let (view, cx) = start(dir.path(), cx);
        assert_eq!(step(&view, cx), Some(Step::Away));
        press("button:first-steps-back", cx);
        assert_eq!(step(&view, cx), Some(Step::Agent));
        press("button:first-steps-skip", cx);
        assert_eq!(step(&view, cx), None);
        assert_eq!(kept(dir.path()), DONE);
        assert!(!tour_is_up(&view, cx));
        let said = cx.update(|_, cx| view.read(cx).messages());
        assert!(said.iter().any(|(title, _)| title == "First steps"), "{said:?}");
    }

    /// WHEN something else is opened in its place THEN the introduction counts as left; from the last
    /// step, where that is the first project, the tour follows.
    #[gpui::test]
    fn going_elsewhere_ends_it(cx: &mut TestAppContext) {
        let (view, cx) = bare_window(cx);
        for (at, tour) in [(Step::Look, false), (Step::Project, true)] {
            let open = |ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                ws.open_first_steps(at, true, window, cx)
            };
            cx.update(|window, cx| view.update(cx, |ws, cx| open(ws, window, cx)));
            draw(cx);
            assert_eq!(step(&view, cx), Some(at));
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.resume(window, cx)));
            draw(cx);
            draw(cx);
            assert_eq!((step(&view, cx), tour_is_up(&view, cx)), (None, tour));
            let kept = cx.update(|_, cx| cx.global::<AppConfig>().0.config["ui"][KEY].clone());
            assert_eq!(kept, DONE);
        }
    }

    /// WHEN another page is opened from the last step THEN it stays, without a tour over it.
    #[gpui::test]
    fn another_page_stays(cx: &mut TestAppContext) {
        let (view, cx) = bare_window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_first_steps(Step::Project, false, window, cx))
        });
        draw(cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_library(None, window, cx)));
        draw(cx);
        draw(cx);
        assert_eq!(step(&view, cx), None);
        assert!(!tour_is_up(&view, cx));
        assert!(cx.update(|_, cx| view.read(cx).on_library()));
    }

    /// WHEN it is opened again by hand THEN it starts at the first step and the next start of the app
    /// does not bring it back.
    #[gpui::test]
    fn opened_by_hand_it_is_not_kept(cx: &mut TestAppContext) {
        let (view, cx) = bare_window(cx);
        cx.dispatch_action(ShowFirstSteps);
        draw(cx);
        assert_eq!(step(&view, cx), Some(Step::Look));
        cx.simulate_keystrokes("enter");
        draw(cx);
        assert_eq!(step(&view, cx), Some(Step::Basics));
        let ui = cx.update(|_, cx| cx.global::<AppConfig>().0.config.get("ui").cloned());
        assert!(ui.is_none_or(|ui| ui.get(KEY).is_none()));
    }

    /// WHEN a theme or an agent is picked THEN it is Settings' own setting, saved and shown at once.
    #[gpui::test]
    fn a_pick_is_the_setting_itself(cx: &mut TestAppContext) {
        let find = |id| trunkr_core::agents::find(id).unwrap();
        let (view, cx) = bare_window(cx);
        cx.update(|_, cx| {
            let found = vec![(find("claude"), "claude"), (find("codex"), "codex")];
            cx.set_global(Agents { found, looked_at: Some(0) });
        });
        cx.simulate_resize(size(px(1200.0), px(860.0)));
        let open = |at, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.open_first_steps(at, false, window, cx))
            });
            draw(cx);
            draw(cx);
        };
        let set = |key: &str, cx: &mut VisualTestContext| {
            cx.update(|_, cx| config::setting_value(cx, key).cloned())
        };
        open(Step::Look, cx);
        let (themes, now) = cx.update(|_, cx| settings::theme_rows(cx));
        assert_eq!(now, 0);
        press("first-steps-theme-1", cx);
        let ThemePick::Builtin(second) = themes[1].1 else { panic!("no built-in theme") };
        assert_eq!(set("theme", cx), Some(json!(second.id())));
        assert_eq!(cx.update(|_, cx| *chrome(cx)), *second.chrome());
        open(Step::Agent, cx);
        press("first-steps-agent-codex", cx);
        assert_eq!(set("defaultAgent", cx), Some(json!("codex")));
        press("first-steps-agent-claude", cx);
        press("first-steps-mode-acceptEdits", cx);
        assert_eq!(set("agentModes", cx), Some(json!({"claude": "acceptEdits"})));
        // The one that asks for nothing any more only after a yes.
        let bypass = trunkr_core::permission_mode::BYPASS;
        for (key, kept) in [("escape", "acceptEdits"), ("enter", bypass)] {
            press("first-steps-mode-bypassPermissions", cx);
            assert_eq!(set("agentModes", cx), Some(json!({"claude": "acceptEdits"})));
            cx.simulate_keystrokes(key);
            draw(cx);
            assert_eq!(set("agentModes", cx), Some(json!({"claude": kept})));
        }
    }

    /// WHEN a line of the explanation is pressed THEN the small window lights up what it is about.
    #[gpui::test]
    fn the_small_window_lights_up_what_is_explained(cx: &mut TestAppContext) {
        let (view, cx) = bare_window(cx);
        cx.simulate_resize(size(px(1200.0), px(860.0)));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_first_steps(Step::Basics, false, window, cx))
        });
        draw(cx);
        let lit = |cx: &mut VisualTestContext| {
            draw(cx);
            ["Project", "Branch", "Pane"].map(|part| {
                let name: &str = format!("lit-{part}").leak();
                cx.debug_bounds(name).is_some()
            })
        };
        assert_eq!(lit(cx), [true, false, false]);
        press("first-steps-basic-1", cx);
        assert_eq!(lit(cx), [false, true, false]);
        press("first-steps-basic-2", cx);
        assert_eq!(lit(cx), [false, false, true]);
    }
}
