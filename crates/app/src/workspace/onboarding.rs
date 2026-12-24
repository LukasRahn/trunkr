//! Onboarding (Electron's `auth-screen.ts` welcome variant, `tour.ts`, `whats-new.ts` and the boot
//! path of `main.ts` and `app-shell.ts`), on `manifold_core::onboarding`'s decisions: the welcome
//! card once per device, the tour for a new user, "What's new" after an update. The flags live in
//! the config's `ui` (`welcomeSeen`, `tourDone`, `lastSeenVersion`), which the session autosave
//! keeps as it finds them.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use gpui::{
    AnimationExt, AnyElement, App, Bounds, Canvas, Context, Div, FocusHandle, FontWeight,
    KeyBinding, Pixels, ScrollHandle, Window, WindowControlArea, actions, canvas, div, prelude::*,
    px, relative,
};
use manifold_account::copy::Mode;
use manifold_config::store::Fallback;
use manifold_core::chrome::{ChromeTheme, Rgba, tokens};
use manifold_core::keybindings::ResolvedBindings;
use manifold_core::layout::Dir;
use manifold_core::onboarding::{
    CHANGELOG, NoteKind, Release, TourDemo, TourKeys, TourStep, TourTarget, UiFlags, WelcomeResult,
    shows_welcome_card, starts_tour, tour_steps_for, whats_new_on_launch,
};
use manifold_ui::mono_ms;
use manifold_ui::motion::{self, Curve, Side};
use manifold_ui::{
    Button, ButtonVariant, Choice, ChoiceKind, DialogOptions, IconButton, IconKind, ScrollArea,
    chrome, hsla, open_dialog, shadow, ui_font,
};
use serde_json::{Value, json};

use super::{NewTab, Workspace};
use crate::account_card::link;
use crate::config::{self, AppConfig};
use crate::icons;

// The Settings replays (Electron's "Replay tour" and "What's new", now in Updates & help).
actions!(workspace, [StartTour, ShowWhatsNew]);
actions!(tour, [TourNext, TourBack, TourEnd]);
// The boot's cards in a scripted run, which skips them otherwise (it does not own the session):
// `--data-dir <empty> --actions workspace::Onboard --keys enter`. Debug builds only.
#[cfg(debug_assertions)]
actions!(workspace, [Onboard]);

/// The running build, which "What's new" compares with `ui.lastSeenVersion`.
const VERSION: &str = env!("CARGO_PKG_VERSION");
const TOUR: &str = "Tour";
/// The tour card's width (`.tour-card`).
const CARD_W: f32 = 360.0;
/// Its height until it was drawn once.
const CARD_H: f32 = 220.0;
/// Room around a framed target (`pad` in `reposition`).
const PAD: f32 = 6.0;
/// The card's distance to the target and to the window's edge.
const MARGIN: f32 = 14.0;
/// The spotlight's move to its next place (`.tour-spot`).
const SPOT_MS: u64 = 220;

/// The tour's keys: Enter and → go on, ← back, Esc ends it. A focused button presses itself
/// instead, through its own binding.
pub fn bindings() -> Vec<KeyBinding> {
    let c = Some(TOUR);
    vec![
        KeyBinding::new("enter", TourNext, c),
        KeyBinding::new("right", TourNext, c),
        KeyBinding::new("left", TourBack, c),
        KeyBinding::new("escape", TourEnd, c),
    ]
}

/// What onboarding has up, and where the tour's targets were drawn.
pub(super) struct Onboarding {
    /// The welcome card, by the focus of its button.
    welcome: Option<FocusHandle>,
    tour: Option<Tour>,
    pub(super) spots: Spots,
}

/// Where each tour target was drawn last frame ([`probe`]).
#[derive(Default)]
pub(super) struct Spots {
    pub(super) sidebar: Rc<Cell<Bounds<Pixels>>>,
    pub(super) account: Rc<Cell<Bounds<Pixels>>>,
    /// The title bar's Memory & Files button.
    pub(super) panel: Rc<Cell<Bounds<Pixels>>>,
    /// The active pane's card.
    pub(super) pane: Rc<Cell<Bounds<Pixels>>>,
    /// Settings' categories, while the panel is open.
    pub(super) settings_nav: Rc<Cell<Bounds<Pixels>>>,
    card: Rc<Cell<Bounds<Pixels>>>,
    /// The spotlight's way from its last place to this one.
    hole: Cell<SpotMove>,
}

/// The hole moves and resizes to its next place (`.tour-spot`'s transition); `step` counts the
/// moves, so each new place starts its own.
#[derive(Clone, Copy, Default)]
struct SpotMove {
    from: Option<Area>,
    to: Option<Area>,
    step: usize,
    /// When it set out (`manifold_ui::mono_ms`).
    at: u64,
}

impl SpotMove {
    /// How far along its way it is at `now`, eased, for a way of `ms`.
    fn done(&self, now: u64, ms: u64) -> f32 {
        if ms == 0 {
            return 1.0;
        }
        Curve::EASE.at(now.saturating_sub(self.at) as f32 / ms as f32)
    }
}

struct Tour {
    steps: Vec<TourStep>,
    index: usize,
    /// Steps whose demo ran: Back and forward again must not split a second time.
    demos: HashSet<&'static str>,
    focus: FocusHandle,
}

impl Onboarding {
    pub(super) fn new() -> Self {
        Onboarding { welcome: None, tour: None, spots: Spots::default() }
    }

    /// The tour is up: a split it demonstrates offers no workspace (Electron's `tourActive`).
    pub(super) fn touring(&self) -> bool {
        self.tour.is_some()
    }

    /// The welcome card or the tour covers the window: no chord acts, the HUD stands down.
    pub(super) fn covers(&self) -> bool {
        self.welcome.is_some() || self.tour.is_some()
    }

    /// The welcome card is up: nothing is saved yet (Electron starts its session saving after the
    /// card), so a start that ends here stays a fresh install, tour and all.
    pub(super) fn welcoming(&self) -> bool {
        self.welcome.is_some()
    }

    /// Where the keys belong while the welcome card or the tour is up.
    pub(super) fn focus(&self) -> Option<&FocusHandle> {
        self.welcome.as_ref().or(self.tour.as_ref().map(|t| &t.focus))
    }
}

/// Records where its parent is drawn, for the tour's spotlight. The parent must be `relative`.
/// Pinned to the parent's corner: an absolute child without insets sits at its static position,
/// inside the parent's padding or below an in-flow sibling, and would report bounds shifted by it.
pub(super) fn probe(cell: &Rc<Cell<Bounds<Pixels>>>) -> Canvas<()> {
    let cell = cell.clone();
    canvas(move |b, _, _| cell.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full()
}

fn ui_flags(cx: &App) -> UiFlags {
    let ui = cx.try_global::<AppConfig>().and_then(|c| c.0.config.get("ui"));
    UiFlags::from_ui(ui.unwrap_or(&Value::Null))
}

/// This start created the config: no file was there.
fn fresh_install(cx: &App) -> bool {
    cx.try_global::<AppConfig>().is_some_and(|c| c.0.fallback == Fallback::Missing)
}

/// `ui.<key>` set and saved at once: when the card goes up, not when it closes, so a crash inside
/// it does not bring it back every start.
fn set_ui(cx: &mut App, key: &str, value: Value) {
    config::update(cx, |c| {
        let mut next = c.clone();
        let ui = next.entry("ui").or_insert_with(|| json!({}));
        if let Some(ui) = ui.as_object_mut() {
            ui.insert(key.to_owned(), value);
        }
        next
    });
}

/// The chords in force, for the tour's chips: the keys' own, Cmd as the pane modifier on macOS.
fn chords(cx: &App) -> ResolvedBindings {
    crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config))
}

impl Workspace {
    /// The boot's cards (Electron's `main.ts`): the welcome card on a device that never saw it,
    /// then the tour for a new user, then "What's new". The stored session is read off the UI
    /// thread, so it usually comes back after this: then it takes the card away
    /// (`signed_in_under_welcome`).
    pub(super) fn onboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let signed_in = crate::account::state(cx).status != manifold_account::AuthStatus::LoggedOut;
        if shows_welcome_card(signed_in, &ui_flags(cx)) {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            self.onboarding.welcome = Some(focus);
            cx.notify();
        } else {
            self.maybe_show_whats_new(window, cx);
        }
    }

    #[cfg(debug_assertions)]
    pub(super) fn onboard_action(
        &mut self,
        _: &Onboard,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.onboard(window, cx);
    }

    /// Past the welcome card, as `how` says: the card is seen, and a new user gets the tour.
    fn leave_welcome(&mut self, how: WelcomeResult, window: &mut Window, cx: &mut Context<Self>) {
        if self.onboarding.welcome.take().is_none() {
            return;
        }
        set_ui(cx, "welcomeSeen", Value::Bool(true));
        self.focus_after_overlay(window, cx);
        if starts_tour(how, fresh_install(cx), &ui_flags(cx)) {
            self.start_tour(false, window, cx);
        }
        self.maybe_show_whats_new(window, cx);
        self.welcome_premium(window, cx);
        cx.notify();
    }

    /// On every boot path (Electron's `maybeShowWhatsNew`): records the running version, and puts
    /// up what landed since this device last ran, unless the tour holds the screen.
    fn maybe_show_whats_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let flags = ui_flags(cx);
        let tour_up = self.onboarding.touring();
        let launch = whats_new_on_launch(CHANGELOG, VERSION, &flags, fresh_install(cx), tour_up);
        // A build without notes of its own (0.0.0 until the switch-over, #36) records nothing: the
        // first real release would then read it as the last version seen and show the whole history.
        if launch.record && CHANGELOG.iter().any(|r| r.version == VERSION) {
            set_ui(cx, "lastSeenVersion", VERSION.into());
        }
        show_whats_new(launch.show, flags.last_seen_version, window, cx);
    }

    /// The welcome card's "Sign in" and "Create account": the sign-in card over it, which takes
    /// the welcome along once it is through.
    fn welcome_sign_in(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        crate::account_card::open_then(mode, window, cx, move |how, window, cx| {
            let how = match how {
                Mode::Login => WelcomeResult::SignedIn,
                Mode::Register => WelcomeResult::Registered,
            };
            let _ = this.update(cx, |ws, cx| ws.leave_welcome(how, window, cx));
        });
    }

    /// Signed in with the welcome card up and no sign-in card of its own (the stored session came
    /// back): there is nothing to welcome to.
    pub(super) fn signed_in_under_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !crate::account_card::is_open(cx) {
            self.leave_welcome(WelcomeResult::SignedIn, window, cx);
        }
    }

    /// Settings' "What's new": every bundled release, no "Updated from".
    pub(super) fn show_whats_new_action(
        &mut self,
        _: &ShowWhatsNew,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        show_whats_new(CHANGELOG.iter().collect(), None, window, cx);
    }

    /// Settings' "Replay tour".
    pub(super) fn start_tour_action(
        &mut self,
        _: &StartTour,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_tour(true, window, cx);
    }

    /// The tour, once per device unless `force` (the replay). `tourDone` is set as it starts: a
    /// crash inside it stays quiet afterwards.
    fn start_tour(&mut self, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let done = ui_flags(cx).tour_done;
        if (done && !force) || self.onboarding.tour.is_some() {
            return;
        }
        if !done {
            set_ui(cx, "tourDone", Value::Bool(true));
        }
        let steps = tour_steps_for(&chords(cx));
        let focus = cx.focus_handle();
        self.onboarding.tour = Some(Tour { steps, index: 0, demos: HashSet::new(), focus });
        self.show_step(0, window, cx);
    }

    /// Step `index`: its demo the first time (a scratch tab, a split), the sidebar shown for the
    /// steps that frame it, the keys kept by the tour.
    fn show_step(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tour) = self.onboarding.tour.as_mut() else { return };
        tour.index = index;
        let step = &tour.steps[index];
        let (id, demo, target) = (step.id, step.demo, step.target);
        let demo = demo.filter(|_| tour.demos.insert(id));
        let focus = tour.focus.clone();
        match demo {
            Some(TourDemo::OpenTab) => self.new_tab(&NewTab, window, cx),
            Some(TourDemo::Split) => self.split(Dir::Row, window, cx),
            None => {}
        }
        // On every entry, so Back and Next leave the panel as the step wants it.
        self.set_settings_open(target == TourTarget::SettingsNav, window, cx);
        if matches!(target, TourTarget::Tabbar | TourTarget::Sidebar | TourTarget::AccountButton) {
            self.show_tab_list();
            // A layout file may place the account apart from the tabs (#940).
            if target == TourTarget::AccountButton {
                self.show_block(&manifold_core::window_layout::Block::Account, None);
            }
        }
        window.focus(&focus, cx);
        cx.notify();
    }

    fn tour_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tour) = &self.onboarding.tour else { return };
        let (index, len) = (tour.index, tour.steps.len());
        if index + 1 >= len {
            self.end_tour(window, cx);
        } else {
            self.show_step(index + 1, window, cx);
        }
    }

    fn tour_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.onboarding.tour.as_ref().map(|t| t.index) else { return };
        if index > 0 {
            self.show_step(index - 1, window, cx);
        }
    }

    /// Finish, Skip, ✕ and Esc alike.
    fn end_tour(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.onboarding.tour.take().is_some() {
            self.set_settings_open(false, window, cx);
            self.focus_after_overlay(window, cx);
            self.welcome_premium(window, cx);
            cx.notify();
        }
    }

    /// The keys back to the active pane, or the window's root while a page covers the panes.
    fn focus_after_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page.is_none() && self.panes.contains_key(&self.active) {
            self.activate(self.active, window, cx);
        } else {
            window.focus(&self.focus, cx);
        }
    }

    /// The probe of `target`, while it is on screen.
    fn spot_of(&self, target: TourTarget) -> Option<Rc<Cell<Bounds<Pixels>>>> {
        let spots = &self.onboarding.spots;
        if target == TourTarget::SettingsNav {
            return self.open.settings.is_some().then(|| spots.settings_nav.clone());
        }
        // A page (Home, the wizard) covers the sidebar and the panes.
        if self.page.is_some() {
            return None;
        }
        let cell = match target {
            TourTarget::Center | TourTarget::SettingsNav => return None,
            TourTarget::Tabbar | TourTarget::Sidebar => &spots.sidebar,
            TourTarget::AccountButton => &spots.account,
            TourTarget::PanelButton => &spots.panel,
            TourTarget::Pane => &spots.pane,
        };
        Some(cell.clone())
    }

    /// The welcome card or the tour, over everything but the window's own buttons.
    pub(super) fn render_onboarding(
        &self,
        t: &ChromeTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if let Some(focus) = &self.onboarding.welcome {
            return Some(self.render_welcome(focus, t, cx));
        }
        let tour = self.onboarding.tour.as_ref()?;
        Some(self.render_tour(tour, t, window, cx))
    }

    /// The welcome card on its own page, as Electron's boot card (`#auth-gate`): "Manifold",
    /// "Welcome", the way on without an account, and the links to the sign-in card.
    fn render_welcome(
        &self,
        focus: &FocusHandle,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let card = div()
            .w(px(340.0))
            .p(px(28.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .rounded(manifold_ui::rpx(tokens::RADIUS_MD))
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(t.border))
            .text_center()
            .child(
                div()
                    .text_size(px(tokens::UI_FONT_LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Manifold"),
            )
            .child(
                div()
                    .text_size(px(tokens::UI_FONT_LG * 1.75))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Welcome"),
            )
            .child(
                Button::new("welcome-guest", "Continue without an account")
                    .variant(ButtonVariant::Primary)
                    .focus_handle(focus)
                    .on_press(cx.listener(|this, _, window, cx| {
                        this.leave_welcome(WelcomeResult::Guest, window, cx)
                    })),
            )
            .child(
                div()
                    .flex()
                    .justify_center()
                    .items_center()
                    .gap(px(8.0))
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text_faint))
                    .child(link("welcome-sign-in", "Sign in", t).on_click(cx.listener(
                        |this, _, window, cx| this.welcome_sign_in(Mode::Login, window, cx),
                    )))
                    .child("\u{b7}")
                    .child(link("welcome-register", "Create account", t).on_click(cx.listener(
                        |this, _, window, cx| this.welcome_sign_in(Mode::Register, window, cx),
                    ))),
            )
            .child(
                div()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint))
                    .child("Account optional, for Settings Sync"),
            );
        let gate = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(t.ground))
            .text_color(hsla(t.text))
            .font_family(ui_font())
            .line_height(relative(tokens::LINE_HEIGHT))
            // The card covers the title bar: a strip of it still moves the window.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(px(40.0))
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(card);
        // It fades in, as Electron's `#auth-gate`.
        motion::fade_in(gate, "auth-gate", cx).into_any_element()
    }

    /// The dim with a hole around the step's target, and the card beside it (`tour.ts`).
    fn render_tour(
        &self,
        tour: &Tour,
        t: &ChromeTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let step = &tour.steps[tour.index];
        let view = window.viewport_size();
        let (vw, vh) = (f32::from(view.width), f32::from(view.height));
        let spot = self.spot_of(step.target);
        let target = spot.as_ref().and_then(|c| Area::of(c.get()));
        let card = self.onboarding.spots.card.clone();
        let size = Area::of(card.get()).map(|c| (c.w, c.h));
        let (cw, ch) = size.unwrap_or((CARD_W.min(vw - 40.0), CARD_H));
        let (left, top) = place_card(target, cw, ch, vw, vh);
        let place = hole(target, vw, vh);
        let spot_ms = motion::ms(cx, SPOT_MS);
        let mut way = self.onboarding.spots.hole.get();
        // A target not drawn yet has no place: the hole keeps its way until it has one.
        let known = target.is_some() || step.target == TourTarget::Center;
        if known && way.to != Some(place) {
            // From where it is drawn now; the first place is simply there.
            let now = mono_ms();
            let shown = way.to.map(|to| way.from.unwrap_or(to).toward(to, way.done(now, spot_ms)));
            way = SpotMove {
                from: shown.or(Some(place)),
                to: Some(place),
                step: way.step + 1,
                at: now,
            };
            self.onboarding.spots.hole.set(way);
        }
        let to = way.to.unwrap_or(place);
        let from = way.from.unwrap_or(to);
        let shade = hsla(Rgba::hexa(0, 0.55));
        let rounded = step.target != TourTarget::Center;
        let dim = div().absolute().top_0().left_0().size_full().with_animation(
            ("tour-spot", way.step),
            motion::animation(cx, SPOT_MS, Curve::EASE),
            move |dim, d| {
                let h = from.toward(to, d);
                if rounded {
                    // `.tour-spot`: the hole has a 10 px radius. One quad around it whose border
                    // is the dim: a border wider than the window, its outer radius that much more
                    // than 10, so the inner edge rounds at 10 and the outer one lies beyond every
                    // corner.
                    let wide = vw + vh;
                    dim.child(
                        div()
                            .absolute()
                            .left(px(h.x - wide))
                            .top(px(h.y - wide))
                            .w(px(h.w + 2.0 * wide))
                            .h(px(h.h + 2.0 * wide))
                            .border(px(wide))
                            .border_color(shade)
                            .rounded(manifold_ui::rpx(wide + SPOT_RADIUS)),
                    )
                } else {
                    dim.children(dim_around(h, vw, vh).into_iter().map(|a| {
                        div().absolute().left(px(a.x)).top(px(a.y)).w(px(a.w)).h(px(a.h)).bg(shade)
                    }))
                }
            },
        );
        // The card drops in when the tour starts (`settings-in`), from where it is placed.
        let card_in = motion::animation(cx, tokens::DIALOG_IN_MS, Curve::EASE_OUT);
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .key_context(TOUR)
            .track_focus(&tour.focus)
            .on_action(cx.listener(|this, _: &TourNext, window, cx| this.tour_next(window, cx)))
            .on_action(cx.listener(|this, _: &TourBack, window, cx| this.tour_back(window, cx)))
            .on_action(cx.listener(|this, _: &TourEnd, window, cx| this.end_tour(window, cx)))
            .font_family(ui_font())
            .line_height(relative(tokens::LINE_HEIGHT))
            .child(dim)
            // This frame's layout came from the last frame's: a demo, a new step or a card of
            // another height moves things, and the next frame frames them again (`reposition`).
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let target_now = spot.and_then(|c| Area::of(c.get()));
                        let size_now = Area::of(card.get()).map(|c| (c.w, c.h));
                        if target_now != target || size_now != size {
                            window.on_next_frame(|window, _| window.refresh());
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .child(
                self.tour_card(tour, t, cx)
                    .absolute()
                    .left(px(left))
                    .w(px(CARD_W))
                    .max_w(view.width - px(40.0))
                    .with_animation("tour-card-in", card_in, move |card, d| {
                        card.opacity(d).top(px(top + Side::Above.offset(8.0, d)))
                    }),
            )
            .into_any_element()
    }

    fn tour_card(&self, tour: &Tour, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let step = &tour.steps[tour.index];
        let (first, last) = (tour.index == 0, tour.index + 1 == tour.steps.len());
        let next = if first {
            "Start tour"
        } else if last {
            "Finish"
        } else {
            "Next"
        };
        let actions = div()
            .mt(px(16.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .when(!first, |d| {
                d.child(
                    Button::new("tour-back", "Back")
                        .on_press(cx.listener(|this, _, window, cx| this.tour_back(window, cx))),
                )
            })
            .child(div().flex_1())
            .when(!last, |d| {
                d.child(
                    Button::new("tour-skip", "Skip tour")
                        .on_press(cx.listener(|this, _, window, cx| this.end_tour(window, cx))),
                )
            })
            .child(
                Button::new("tour-next", next)
                    .variant(ButtonVariant::Primary)
                    .on_press(cx.listener(|this, _, window, cx| this.tour_next(window, cx))),
            );
        div()
            .px(px(20.0))
            .py(px(18.0))
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(t.border_active))
            .rounded(manifold_ui::rpx(tokens::RADIUS_LG))
            .shadow(vec![shadow(tokens::SHADOW_MODAL)])
            .child(probe(&self.onboarding.spots.card))
            .children(tour_count(tour.index, tour.steps.len()).map(|count| {
                div()
                    .mb(px(6.0))
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint))
                    .child(count)
            }))
            .child(
                div()
                    .mb(px(8.0))
                    .pr(px(24.0))
                    .text_size(px(tokens::UI_FONT_LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(t.text))
                    .child(step.title),
            )
            .child(
                div()
                    .text_size(px(tokens::UI_FONT_MD))
                    .line_height(relative(1.5))
                    .text_color(hsla(t.text_dim))
                    .child(step.body.clone()),
            )
            .when(!step.keys.is_empty(), |d| d.child(key_rows(&step.keys, t)))
            .child(actions)
            .child(
                div().absolute().top(px(10.0)).right(px(10.0)).child(
                    IconButton::new("tour-close", IconKind::Close, "✕")
                        .on_press(cx.listener(|this, _, window, cx| this.end_tour(window, cx))),
                ),
            )
    }
}

/// The step's key rows (`renderChordRows`): chips joined by `+`, combos by `/`, then what they do.
fn key_rows(rows: &[TourKeys], t: &ChromeTheme) -> Div {
    let cell = || div().h(px(22.0)).flex().items_center();
    let keys = rows.iter().map(|row| cell().gap(px(4.0)).children(chips(&row.combos, t)));
    let descs = rows.iter().map(|row| {
        cell()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .child(row.desc.clone())
    });
    div()
        .mt(px(12.0))
        .flex()
        .gap(px(16.0))
        .child(div().flex().flex_col().gap(px(8.0)).children(keys))
        .child(div().flex_1().min_w(px(0.0)).flex().flex_col().gap(px(8.0)).children(descs))
}

fn chips(combos: &[Vec<String>], t: &ChromeTheme) -> Vec<Div> {
    let sep = |s: &'static str| {
        div().px(px(1.0)).text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint)).child(s)
    };
    let kbd = |token: &String| {
        div()
            .px(px(6.0))
            .py(px(1.0))
            .rounded(manifold_ui::rpx(4.0))
            .font_family(manifold_ui::mono_font())
            .text_size(px(11.0))
            .text_color(hsla(t.text))
            .bg(hsla(t.bg_active))
            .border_1()
            .border_color(hsla(t.border))
            .shadow(vec![shadow(tokens::Shadow { y: 1.0, blur: 0.0, alpha: 0.4 })])
            .child(token.clone())
    };
    let mut out = Vec::new();
    for (i, combo) in combos.iter().enumerate() {
        if i > 0 {
            out.push(sep("/"));
        }
        for (j, token) in combo.iter().enumerate() {
            if j > 0 {
                out.push(sep("+"));
            }
            out.push(kbd(token));
        }
    }
    out
}

/// "What's new in Manifold X" (`showWhatsNew`), from `from` when it is an update. Nothing to show
/// puts up nothing, never an empty card.
fn show_whats_new(
    releases: Vec<&'static Release>,
    from: Option<String>,
    window: &mut Window,
    cx: &mut App,
) {
    if releases.is_empty() {
        return;
    }
    let notes = cx.new(|_| WhatsNew { releases, from, scroll: ScrollHandle::new() });
    let got_it = Choice::new("Got it", ChoiceKind::Primary, ());
    let mut opts = DialogOptions::new(format!("What's new in Manifold {VERSION}"), vec![got_it]);
    opts.content = Some(notes.into());
    opts.width = 560.0;
    open_dialog(window, cx, opts, |_, _, _| {});
}

/// The release notes in the "What's new" card.
struct WhatsNew {
    releases: Vec<&'static Release>,
    from: Option<String>,
    scroll: ScrollHandle,
}

impl Render for WhatsNew {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let mut rows: Vec<AnyElement> = Vec::new();
        for (i, release) in self.releases.iter().enumerate() {
            rows.push(
                div()
                    .mt(px(if i == 0 { 0.0 } else { 16.0 }))
                    .mb(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .text_size(px(tokens::UI_FONT_SM))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(t.text_dim))
                    .child(release.version)
                    .child(div().flex_1().h(px(1.0)).bg(hsla(t.border_active)))
                    .into_any_element(),
            );
            for note in release.notes {
                let glyph = match note.kind {
                    NoteKind::Feature => icons::AGENT,
                    NoteKind::Improvement => icons::BOLT,
                    NoteKind::Fix => icons::WRENCH,
                    NoteKind::Security => icons::LOCK,
                };
                let text = div()
                    .min_w(px(0.0))
                    .line_height(relative(1.45))
                    .child(
                        div()
                            .text_size(px(tokens::UI_FONT_MD))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(t.text))
                            .child(note.title),
                    )
                    .children(note.body.map(|body| {
                        div()
                            .mt(px(1.0))
                            .text_size(px(tokens::UI_FONT_SM))
                            .text_color(hsla(t.text_dim))
                            .child(body)
                    }));
                rows.push(
                    div()
                        .flex()
                        .gap(px(10.0))
                        .py(px(5.0))
                        // One text line high, so the icon sits on the title's line.
                        .child(
                            div()
                                .flex_none()
                                .h(px(20.0))
                                .flex()
                                .items_center()
                                .child(icons::icon(glyph, 15.0).text_color(hsla(t.accent))),
                        )
                        .child(text)
                        .into_any_element(),
                );
            }
        }
        let max = (f32::from(window.viewport_size().height) * 0.52).min(420.0);
        div()
            .children(self.from.as_ref().map(|from| {
                div()
                    .mb(px(4.0))
                    .text_size(px(tokens::UI_FONT_MD))
                    .text_color(hsla(t.text_dim))
                    .child(format!("Updated from {from}"))
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .max_h(px(max))
                    .mt(px(14.0))
                    .mb(px(18.0))
                    .child(ScrollArea::new("whats-new", &self.scroll).fit().children(rows)),
            )
    }
}

/// A rectangle in window pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Area {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Area {
    /// `t` (0 to 1) of the way from here to `to`.
    fn toward(self, to: Area, t: f32) -> Area {
        let at = |a: f32, b: f32| a + (b - a) * t;
        Area { x: at(self.x, to.x), y: at(self.y, to.y), w: at(self.w, to.w), h: at(self.h, to.h) }
    }

    /// What a probe recorded; `None` before it was drawn.
    fn of(b: Bounds<Pixels>) -> Option<Area> {
        let (x, y) = (f32::from(b.origin.x), f32::from(b.origin.y));
        let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
        (w > 0.0 && h > 0.0).then_some(Area { x, y, w, h })
    }
}

/// A tour card's count: none on the first, the welcome card; the steps after it count from 1.
fn tour_count(index: usize, len: usize) -> Option<String> {
    (index > 0).then(|| format!("{index} / {}", len - 1))
}

/// The hole's corner radius (`.tour-spot`).
const SPOT_RADIUS: f32 = 10.0;

/// The hole: the target with [`PAD`] around it, or a 2×2 point mid-window for a step without one
/// (a uniform dim behind the centred card).
fn hole(target: Option<Area>, vw: f32, vh: f32) -> Area {
    match target {
        Some(r) => Area { x: r.x - PAD, y: r.y - PAD, w: r.w + 2.0 * PAD, h: r.h + 2.0 * PAD },
        None => Area { x: vw / 2.0 - 1.0, y: vh / 2.0 - 1.0, w: 2.0, h: 2.0 },
    }
}

/// The four dim rectangles around `hole`: above, below, left, right.
fn dim_around(hole: Area, vw: f32, vh: f32) -> [Area; 4] {
    let (top, bottom) = (hole.y.max(0.0), (hole.y + hole.h).min(vh));
    let (left, right) = (hole.x.max(0.0), (hole.x + hole.w).min(vw));
    let band = (bottom - top).max(0.0);
    [
        Area { x: 0.0, y: 0.0, w: vw, h: top },
        Area { x: 0.0, y: bottom, w: vw, h: (vh - bottom).max(0.0) },
        Area { x: 0.0, y: top, w: left, h: band },
        Area { x: right, y: top, w: (vw - right).max(0.0), h: band },
    ]
}

/// Where the card goes (`reposition`): centred without a target; beside a tall one on the side
/// with more room, if one has room at all; else below it, or above when below has none. Always
/// inside the window.
fn place_card(target: Option<Area>, cw: f32, ch: f32, vw: f32, vh: f32) -> (f32, f32) {
    let Some(r) = target else {
        return (((vw - cw) / 2.0).max(MARGIN), ((vh - ch) / 2.0).max(MARGIN));
    };
    let (room_right, room_left) = (vw - (r.x + r.w), r.x);
    let middle = r.x + r.w / 2.0 - cw / 2.0;
    let beside = r.h > vh * 0.5 && (room_right >= cw + MARGIN || room_left >= cw + MARGIN);
    let (left, top) = if beside {
        let left = if room_right >= room_left { r.x + r.w + MARGIN } else { r.x - MARGIN - cw };
        (left, (r.y + r.h / 2.0 - ch / 2.0).max(MARGIN))
    } else if r.y + r.h + MARGIN + ch + MARGIN <= vh {
        (middle, r.y + r.h + MARGIN)
    } else {
        (middle, (r.y - MARGIN - ch).max(MARGIN))
    };
    (left.max(MARGIN).min(vw - cw - MARGIN), top.max(MARGIN).min(vh - ch - MARGIN))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIDEBAR: Area = Area { x: 8.0, y: 40.0, w: 220.0, h: 752.0 };

    #[test]
    fn the_welcome_card_has_no_count_and_the_steps_after_it_count_from_one() {
        let steps = manifold_core::onboarding::tour_steps(|_| None, |_| None);
        let len = steps.len();
        assert_eq!(steps[0].id, "welcome");
        assert_eq!(tour_count(0, len), None);
        assert_eq!(tour_count(1, len), Some(format!("1 / {}", len - 1)));
        assert_eq!(tour_count(len - 1, len), Some(format!("{0} / {0}", len - 1)));
    }

    #[test]
    fn the_card_sits_beside_a_tall_target_on_the_side_with_room() {
        // The sidebar: room on its right only.
        assert_eq!(place_card(Some(SIDEBAR), 360.0, 200.0, 1280.0, 800.0), (242.0, 316.0));
        // A pane on the right half: room on its left.
        let pane = Area { x: 644.0, y: 40.0, w: 628.0, h: 752.0 };
        assert_eq!(place_card(Some(pane), 360.0, 200.0, 1280.0, 800.0), (270.0, 316.0));
        // No target: centred.
        assert_eq!(place_card(None, 360.0, 200.0, 1280.0, 800.0), (460.0, 300.0));
    }

    #[test]
    fn a_target_with_no_room_beside_it_gets_the_card_below_or_above() {
        // A pane over the whole row: no side fits the card, nothing below either.
        let wide = Area { x: 236.0, y: 40.0, w: 1036.0, h: 752.0 };
        assert_eq!(place_card(Some(wide), 360.0, 200.0, 1280.0, 800.0), (574.0, 14.0));
        // The account button at the sidebar's foot: short, so below or above, kept inside.
        let account = Area { x: 14.0, y: 740.0, w: 208.0, h: 46.0 };
        assert_eq!(place_card(Some(account), 360.0, 200.0, 1280.0, 800.0), (14.0, 526.0));
    }

    #[test]
    fn the_dim_leaves_exactly_the_padded_target_open() {
        let h = hole(Some(SIDEBAR), 1280.0, 800.0);
        assert_eq!(h, Area { x: 2.0, y: 34.0, w: 232.0, h: 764.0 });
        let [above, below, left, right] = dim_around(h, 1280.0, 800.0);
        assert_eq!((above.h, below.y, below.h), (34.0, 798.0, 2.0));
        assert_eq!((left.w, right.x, right.w, left.h), (2.0, 234.0, 1046.0, 764.0));
        // Without a target, everything but a point mid-window is dim.
        let [above, ..] = dim_around(hole(None, 1280.0, 800.0), 1280.0, 800.0);
        assert_eq!(above.h, 399.0);
    }
}

/// A window with a workspace of one pane that has no terminal (nothing is spawned), drawn and
/// active, its root focused: for the window tests of onboarding, Settings and the HUD.
#[cfg(test)]
pub(super) fn bare_window(
    cx: &mut gpui::TestAppContext,
) -> (gpui::Entity<Workspace>, &mut gpui::VisualTestContext) {
    let file =
        manifold_config::store::ConfigFile::detached(manifold_config::repair::Platform::current());
    window_on(file, false, cx)
}

/// [`bare_window`] on `file`; `autosave` as the app's own start has it, which then also says and
/// asks what a start does.
#[cfg(test)]
fn window_on(
    file: manifold_config::store::ConfigFile,
    autosave: bool,
    cx: &mut gpui::TestAppContext,
) -> (gpui::Entity<Workspace>, &mut gpui::VisualTestContext) {
    use manifold_core::layout::Tabs;
    use manifold_core::shell::PaneLaunch;
    let launcher = crate::launch::Launcher::new(&file.config, None, None);
    cx.update(|cx| {
        cx.set_global(AppConfig(file));
        crate::bind_all_keys(cx);
    });
    let (view, cx) = cx.add_window_view(|window, cx| {
        let tabs = Tabs::new(&[(1, PaneLaunch::default())], 1);
        let mut ws = Workspace::new(tabs, vec![], launcher, autosave, window, cx);
        ws.boot = super::Boot::Gone;
        ws
    });
    cx.update(|window, cx| {
        window.activate_window();
        view.update(cx, |ws, cx| window.focus(&ws.focus, cx));
        window.refresh();
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    (view, cx)
}

#[cfg(test)]
mod window_tests {
    use super::*;
    use crate::workspace::settings::{OpenSettings, SettingsEvent};

    fn settings_open(view: &gpui::Entity<Workspace>, cx: &mut gpui::VisualTestContext) -> bool {
        cx.update(|_, cx| view.read(cx).open.settings.is_some())
    }

    /// The dialogs and notices up once a start on `native`'s config has settled.
    fn asked_at_start(native: &std::path::Path, cx: &mut gpui::TestAppContext) -> (usize, usize) {
        let file = config::load_from(native, manifold_config::repair::Platform::current());
        let (view, cx) = window_on(file, true, cx);
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            (ws.overlay.read(cx).dialog_count(), ws.notices.visible().len())
        })
    }

    /// #1127: WHEN the app starts on a new computer THEN it asks nothing about Electron: what
    /// comes up is the welcome card alone.
    #[gpui::test]
    fn a_first_start_on_a_new_computer_asks_nothing(cx: &mut gpui::TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let native = root.path().join("manifold-native");
        assert_eq!(asked_at_start(&native, cx), (0, 0));
    }

    /// #1127: WHEN the app starts on a computer that has an old Electron data folder THEN it does
    /// not ask to import, also where an earlier version left an import pending (it asked then
    /// whether to import Electron's settings over these).
    #[gpui::test]
    fn a_start_beside_an_old_electron_folder_does_not_ask_to_import(cx: &mut gpui::TestAppContext) {
        use manifold_config::paths::CONFIG_FILE;
        let root = tempfile::tempdir().unwrap();
        let electron = config::tests::electrons_folder(root.path());
        let before = config::tests::snapshot(&electron);
        let native = root.path().join("manifold-native");
        std::fs::create_dir(&native).unwrap();
        std::fs::write(native.join(CONFIG_FILE), r#"{"settings": {"theme": "ocean"}}"#).unwrap();
        std::fs::write(native.join("electron-import-pending"), "1").unwrap();
        assert_eq!(asked_at_start(&native, cx), (0, 0));
        assert_eq!(config::tests::snapshot(&electron), before);
    }

    #[gpui::test]
    fn replay_in_settings_closes_the_panel_and_runs_the_tour_though_it_was_done(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = bare_window(cx);
        cx.update(|_, cx| set_ui(cx, "tourDone", Value::Bool(true)));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| panel.update(cx, |_, cx| cx.emit(SettingsEvent::ReplayTour)));
        cx.run_until_parked();
        assert!(!settings_open(&view, cx));
        assert!(cx.update(|_, cx| view.read(cx).onboarding.touring()));
    }

    #[gpui::test]
    fn a_session_that_comes_back_signed_in_takes_the_welcome_card_without_a_tour(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = bare_window(cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.onboard(window, cx)));
        assert!(cx.update(|_, cx| view.read(cx).onboarding.welcoming()));
        cx.update(|_, cx| crate::account::testing::signed_in_without_server(cx));
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| view.read(cx).onboarding.welcoming()));
        assert!(cx.update(|_, cx| ui_flags(cx).welcome_seen));
        // A fresh install, but a sign-in is an existing user: no tour.
        assert!(!cx.update(|_, cx| view.read(cx).onboarding.touring()));
    }

    /// #695: "You're Premium now" never goes over the tour, the sign-in card or another dialog:
    /// it waits, and comes when they are gone. A scripted run, which does not own the session,
    /// gets none.
    #[gpui::test]
    fn the_premium_card_waits_until_the_tour_and_other_dialogs_are_gone(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::account::testing::{ann, premium, set_state};
        use manifold_account::AuthState;
        let (view, cx) = bare_window(cx);
        let dialogs = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count())
        };
        let told = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| config::setting_value(cx, "premiumWelcomed").cloned())
        };
        // Account `id` signs in with Premium (0: signs out).
        let account = |id: i64, cx: &mut gpui::VisualTestContext| {
            let alpha = AuthState { id: Some(id), ..ann(Some(premium(true, Some("alpha"), None))) };
            let state = if id == 0 { AuthState::logged_out() } else { alpha };
            cx.update(|_, cx| set_state(cx, state));
        };
        account(1, cx);
        assert_eq!((dialogs(cx), told(cx)), (0, None), "a scripted run: no card");
        account(0, cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.autosave.saver = Some(cx.global::<AppConfig>().0.saver());
                ws.start_tour(true, window, cx);
            })
        });
        account(1, cx);
        assert_eq!((dialogs(cx), told(cx)), (0, None), "the tour holds the window");
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.end_tour(window, cx)));
        assert_eq!((dialogs(cx), told(cx)), (1, Some(json!([1]))), "the tour is over: the card");
        cx.simulate_keystrokes("enter");
        assert_eq!(dialogs(cx), 0, "Got it closes it, and it does not come back");
        // Another account, while "What's new" is up.
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.show_whats_new_action(&ShowWhatsNew, window, cx))
        });
        account(2, cx);
        assert_eq!((dialogs(cx), told(cx)), (1, Some(json!([1]))), "What's new holds the window");
        cx.simulate_keystrokes("enter");
        assert_eq!((dialogs(cx), told(cx)), (1, Some(json!([1, 2]))), "closed: the card");
        cx.simulate_keystrokes("enter");
        assert_eq!(dialogs(cx), 0);
        // A third one signs in on the sign-in card, which is a dialog like any other: the card
        // comes once that one is gone.
        account(0, cx);
        cx.update(|window, cx| crate::account_card::open(Mode::Login, window, cx));
        assert_eq!(dialogs(cx), 1, "the sign-in card");
        account(3, cx);
        assert_eq!((dialogs(cx), told(cx)), (1, Some(json!([1, 2, 3]))));
        assert!(!cx.update(|_, cx| crate::account_card::is_open(cx)), "not over the sign-in card");
    }

    #[gpui::test]
    fn nothing_is_saved_while_the_welcome_card_is_up(cx: &mut gpui::TestAppContext) {
        let (view, cx) = bare_window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.autosave.saver = Some(cx.global::<AppConfig>().0.saver());
                ws.onboard(window, cx);
            })
        });
        assert!(cx.update(|_, cx| view.read(cx).onboarding.welcoming()));
        assert!(cx.update(|_, cx| view.update(cx, |ws, cx| ws.persist(cx).is_none())));
        // Continue: from now on the session is saved.
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.leave_welcome(WelcomeResult::Guest, window, cx))
        });
        assert!(cx.update(|_, cx| view.update(cx, |ws, cx| ws.persist(cx).is_some())));
    }

    #[gpui::test]
    fn the_settings_step_opens_the_real_panel_and_every_other_step_and_the_end_close_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = bare_window(cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.start_tour(true, window, cx)));
        let at = cx.update(|_, cx| {
            let tour = view.read(cx).onboarding.tour.as_ref().unwrap();
            tour.steps.iter().position(|s| s.target == TourTarget::SettingsNav).unwrap()
        });
        assert!(!settings_open(&view, cx));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_step(at, window, cx)));
        cx.run_until_parked();
        assert!(settings_open(&view, cx));
        // The tour keeps the keys over the panel.
        let tour_focus =
            cx.update(|_, cx| view.read(cx).onboarding.tour.as_ref().unwrap().focus.clone());
        assert!(cx.update(|window, _| tour_focus.is_focused(window)));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.tour_next(window, cx)));
        cx.run_until_parked();
        assert!(!settings_open(&view, cx));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.tour_back(window, cx)));
        cx.run_until_parked();
        assert!(settings_open(&view, cx));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.end_tour(window, cx)));
        cx.run_until_parked();
        assert!(!settings_open(&view, cx));
        assert!(!cx.update(|_, cx| view.read(cx).onboarding.touring()));
    }
}
