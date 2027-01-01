//! The strip over the panes: a chip for each tab of the checkout the user is in (the tabs of no
//! project while one of those is in front), then the documents opened there, and at the right end ＋
//! with the menu of what else a tab can be. It is there with one tab too, and without any, so ＋
//! never moves. A chip is as wide as its name while there is room; those that do not fit go into one
//! `+N` menu.

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, MouseButton, MouseDownEvent, Pixels,
    Point, SharedString, Stateful, TextRun, Window, div, font, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::doc_tabs::{DocKind, DocRow};
use trunkr_core::header_fit::{self, GAP};
use trunkr_core::keybindings::Action as KeyAction;
use trunkr_core::layout::{PaneId, panes};
use trunkr_pulse::state::roll_up;
use trunkr_ui::{
    Align, MenuFamily, MenuItem, Tip, hsla, menu_anchor, open_dropdown, open_menu, ui_font,
};

mod shift;
pub(super) use shift::Shift;

use super::block_pane::stays;
use super::names::split_number;
use super::pulse::mark_shape;
use super::sidebar::{
    BUTTON, Cut, DraggedTab, END as BEHIND, MARK_ROOM, ROW, Said, body_that, hover_on, item, name,
    nav_button, row_button, says, tab_fill,
};
use super::{EditWorkspace, NewTab, PaneDrag, RenameAt, Renamed, Workspace};
use crate::config::AppConfig;
use crate::icons::{self, icon};

/// How tall the strip is, and a chip in it: as a row of the sidebar beside it.
pub(super) const HEIGHT: f32 = CHIP_H + 8.0;
const CHIP_H: f32 = tokens::SIDE_ROW_H;

/// The arrow beside ＋.
const ARROW: f32 = 28.0;

/// What the strip's right end takes: ＋ and the arrow, with the gap before each.
const END: f32 = CHIP_H + ARROW + 2.0 * GAP;

/// Between a chip's icon and its name.
const ICON_GAP: f32 = 6.0;

/// What × takes behind a name.
const CLOSE: f32 = BUTTON + tokens::SPACE_XS;

/// The signs a tab's chip has before its name; and the icon of its only pane, or of a document.
const SIGN: f32 = 12.0;
const DOC_ICON: f32 = 14.0;

/// A chip's width while its name is typed.
const FIELD: f32 = 200.0;

/// One chip of the strip.
#[derive(Clone)]
enum Chip {
    /// Tab `index`, which its clicks name by its first pane (see `select_tab_of`).
    Tab {
        index: usize,
        first: PaneId,
    },
    Doc(DocRow),
}

impl Workspace {
    /// The tabs the strip shows, by their index: those that belong where the user is.
    pub(super) fn strip_tabs(&self) -> Vec<usize> {
        let here = self.chosen_spot();
        let shown = |index: &usize| {
            !self.panes_in_tab(*index).is_empty() && self.spot_of_tab(*index) == here
        };
        (0..self.tabs.count()).filter(shown).collect()
    }

    /// Whether tab `index` is what the user looks at.
    pub(super) fn is_front_tab(&self, index: usize) -> bool {
        self.panes_in_front() && index == self.tabs.active_index()
    }

    fn chips(&self) -> Vec<Chip> {
        let tab = |index| Some(Chip::Tab { index, first: *self.panes_in_tab(index).first()? });
        let docs = self.side.docs_in(self.chosen_place().as_ref());
        let tabs = self.strip_tabs().into_iter().filter_map(tab);
        tabs.chain(docs.into_iter().map(Chip::Doc)).collect()
    }

    /// How wide `chip` is with its whole name.
    fn chip_width(&self, chip: &Chip, window: &Window, cx: &App) -> f32 {
        let (icons, text) = match chip {
            Chip::Tab { index, .. } if self.renamed_in_chip(*index).is_some() => return FIELD,
            Chip::Tab { index, .. } => {
                let signs = self.tab_signs(*index).count() as f32 * (SIGN + ICON_GAP);
                let mark = self.lone_pane(*index).map_or(0.0, |_| DOC_ICON + ICON_GAP);
                let close = if self.is_front_tab(*index) { CLOSE } else { 0.0 };
                (signs + mark + close, self.tab_label(*index, cx))
            }
            Chip::Doc(doc) => {
                let close = if doc.active { CLOSE } else { 0.0 };
                (DOC_ICON + ICON_GAP + close, SharedString::from(doc.info.title.clone()))
            }
        };
        let wide = |text: &str| {
            let run = TextRun {
                len: text.len(),
                font: font(ui_font()),
                color: Default::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let (text, size) = (SharedString::from(text.to_owned()), px(tokens::UI_FONT_MD));
            f32::from(window.text_system().shape_line(text, size, &[run], None).width).ceil()
        };
        let (own, number) = split_number(text.lines().next().unwrap_or_default());
        tokens::SPACE_MD + icons + wide(own) + wide(number) + 1.0 + MARK_ROOM + BEHIND
    }

    /// The strip, as wide as the body has it.
    pub(super) fn render_tab_strip(
        &self,
        t: &ChromeTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let style = crate::theme::style(cx);
        let filled = style.ground.is_some()
            || style.background.is_some()
            || !style.light.is_empty()
            || style.pattern.is_some();
        let t = &crate::theme::over_fill(t, filled);
        let chips = self.chips();
        let front = chips.iter().position(|chip| match chip {
            Chip::Tab { index, .. } => self.is_front_tab(*index),
            Chip::Doc(doc) => doc.active,
        });
        let wants: Vec<f32> = chips.iter().map(|chip| self.chip_width(chip, window, cx)).collect();
        let fit = header_fit::chips(&wants, front, CLOSE, self.strip_width - END);
        let (mut shown, mut folded) = (Vec::new(), Vec::new());
        self.step_shift(cx);
        for (i, chip) in chips.into_iter().enumerate() {
            let width = fit.iter().find(|(shown, _)| *shown == i).map(|(_, width)| px(*width));
            shown.push(match (width, chip) {
                (None, chip) => {
                    folded.push(chip);
                    continue;
                }
                (Some(width), Chip::Tab { index, first }) => {
                    let (dx, wide) = self.shifted(index, width.into(), cx);
                    let chip = self.tab_chip(index, first, t, cx).w(px(wide)).flex_none();
                    if dx == 0.0 && px(wide) == width {
                        chip.into_any_element()
                    } else {
                        // Its place is kept as wide as it will be.
                        let place = div().relative().left(px(dx)).w(width).flex_none();
                        place.child(chip).into_any_element()
                    }
                }
                (Some(width), Chip::Doc(doc)) => {
                    self.doc_chip(&doc, t, cx).w(width).flex_none().into_any_element()
                }
            });
        }
        let more = (!folded.is_empty()).then(|| self.more_chip(folded, t, cx));
        // A pane's header let go on the free part or on ＋ gets a tab of its own.
        let lit = hsla(hover_on(None, t));
        let free = div()
            .id("strip-free")
            .debug_selector(|| "strip-free".into())
            .relative()
            .flex_1()
            .h_full()
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .on_drop(Self::own_tab(cx))
            .drag_over::<PaneDrag>(move |s, _, _, _| s.bg(lit));
        let bindings = crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config));
        let plus = nav_button("strip-new", icons::PLUS, t)
            .debug_selector(|| "strip-new".into())
            .size(px(CHIP_H))
            .on_drop(Self::own_tab(cx))
            .drag_over::<PaneDrag>(move |s, _, _, _| s.bg(lit))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.new_tab(&NewTab, window, cx);
            }));
        let arrow = nav_button("strip-menu", icons::CHEVRON, t)
            .debug_selector(|| "strip-menu".into())
            .w(px(ARROW))
            .h(px(CHIP_H))
            .child(menu_anchor(Align::Right))
            .on_click(cx.listener(|this, e: &ClickEvent, window, cx| {
                let items = this.new_tab_items(this.chosen_place(), cx);
                open_dropdown(window, cx, MenuFamily::Floating, e.position(), items);
            }));
        let tip = bindings.labeled("New terminal", KeyAction::NewTab);
        div()
            .relative()
            .debug_selector(|| "area-strip".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(GAP))
            .w_full()
            .h(px(HEIGHT))
            .child(super::onboarding::probe(&self.strip_at))
            .children(self.chips_going(t, cx))
            .children(shown)
            .children(more)
            .child(free.child(super::onboarding::probe(&self.strip_free)))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(GAP))
                    .child(super::titlebar::pill_probe(&self.tour.new_tab))
                    .child(Tip::new("strip-new-tip", tip, plus).flex_none())
                    .child(
                        Tip::new("strip-menu-tip", "New agent, browser, SSH\u{2026}", arrow)
                            .flex_none(),
                    ),
            )
    }

    fn own_tab(cx: &mut Context<Self>) -> impl Fn(&PaneDrag, &mut Window, &mut App) + 'static {
        cx.listener(|this, dragged: &PaneDrag, window, cx| {
            this.drop_pane_on_strip(dragged.pane, window, cx);
        })
    }

    /// A pane's header let go on the strip where no chip is: the pane has a tab of its own from now
    /// on. One that is alone in its tab has that already; a Shift-drag tears it off instead.
    fn drop_pane_on_strip(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        if self.drags.shift || window.modifiers().shift {
            return;
        }
        self.take_header_drop(pane);
        let Some(index) = self.tabs.tab_of(pane) else { return };
        if self.panes_in_tab(index).len() < 2 {
            return;
        }
        let place = self.tabs.place(index).cloned();
        if self.tabs.move_pane_to_new_tab(pane, place) {
            self.maximized.remove(&pane);
            self.activate(pane, window, cx);
            self.tab_went(cx);
        }
    }

    /// What a tab's chip shows of it before its name, each with its words: a bookmark on a saved one,
    /// a window where its panes are all out in windows of their own, a split where it has several.
    fn tab_signs(&self, index: usize) -> impl Iterator<Item = (&'static [u8], &'static str)> {
        let own = self.panes_in_tab(index);
        let saved = self.tabs.tab(index).is_some_and(|tab| tab.workspace_id.is_some());
        let out = own.iter().all(|pane| self.detached.panes.contains_key(pane));
        let signs = [
            saved.then_some((icons::SAVED, "Saved tab")),
            out.then_some((icons::WINDOW, super::tearoff::ALL_OUT)),
            (!out && own.len() > 1).then_some((icons::SPLIT, "")),
        ];
        signs.into_iter().flatten()
    }

    /// The only pane of a tab without a sign: its chip shows what that is.
    fn lone_pane(&self, index: usize) -> Option<PaneId> {
        let plain = self.tab_signs(index).next().is_none();
        self.panes_in_tab(index).first().copied().filter(|_| plain)
    }

    /// The field over the name of tab `index`, while it is up in its chip.
    fn renamed_in_chip(&self, index: usize) -> Option<AnyElement> {
        let rename = self.renaming.as_ref().filter(|rename| rename.at == RenameAt::Strip)?;
        let Renamed::Tab(pane) = rename.what else { return None };
        let here = self.tab_index_of_pane(pane) == Some(index);
        let field = || div().flex_1().min_w(px(0.0)).child(rename.field.clone());
        here.then(|| field().into_any_element())
    }

    /// A tab's chip: its signs or its only pane's icon, its name, its panes' most urgent state, and ×
    /// before that on the tab in front, and while the mouse is on it.
    fn tab_chip(
        &self,
        index: usize,
        first: PaneId,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Tip {
        let active = self.is_front_tab(index);
        let own = self.panes_in_tab(index);
        let fill = tab_fill(active, t, cx);
        let title = self.tab_label(index, cx);
        let signs: Vec<_> = self.tab_signs(index).collect();
        let cut = Cut::default();
        let mut tip = vec![Said::cut(title.clone(), &cut)];
        if own.len() > 1 {
            let panes = own.iter().map(|&pane| self.pane_label(pane, cx)).collect::<Vec<_>>();
            tip.push(Said::always(panes.join(", ")));
        }
        tip.extend(
            signs.iter().filter(|(_, word)| !word.is_empty()).map(|&(_, w)| Said::always(w)),
        );
        // Its number while the key for it is held, where its first icon is otherwise.
        let number = self.tab_number(index);
        let signs = signs.into_iter().skip(usize::from(number.is_some())).map(|(glyph, _)| {
            icon(glyph, SIGN).flex_none().text_color(hsla(t.text_faint)).into_any_element()
        });
        let number = number.map(|number| super::tab_numbers::number_cap(index, number, t));
        let lone = self.lone_pane(index).filter(|_| number.is_none()).map(|pane| {
            let mark = self.pane_mark(pane, cx).draw_own(DOC_ICON, t.text_faint, t);
            div()
                .debug_selector(move || format!("tab-mark-{index}"))
                .flex_none()
                .size(px(DOC_ICON))
                .child(mark)
        });
        let close = row_button(("close-chip", index), icons::CLOSE, t)
            .debug_selector(move || format!("close-chip-{index}"))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                // The second click of a double-click falls on the chip that moved up under it.
                if event.click_count() < 2 {
                    this.close_tab_of(first, window, cx);
                }
            }));
        let mark = self.rolled_up(&own, fill.unwrap_or(t.ground), t, cx);
        let name = self.renamed_in_chip(index).unwrap_or_else(|| {
            let label = |_| name(title.clone(), &cut, false, t);
            body_that((active, false), label, false, None, Some(close), mark)
                .id(("tab-chip-title", index))
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    if e.click_count() == 2 {
                        cx.stop_propagation();
                        this.rename_in_strip(first, window, cx);
                    }
                }))
                .into_any_element()
        });
        let hover = hover_on(fill, t);
        let chip = chip_box(("tab-chip", index), active, t, cx)
            .debug_selector(move || format!("tab-chip-{index}"))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.show_tab_of(first, window, cx);
            }))
            .on_aux_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                if e.is_middle_click() {
                    this.close_tab_of(first, window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let items = this.chip_menu(first, e.position, cx);
                    open_menu(window, cx, MenuFamily::Context, e.position, items);
                }),
            )
            // Not while a name is being typed.
            .when_some(self.tabs.tab_key(index).filter(|_| self.renaming.is_none()), |d, key| {
                d.on_drag(DraggedTab { key, title }, Self::tab_chip_in_hand(cx))
            })
            .on_drop(cx.listener(move |this, dragged: &DraggedTab, _, cx| {
                if let Some(from) = this.tabs.index_of_key(dragged.key) {
                    this.move_tab(from, index, cx);
                }
            }))
            .drag_over::<DraggedTab>(move |s, _, _, _| s.bg(hsla(hover)))
            // A pane's header let go here moves that pane into this tab. Lit only for one of
            // another tab: only those move.
            .on_drop(cx.listener(move |this, dragged: &PaneDrag, window, cx| {
                this.move_pane_to_tab_of(dragged.pane, first, window, cx);
            }))
            .drag_over::<PaneDrag>(
                move |s, drag, _, _| {
                    if own.contains(&drag.pane) { s } else { s.bg(hsla(hover)) }
                },
            )
            .children(number)
            .children(signs)
            .children(lone)
            .child(name);
        Tip::made(("tab-chip-tip", index), chip.w_full(), says(tip))
    }

    /// An open document (#1215): a click brings it in front of the panes, × closes it (its panel
    /// asks first about unsaved changes). It is a file or a note, no set of panes: nothing to
    /// rename and nothing to drag.
    fn doc_chip(&self, doc: &DocRow, t: &ChromeTheme, cx: &mut Context<Self>) -> Tip {
        let kind = doc.kind;
        let key = match kind {
            DocKind::File => 0usize,
            DocKind::Note => 1,
            DocKind::Diff => 2,
        };
        let close = row_button(("close-doc", key), icons::CLOSE, t).on_click(cx.listener(
            move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.close_doc(kind, window, cx);
            },
        ));
        let title = SharedString::from(doc.info.title.clone());
        let label = |_| name(title.clone(), &Cut::default(), false, t);
        // As its head has it.
        let unsaved = doc.info.unsaved.then(|| {
            let dot = div().debug_selector(move || format!("doc-chip-unsaved-{key}"));
            dot.size(px(8.0)).rounded_full().bg(hsla(t.text_dim)).into_any_element()
        });
        let chip = chip_box(("doc-chip", key), doc.active, t, cx)
            .debug_selector(move || format!("doc-chip-{key}"))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.show_doc(kind, window, cx);
            }))
            .on_aux_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                if e.is_middle_click() {
                    this.close_doc(kind, window, cx);
                }
            }))
            .child(icon(doc_icon(kind), DOC_ICON).flex_none().text_color(hsla(t.text_faint)))
            .child(body_that((doc.active, false), label, false, None, Some(close), unsaved));
        // Its path.
        Tip::new(("doc-chip-tip", key), doc.info.tip.clone(), chip.w_full())
    }

    /// `+N`: the chips that do not fit, in a menu, with the most urgent state of what is in them.
    fn more_chip(&self, folded: Vec<Chip>, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let inside = folded.iter().filter_map(|chip| match chip {
            Chip::Tab { index, .. } => Some(self.panes_in_tab(*index)),
            Chip::Doc(_) => None,
        });
        let inside: Vec<PaneId> = inside.flatten().collect();
        let mark = self.rolled_up(&inside, t.ground, t, cx);
        let label = format!("+{}", folded.len());
        let chip = chip_box("more-chip", false, t, cx)
            .debug_selector(|| "more-chip".into())
            .w(px(header_fit::MORE))
            .justify_center()
            .child(menu_anchor(Align::Left))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                let items = folded.iter().map(|chip| this.folded_row(chip, cx)).collect();
                open_dropdown(window, cx, MenuFamily::Floating, e.position(), items);
            }))
            .child(label)
            .children(mark);
        Tip::new("more-chip-tip", "More tabs", chip).flex_none().into_any_element()
    }

    /// A chip as a row of `+N`'s menu.
    fn folded_row(&self, chip: &Chip, cx: &mut Context<Self>) -> MenuItem {
        match chip {
            Chip::Tab { index, first } => {
                let first = *first;
                let own = self.panes_in_tab(*index);
                let title = self.tab_label(*index, cx);
                let row = item(
                    title,
                    Box::new(move |ws, window, cx| ws.show_tab_of(first, window, cx)),
                    cx,
                );
                let row = self.pane_mark(first, cx).lead(row);
                match roll_up(own.iter().map(|&id| self.state_shown(id, cx))) {
                    Some(state) => {
                        let colour = trunkr_ui::chrome(cx).state(state.color());
                        row.mark(mark_shape(state), colour)
                    }
                    None => row,
                }
            }
            Chip::Doc(doc) => {
                let kind = doc.kind;
                item(
                    doc.info.title.clone(),
                    Box::new(move |ws, window, cx| ws.show_doc(kind, window, cx)),
                    cx,
                )
                .icon(doc_icon(kind))
            }
        }
    }

    /// Ctrl+K's "Rename tab…".
    pub(super) fn rename_active_tab(
        &mut self,
        _: &super::RenameTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rename_in_strip(self.active, window, cx);
    }

    /// Ctrl+K's "Rename pane…".
    pub(super) fn rename_active_pane(
        &mut self,
        _: &super::RenamePane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.begin_rename(self.active, window, cx);
    }

    /// The inline field over the title of the tab holding `pane`, in its chip.
    fn rename_in_strip(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.rename_tab_at(pane, RenameAt::Strip, window, cx);
    }

    /// The menu of the chip of the tab holding `pane`, opened at `at`.
    fn chip_menu(&self, pane: PaneId, at: Point<Pixels>, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let Some(index) = self.tab_index_of_pane(pane) else { return Vec::new() };
        let Some(tab) = self.tabs.tab(index) else { return Vec::new() };
        let docked = panes(&tab.tree);
        let save = match &tab.workspace_id {
            Some(id) => {
                let edit = EditWorkspace { id: id.clone() };
                item(
                    "Edit commands\u{2026}",
                    Box::new(move |ws, window, cx| ws.edit_workspace(&edit, window, cx)),
                    cx,
                )
                .icon(icons::SHELL)
            }
            None => {
                // A tab of no project is not saved in one: its folder becomes one with it.
                let label = match self.spot_of_tab(index) {
                    Some(_) => "Save in project\u{2026}",
                    None => "Save tab\u{2026}",
                };
                let save = item(
                    label,
                    Box::new(move |ws, window, cx| ws.prompt_save_tab(pane, window, cx)),
                    cx,
                )
                .icon(icons::SAVED);
                // One whose panes are all out in windows of their own has nothing to save.
                if docked.is_empty() { save.disabled() } else { save }
            }
        };
        let window = match self.own_window(&docked) {
            Ok(pane) => item(
                "Move to new window",
                Box::new(move |ws, window, cx| ws.tear_off(pane, at, window, cx)),
                cx,
            ),
            Err(why) => MenuItem::item("Move to new window", |_, _| {}).disabled().tip(why),
        };
        let window = window.icon(icons::WINDOW);
        let rename = item(
            "Rename\u{2026}",
            Box::new(move |ws, window, cx| ws.rename_in_strip(pane, window, cx)),
            cx,
        )
        .icon(icons::PENCIL);
        let mut items = vec![rename, save];
        items.extend(self.make_project_item(pane, cx));
        items.push(window);
        items.extend(self.close_rows(pane, cx));
        items
    }

    /// The pane a tab with the panes `docked` can hand to a window of its own, or why it cannot: a
    /// window holds one pane, and what works on the main window stays in it.
    pub(super) fn own_window(&self, docked: &[PaneId]) -> Result<PaneId, &'static str> {
        let &[pane] = docked else {
            return Err(match docked {
                [] => "It is in its own window",
                _ => "A window holds one pane",
            });
        };
        self.leaves_window(pane).map(|()| pane)
    }

    /// Whether pane `pane` can have a window of its own, or why not.
    pub(super) fn leaves_window(&self, pane: PaneId) -> Result<(), &'static str> {
        match self.block_of(pane).map(stays) {
            Some(Some(why)) => Err(why),
            None if !self.panes.contains_key(&pane) => Err("A page stays in this window"),
            _ => Ok(()),
        }
    }
}

pub(crate) fn doc_icon(kind: DocKind) -> &'static [u8] {
    match kind {
        DocKind::File => icons::FILE,
        DocKind::Note => icons::NOTE,
        DocKind::Diff => icons::BRANCH,
    }
}

/// A chip's box: raised while it is the one in front.
fn chip_box(id: impl Into<ElementId>, active: bool, t: &ChromeTheme, cx: &App) -> Stateful<Div> {
    let fill = tab_fill(active, t, cx);
    let tint = hover_on(fill, t);
    div()
        .id(id)
        .group(ROW)
        .relative()
        .flex()
        .items_center()
        .gap(px(ICON_GAP))
        .h(px(CHIP_H))
        .pl(px(tokens::SPACE_MD))
        .pr(px(BEHIND))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
        .cursor_pointer()
        .whitespace_nowrap()
        .text_size(px(tokens::UI_FONT_MD))
        .text_color(hsla(if active { t.text } else { t.text_dim }))
        .when_some(fill, |d, fill| d.bg(hsla(fill)))
        .hover(|s| s.bg(hsla(tint)).text_color(hsla(t.text)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::areas::tests::{at, draw};
    use crate::workspace::projects::tests::{change, folders, tab, window};
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, size};
    use serde_json::json;

    /// Tabs 0 and 2 in the project Shop, tab 1 in Docs and tab 3 in none, Shop's first in front.
    fn three_places<'a>(
        root: &tempfile::TempDir,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, [String; 2], &'a mut VisualTestContext) {
        let [shop, docs] = folders(root, ["shop", "docs"]);
        let entries = json!([
            {"id": "shop", "name": "Shop", "rootCwd": shop, "grid": {"rows": 1, "cols": 1}},
            {"id": "docs", "name": "Docs", "rootCwd": docs, "grid": {"rows": 1, "cols": 1}},
        ]);
        let tabs = vec![
            tab(1, "Shop", &shop, Some("shop")),
            tab(2, "Notes", &docs, None),
            tab(3, "Logs", &shop, None),
            tab(4, "Router", "/elsewhere", None),
        ];
        let (view, cx) = window(entries, tabs, cx);
        cx.simulate_resize(size(px(1400.0), px(800.0)));
        draw(cx);
        (view, [shop, docs], cx)
    }

    fn click(id: &'static str, cx: &mut VisualTestContext) {
        let center = at(id, cx).center();
        cx.simulate_click(center, Modifiers::none());
        draw(cx);
    }

    fn active(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| view.read(cx).tabs.active_index())
    }

    fn drag(
        from: Point<Pixels>,
        to: Point<Pixels>,
        cx: &mut VisualTestContext,
        held: impl FnOnce(&mut VisualTestContext),
    ) {
        let none = Modifiers::none();
        cx.simulate_mouse_down(from, MouseButton::Left, none);
        // The first move starts the drag, the next one is over where it goes.
        cx.simulate_mouse_move(from + gpui::point(px(8.0), px(8.0)), MouseButton::Left, none);
        draw(cx);
        cx.simulate_mouse_move(to, MouseButton::Left, none);
        draw(cx);
        held(cx);
        cx.simulate_mouse_up(to, MouseButton::Left, none);
        draw(cx);
    }

    /// WHEN a tab's chip is dragged over a pane of the tab in front THEN the half it would take is
    /// shown, and WHEN it is let go there THEN its panes join and the tab is gone. WHEN a pane's
    /// header is let go on the free part of the strip THEN it has a tab of its own.
    #[gpui::test]
    fn a_tab_is_dragged_into_the_panes_and_a_pane_out_again(cx: &mut TestAppContext) {
        use trunkr_core::pane_drop::DropZone;
        use trunkr_core::tree::Edge;
        let root = tempfile::tempdir().unwrap();
        let (view, _, cx) = three_places(&root, cx);
        let card = cx.update(|_, cx| view.read(cx).drags.pane_bounds[&1].bounds.get());
        let right = gpui::point(card.right() - card.size.width * 0.3, card.center().y);
        let chip = at("tab-chip-2", cx).center();
        drag(chip, right, cx, |cx| {
            let hint = cx.update(|_, cx| view.read(cx).drags.drop_hint);
            assert_eq!(hint, Some((1, DropZone::Edge(Edge::Right))));
        });
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!((ws.tabs.count(), panes(ws.tabs.active())), (3, vec![1, 3]));
            assert_eq!((ws.active, ws.drags.drop_hint, ws.drags.tab), (3, None, false));
            assert!(ws.panes.contains_key(&3), "its program runs on");
        });
        // The front tab on its own panes: nothing.
        let chip = at("tab-chip-0", cx).center();
        drag(chip, card.center(), cx, |cx| {
            assert_eq!(cx.update(|_, cx| view.read(cx).drags.drop_hint), None);
        });
        assert_eq!(cx.update(|_, cx| view.read(cx).tabs.count()), 3);
        // And out again.
        let header = cx.update(|_, cx| view.read(cx).drags.pane_bounds[&3].bounds.get().origin);
        let free = at("strip-free", cx).center();
        drag(header + gpui::point(px(40.0), px(12.0)), free, cx, |_| {});
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!((ws.tabs.count(), panes(ws.tabs.active())), (4, vec![3]));
            assert!(ws.detached.panes.is_empty(), "torn off");
            assert_eq!(ws.strip_tabs().len(), 2, "beside the tab it left");
        });
        // Alone in its tab it stays there.
        let header = cx.update(|_, cx| view.read(cx).drags.pane_bounds[&3].bounds.get().origin);
        let free = at("strip-free", cx).center();
        drag(header + gpui::point(px(40.0), px(12.0)), free, cx, |_| {});
        assert_eq!(cx.update(|_, cx| view.read(cx).tabs.count()), 4);
    }

    /// WHEN a saved tab is dragged into the panes while a pane of it is out in a window of its own THEN
    /// what stays behind is no longer the saved one, whose entry keeps all its panes.
    #[gpui::test]
    fn a_saved_tab_that_joins_leaves_its_entry_whole(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop, _] = folders(&root, ["shop", "docs"]);
        let entries = json!([
            {"id": "shop", "name": "Shop", "rootCwd": shop, "grid": {"rows": 1, "cols": 1}}]);
        let mut both = tab(1, "Shop", &shop, Some("shop"));
        let leaves = [both.tree.clone(), tab(2, "", &shop, None).tree];
        both.tree = json!({"type": "split", "id": "split-1", "direction": "row",
            "sizes": [0.5, 0.5], "children": leaves});
        let (view, cx) = window(entries, vec![both, tab(3, "Logs", &shop, None)], cx);
        cx.simulate_resize(size(px(1400.0), px(800.0)));
        draw(cx);
        crate::workspace::tearoff::tests::tear_off(&view, 2, cx);
        change(&view, cx, |ws, window, cx| {
            ws.select_tab_of(3, window, cx);
            let (key, place) = (ws.tabs.tab_key(0).unwrap(), ws.place_of_tab(0));
            assert!(place.is_some());
            ws.drags.drop_hint =
                Some((3, trunkr_core::pane_drop::DropZone::Edge(trunkr_core::tree::Edge::Right)));
            ws.drop_tab_on_pane(key, 3, window, cx);
            assert_eq!(panes(ws.tabs.active()), [3, 1]);
            let left = ws.tabs.index_of_key(key).expect("pane 2 comes back to it");
            assert_eq!(ws.tabs.tab(left).unwrap().workspace_id, None);
            let folder = |place: Option<trunkr_core::projects::Place>| place.map(|p| p.folder);
            assert_eq!(folder(ws.place_of_tab(left)), folder(place), "it went elsewhere");
        });
    }

    /// The strip has the tabs of the checkout the user is in and no others, and follows the user to
    /// the next one; the tabs of no project are a place of their own.
    #[gpui::test]
    fn the_strip_has_the_tabs_of_the_chosen_checkout(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let (view, _, cx) = three_places(&root, cx);
        let drawn = |cx: &mut VisualTestContext| {
            draw(cx);
            let ids = ["tab-chip-0", "tab-chip-1", "tab-chip-2", "tab-chip-3"];
            ids.map(|id| cx.debug_bounds(id).is_some())
        };
        assert_eq!(drawn(cx), [true, false, true, false]);
        let plus = at("strip-new", cx);
        let docs = cx.update(|_, cx| view.read(cx).place_of_tab(1).unwrap());
        change(&view, cx, |ws, window, cx| ws.choose(docs, window, cx));
        assert_eq!(drawn(cx), [false, true, false, false]);
        change(&view, cx, |ws, window, cx| ws.select_tab_of(4, window, cx));
        assert_eq!(drawn(cx), [false, false, false, true]);
        assert_eq!(at("strip-new", cx), plus, "\u{ff0b} moved");
    }

    #[gpui::test]
    fn a_tab_chip_selects_its_tab_and_its_cross_closes_it(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let (view, _, cx) = three_places(&root, cx);
        click("tab-chip-2", cx);
        assert_eq!(active(&view, cx), 2);
        // × is there while the mouse is on the chip.
        let chip = at("tab-chip-0", cx).center();
        cx.simulate_mouse_move(chip, None, Modifiers::none());
        draw(cx);
        click("close-chip-0", cx);
        cx.simulate_keystrokes("enter");
        draw(cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.tabs.count(), 3);
            assert_eq!(ws.panes_in_tab(ws.tabs.active_index()), [3], "another tab came in front");
        });
    }

    /// WHEN the pointer is elsewhere THEN the tab in front shows its ×, and no other one does.
    #[gpui::test]
    fn the_front_tab_always_has_its_cross(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let (view, _, cx) = three_places(&root, cx);
        let crosses = |cx: &mut VisualTestContext| {
            draw(cx);
            ["close-chip-0", "close-chip-2"].map(|id| cx.debug_bounds(id).is_some())
        };
        assert_eq!(crosses(cx), [true, false]);
        change(&view, cx, |ws, window, cx| ws.select_tab_of(3, window, cx));
        assert_eq!(crosses(cx), [false, true]);
        click("close-chip-2", cx);
        cx.simulate_keystrokes("enter");
        draw(cx);
        assert_eq!(cx.update(|_, cx| view.read(cx).tabs.count()), 3);
    }

    /// WHEN a tab has one pane THEN its chip shows what that is; WHEN it is saved or has several
    /// THEN the sign that says so stands there instead.
    #[gpui::test]
    fn a_tab_of_one_pane_shows_its_icon(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let (view, _, cx) = three_places(&root, cx);
        assert!(cx.debug_bounds("tab-mark-0").is_none(), "a saved tab");
        let (mark, chip) = (at("tab-mark-2", cx), at("tab-chip-2", cx));
        assert!(chip.contains(&mark.center()), "{mark:?} is not in {chip:?}");
        change(&view, cx, |ws, window, cx| {
            ws.select_tab_of(3, window, cx);
            ws.split_right(&crate::workspace::SplitRight, window, cx);
        });
        draw(cx);
        assert!(cx.debug_bounds("tab-mark-2").is_none(), "a tab of two panes");
    }

    /// The next and the previous tab are those of the checkout, whatever lies between them.
    #[gpui::test]
    fn next_and_previous_stay_in_the_checkout(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let (view, _, cx) = three_places(&root, cx);
        let mut seen = Vec::new();
        for _ in 0..3 {
            change(&view, cx, |ws, window, cx| ws.next_tab(&super::super::NextTab, window, cx));
            seen.push(active(&view, cx));
        }
        assert_eq!(seen, [2, 0, 2]);
        change(&view, cx, |ws, window, cx| ws.prev_tab(&super::super::PrevTab, window, cx));
        assert_eq!(active(&view, cx), 0);
    }

    /// The last tab of a checkout leaves its empty view, not a tab of another one; the last tab of
    /// all leaves Home.
    #[gpui::test]
    fn the_last_tab_of_a_checkout_leaves_its_empty_view(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let (view, [_, docs], cx) = three_places(&root, cx);
        change(&view, cx, |ws, window, cx| {
            ws.select_tab_of(2, window, cx);
            ws.close_tab_at(1, window, cx);
            assert_eq!(ws.chosen_place().map(|place| place.folder), Some(docs.clone()));
            assert!(ws.on_empty_place() && ws.page.is_none() && ws.strip_tabs().is_empty());
        });
        draw(cx);
        at("empty-checkout", cx);
        at("strip-new", cx);
        // Another tab closing behind it brings nothing up.
        change(&view, cx, |ws, window, cx| {
            ws.close_tab_at(0, window, cx);
            assert!(ws.on_empty_place() && ws.page.is_none());
            while ws.tabs.count() > 0 {
                ws.close_tab_at(0, window, cx);
            }
            assert!(ws.on_home());
        });
    }

    /// What does not fit is in the `+N` menu; the tab in front always has its chip.
    #[gpui::test]
    fn tabs_that_do_not_fit_go_into_more(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = folders(&root, ["shop"]);
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop,
            "grid": {"rows": 1, "cols": 1}}]);
        let tabs = (1..=12).map(|pane| tab(pane, "A tab with a name", &shop, None)).collect();
        let (view, cx) = window(entries, tabs, cx);
        cx.simulate_resize(size(px(900.0), px(600.0)));
        draw(cx);
        assert!(cx.debug_bounds("tab-chip-11").is_none(), "all twelve fit");
        let more = at("more-chip", cx);
        assert!(more.right() <= at("strip-new", cx).left(), "the chips run into \u{ff0b}");
        change(&view, cx, |ws, window, cx| ws.select_tab_of(12, window, cx));
        draw(cx);
        at("tab-chip-11", cx);
        click("more-chip", cx);
        at("menu-row-0", cx);
    }

    /// WHEN a chip has no room for all of its name THEN the number at its end still shows.
    #[gpui::test]
    fn a_cut_name_keeps_its_number(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = folders(&root, ["shop"]);
        let mut tabs = vec![tab(1, "A tab with a rather long name of its own (2)", &shop, None)];
        tabs.extend((2..=12).map(|pane| tab(pane, "Another tab", &shop, None)));
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop,
            "grid": {"rows": 1, "cols": 1}}]);
        let (_view, cx) = window(entries, tabs, cx);
        cx.simulate_resize(size(px(900.0), px(600.0)));
        draw(cx);
        let (chip, number) = (at("tab-chip-0", cx), at("name-number", cx));
        assert!(chip.size.width < px(200.0), "{chip:?} is not cut");
        let close = at("close-chip-0", cx);
        assert!(number.left() > chip.left() && number.right() <= close.left(), "{number:?}");
    }

    /// A tab is renamed in its chip: the sidebar has no row for a tab of a project.
    #[gpui::test]
    fn a_tab_is_renamed_in_its_chip(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let (view, _, cx) = three_places(&root, cx);
        change(&view, cx, |ws, window, cx| ws.rename_in_strip(3, window, cx));
        draw(cx);
        cx.simulate_keystrokes("secondary-a");
        cx.simulate_input("Server");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.tab_label(2, cx), "Server");
            assert!(ws.renaming.is_none());
        });
    }

    /// What a chip's menu saves goes by where the tab is, and only a pane that can be in a window
    /// of its own is offered one.
    #[gpui::test]
    fn a_chips_menu_goes_by_its_tab(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let (view, _, cx) = three_places(&root, cx);
        let rows = |pane: PaneId, cx: &mut VisualTestContext| {
            change(&view, cx, |ws, _, cx| {
                let items = ws.chip_menu(pane, Point::default(), cx);
                let row = |item| match item {
                    MenuItem::Item { label, disabled, .. } => Some((label.to_string(), !disabled)),
                    _ => None,
                };
                items.into_iter().filter_map(row).collect::<Vec<_>>()
            })
        };
        let want = |save: &str, window: bool| {
            let rows = [
                ("Rename\u{2026}", true),
                (save, true),
                ("Move to new window", window),
                ("Close tab", true),
                ("Close others", true),
            ];
            let mut rows = rows.map(|(label, on)| (label.to_owned(), on)).to_vec();
            // The tab of no project has no other beside it.
            if save.starts_with("Save tab") {
                rows.pop();
            }
            rows
        };
        assert_eq!(rows(1, cx), want("Edit commands\u{2026}", true));
        assert_eq!(rows(3, cx), want("Save in project\u{2026}", true));
        assert_eq!(rows(4, cx), want("Save tab\u{2026}", true));
        change(&view, cx, |ws, window, cx| {
            ws.select_tab_of(3, window, cx);
            ws.split_browser(&crate::workspace::SplitBrowser, window, cx);
        });
        if trunkr_core::flags::Flags::this_build().browser_pane {
            assert_eq!(rows(3, cx), want("Save in project\u{2026}", false));
        }
    }
}
