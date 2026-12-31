//! "Pick an element": the user clicks an element of the page, adds a note, and both go into the
//! prompt of an agent of the same checkout, without an Enter. This is the pick under way, its strip
//! under the bar and its picture; what the page says is [`trunkr_core::page_pick`]'s to judge, the
//! page's side is `pick.js`, and the prompt is the workspace's.

use std::ops::ControlFlow;

use trunkr_core::browser_pane::{SECRET_NAMES, SECRET_PARTS, SECRET_STARTS};
use trunkr_core::layout::PaneId;
#[cfg(page)]
use trunkr_core::page_pick::numbers;
use trunkr_core::page_pick::{NOTE_MAX, Pick, label, new_mark, parse, prompt_text};
use trunkr_ui::{Align, ButtonVariant, Pressed, menu_anchor};

use super::bar::bar_button;
use super::strips::strip;
use super::*;

/// Under this the strip of a picked element has a second row.
const ONE_ROW: f32 = 520.0;
/// How long a picked element's picture may take.
#[cfg(page)]
const PICTURE_WAIT: Duration = Duration::from_secs(2);
/// How far an element may have moved, in CSS pixels, for its picture to be of it.
#[cfg(page)]
const STILL: f64 = 2.0;

/// An agent a picked element can go to: its pane, what the user calls it, and its mark.
pub(crate) type PickAgent = (PaneId, SharedString, PaneMark);

const CHANGED: &str = "The page changed";
const REFUSED: &str = "This page doesn\u{2019}t allow it";

/// A picked element, until it is added, copied or closed.
struct Taken {
    pick: Pick,
    picture: Picture,
}

enum Picture {
    Pending,
    None,
    There(Vec<u8>),
}

enum Stage {
    /// The page waits for the click.
    Waits,
    /// It came to nothing, and why.
    Ended(&'static str),
    Taken(Box<Taken>),
}

/// The pane's pick.
pub(super) struct Picker {
    stage: Option<Stage>,
    /// Counts the picks: what an earlier one still says is not heard.
    count: usize,
    note: Entity<TextField>,
    /// The agents of the pane's checkout, and the one that gets it.
    agents: Vec<PickAgent>,
    to: Option<PaneId>,
}

impl Picker {
    pub fn new(cx: &mut App) -> Picker {
        let options = TextFieldOptions {
            size: Size::Compact,
            placeholder: "What should change?".into(),
            ..Default::default()
        };
        let note = cx.new(|cx| TextField::new(options, cx));
        Picker { stage: None, count: 0, note, agents: Vec::new(), to: None }
    }

    pub fn note(&self) -> &Entity<TextField> {
        &self.note
    }

    /// How many rows its strip has in a pane `width` wide.
    pub fn rows(&self, width: f32) -> usize {
        match &self.stage {
            None => 0,
            Some(Stage::Taken(_)) if width < ONE_ROW => 2,
            Some(_) => 1,
        }
    }

    pub fn waits(&self) -> bool {
        matches!(self.stage, Some(Stage::Waits))
    }

    fn taken(&self) -> Option<&Taken> {
        match &self.stage {
            Some(Stage::Taken(taken)) => Some(taken),
            _ => None,
        }
    }
}

/// `pick.js`, called for `act`.
#[cfg_attr(not(any(page, test)), allow(dead_code))]
pub(super) fn script(act: &str) -> String {
    let secret = serde_json::json!({
        "whole": SECRET_NAMES, "parts": SECRET_PARTS, "starts": SECRET_STARTS,
    });
    let pick = include_str!("pick.js");
    format!("{pick}({}, {secret})", Value::from(act))
}

/// What `ask` hands its answer to, and how it comes; `None` once nobody will answer.
#[cfg(page)]
pub(super) fn answer<T: 'static>() -> (guard::Done<T>, impl Future<Output = Option<T>>) {
    let (tx, rx) = async_channel::bounded(1);
    let done = move |answer| {
        let _ = tx.try_send(answer);
    };
    (Box::new(done), async move { rx.recv().await.ok() })
}

impl BrowserPane {
    /// Whether an element can be picked now: on a page of the pane's own that shows.
    pub(super) fn can_pick(&self) -> bool {
        picks() && self.popup.is_none() && self.shows_a_page()
    }

    /// The bar's button and its key: begins a pick, or ends the one under way.
    pub(super) fn toggle_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.takes_notes() {
            return self.toggle_point(window, cx);
        }
        if self.pick.waits() {
            self.close_pick(window, cx);
        } else if self.can_pick() {
            self.begin_pick(window, cx);
        }
    }

    fn begin_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick.count += 1;
        self.pick.stage = Some(Stage::Waits);
        self.rows = None;
        // Up, Down, Enter and Esc are the page's while it waits.
        window.focus(&self.focus, cx);
        self.keys_to_page.set(true);
        #[cfg(page)]
        if let Some(page) = &self.page {
            let count = self.pick.count;
            let (done, answer) = answer();
            page.run(&script("pick"), done);
            cx.spawn_in(window, async move |this, cx| {
                let answer = answer.await.flatten();
                let _ = this.update_in(cx, |this, window, cx| {
                    if this.pick.count == count && this.pick.waits() {
                        this.picked(answer.as_deref(), window, cx);
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// The pick's end: an element, nothing, or no page any more.
    pub(super) fn picked(
        &mut self,
        answer: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pick.stage = match answer {
            None => Some(Stage::Ended(CHANGED)),
            Some("null") => None,
            Some(json) => Some(match parse(json, self.page_url()) {
                Some(pick) => {
                    let taken = Taken { pick, picture: Picture::Pending };
                    Stage::Taken(Box::new(taken))
                }
                None => Stage::Ended(REFUSED),
            }),
        };
        if self.pick.taken().is_some() {
            self.pick.note.update(cx, |note, cx| note.set_text("", cx));
            self.keys_to_page.set(false);
            self.release_keys();
            window.focus(&self.pick.note.focus_handle(cx), cx);
            self.take_picture(window, cx);
        }
        cx.notify();
    }

    /// The picked element's picture, for as long as it may take. One that moved meanwhile is taken
    /// once more.
    #[cfg(page)]
    fn take_picture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(taken), Some(page)) = (self.pick.taken(), self.page.clone()) else {
            return self.picture_is(self.pick.count, None, cx);
        };
        let (count, mut at) = (self.pick.count, taken.pick.rect);
        cx.spawn_in(window, async move |this, cx| {
            let mut picture = None;
            for _ in 0..2 {
                let (done, png) = answer();
                page.picture(Some(at), guard::PICTURE_MAX, done);
                let Some(png) = png.await.flatten() else { break };
                let (done, now) = answer();
                page.run(&script("box"), done);
                let now = now.await.flatten().and_then(|now| serde_json::from_str(&now).ok());
                let Some(now) = now.as_ref().and_then(numbers::<4>) else { break };
                if at.iter().zip(now).all(|(was, is)| (was - is).abs() <= STILL) {
                    picture = Some(png);
                    break;
                }
                at = now;
            }
            drop(page);
            let _ = this.update(cx, |this, cx| this.picture_is(count, picture, cx));
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PICTURE_WAIT).await;
            let _ = this.update(cx, |this, cx| this.picture_is(count, None, cx));
        })
        .detach();
    }

    #[cfg(not(page))]
    fn take_picture(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.picture_is(self.pick.count, None, cx);
    }

    /// The picture of pick `count` is there, or will not be: the first word counts. The element is
    /// framed on the page from now on, which the picture was not to show.
    pub(super) fn picture_is(
        &mut self,
        count: usize,
        picture: Option<Vec<u8>>,
        cx: &mut Context<Self>,
    ) {
        if let Some(Stage::Taken(taken)) = &mut self.pick.stage
            && self.pick.count == count
            && matches!(taken.picture, Picture::Pending)
        {
            taken.picture = picture.map_or(Picture::None, Picture::There);
            self.tell_page("mark");
            cx.notify();
        }
    }

    /// Calls the page's side for `act`, whose answer nobody waits for.
    fn tell_page(&self, act: &'static str) {
        #[cfg(page)]
        self.with_page(|page| page.run(&script(act), Box::new(|_| {})));
        #[cfg(not(page))]
        let _ = act;
    }

    /// Nobody can click in the page any more: a pick under way ends there and here.
    pub(super) fn drop_pick(&mut self) {
        if self.pick.waits() {
            self.end_pick();
        }
    }

    /// The pick is over, and nothing of it stays on the page.
    fn end_pick(&mut self) {
        self.pick.stage = None;
        self.tell_page("end");
    }

    /// The page a pick waits in went.
    #[cfg(page)]
    pub(super) fn pick_lost_page(&mut self) {
        if self.pick.waits() {
            self.pick.stage = Some(Stage::Ended(CHANGED));
        }
    }

    /// The strip goes, and the page has the keys again.
    fn close_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_pick();
        if self.focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
            self.keys_to_page(window, cx);
        }
        cx.notify();
    }

    /// Whether the strip asks which agents there are.
    pub(crate) fn wants_agents(&self) -> bool {
        self.pick.taken().is_some()
    }

    /// The agents a picked element can go to, with what the user calls them. The one that got the
    /// last pick stays, else it is `first`.
    pub(crate) fn set_agents(&mut self, agents: Vec<PickAgent>, first: Option<PaneId>) {
        if !agents.iter().any(|(id, ..)| Some(*id) == self.pick.to) {
            self.pick.to = first;
        }
        self.pick.agents = agents;
    }

    /// The agent the element goes to.
    fn pick_agent(&self) -> Option<&PickAgent> {
        self.pick.agents.iter().find(|(id, ..)| Some(*id) == self.pick.to)
    }

    /// The text for a prompt, saying whether a picture comes with it.
    fn pick_text(&self, picture: bool, cx: &App) -> Option<String> {
        let taken = self.pick.taken()?;
        let mark = new_mark().inspect_err(|e| log::error!("browser pane: no mark: {e}")).ok()?;
        Some(prompt_text(&taken.pick, &self.pick.note.read(cx).text(cx), picture, &mark))
    }

    /// "Add to prompt": the workspace puts it there, and says so with [`Self::pick_is_added`].
    pub(super) fn add_to_prompt(&mut self, cx: &mut Context<Self>) {
        let (Some(taken), Some((to, ..))) = (self.pick.taken(), self.pick_agent()) else { return };
        let picture = match &taken.picture {
            Picture::There(png) => Some(png.clone()),
            _ => None,
        };
        if let Some(text) = self.pick_text(picture.is_some(), cx) {
            cx.emit(BrowserEvent::Pick { to: *to, text, picture });
        }
    }

    /// The element is in the agent's prompt, which has the keys now.
    pub(crate) fn pick_is_added(&mut self, cx: &mut Context<Self>) {
        self.end_pick();
        cx.notify();
    }

    fn copy_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.pick_text(false, cx) {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            trunkr_ui::flash(window, cx, "Copied");
            self.close_pick(window, cx);
        }
    }

    /// What was typed into the note: as much as the prompt takes of it.
    pub(super) fn note_event(&mut self, event: &TextFieldEvent, cx: &mut Context<Self>) {
        match event {
            TextFieldEvent::Changed => {
                let text = self.pick.note.read(cx).text(cx);
                if let Some((end, _)) = text.char_indices().nth(NOTE_MAX) {
                    self.pick.note.update(cx, |note, cx| note.set_text(&text[..end], cx));
                }
            }
            TextFieldEvent::Submit => self.add_to_prompt(cx),
        }
    }

    /// Esc where the page has not got the keys: the end of a pick under way.
    pub(super) fn escape_pick(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ControlFlow<()> {
        if self.escape_note(window, cx) {
            return ControlFlow::Break(());
        }
        if !self.pick.waits() {
            return ControlFlow::Continue(());
        }
        self.close_pick(window, cx);
        ControlFlow::Break(())
    }

    /// The pick's strip: what to do, what became of it, or the element with its note and its agent.
    pub(super) fn render_pick(
        &self,
        width: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let line = |text: &'static str| {
            strip(t)
                .debug_selector(|| "bp-pick-strip".into())
                .child(cut_text("bp-pick-line", text).flex_1().text_color(hsla(t.text_dim)))
        };
        Some(match self.pick.stage.as_ref()? {
            Stage::Waits => line("Click an element. Esc to cancel").child(self.pick_close(t, cx)),
            Stage::Ended(why) => {
                let again = Button::new("bp-pick-again", "Pick again").size(Size::Compact);
                let again = again.disabled(!self.can_pick()).on_press(
                    cx.listener(|this, _: &Pressed, window, cx| this.toggle_pick(window, cx)),
                );
                line(why).child(again).child(self.pick_close(t, cx))
            }
            Stage::Taken(taken) => self.render_taken(taken, width, t, cx),
        })
    }

    fn pick_close(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let close = cx.listener(|this, _: &Pressed, window, cx| this.close_pick(window, cx));
        bar_button("bp-pick-close", icons::CLOSE, "Close".into(), true, t.text_dim, t, close)
    }

    fn render_taken(
        &self,
        taken: &Taken,
        width: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let one_row = width >= ONE_ROW;
        let name = div()
            .flex()
            .items_center()
            .min_w(px(0.0))
            .max_w(relative(if one_row { 0.24 } else { 0.4 }))
            .gap(px(tokens::SPACE_XS))
            .child(icon(icons::PICK, 14.0).flex_none().text_color(hsla(t.text_dim)))
            .child(cut_text("bp-pick-name", label(&taken.pick)));
        let bare = matches!(taken.picture, Picture::None).then(|| {
            div()
                .debug_selector(|| "bp-pick-bare".into())
                .flex_none()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child("No picture")
        });
        let note = div()
            .debug_selector(|| "bp-pick-note".into())
            .flex_1()
            .min_w(px(60.0))
            // An empty note's Esc closes; words are not lost to a key.
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let note = this.pick.note.read(cx);
                let empty = note.text(cx).is_empty() && !note.is_composing(cx);
                if e.keystroke.key == "escape" && empty {
                    cx.stop_propagation();
                    this.close_pick(window, cx);
                }
            }))
            .child(self.pick.note.clone());
        let add = Button::new("bp-pick-add", "Add to prompt")
            .variant(ButtonVariant::Primary)
            .size(Size::Compact)
            .disabled(self.pick_agent().is_none())
            .on_press(cx.listener(|this, _: &Pressed, _, cx| this.add_to_prompt(cx)));
        let copy = Button::new("bp-pick-copy", "Copy")
            .variant(ButtonVariant::Text)
            .on_press(cx.listener(|this, _: &Pressed, window, cx| this.copy_pick(window, cx)));
        let to = self.render_agents(t, cx);
        let does = [
            div().debug_selector(|| "bp-pick-add".into()).flex_none().child(add),
            div().debug_selector(|| "bp-pick-copy".into()).flex_none().child(copy),
        ];
        let first = strip(t).child(name).children(bare).child(note);
        if one_row {
            return first
                .debug_selector(|| "bp-pick-strip".into())
                .child(to.max_w(relative(0.24)))
                .children(does)
                .child(self.pick_close(t, cx));
        }
        div()
            .flex_none()
            .debug_selector(|| "bp-pick-strip".into())
            .child(first.child(self.pick_close(t, cx)))
            .child(strip(t).child(to.flex_1()).children(does))
    }

    /// Which agent gets it, a menu where there are several.
    fn render_agents(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        let to = div()
            .id("bp-pick-to")
            .debug_selector(|| "bp-pick-to".into())
            .flex()
            .items_center()
            .min_w(px(0.0))
            .gap(px(tokens::SPACE_XS));
        let Some((_, name, mark)) = self.pick_agent() else {
            let none = cut_text("bp-pick-nobody", "No agent in this worktree");
            return to.child(none.text_color(hsla(t.text_faint)));
        };
        let to = to
            .child(div().flex_none().text_color(hsla(t.text_faint)).child("To"))
            .child(mark.draw_own(14.0, t.text_dim, t))
            .child(cut_text("bp-pick-agent", name.clone()));
        if self.pick.agents.len() < 2 {
            return to;
        }
        to.relative()
            .h(px(tokens::CTL_H_SM))
            .px(px(tokens::SPACE_XS))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.hover)))
            .child(icon(icons::CHEVRON, 14.0).flex_none().text_color(hsla(t.text_dim)))
            .child(menu_anchor(Align::Left))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    let items = this.agent_items(cx);
                    open_dropdown(window, cx, MenuFamily::Floating, e.position, items);
                }),
            )
    }

    fn agent_items(&self, cx: &Context<Self>) -> Vec<MenuItem> {
        let item = |(id, name, mark): &PickAgent| {
            let (this, id) = (cx.entity().downgrade(), *id);
            let pick = move |_: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |pane, cx| {
                    pane.pick.to = Some(id);
                    cx.notify();
                });
            };
            mark.lead(MenuItem::item(name.clone(), pick)).current(self.pick.to == Some(id))
        };
        self.pick.agents.iter().map(item).collect()
    }
}

#[cfg(all(test, page))]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    use super::*;
    use crate::browser_pane::tests::{Narrow, drawn_wide, narrow_pane};

    const MARK: PaneMark = PaneMark::Agent("claude");

    /// As the page's side answers a click on a button.
    const SAVE: &str = r##"{"title":"Shop","tag":"button","role":"","name":"Save all my changes",
        "text":"Save all my changes","selector":"#save","path":["form"],"frame":null,
        "html":"<button>Save</button>","htmlCut":false,"styles":{},"rect":[1,2,30,40],
        "view":[800,600]}"##;

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    /// The pane once the user's click picked [`SAVE`], and what it asked the workspace for.
    #[allow(clippy::type_complexity)]
    fn taken(
        cx: &mut TestAppContext,
    ) -> (Entity<Narrow>, Rc<RefCell<Vec<(PaneId, String, bool)>>>, &mut VisualTestContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let asked: Rc<RefCell<Vec<(PaneId, String, bool)>>> = Rc::default();
        let put = asked.clone();
        cx.update(|window, cx| {
            cx.subscribe(&pane, move |_, event: &BrowserEvent, _| {
                if let BrowserEvent::Pick { to, text, picture } = event {
                    put.borrow_mut().push((*to, text.clone(), picture.is_some()));
                }
            })
            .detach();
            pane.update(cx, |p, cx| {
                p.toggle_pick(window, cx);
                assert!(p.pick.waits() && p.keys_to_page.get(), "the page has the keys");
                p.picked(Some(SAVE), window, cx);
            });
        });
        draw(cx);
        (host, asked, cx)
    }

    /// The strip has every part whole in one row, and in two where the pane is narrow.
    #[gpui::test]
    fn the_picked_elements_strip_fits_every_pane(cx: &mut TestAppContext) {
        let (host, _, cx) = taken(cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let agents = vec![
            (3, "An agent with a name too long for any strip".into(), MARK),
            (4, "b".into(), MARK),
        ];
        pane.update(cx, |p, _| p.set_agents(agents, Some(3)));
        for width in (300..=900).step_by(20) {
            drawn_wide(&host, width as f32, cx);
            let of = |name: &'static str, cx: &mut VisualTestContext| {
                cx.debug_bounds(name).unwrap_or_else(|| panic!("no {name} at {width}"))
            };
            let strip = of("bp-pick-strip", cx);
            assert!(strip.right() <= px(width as f32), "{width}: {strip:?}");
            let one = [
                &["bp-pick-note", "bp-pick-to", "bp-pick-add", "bp-pick-copy"][..],
                &["bp-pick-close"],
            ]
            .concat();
            let two = [
                &["bp-pick-note", "bp-pick-close"][..],
                &["bp-pick-to", "bp-pick-add", "bp-pick-copy"],
            ];
            let rows = if width as f32 >= ONE_ROW { vec![&one[..]] } else { two.to_vec() };
            assert_eq!(pane.update(cx, |p, _| p.pick.rows(width as f32)), rows.len());
            for row in rows {
                let mut end = px(0.0);
                for name in row {
                    let part = of(name, cx);
                    assert!(part.left() >= end, "{name} at {width} lies over another: {part:?}");
                    assert!(part.size.width >= px(28.0), "{name} at {width}: {part:?}");
                    end = part.right();
                }
                assert!(end <= px(width as f32), "cut at {width}");
            }
        }
    }

    /// The user's note and the element go to the agent they chose; nothing is asked without one,
    /// and the text is still there to copy.
    #[gpui::test]
    fn an_element_goes_to_the_chosen_agent_or_the_clipboard(cx: &mut TestAppContext) {
        let (host, asked, cx) = taken(cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        cx.update(|window, cx| {
            let note = pane.read(cx).pick.note.focus_handle(cx);
            assert!(note.is_focused(window), "the note has the keys");
        });
        cx.simulate_input("Make it blue");
        cx.simulate_keystrokes("enter");
        assert!(asked.borrow().is_empty(), "nobody to give it to");
        // Of two agents, the one that got the last pick stays the choice.
        let agents = || vec![(3, "a".into(), MARK), (4, "b".into(), MARK)];
        pane.update(cx, |p, _| p.set_agents(agents(), Some(4)));
        pane.update(cx, |p, _| p.set_agents(agents(), Some(3)));
        cx.simulate_keystrokes("enter");
        pane.update(cx, |p, cx| {
            let Some(Stage::Taken(taken)) = &mut p.pick.stage else { panic!("no element") };
            taken.picture = Picture::Pending;
            p.picture_is(p.pick.count + 1, Some(vec![9]), cx);
            p.picture_is(p.pick.count, Some(vec![1]), cx);
            p.picture_is(p.pick.count, None, cx);
            let taken = p.pick.taken().map(|taken| &taken.picture);
            assert!(matches!(taken, Some(Picture::There(png)) if png == &[1]), "the first word");
        });
        draw(cx);
        let add = cx.debug_bounds("bp-pick-add").unwrap();
        cx.simulate_click(add.center(), Modifiers::none());
        let got = asked.borrow().clone();
        assert_eq!(
            got.iter().map(|(to, _, bare)| (*to, *bare)).collect::<Vec<_>>(),
            [(4, false), (4, true)]
        );
        for (_, text, _) in &got {
            assert!(text.starts_with("Make it blue\n\nAn element picked on a web page"), "{text}");
            assert!(text.contains("\nPage: http://localhost:5173/\n"), "{text}");
        }
        pane.update(cx, |p, _| assert!(p.pick.taken().is_some(), "it stays until it is there"));
        let copy = cx.debug_bounds("bp-pick-copy").unwrap();
        cx.simulate_click(copy.center(), Modifiers::none());
        let copied = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
        assert!(copied.starts_with("Make it blue\n") && !copied.contains("picture"), "{copied}");
        pane.update(cx, |p, _| assert!(p.pick.stage.is_none(), "copied"));
    }

    /// Esc closes the strip while the note is empty, and no page's word makes a pick of one that
    /// ended.
    #[gpui::test]
    fn a_pick_ends_with_a_word_why(cx: &mut TestAppContext) {
        let (host, _, cx) = taken(cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        cx.simulate_input(&"x".repeat(NOTE_MAX + 20));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(pane.read(cx).pick.note.read(cx).text(cx).len(), NOTE_MAX);
        });
        cx.simulate_keystrokes("escape");
        pane.update(cx, |p, cx| {
            assert!(p.pick.taken().is_some(), "the user's words went with a key");
            p.pick.note.update(cx, |note, cx| note.set_text("", cx));
        });
        cx.simulate_keystrokes("escape");
        pane.update(cx, |p, _| assert!(p.pick.stage.is_none()));
        for (answer, why) in [
            (Some("null"), None),
            (None, Some(CHANGED)),
            (Some("false"), Some(REFUSED)),
            (Some("{\"tag\": 1}"), Some(REFUSED)),
        ] {
            cx.update(|window, cx| {
                pane.update(cx, |p, cx| {
                    p.begin_pick(window, cx);
                    p.picked(answer, window, cx);
                    let ended = match &p.pick.stage {
                        Some(Stage::Ended(why)) => Some(*why),
                        Some(_) => panic!("{answer:?} is a pick"),
                        None => None,
                    };
                    assert_eq!(ended, why, "{answer:?}");
                });
            });
        }
        // The page went while it waited for the click.
        cx.update(|window, cx| {
            pane.update(cx, |p, cx| {
                p.begin_pick(window, cx);
                p.pick_lost_page();
                assert!(matches!(p.pick.stage, Some(Stage::Ended(CHANGED))));
                p.begin_pick(window, cx);
                p.drop_pick();
                assert!(p.pick.stage.is_none(), "nobody can click any more");
            });
        });
    }
}
