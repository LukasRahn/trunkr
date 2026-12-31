//! What a page asks the user ([`trunkr_core::page_asks`]): a strip under the bar for a visit
//! inward, another program and a permission; a card over the page for a log-in and a script's
//! dialog, in the pane alone, so no page holds up the rest of the window. A yes counts only once
//! the question was up for [`GUARD`] and while the app is in front; whatever ends the page, or two
//! minutes without an answer, is a no.

use trunkr_core::browser_pane::{Tag, external_url};
use trunkr_core::page_asks::{ASK_FOR, Answer, Ask, AskId, AskQueue, DialogKind, DialogRun, Piece};
use trunkr_ui::{ButtonVariant, GUARD, plain_font, tabbing};

use super::strips::host_line;
use super::*;

/// The widest a card gets.
const CARD_WIDTH: f32 = 380.0;

/// What the user has answered to a permission, by the profile of the page: until the app quits,
/// for every pane on it. Never on the disk.
#[derive(Default)]
struct Permitted(std::collections::HashMap<(String, String), bool>);

impl gpui::Global for Permitted {}

/// Every site in `store` asks again.
pub(super) fn forget_permissions(store: &Store, cx: &mut App) {
    let of = store.windows_profile();
    cx.default_global::<Permitted>().0.retain(|(profile, _), _| *profile != of);
}

/// The questions of one pane's page.
pub(super) struct Asking {
    queue: AskQueue,
    dialogs: DialogRun,
    /// The question drawn last, and since when it is up with the app in front.
    up: Option<(AskId, Instant)>,
    /// The user refused a visit inward: the page asks no more by itself until the next one.
    no_visits: bool,
    /// The same of a log-in.
    no_logins: bool,
    /// The card's keys.
    focus: FocusHandle,
    /// The fields of a card that has some, gone with it.
    fields: Vec<Entity<TextField>>,
    _submits: Vec<Subscription>,
}

impl Asking {
    pub fn new(cx: &mut Context<BrowserPane>) -> Self {
        Asking {
            queue: AskQueue::default(),
            dialogs: DialogRun::default(),
            up: None,
            no_visits: false,
            no_logins: false,
            focus: cx.focus_handle(),
            fields: Vec::new(),
            _submits: Vec::new(),
        }
    }

    /// The question that shows.
    pub fn front(&self) -> Option<&Ask> {
        self.queue.front()
    }

    /// Whether a card lies over the page.
    pub fn has_card(&self) -> bool {
        self.front().is_some_and(Ask::is_card)
    }

    /// The question in front is drawn this frame.
    pub fn is_up(&mut self, window: &Window) {
        let now = self.queue.front_id();
        if self.up.map(|(id, _)| id) != now || !window.is_window_active() {
            self.up = now.map(|id| (id, Instant::now()));
        }
    }

    /// Nothing of it was seen while its tab was away or another window in front.
    pub fn came_back(&mut self) {
        self.up = None;
    }

    /// Whether the user can have read what a yes answers.
    fn was_read(&self, window: &Window) -> bool {
        let since = self.up.filter(|(id, _)| Some(*id) == self.queue.front_id());
        window.is_window_active()
            && window.is_as_drawn_for(GUARD)
            && since.is_some_and(|(_, since)| since.elapsed() >= GUARD)
    }

    #[cfg(test)]
    pub fn up_for(&mut self, time: Duration) {
        self.up = self.queue.front_id().zip(Instant::now().checked_sub(time));
    }
}

/// A question's yes or no.
pub(super) fn answer_button(
    id: &'static str,
    label: &'static str,
    yes: bool,
    t: ChromeTheme,
    cx: &Context<BrowserPane>,
) -> Div {
    let button = Button::new(id, label).size(Size::Compact).chrome(t);
    let button = if yes { button } else { button.variant(ButtonVariant::Ghost) };
    let press = cx.listener(move |this, _: &trunkr_ui::Pressed, window, cx| {
        this.decide(yes, window, cx);
    });
    div().flex_none().debug_selector(move || id.into()).child(button.on_press(press))
}

impl BrowserPane {
    /// The page asks: what is settled already is answered at once, the rest waits its turn.
    #[cfg_attr(not(page), allow(dead_code))]
    pub(super) fn on_ask(
        &mut self,
        id: AskId,
        ask: Ask,
        by_user: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        let settled = match &ask {
            Ask::Permission { .. } => self.permitted(&ask, cx),
            // A script waits in it, and nobody sees it there.
            Ask::Dialog { .. } => (self.hidden || !self.asking.dialogs.shows(now)).then_some(false),
            Ask::Inward { .. } => (!by_user && self.asking.no_visits).then_some(false),
            Ask::Login { .. } => (!by_user && self.asking.no_logins).then_some(false),
            Ask::External { .. } => None,
        };
        if let Some(yes) = settled {
            return self.tell(vec![id], if yes { Answer::Yes } else { Answer::No });
        }
        let was = self.asking.queue.front_id();
        if let Some(refused) = self.asking.queue.push(id, ask, now) {
            return self.tell(vec![refused], Answer::No);
        }
        if self.asking.queue.front_id() != was {
            self.next_ask(window, cx);
        }
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(ASK_FOR).await;
            let _ = this.update_in(cx, |this, window, cx| this.let_go(Instant::now(), window, cx));
        })
        .detach();
        cx.notify();
    }

    /// What nobody has answered by `now` is a no.
    pub(super) fn let_go(&mut self, now: Instant, window: &mut Window, cx: &mut Context<Self>) {
        let was = self.asking.queue.front_id();
        let late = self.asking.queue.expired(now);
        self.tell(late, Answer::No);
        if self.asking.queue.front_id() != was {
            // The card goes, and the keys with it.
            if self.asking.focus.contains_focused(window, cx) {
                window.focus(&self.focus, cx);
            }
            self.next_ask(window, cx);
            self.keys_to_page(window, cx);
        }
        cx.notify();
    }

    /// Another question is in front: a card gets its fields, and the keys where the pane had them.
    fn next_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.asking.fields.clear();
        self.asking._submits.clear();
        let fields: &[(&'static str, bool, &str)] = match self.asking.front() {
            Some(Ask::Login { .. }) => &[("User", false, ""), ("Password", true, "")],
            Some(Ask::Dialog { kind: DialogKind::Prompt(text), .. }) => {
                &[("", false, &text.clone())]
            }
            _ => &[],
        };
        for &(placeholder, masked, initial) in fields {
            let options = TextFieldOptions {
                size: Size::Compact,
                placeholder: placeholder.into(),
                initial: initial.to_owned().into(),
                masked,
            };
            let field = cx.new(|cx| TextField::new(options, cx));
            let last = self.asking.fields.len();
            let submit = cx.subscribe_in(&field, window, move |this, _, event, window, cx| {
                if matches!(event, TextFieldEvent::Submit) {
                    match this.asking.fields.get(last + 1).map(|f| f.focus_handle(cx)) {
                        Some(next) => window.focus(&next, cx),
                        None => this.decide(true, window, cx),
                    }
                }
            });
            self.asking._submits.push(submit);
            self.asking.fields.push(field);
        }
        // Never out of what somebody types, nor out of another pane.
        let field = self.field.read(cx).is_focused(window);
        let idle = field && self.rows.is_none() && self.untouched(cx);
        let ours = idle || self.focus.is_focused(window) || self.page_has_keys();
        if self.asking.has_card() && ours {
            self.release_keys();
            let field = self.asking.fields.first().map(|f| f.focus_handle(cx));
            window.focus(field.as_ref().unwrap_or(&self.asking.focus), cx);
        }
    }

    /// The user's yes or no to the question in front.
    pub(super) fn decide(&mut self, yes: bool, window: &mut Window, cx: &mut Context<Self>) {
        if yes && !self.asking.was_read(window) {
            return;
        }
        let Some(ask) = self.asking.front().cloned() else { return };
        let said = |at: usize, cx: &App| {
            let field = self.asking.fields.get(at);
            field.map(|f| f.read(cx).text(cx).to_string()).unwrap_or_default()
        };
        let answer = match &ask {
            _ if !yes => Answer::No,
            Ask::Login { .. } => Answer::Login { user: said(0, cx), password: said(1, cx) },
            Ask::Dialog { kind: DialogKind::Prompt(_), .. } => Answer::Text(said(0, cx)),
            _ => Answer::Yes,
        };
        let ids = self.asking.queue.answered();
        self.tell(ids, answer);
        match &ask {
            Ask::Permission { .. } => {
                if let Some(key) = self.permission_key(&ask) {
                    cx.default_global::<Permitted>().0.insert(key, yes);
                }
            }
            Ask::Dialog { .. } => self.asking.dialogs.answered(Instant::now()),
            Ask::Inward { to, .. } if yes => match self.popup.is_some() {
                true => self.popup_goes(to),
                false => self.go(to.clone(), None, window, cx),
            },
            Ask::Inward { .. } => {
                self.asking.no_visits = true;
                self.no_to(|ask| matches!(ask, Ask::Inward { .. }));
            }
            Ask::Login { .. } if !yes => {
                self.asking.no_logins = true;
                self.no_to(|ask| matches!(ask, Ask::Login { .. }));
            }
            Ask::External { url, .. } if yes => {
                if let Some(url) = external_url(url) {
                    cx.open_url(&url);
                }
            }
            Ask::External { .. } | Ask::Login { .. } => {}
        }
        // The button that was pressed goes, and the keys with it.
        let typing = self.field.read(cx).is_focused(window)
            || self.find.focus_handle(cx).contains_focused(window, cx);
        if !typing {
            window.focus(&self.focus, cx);
        }
        self.next_ask(window, cx);
        self.keys_to_page(window, cx);
        cx.notify();
    }

    /// The no the user has just said goes for all of its `kind` that wait.
    fn no_to(&mut self, kind: impl Fn(&Ask) -> bool) {
        let ids = self.asking.queue.refused(kind);
        self.tell(ids, Answer::No);
    }

    /// No to everything the page still asks: it goes, or it is not there to see the answer.
    pub(super) fn no_to_all(&mut self, cx: &mut Context<Self>) {
        let ids = self.asking.queue.drain();
        self.tell(ids, Answer::No);
        self.asking.fields.clear();
        self.asking._submits.clear();
        self.asking.up = None;
        cx.notify();
    }

    /// Another page: its dialogs, its visits and its log-ins are its own.
    #[cfg_attr(not(page), allow(dead_code))]
    pub(super) fn new_page_asks(&mut self) {
        self.asking.dialogs = DialogRun::default();
        self.asking.no_visits = false;
        self.asking.no_logins = false;
        self.refused = Default::default();
    }

    pub(super) fn tell(&mut self, ids: Vec<AskId>, _answer: Answer) {
        for _id in ids {
            #[cfg(test)]
            self.answered.push((_id, _answer != Answer::No));
            #[cfg(page)]
            self.each_page(|p| p.answer(_id, _answer.clone()));
        }
    }

    /// The words of `ask`, in pieces.
    pub(super) fn ask_pieces(&self, ask: &Ask) -> Vec<Piece> {
        ask.pieces(self.files.as_ref().and_then(|server| server.zone().file_base()).as_deref())
    }

    /// What a permission is remembered by: who asks, in whose page, for what, in which profile.
    fn permission_key(&self, ask: &Ask) -> Option<(String, String)> {
        let Ask::Permission { origin, page, kind } = ask else { return None };
        let profile = self.store().map(Store::windows_profile);
        Some((profile.unwrap_or_default(), format!("{kind:?} {origin} {page}")))
    }

    fn permitted(&self, ask: &Ask, cx: &App) -> Option<bool> {
        let key = self.permission_key(ask)?;
        cx.try_global::<Permitted>()?.0.get(&key).copied()
    }

    /// The card over the page, while the question in front is one.
    pub(super) fn render_card(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        // The rows lie over the stage; the card waits under them.
        if !self.asking.has_card() || self.rows.is_some() {
            return None;
        }
        self.asking.is_up(window);
        let t = crate::theme::asking_chrome(cx);
        let ask = self.asking.front()?;
        let (yes, no) = ask.choices();
        let line = |text: SharedString, colour| {
            div()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(colour))
                .child(cut_text(("bp-card-line", text.len()), text).chrome(t))
        };
        let mut lines = Vec::new();
        let mut text = None;
        let mut only_ok = false;
        match ask {
            Ask::Login { origin, realm, again } => {
                if !realm.is_empty() {
                    lines.push(line(realm.clone().into(), t.text_dim));
                }
                if *again {
                    lines.push(line("Not accepted".into(), t.danger));
                }
                if Tag::of(origin, false).is_some_and(Tag::warns) {
                    lines.push(line("Not encrypted".into(), t.warning));
                }
            }
            Ask::Dialog { text: says, kind, .. } => {
                only_ok = *kind == DialogKind::Alert;
                text = (!says.is_empty()).then(|| SharedString::from(says.clone()));
            }
            _ => return None,
        }
        let text = text.map(|text| {
            let words = div()
                .w_full()
                .text_size(px(tokens::UI_FONT_SM))
                .line_height(relative(1.45))
                .text_color(hsla(t.text_dim))
                .child(text);
            div().flex_shrink_1().min_h(px(0.0)).max_h(px(240.0)).flex().flex_col().child(
                ScrollArea::new("bp-card-text", &self.card_scroll).chrome(t).fit().child(words),
            )
        });
        let no = (!only_ok).then(|| answer_button("bp-card-no", no, false, t, cx));
        let yes = answer_button("bp-card-yes", yes, true, t, cx);
        let card = tabbing(div())
            .track_focus(&self.asking.focus)
            .debug_selector(|| "bp-card".into())
            .w_full()
            .max_w(px(CARD_WIDTH))
            .max_h_full()
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_MD))
            .p(px(tokens::SPACE_LG))
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(t.border))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
            .shadow(vec![trunkr_ui::shadow(tokens::SHADOW_POPOVER)])
            .font_family(ui_font())
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let mut fields = this.asking.fields.iter();
                match e.keystroke.key.as_str() {
                    "escape" => this.decide(false, window, cx),
                    // The field has said it already ([`Self::next_ask`]).
                    "enter" if fields.any(|f| f.focus_handle(cx).is_focused(window)) => {}
                    "enter" => this.decide(true, window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .flex_none()
                    .text_size(px(tokens::UI_FONT_MD))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(hsla(t.text))
                    .child(host_line("bp-card-title", &self.ask_pieces(ask)).chrome(t)),
            )
            .children(lines)
            .children(text)
            .children(self.asking.fields.iter().cloned())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .justify_end()
                    .gap(px(tokens::SPACE_SM))
                    .children(no)
                    .child(yes),
            );
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(px(tokens::SPACE_MD))
                .bg(hsla(trunkr_ui::backdrop()))
                .occlude()
                // A click beside the card is one for it.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, window, cx| {
                        window.prevent_default();
                        if !this.asking.focus.contains_focused(window, cx) {
                            let field = this.asking.fields.first().map(|f| f.focus_handle(cx));
                            window.focus(field.as_ref().unwrap_or(&this.asking.focus), cx);
                        }
                    }),
                )
                .child(plain_font(card)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{alert, camera, drawn_wide, narrow_pane};
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use trunkr_core::browser_pane::Device;

    /// A log-in the user cancelled is not asked for again by the page's scripts, nor are those that
    /// wait behind it; the page that loads next asks again.
    #[gpui::test]
    fn a_cancelled_log_in_is_not_asked_for_again(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let login = |realm: &str| Ask::Login {
            origin: "http://localhost:5173".into(),
            realm: realm.into(),
            again: false,
        };
        pane.update_in(cx, |p, window, cx| {
            p.on_ask(AskId(1), login("a"), false, window, cx);
            p.on_ask(AskId(2), login("b"), false, window, cx);
            p.on_ask(AskId(3), alert("Saved"), false, window, cx);
            p.decide(false, window, cx);
            assert_eq!(p.answered, [1, 2].map(|id| (AskId(id), false)));
            assert!(matches!(p.asking.front(), Some(Ask::Dialog { .. })), "another question");
            p.no_to_all(cx);
            p.answered.clear();
            p.on_ask(AskId(4), login("c"), false, window, cx);
            assert_eq!(p.answered, [(AskId(4), false)]);
            p.on_ask(AskId(5), login("d"), true, window, cx);
            assert!(p.asking.has_card(), "the page that loads wants one");
            p.no_to_all(cx);
            p.new_page_asks();
            p.on_ask(AskId(6), login("c"), false, window, cx);
            assert!(p.asking.has_card(), "another page");
        });
    }

    /// Block is for every address the page wants to go to on this computer.
    #[gpui::test]
    fn a_blocked_visit_blocks_those_that_wait(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        pane.update_in(cx, |p, window, cx| {
            for id in 1..4 {
                let to = format!("http://localhost:3000/{id}");
                let ask = Ask::Inward { from: "https://evil.example/".into(), to };
                p.on_ask(AskId(id), ask, false, window, cx);
            }
            p.decide(false, window, cx);
            assert_eq!(p.answered, [1, 2, 3].map(|id| (AskId(id), false)));
            assert!(p.asking.front().is_none());
        });
    }

    /// The card behind a question that ran out has its own fields, and what was typed into the one
    /// before goes to nobody.
    #[gpui::test]
    fn a_question_that_ran_out_leaves_the_next_its_own_fields(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let local = "http://localhost:5173";
        let moment = || std::thread::sleep(Duration::from_millis(5));
        let first_two = |first: Ask, second: Ask, cx: &mut VisualTestContext| {
            pane.update_in(cx, |p, window, cx| {
                p.answered.clear();
                window.focus(&p.focus, cx);
                p.on_ask(AskId(1), first, false, window, cx);
                moment();
                let late = Instant::now() + trunkr_core::page_asks::ASK_FOR;
                moment();
                p.on_ask(AskId(2), second, false, window, cx);
                late
            })
        };
        let login = Ask::Login { origin: local.into(), realm: String::new(), again: false };
        let late = first_two(camera("https://example.com"), login.clone(), cx);
        pane.update_in(cx, |p, window, cx| {
            p.let_go(late, window, cx);
            assert_eq!(p.answered, [(AskId(1), false)]);
            assert_eq!(p.asking.fields.len(), 2);
            assert!(p.asking.fields[0].focus_handle(cx).is_focused(window));
            p.no_to_all(cx);
        });
        let kind = DialogKind::Prompt("Summer".into());
        let prompt = Ask::Dialog { origin: local.into(), kind, text: "Name".into() };
        let late = first_two(login, prompt, cx);
        drawn_wide(&host, 900.0, cx);
        cx.simulate_input("mara");
        pane.update_in(cx, |p, window, cx| {
            assert_eq!(p.asking.fields[0].read(cx).text(cx), "mara");
            p.let_go(late, window, cx);
            let [field] = &p.asking.fields[..] else { panic!("the prompt has one field") };
            assert_eq!(field.read(cx).text(cx), "Summer");
            assert!(field.focus_handle(cx).is_focused(window), "the card before had the keys");
        });
        drawn_wide(&host, 900.0, cx);
        pane.update_in(cx, |p, window, cx| {
            p.let_go(late + Duration::from_secs(60), window, cx);
            assert!(p.asking.fields.is_empty() && p.focus.is_focused(window));
        });
    }
}
