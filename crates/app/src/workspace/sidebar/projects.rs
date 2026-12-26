//! The projects' rows. One with a single checkout is that checkout's row too, its panes right below
//! it; with more, it is a heading and every checkout has a row, the project's own folder first. A
//! line runs from such a project down to its last checkout, each a node on it, as branches on their
//! trunk; the node of the one the user is in is the list's only accent colour.

use std::collections::HashMap;

use gpui::Div;
use trunkr_core::projects::{
    Checkout, Project, Saved, Trouble, branch_name, checkout_name, shown_checkouts,
};
use trunkr_core::sftp::visible_name;
use trunkr_ui::{Button, ButtonVariant, open_dropdown};

use super::*;
use crate::workspace::projects::{Pending, There, on_disk};
use crate::workspace::{AddProject, onboarding};

/// What a row says while another step on the same server holds up its own; its tooltip says which.
const WAITS: &str = "Waiting\u{2026}";

fn can_be_clicked(trouble: Trouble) -> bool {
    trouble.text().ends_with('\u{2026}')
}

/// The panes open in each checkout, by its spot, in the tabs' order.
type Open = HashMap<(usize, usize), Vec<PaneId>>;

/// A project's row being dragged to another place in the list.
#[derive(Clone)]
struct DraggedProject {
    id: String,
    title: SharedString,
}

impl Render for DraggedProject {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        dragged_row(self.title.clone(), cx)
    }
}

impl Workspace {
    fn open_panes_by_checkout(&self, tabs: &[Vec<PaneId>]) -> Open {
        let mut open = Open::new();
        for (index, panes) in tabs.iter().enumerate() {
            if let Some(spot) = self.spot_of_tab(index) {
                open.entry(spot).or_default().extend(panes);
            }
        }
        open
    }

    /// The heading over the list, which stays while that scrolls.
    pub(super) fn projects_heading(&self, rail: &Rail, cx: &mut Context<Self>) -> Div {
        let t = &rail.t;
        let add = nav_button("add-project", icons::PLUS, t)
            .debug_selector(|| "add-project".into())
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.add_project(&AddProject, window, cx);
            }));
        let add = rail.hint("add-project-tip", "Add project", add);
        let heading = section("Projects", t).child(div().flex_1()).child(add);
        div().flex_none().px(px(LIST_PAD)).child(heading)
    }

    /// The projects, without the hidden ones.
    pub(super) fn project_rows(
        &self,
        tabs: &[Vec<PaneId>],
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut rows = Vec::new();
        if self.projects.built.is_empty() && self.projects.pending.is_empty() {
            rows.push(self.no_projects(&rail.t, cx).into_any_element());
        }
        let open = self.open_panes_by_checkout(tabs);
        for (at, _) in self.projects.built.iter().enumerate().filter(|(_, p)| !p.hidden) {
            let gap = if rows.is_empty() { 0.0 } else { BETWEEN };
            self.push_project(at, gap, &open, &mut rows, rail, cx);
        }
        // Those of a project are among its rows, as long as it has some.
        let listed = |pending: &&Pending| {
            let mut shown = self.projects.built.iter().filter(|p| !p.hidden);
            shown.any(|p| pending.is_of(p))
        };
        let pending = self.projects.pending.iter().filter(|pending| !listed(pending));
        for pending in pending {
            let gap = if rows.is_empty() { 0.0 } else { BETWEEN };
            let row = self.pending_row(pending, Place::Project, rail, cx);
            rows.push(div().flex_none().mt(px(gap)).child(row).into_any_element());
        }
        rows
    }

    /// What git makes, until it is there; failed, a click opens its dialog again.
    fn pending_row(
        &self,
        pending: &Pending,
        place: Place,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &rail.t;
        let key = pending.key;
        let id = |part: &str| SharedString::from(format!("{part}-{key}"));
        let title = SharedString::from(visible_name(&pending.begun.name));
        let failed = pending.failed.is_some();
        let waits = self.waits_in(&pending.begun.folder, cx).filter(|_| !failed);
        let menu = move |this: &Self, cx: &Context<Self>| this.pending_menu(key, cx);
        let more = row_button(id("pending-menu"), icons::MORE, t)
            .debug_selector(move || format!("pending-menu-{key}"))
            .child(menu_anchor(Align::Left))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                cx.stop_propagation();
                let items = menu(this, cx);
                open_dropdown(window, cx, MenuFamily::Floating, e.position(), items);
            }));
        let says = div()
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_faint))
            .child(if waits.is_some() { WAITS.to_owned() } else { pending.says() });
        let line = pending.failed.as_ref().unwrap_or(&pending.line);
        let cut = Cut::default();
        let mut tip = vec![
            Said::cut(title.clone(), &cut),
            Said::always(self.shown_folder(&pending.begun.folder)),
        ];
        tip.extend(Some(visible_name(line)).filter(|line| !line.is_empty()).map(Said::always));
        tip.extend(waits.map(Said::always));
        let glyph = |glyph| icon(glyph, tokens::ICON).text_color(hsla(t.text_faint));
        let mark = match place {
            Place::Project => glyph(icons::FOLDER).into_any_element(),
            Place::Beside => glyph(icons::BRANCH).into_any_element(),
            Place::Node { .. } => node(false, t).into_any_element(),
        };
        let label = |_| {
            let label = name(title.clone(), &cut, false, t).text_color(hsla(t.text_dim));
            if place == Place::Project { heads(label) } else { label }
        };
        let more = rail.hint(id("pending-menu-tip"), "More", more);
        let body = body(label, false, Some(says.into_any_element()), Some(more), None);
        let row_key = id("pending");
        let lit = self.has_row_menu(&row_key, cx);
        let row = place_ground(row(id("pending"), place.inset(rail), None, t), place, None, t)
            .when(lit, |d| d.bg(hsla(hover_on(None, t))))
            .debug_selector(move || format!("pending-{key}"))
            .when(failed, |d| {
                d.cursor_pointer().on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.retry_pending(key, window, cx)
                }))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let items = menu(this, cx);
                    this.open_row_menu(row_key.clone(), e.position, items, window, cx);
                }),
            )
            .children(self.keyed(RowIs::Pending(key), None, place.inset(rail), rail))
            .child(mark)
            .child(body);
        rail.tip(id("pending-tip"), tip, row).into_any_element()
    }

    fn no_projects(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let add = Button::new("add-first-project", "Add project")
            .variant(ButtonVariant::Primary)
            .size(trunkr_ui::Size::Compact)
            .on_press(cx.listener(|this, _, window, cx| {
                this.add_project(&AddProject, window, cx);
            }));
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(GAP))
            .px(px(PAD))
            .pb(px(tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_faint))
            .child("No projects yet")
            // Home has it, large.
            .children((!self.on_first_step(cx)).then_some(add))
    }

    /// The hidden projects, under a heading that folds them and has their most urgent state
    /// (#1228). A click on one chooses it and leaves it hidden.
    pub(super) fn hidden_rows(
        &self,
        tabs: &[Vec<PaneId>],
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = &rail.t;
        let hidden: Vec<usize> =
            (0..self.projects.built.len()).filter(|&at| self.projects.built[at].hidden).collect();
        if hidden.is_empty() {
            return Vec::new();
        }
        let open = self.open_panes_by_checkout(tabs);
        let folded = !self.sidebar.hidden_open;
        let inside = open.iter().filter(|((at, _), _)| hidden.contains(at));
        let panes: Vec<PaneId> = inside.flat_map(|(_, panes)| panes).copied().collect();
        let mark = self.rolled_up(&panes, t.bg, t, cx).filter(|_| folded);
        let title = SharedString::from(format!("Hidden ({})", hidden.len()));
        // No icon to turn into the chevron: it is there without the pointer.
        let chevron = icon(if folded { icons::RIGHT } else { icons::CHEVRON }, 14.0)
            .text_color(hsla(t.text_faint));
        let heading = row("hidden-projects", Inset::TOP, None, t)
            .debug_selector(|| "hidden-projects".into())
            .h(px(tokens::SIDE_HEAD_H))
            .mt(px(BETWEEN))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
            .cursor_pointer()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.sidebar.hidden_open = !this.sidebar.hidden_open;
                cx.notify();
            }))
            .children(self.keyed(RowIs::Hidden, Some(folded), Inset::TOP, rail))
            .child(twisty("hidden-fold".into(), folded, chevron, t))
            .child(body(
                |_| name(title.clone(), &Cut::default(), false, t),
                false,
                None,
                None::<Div>,
                mark,
            ));
        let mut rows = vec![heading.into_any_element()];
        if !folded {
            for at in hidden {
                let gap = if rows.len() > 1 { BETWEEN } else { 0.0 };
                self.push_project(at, gap, &open, &mut rows, rail, cx);
            }
        }
        rows
    }

    /// The checkouts project `at` lists while it is unfolded, and how many more it says it has.
    fn shown_in(&self, at: usize, open: &Open) -> (Vec<usize>, usize) {
        let project = &self.projects.built[at];
        let chosen = self.chosen_spot().filter(|spot| spot.0 == at).map(|spot| spot.1);
        let in_use =
            |c: usize| open.contains_key(&(at, c)) || !project.checkouts[c].saved.is_empty();
        shown_checkouts(project, chosen, in_use, self.projects.all_shown.contains(&project.id))
    }

    /// The checkouts whose rows the sidebar lists, from top to bottom: a folded project's row is
    /// that of its own folder.
    pub(in crate::workspace) fn checkout_rows_listed(&self) -> Vec<(usize, usize)> {
        let open = self.open_panes_by_checkout(&self.panes_by_tab());
        let projects = || self.projects.built.iter().enumerate();
        let shown = projects().filter(|(_, p)| !p.hidden);
        let hidden = projects().filter(|(_, p)| p.hidden && self.sidebar.hidden_open);
        let rows = |(at, project): (usize, &Project)| {
            let folded = self.projects.kept.is_folded(project);
            let shown = if folded { vec![0] } else { self.shown_in(at, &open).0 };
            shown.into_iter().map(move |c| (at, c))
        };
        shown.chain(hidden).flat_map(rows).collect()
    }

    /// Project `at`'s row, `gap` px below what is above it, and, unfolded, what is in it.
    fn push_project(
        &self,
        at: usize,
        gap: f32,
        open: &Open,
        rows: &mut Vec<AnyElement>,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) {
        let project = &self.projects.built[at];
        let chosen = self.chosen_spot().filter(|spot| spot.0 == at).map(|spot| spot.1);
        let folded = self.projects.kept.is_folded(project);
        let panes_in = |c: usize| open.get(&(at, c)).map(Vec::as_slice).unwrap_or_default();
        let pending = self.projects.pending.iter().filter(|p| !project.hidden && p.is_of(project));
        let pending: Vec<&Pending> = pending.collect();
        let mut push = |row: Tip| rows.push(row.mt(px(gap)).into_any_element());
        if project.checkouts.len() == 1 {
            let mut below = Vec::new();
            self.push_checkout(project, 0, panes_in(0), rail.in_by(1), &mut below, rail, cx);
            let pending = pending.into_iter();
            below.extend(pending.map(|p| self.pending_row(p, Place::Beside, rail, cx)));
            // The row of the active pane is the one to bring into view, while it is listed.
            let probed = chosen.is_some() && (folded || !self.lists_active(panes_in(0)));
            let line = Line {
                place: Place::Project,
                folds: (!below.is_empty()).then_some(folded),
                chosen: chosen.is_some(),
                probed,
                panes: if folded { panes_in(0) } else { &[] },
            };
            push(self.project_row(at, false, line, rail, cx));
            if !folded {
                rows.append(&mut below);
            }
            return;
        }
        let all: Vec<PaneId> = (0..project.checkouts.len()).flat_map(panes_in).copied().collect();
        let line = Line {
            place: Place::Project,
            folds: Some(folded),
            chosen: folded && chosen.is_some(),
            probed: folded && chosen.is_some(),
            panes: if folded { &all } else { &[] },
        };
        push(self.project_row(at, !folded, line, rail, cx));
        if folded {
            return;
        }
        let (shown, more) = self.shown_in(at, open);
        let nodes = shown.len() + pending.len();
        for (n, c) in shown.into_iter().enumerate() {
            let checkout = &project.checkouts[c];
            let folded = self.projects.kept.is_checkout_folded(&checkout.folder, cfg!(windows));
            let last = n + 1 == nodes;
            let mut below = Vec::new();
            let inset = rail.in_by(2).by_trunk(!last);
            self.push_checkout(project, c, panes_in(c), inset, &mut below, rail, cx);
            let line = Line {
                place: Place::Node { last },
                folds: (!below.is_empty()).then_some(folded),
                chosen: chosen == Some(c),
                probed: chosen == Some(c) && (folded || !self.lists_active(panes_in(c))),
                // One whose agent has yet to say what it does shows that it is at work.
                panes: if folded || checkout.waits { panes_in(c) } else { &[] },
            };
            rows.push(self.checkout_row((at, c), line, rail, cx));
            if !folded {
                rows.append(&mut below);
            }
        }
        let count = pending.len();
        for (n, pending) in pending.into_iter().enumerate() {
            let place = Place::Node { last: n + 1 == count };
            rows.push(self.pending_row(pending, place, rail, cx));
        }
        if more > 0 {
            let t = &rail.t;
            let id = project.id.clone();
            let more = row(SharedString::from(format!("more-{id}")), rail.in_by(1), None, t)
                .cursor_pointer()
                .text_color(hsla(t.text_faint))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.projects.all_shown.insert(id.clone());
                    cx.notify();
                }))
                .children(self.keyed(RowIs::More(project.id.clone()), None, rail.in_by(1), rail))
                .child(name(format!("{more} more").into(), &Cut::default(), false, t));
            rows.push(more.into_any_element());
        }
    }

    /// Whether the row of the active pane is among those of `panes`.
    fn lists_active(&self, panes: &[PaneId]) -> bool {
        panes.iter().any(|&id| self.is_active_row(id))
    }

    /// What is in checkout `c`: the rows of its open panes, then its closed saved tabs.
    #[allow(clippy::too_many_arguments)]
    fn push_checkout(
        &self,
        project: &Project,
        c: usize,
        panes: &[PaneId],
        inset: Inset,
        rows: &mut Vec<AnyElement>,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) {
        for &id in panes {
            rows.push(self.pane_row(id, inset, rail, cx));
        }
        for saved in self.closed_tabs(project, c, !panes.is_empty()) {
            rows.push(self.saved_row(saved, inset, rail, cx));
        }
    }

    /// The saved tabs of checkout `c` that have a row: the closed ones. Not the plain terminal a
    /// project stands on, and not the only one while nothing is open: a click on the checkout opens
    /// that.
    pub(in crate::workspace) fn closed_tabs<'a>(
        &self,
        project: &'a Project,
        c: usize,
        open: bool,
    ) -> Vec<&'a Saved> {
        let closed = |s: &&Saved| {
            self.tabs.tab_of_workspace(&s.id).is_none() && !(s.bare && s.id == project.id)
        };
        let saved: Vec<&Saved> = project.checkouts[c].saved.iter().filter(closed).collect();
        match saved[..] {
            [only] if !open && !only.bare => Vec::new(),
            _ => saved,
        }
    }

    /// Project `at`'s row; `stem`: its trunk begins below its icon.
    fn project_row(
        &self,
        at: usize,
        stem: bool,
        line: Line,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Tip {
        let t = &rail.t;
        let project = &self.projects.built[at];
        let alone = project.checkouts.len() == 1;
        let own = &project.checkouts[0];
        let title = SharedString::from(visible_name(&project.name));
        let id = project.id.clone();
        let here = line.chosen && self.page.is_none();
        let glyph = icon(icons::FOLDER, tokens::ICON).text_color(hsla(if here {
            t.accent
        } else {
            t.text_dim
        }));
        let slot = match line.folds {
            Some(folded) => {
                let id = id.clone();
                twisty(format!("fold-{id}"), folded, glyph, t)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        // Folding must not also choose the row.
                        cx.stop_propagation();
                        this.fold_project(&id, cx);
                    }))
                    .into_any_element()
            }
            None => glyph.into_any_element(),
        };
        // A heading's checkouts say it themselves, but not that their server is unknown.
        let trouble = self.trouble((at, 0));
        let trouble = trouble.filter(|trouble| alone || *trouble == Trouble::NoServer);
        // One on a server says which that is, and that nothing there is connected. A terminal that is
        // speaks for itself: only Git and Files are cut off then.
        let there = self.projects.there(project);
        let live = project.server().is_some_and(|at| self.is_live_on(&at.profile));
        let branch = branch_name(own).filter(|_| alone && there.is_none());
        let text =
            there.map(|there| there.says(live)).or(branch.map(|branch| visible_name(&branch)));
        let text = text.filter(|_| trouble.is_none()).map(SharedString::from);
        let end = End { trouble, text, cut: Cut::default() };
        let cut = Cut::default();
        let mut tip = vec![Said::cut(title.clone(), &cut)];
        tip.extend(self.place_says(&project.folder, trouble, (at, 0)));
        if alone {
            let shown = end.text.as_ref().map(|text| (text, Some(&end.cut)));
            tip.extend(checkout_says(own, shown));
        }
        if let Some((why, all)) = there.and_then(There::why) {
            let why = if live { format!("Git and files: {why}") } else { why };
            tip.extend([Some(why), all].into_iter().flatten().map(Said::always));
        }
        tip.extend(self.listing_error(project).map(visible_name).map(Said::always));
        let menu = RowMenu::Project(id.clone());
        let (drag, onto) = (DraggedProject { id: id.clone(), title: title.clone() }, id.clone());
        let hover = hover_on(self.place_fill(&line, t, cx), t);
        let label = |folded| heads(name(title.clone(), &cut, folded, t));
        let row = self
            .place_row(format!("project-{id}"), (at, 0), &line, menu.clone(), rail, cx)
            .when(stem, |d| d.child(trunk(STEM, tokens::SIDE_HEAD_H, None, t)))
            .on_drag(drag, |project, grab, _, cx| trunkr_ui::drag_chip(project.clone(), grab, cx))
            .on_drop(cx.listener(move |this, dragged: &DraggedProject, _, cx| {
                this.move_project(&dragged.id, &onto, cx)
            }))
            .drag_over::<DraggedProject>(
                move |s, drag, _, _| {
                    if drag.id == id { s } else { s.bg(hsla(hover)) }
                },
            )
            .child(slot)
            .children(self.row_body((at, 0), label, menu, end, &line, rail, cx));
        rail.tip(SharedString::from(format!("project-tip-{}", project.id)), tip, row)
    }

    fn checkout_row(
        &self,
        spot: (usize, usize),
        line: Line,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &rail.t;
        let project = &self.projects.built[spot.0];
        let checkout = &project.checkouts[spot.1];
        let key = format!("{}-{}", project.id, checkout.folder);
        // That its server is unknown the project's own row says.
        let trouble = self.trouble(spot).filter(|trouble| *trouble != Trouble::NoServer);
        // The own folder of an untrusted repository has no branch to go by.
        let title = checkout_name(checkout, false).unwrap_or_else(|| project.name.clone());
        let title = SharedString::from(visible_name(&title));
        let folder = checkout.folder.clone();
        let here = line.chosen && self.page.is_none();
        let node = node(here, t);
        let slot = match line.folds {
            Some(folded) => twisty(format!("fold-{key}"), folded, node, t)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.fold_checkout(&folder, cx);
                }))
                .into_any_element(),
            None => node.into_any_element(),
        };
        let cut = Cut::default();
        let mut tip = vec![Said::cut(title.clone(), &cut)];
        tip.extend(self.place_says(&checkout.folder, trouble, spot));
        tip.extend(checkout_says(checkout, Some((&title, None))));
        let menu = RowMenu::Checkout(project.id.clone(), checkout.folder.clone());
        let goes = self.removal_says(&checkout.folder);
        let waits = goes.and_then(|_| self.waits_in(&checkout.folder, cx));
        let goes = if waits.is_some() { Some(WAITS) } else { goes };
        tip.extend(waits.map(Said::always));
        let (trouble, text) = match goes {
            Some(says) => (None, Some(says.into())),
            None => (trouble, self.distance(spot)),
        };
        let end = End { trouble, text, cut: Cut::default() };
        let live = project.server().is_some_and(|at| self.is_live_on(&at.profile));
        let old = !live && self.projects.is_old(project);
        let faint = self.trouble(spot) == Some(Trouble::Gone) || old;
        let label = |folded| {
            let label = name(title.clone(), &cut, folded, t);
            if here { label.font_weight(FontWeight::SEMIBOLD) } else { label }
        };
        let row = self
            .place_row(format!("checkout-{key}"), spot, &line, menu.clone(), rail, cx)
            .when(faint, |d| d.text_color(hsla(t.text_faint)))
            .child(slot)
            .children(self.row_body(spot, label, menu, end, &line, rail, cx));
        rail.tip(SharedString::from(format!("checkout-tip-{key}")), tip, row).into_any_element()
    }

    /// The row of a checkout before what stands in it: a click chooses it. While it is the chosen
    /// one, with no page over it, and the active pane has no row of its own, it is the one that is
    /// filled.
    fn place_row(
        &self,
        key: String,
        spot: (usize, usize),
        line: &Line,
        menu: RowMenu,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = &rail.t;
        let fill = self.place_fill(line, t, cx);
        let place = self.place_at(spot);
        let key = SharedString::from(key);
        let lit = self.has_row_menu(&key, cx);
        let of_menu = key.clone();
        place_ground(row(key.clone(), line.place.inset(rail), fill, t), line.place, fill, t)
            .debug_selector(move || key.to_string())
            .when(lit, |d| d.bg(hsla(hover_on(fill, t))))
            .cursor_pointer()
            .when(line.probed, |d| d.child(onboarding::probe(&self.sidebar.active_row)))
            .children(self.keyed(
                RowIs::Place(menu.clone()),
                line.folds,
                line.place.depth(rail),
                rail,
            ))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                if let Some(place) = place.clone() {
                    this.choose(place, window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let items = this.place_menu(&menu, cx);
                    this.open_row_menu(of_menu.clone(), e.position, items, window, cx);
                }),
            )
    }

    fn place_fill(&self, line: &Line, t: &ChromeTheme, cx: &App) -> Option<Rgba> {
        (line.probed && self.page.is_none()).then(|| tab_fill(true, t, cx)).flatten()
    }

    /// What stands behind the icon of a checkout's row ([`body`]): its name by `label`, the state of
    /// the panes folded in it, and its branch, how far it is from its upstream, or what is up with
    /// it. A word that can be clicked stands apart: it stays while the pointer is on its way there.
    #[allow(clippy::too_many_arguments)]
    fn row_body(
        &self,
        spot: (usize, usize),
        label: impl Fn(bool) -> Div,
        menu: RowMenu,
        end: End,
        line: &Line,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Vec<Div> {
        let t = &rail.t;
        let key = match &menu {
            RowMenu::Project(id) => id.clone(),
            RowMenu::Checkout(id, folder) => format!("{id}-{folder}"),
        };
        let id = |what: &str| SharedString::from(format!("{what}-{key}"));
        let place = self.place_at(spot);
        let plus = row_button(id("new-tab"), icons::PLUS, t)
            .debug_selector({
                let id = id("new-tab");
                move || id.to_string()
            })
            .child(menu_anchor(Align::Left))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                cx.stop_propagation();
                if let Some(place) = place.clone() {
                    let items = this.new_tab_items(Some(place), cx);
                    open_dropdown(window, cx, MenuFamily::Floating, e.position(), items);
                }
            }));
        let more = row_button(id("row-menu"), icons::MORE, t)
            .debug_selector({
                let id = id("row-menu");
                move || id.to_string()
            })
            .child(menu_anchor(Align::Left))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                cx.stop_propagation();
                let items = this.place_menu(&menu, cx);
                open_dropdown(window, cx, MenuFamily::Floating, e.position(), items);
            }));
        let act = end.trouble.filter(|trouble| can_be_clicked(*trouble));
        // Nothing can start in a folder that is not there; and a name needs its room beside a word.
        let away = self.trouble(spot).is_some_and(Trouble::has_no_folder);
        let plus = (!away && act.is_none()).then(|| rail.hint(id("new-tab-tip"), "New tab", plus));
        let more = rail.hint(id("row-menu-tip"), "More", more);
        let buttons = div().flex().gap(px(2.0)).children(plus).child(more);
        let fill = self.place_fill(line, t, cx);
        let mark = self.rolled_up(line.panes, fill.unwrap_or(t.bg), t, cx);
        let mark = mark
            .map(|mark| div().debug_selector(|| "row-mark".into()).child(mark).into_any_element());
        let folded = line.folds == Some(true);
        let says = |text: SharedString| {
            end.cut.text(text).text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_faint))
        };
        let Some(act) = act else {
            let trouble = end.trouble.map(|trouble| trouble.text().into());
            let text = trouble.or_else(|| end.text.clone());
            let text = text.map(|text| says(text).into_any_element());
            return vec![body(label, folded, text, Some(buttons), mark)];
        };
        let project = self.projects.built[spot.0].id.clone();
        let word = div()
            .id(id("trouble"))
            .debug_selector({
                let id = id("trouble");
                move || id.to_string()
            })
            .flex_none()
            .px(px(PAD - END))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
            .hover(|s| s.text_color(hsla(t.text)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                match act {
                    Trouble::Untrusted => this.ask_project_trust(&project, window, cx),
                    Trouble::NoServer => this.pick_project_server(&project, window, cx),
                    _ => this.pick_project_folder(&project, window, cx),
                }
            }))
            .child(act.text());
        let word = div().flex_none().h_full().flex().items_center().child(word);
        vec![body(label, folded, None, Some(buttons), mark), word]
    }

    /// How far checkout `spot` is ahead of its upstream and behind it, while a pane is open there:
    /// the panes' poll knows it, and nothing is asked for it here.
    fn distance(&self, spot: (usize, usize)) -> Option<SharedString> {
        let key = |folder: &str| trunkr_core::home::path_key(folder, cfg!(windows));
        let folder = key(&self.projects.built[spot.0].checkouts[spot.1].folder);
        let here = |p: &&crate::workspace::Pane| p.git.root().is_some_and(|r| key(r) == folder);
        let (ahead, behind) = self.panes.values().find(here)?.git.ahead_behind();
        let part = |arrow: char, n: i64| (n > 0).then(|| format!("{arrow}{n}"));
        let parts: Vec<String> =
            [part('\u{2191}', ahead), part('\u{2193}', behind)].into_iter().flatten().collect();
        (!parts.is_empty()).then(|| parts.join(" ").into())
    }

    /// Where a checkout is, and what is up with it there.
    fn place_says(
        &self,
        folder: &str,
        trouble: Option<Trouble>,
        spot: (usize, usize),
    ) -> Vec<Said> {
        let there = self.projects.there(&self.projects.built[spot.0]);
        let shown = match there {
            Some(there) => there.folder(&on_disk(folder).1),
            None => self.shown_folder(folder),
        };
        let tabs = || (0..self.tabs.count()).any(|index| self.spot_of_tab(index) == Some(spot));
        let plain = self.shown_folder(folder);
        let trouble_says = trouble.map(|trouble| trouble.tip(&plain, tabs()));
        // One that is missing names the folder itself.
        let folder = (trouble != Some(Trouble::Missing)).then_some(shown);
        folder.into_iter().chain(trouble_says).map(Said::always).collect()
    }

    /// A closed saved tab: a click opens it.
    fn saved_row(
        &self,
        saved: &Saved,
        inset: Inset,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &rail.t;
        let cut = Cut::default();
        let title = SharedString::from(visible_name(&saved.name));
        let panes = match saved.panes {
            1 => "1 pane".to_owned(),
            n => format!("{n} panes"),
        };
        let key = SharedString::from(format!("saved-{}", saved.id));
        let (lit, of_menu) = (self.has_row_menu(&key, cx), key.clone());
        let (open, menu) = (saved.id.clone(), saved.id.clone());
        let row = row(key.clone(), inset, None, t)
            .debug_selector({
                let key = key.clone();
                move || key.to_string()
            })
            .cursor_pointer()
            .when(lit, |d| d.bg(hsla(hover_on(None, t))))
            .text_color(hsla(t.text_faint))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.open_or_focus(&open, window, cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let items = this.saved_menu(&menu, cx);
                    this.open_row_menu(of_menu.clone(), e.position, items, window, cx);
                }),
            )
            .children(self.keyed(RowIs::Saved(saved.id.clone()), None, inset, rail))
            .child(icon(icons::SAVED, tokens::ICON).text_color(hsla(t.text_faint)))
            .child(name(title.clone(), &cut, false, t));
        let tip = vec![Said::cut(title, &cut), Said::always(format!("Saved tab \u{b7} {panes}"))];
        rail.tip(SharedString::from(format!("{key}-tip")), tip, row).into_any_element()
    }
}

/// Where the row of a project, a checkout or one git is making stands.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Project,
    /// Among the panes of a project that has no other checkout yet.
    Beside,
    /// On its project's trunk, which ends at the `last` one.
    Node {
        last: bool,
    },
}

impl Place {
    fn inset(self, rail: &Rail) -> Inset {
        match self {
            Place::Beside => rail.in_by(1),
            Place::Project | Place::Node { .. } => Inset::TOP,
        }
    }

    /// How far in it is for the keys: a worktree's row is in its project, though it begins where
    /// that one does.
    fn depth(self, rail: &Rail) -> Inset {
        match self {
            Place::Node { .. } => rail.in_by(1),
            place => place.inset(rail),
        }
    }
}

/// How a project's or a checkout's row is drawn.
struct Line<'a> {
    place: Place,
    /// It has something under it, and whether that is folded.
    folds: Option<bool>,
    chosen: bool,
    /// It is the row to bring into view, and the one that is filled: the active pane has none.
    probed: bool,
    /// The panes it speaks for: those of its folded rows.
    panes: &'a [PaneId],
}

/// What a row's end says, and whether that was cut.
struct End {
    trouble: Option<Trouble>,
    text: Option<SharedString>,
    cut: Cut,
}

/// How far across a worktree's node is, how wide its ring, and how far below its row's top it is:
/// in whole pixels, so the trunk ends right at it, and even as the trunk's, so that meets its middle.
const NODE: f32 = 12.0;
const RING: f32 = 2.0;
const NODE_TOP: f32 = 10.0;
const _: () = assert!((NODE - TRUNK) % 2.0 == 0.0 && 2.0 * NODE_TOP + NODE == tokens::SIDE_ROW_H);

/// How far below the top of a project's row its trunk begins: under its icon.
const STEM: f32 = (tokens::SIDE_HEAD_H + tokens::ICON) / 2.0 + 4.0;

/// `row`, filled with `fill`, as tall as its `place` asks, with the pieces of the trunk that run
/// through it.
fn place_ground(
    row: Stateful<Div>,
    place: Place,
    fill: Option<Rgba>,
    t: &ChromeTheme,
) -> Stateful<Div> {
    match place {
        Place::Project => row.h(px(tokens::SIDE_HEAD_H)),
        Place::Beside => row,
        Place::Node { last } => row
            .child(trunk(0.0, NODE_TOP, fill, t))
            .when(!last, |d| d.child(trunk(NODE_TOP + NODE, tokens::SIDE_ROW_H, fill, t))),
    }
}

/// A worktree's place on its project's trunk, in an icon's room: a ring, and filled in the accent for
/// the one the user is in.
fn node(chosen: bool, t: &ChromeTheme) -> Div {
    let top = NODE_TOP - (tokens::SIDE_ROW_H - tokens::ICON) / 2.0;
    let left = (tokens::ICON - NODE) / 2.0;
    let ring = div().absolute().top(px(top)).left(px(left)).size(px(NODE)).rounded_full();
    let ring = if chosen {
        ring.bg(hsla(t.accent)).debug_selector(|| "node-chosen".into())
    } else {
        ring.border(px(RING)).border_color(hsla(t.trunk_node()))
    };
    div().relative().flex_none().size(px(tokens::ICON)).child(ring)
}

/// A project's name, which heads what is under it.
fn heads(name: Div) -> Div {
    name.text_size(px(15.0)).font_weight(FontWeight::SEMIBOLD)
}

/// Whose menu a row opens.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum RowMenu {
    /// A project, by its id.
    Project(String),
    /// A checkout, by its project's id and its folder.
    Checkout(String, String),
}

/// Why git keeps a worktree someone locked.
pub(super) fn locked(why: &str) -> String {
    match visible_name(why.trim()) {
        why if why.is_empty() => "Locked".to_owned(),
        why => format!("Locked: {why}"),
    }
}

/// The branch of a checkout for its tooltip, and why it is locked. A branch the row has `shown` is
/// said while it is cut there, or never: the name says its own.
fn checkout_says(checkout: &Checkout, shown: Option<(&SharedString, Option<&Cut>)>) -> Vec<Said> {
    let head = branch_name(checkout).map(|branch| visible_name(&branch));
    let head = head.and_then(|head| match shown {
        _ if checkout.branch.is_none() => Some(Said::always(format!("Detached at {head}"))),
        Some((shown, cut)) if head == shown.as_ref() => cut.map(|cut| Said::cut(head, cut)),
        _ => Some(Said::always(head)),
    });
    let locked = checkout.locked.as_ref().map(|why| Said::always(locked(why)));
    head.into_iter().chain(locked).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::projects::shown_folder;
    use crate::workspace::projects::tests::{change, folders, repository, tab, window};
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use serde_json::json;
    use trunkr_core::window_layout::Block;

    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..2 {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        }
    }

    fn row_of(selector: &str, cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
        cx.debug_bounds(selector.to_owned().leak())
    }

    fn click(selector: &str, cx: &mut VisualTestContext) {
        draw(cx);
        let row = row_of(selector, cx).unwrap_or_else(|| panic!("no {selector}"));
        cx.simulate_click(row.center(), Modifiers::none());
        draw(cx);
    }

    fn active(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> PaneId {
        cx.update(|_, cx| view.read(cx).active)
    }

    /// A click on a checkout shows its panes. One with nothing open shows that it has none and
    /// starts nothing, and a new tab there opens in its folder.
    #[gpui::test]
    fn a_click_on_a_checkout_switches_to_it(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let all = folders(&root, ["shop", "fix", "idle"]);
        repository(&all, true, cx);
        let [shop, fix, idle] = &all;
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop,
            "grid": {"rows": 1, "cols": 1}}]);
        let (view, cx) = window(entries, vec![tab(1, "1", shop, None), tab(2, "2", fix, None)], cx);
        let of = |folder: &str| format!("checkout-shop-{folder}");
        click(&of(fix), cx);
        assert_eq!(active(&view, cx), 2);
        click(&of(shop), cx);
        assert_eq!(active(&view, cx), 1);
        // Its panes are listed below their checkout, in git's order.
        let top = |selector: &str, cx: &mut VisualTestContext| row_of(selector, cx).unwrap().top();
        let rows = [of(shop), "pane-row-1".into(), of(fix), "pane-row-2".into(), of(idle)];
        let tops = rows.map(|row| top(&row, cx));
        assert!(tops.is_sorted(), "{tops:?}");

        click(&of(idle), cx);
        assert!(row_of("empty-checkout", cx).is_some(), "nothing says it is empty");
        cx.update(|_, cx| assert_eq!(view.read(cx).tabs.count(), 2, "the click opened a tab"));
        click("pane-row-1", cx);
        assert!(row_of("empty-checkout", cx).is_none(), "the empty view stayed over the pane");
        click(&of(idle), cx);
        change(&view, cx, |ws, window, cx| ws.new_tab(&crate::workspace::NewTab, window, cx));
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(!ws.on_empty_place());
            assert_eq!(ws.chosen_place().unwrap().folder, *idle);
            assert_eq!(ws.panes[&ws.active].launch.cwd, Some(idle.into()));
        });
    }

    /// The saved workspaces of an older version are three projects, each a row that opens with the
    /// layout it was saved with. A plain terminal is not one: its row opens nothing.
    #[gpui::test]
    fn the_workspaces_of_an_old_config_open_from_their_rows(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop, docs, api] = &folders(&root, ["shop", "docs", "api"]);
        let leaf = |n: u32| json!({"type": "leaf", "id": format!("pane-{n}")});
        let split = json!({"type": "split", "dir": "row", "sizes": [50, 50],
            "children": [leaf(1), leaf(2)]});
        let entries = json!([
            {"id": "shop", "name": "Shop", "rootCwd": shop, "tree": split},
            {"id": "docs", "name": "Docs", "rootCwd": docs, "startCommand": "echo docs",
                "grid": {"rows": 1, "cols": 1}},
            {"id": "api", "name": "API", "rootCwd": api, "grid": {"rows": 1, "cols": 1}},
        ]);
        let home = tab(1, "Notes", &root.path().to_string_lossy(), None);
        let (view, cx) = window(entries, vec![home], cx);
        click("project-shop", cx);
        click("project-docs", cx);
        click("project-api", cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let panes = |id: &str| Some(ws.panes_in_tab(ws.tabs.tab_of_workspace(id)?).len());
            assert_eq!([panes("shop"), panes("docs"), panes("api")], [Some(2), Some(1), None]);
            assert_eq!(ws.chosen_place().unwrap().folder, *api);
        });
        assert!(row_of("tab-row-0", cx).is_some(), "the other tab is gone from the list");
    }

    /// An untrusted repository lists no worktree and offers the trust in its row; trusted, its
    /// worktrees are there at once.
    #[gpui::test]
    fn trust_brings_the_worktrees(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let all = folders(&root, ["shop", "fix"]);
        repository(&all, false, cx);
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": all[0],
            "grid": {"rows": 1, "cols": 1}}]);
        let (view, cx) = window(entries, vec![tab(1, "1", &all[0], None)], cx);
        let fix = format!("checkout-shop-{}", all[1]);
        draw(cx);
        assert!(row_of(&fix, cx).is_none());
        for answer in ["escape", "enter"] {
            click("trouble-shop", cx);
            cx.update(|_, cx| {
                let ws = view.read(cx);
                assert_eq!(ws.overlay.read(cx).dialog_count(), 1);
                assert_eq!(ws.trusted_root("shop"), None, "before {answer}");
            });
            cx.simulate_keystrokes(answer);
            cx.run_until_parked();
        }
        draw(cx);
        assert!(row_of(&fix, cx).is_some(), "its worktree has no row");
        assert!(row_of("trouble-shop", cx).is_none());
        cx.update(|_, cx| assert!(view.read(cx).trusted_root("shop").is_some()));
    }

    /// Folded, a project lists nothing and its row has the state of the panes in it.
    #[gpui::test]
    fn a_folded_project_lists_nothing(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop,
            "grid": {"rows": 1, "cols": 1}}]);
        let (view, cx) = window(entries, vec![tab(1, "1", shop, None)], cx);
        crate::workspace::ssh_exit::wait_until_ended(&view, cx);
        crate::workspace::pulse::tests::set_status(&view, 1, trunkr_pulse::Status::Working, cx);
        draw(cx);
        // The pane's row, and the project's own mark, which gives way to the buttons under the mouse.
        let shown = |cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(gpui::point(px(900.0), px(500.0)), None, Modifiers::none());
            draw(cx);
            ["pane-row-1", "row-mark"].map(|what| row_of(what, cx).is_some())
        };
        assert_eq!(shown(cx), [true, false]);
        click("fold-shop", cx);
        assert_eq!(shown(cx), [false, true]);
        click("fold-shop", cx);
        assert_eq!(shown(cx), [true, false]);
    }

    /// One row is filled: the active pane's, or while that is not listed the one that holds it. The
    /// accent is on the node of the checkout the user is in alone, and what is folded says so without
    /// the pointer.
    #[gpui::test]
    fn one_row_is_filled_and_one_node_has_the_accent(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let all = folders(&root, ["shop", "fix"]);
        repository(&all, true, cx);
        let [shop, fix] = &all;
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop,
            "grid": {"rows": 1, "cols": 1}}]);
        let (view, cx) = window(entries, vec![tab(1, "1", shop, None), tab(2, "2", fix, None)], cx);
        let of = |folder: &str| format!("checkout-shop-{folder}");
        let filled = |cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(gpui::point(px(900.0), px(500.0)), None, Modifiers::none());
            draw(cx);
            let at = cx.update(|_, cx| view.read(cx).sidebar.active_row.get());
            let panes = ["pane-row-1", "pane-row-2"].map(str::to_owned);
            let mut rows = ["project-shop".to_owned(), of(shop), of(fix)].into_iter().chain(panes);
            rows.find(|row| row_of(row, cx) == Some(at)).expect("no row is filled")
        };
        let node = |cx: &mut VisualTestContext| row_of("node-chosen", cx);
        let row = |name: &str, cx: &mut VisualTestContext| row_of(name, cx).unwrap();
        click("pane-row-1", cx);
        assert_eq!(filled(cx), "pane-row-1");
        let (shop_row, fix_row) = (row(&of(shop), cx), row(&of(fix), cx));
        assert!(shop_row.contains(&node(cx).unwrap().center()));
        assert!(row_of("folded", cx).is_none());

        click(&format!("fold-shop-{shop}"), cx);
        assert_eq!(filled(cx), of(shop), "its panes are folded");
        assert!(shop_row.contains(&row_of("folded", cx).unwrap().center()));
        click(&of(fix), cx);
        assert_eq!(filled(cx), "pane-row-2");
        let moved = row(&of(fix), cx);
        assert_eq!(fix_row.top() - moved.top(), px(tokens::SIDE_ROW_H), "one row is folded");
        assert!(moved.contains(&node(cx).unwrap().center()));

        click("fold-shop", cx);
        assert_eq!(filled(cx), "project-shop");
        assert!(node(cx).is_none(), "a folded project has no node");
    }

    /// A row's tooltip stands right of the sidebar, level with its row, and says only what the row
    /// does not: where the folder is, and a name that is cut there.
    #[gpui::test]
    fn a_rows_tooltip_stands_beside_the_sidebar(cx: &mut TestAppContext) {
        use crate::workspace::pulse::tests::tip_at;
        let root = tempfile::tempdir().unwrap();
        let [shop, long] = &folders(&root, ["shop", "long"]);
        let one = json!({"rows": 1, "cols": 1});
        let name = "Customer portal: internationalisation and accessibility";
        let entries = json!([
            {"id": "shop", "name": "Shop", "rootCwd": shop, "grid": one},
            {"id": "long", "name": name, "rootCwd": long, "grid": one},
        ]);
        let loose = root.path().to_string_lossy().into_owned();
        let tabs = vec![tab(1, "1", shop, None), tab(2, "2", &loose, None)];
        let (view, cx) = window(entries, tabs, cx);
        draw(cx);
        let says = |selector: &str, cx: &mut VisualTestContext| {
            let row = row_of(selector, cx).unwrap();
            let tip = tip_at(&view, gpui::point(row.left() + px(90.0), row.center().y), cx);
            draw(cx);
            (tip, row, row_of("tooltip", cx))
        };
        let (tip, row, at) = says("project-shop", cx);
        assert_eq!(tip.unwrap(), shown_folder(shop));
        let (at, right) = (at.unwrap(), cx.update(|_, cx| view.read(cx).sidebar.width()));
        assert!(at.left() >= px(right), "{at:?} lies over the list");
        assert!(at.top() < row.center().y && row.center().y < at.bottom(), "{at:?} {row:?}");
        let (tip, _, _) = says("project-long", cx);
        assert_eq!(tip.unwrap(), format!("{name}\n{}", shown_folder(long)));
        // Its name is in the row.
        assert_eq!(says("pane-row-1", cx).0.unwrap(), "Ended");
        // The row of a tab of one pane is that pane's row too.
        assert_eq!(says("tab-row-1", cx).0.unwrap(), "Ended");
    }

    /// A list longer than the sidebar fades out above the Library, until its end is there; the row of
    /// the active pane is brought in above that.
    #[gpui::test]
    fn a_list_that_goes_on_fades_out(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let names: [String; 40] = std::array::from_fn(|n| format!("p{n}"));
        let all = folders(&root, names.each_ref().map(String::as_str));
        let entry = |(name, folder): (&String, &String)| {
            json!({"id": name, "name": name, "rootCwd": folder,
                "grid": {"rows": 1, "cols": 1}})
        };
        let entries = names.iter().zip(&all).map(entry).collect();
        let tabs = vec![tab(1, "1", &all[0], None), tab(2, "2", &all[30], None)];
        let (view, cx) = window(entries, tabs, cx);
        draw(cx);
        let end = row_of("sidebar-goes-on", cx).expect("it goes on");
        assert!(row_of("project-p30", cx).unwrap().top() > end.bottom());
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.pick_pane_row(2, false, window, cx)));
        draw(cx);
        draw(cx);
        let row = row_of("pane-row-2", cx).unwrap();
        assert_eq!(row.bottom(), row_of("sidebar-goes-on", cx).unwrap().top());
        cx.update(|_, cx| {
            let list = &view.read(cx).sidebar.scroll;
            list.set_offset(gpui::point(px(0.0), -list.max_offset().y));
        });
        draw(cx);
        assert!(row_of("sidebar-goes-on", cx).is_none());
    }

    /// Hidden projects are at the foot of the list, under a row that opens them.
    #[gpui::test]
    fn hidden_projects_wait_under_their_row(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop, docs] = &folders(&root, ["shop", "docs"]);
        let one = json!({"rows": 1, "cols": 1});
        let entries = json!([
            {"id": "shop", "name": "Shop", "rootCwd": shop, "grid": one, "hidden": true},
            {"id": "docs", "name": "Docs", "rootCwd": docs, "grid": one},
        ]);
        let (_, cx) = window(entries, vec![tab(1, "1", docs, None)], cx);
        draw(cx);
        assert!(row_of("project-docs", cx).is_some() && row_of("project-shop", cx).is_none());
        click("hidden-projects", cx);
        assert!(row_of("project-shop", cx).is_some());
    }

    /// A block's row has the block's name, as its header does, and never one made for a terminal;
    /// so has the row of a tab that is nothing but one.
    #[gpui::test]
    fn a_blocks_row_has_its_name(cx: &mut TestAppContext) {
        let (view, cx) = window(json!([]), vec![tab(1, "Tab 1", "/elsewhere", None)], cx);
        draw(cx);
        change(&view, cx, |ws, window, cx| ws.open_block_pane(Block::Files, window, cx));
        change(&view, cx, |ws, window, cx| {
            assert_eq!(ws.pane_label(ws.active, cx), Block::Files.name());
            ws.close_pane(1, window, cx);
        });
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.tab_label(0, cx), Block::Files.name());
        });
    }
}
