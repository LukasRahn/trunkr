//! The projects' rows. One with a single checkout is that checkout's row too, its panes right below
//! it; with more, it is a heading and every checkout has a row, the project's own folder first.

use std::collections::HashMap;

use gpui::Div;
use trunkr_core::projects::{
    Checkout, Project, Saved, Trouble, branch_name, checkout_name, shown_checkouts,
};
use trunkr_core::sftp::visible_name;
use trunkr_ui::{Button, ButtonVariant, open_dropdown};

use super::*;
use crate::workspace::projects::Pending;
use crate::workspace::projects::shown_folder;
use crate::workspace::{AddProject, onboarding};

/// The buttons of a project's or a checkout's row: ＋ and "…".
const BUTTONS: f32 = 2.0 * BUTTON + 2.0;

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

    /// The projects under their heading, without the hidden ones.
    pub(super) fn project_rows(
        &self,
        tabs: &[Vec<PaneId>],
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let add = nav_button("add-project", icons::PLUS, t)
            .debug_selector(|| "add-project".into())
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.add_project(&AddProject, window, cx);
            }));
        let heading = section("Projects", t).child(div().flex_1()).child(Tip::new(
            "add-project-tip",
            "Add project",
            add,
        ));
        let mut rows = vec![heading.into_any_element()];
        if self.projects.built.is_empty() && self.projects.pending.is_empty() {
            rows.push(self.no_projects(t, cx).into_any_element());
        }
        let open = self.open_panes_by_checkout(tabs);
        for (at, _) in self.projects.built.iter().enumerate().filter(|(_, p)| !p.hidden) {
            self.push_project(at, &open, &mut rows, t, cx);
        }
        // Those of a project are among its rows, as long as it has some.
        let listed = |pending: &&Pending| {
            let mut shown = self.projects.built.iter().filter(|p| !p.hidden);
            shown.any(|p| pending.is_of(p))
        };
        let pending = self.projects.pending.iter().filter(|pending| !listed(pending));
        rows.extend(pending.map(|pending| self.pending_row(pending, 0, t, cx)));
        rows
    }

    /// What git makes, until it is there; failed, a click opens its dialog again.
    fn pending_row(
        &self,
        pending: &Pending,
        depth: usize,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = pending.key;
        let id = |part: &str| SharedString::from(format!("{part}-{key}"));
        let title = SharedString::from(visible_name(&pending.begun.name));
        let failed = pending.failed.is_some();
        let glyph = if pending.begun.project.is_some() { icons::BRANCH } else { icons::FOLDER };
        let menu = move |this: &Self, cx: &Context<Self>| this.pending_menu(key, cx);
        let more = nav_button(id("pending-menu"), icons::MORE, t)
            .debug_selector(move || format!("pending-menu-{key}"))
            .child(menu_anchor(Align::Left))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                cx.stop_propagation();
                let items = menu(this, cx);
                open_dropdown(window, cx, MenuFamily::Floating, e.position(), items);
            }));
        let says = div()
            .pr(px(tokens::SPACE_XS))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .child(pending.says());
        let line = pending.failed.as_ref().unwrap_or(&pending.line);
        let mut tip = vec![title.to_string(), shown_folder(&pending.begun.folder)];
        tip.extend(Some(visible_name(line)).filter(|line| !line.is_empty()));
        let row = row(id("pending"), depth, None, false, t)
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
                    trunkr_ui::open_menu(window, cx, MenuFamily::Context, e.position, items);
                }),
            )
            .child(icon(glyph, tokens::ICON).text_color(hsla(t.text_faint)))
            .child(name(title).text_color(hsla(t.text_dim)))
            .child(swap(BUTTON, says, Tip::new(id("pending-menu-tip"), "More", more)));
        Tip::new(id("pending-tip"), tip.join("\n"), row).into_any_element()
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
            .gap(px(tokens::SPACE_SM))
            .px(px(tokens::SPACE_SM))
            .pb(px(tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_faint))
            .child("No projects yet")
            .child(add)
    }

    /// The hidden projects, under a heading that folds them and has their most urgent state
    /// (#1228). A click on one chooses it and leaves it hidden.
    pub(super) fn hidden_rows(
        &self,
        tabs: &[Vec<PaneId>],
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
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
        let heading = row("hidden-projects", 0, None, false, t)
            .debug_selector(|| "hidden-projects".into())
            .mt(px(tokens::SPACE_XS))
            .text_size(px(tokens::UI_FONT_XS))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(t.text_faint))
            .cursor_pointer()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.sidebar.hidden_open = !this.sidebar.hidden_open;
                cx.notify();
            }))
            .child(twisty("hidden-fold".into(), folded, t))
            .child(name(format!("Hidden ({})", hidden.len()).into()))
            .child(div().flex_none().pr(px(tokens::SPACE_XS)).children(mark));
        let mut rows = vec![heading.into_any_element()];
        if !folded {
            for at in hidden {
                self.push_project(at, &open, &mut rows, t, cx);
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

    /// Project `at`'s row and, unfolded, what is in it.
    fn push_project(
        &self,
        at: usize,
        open: &Open,
        rows: &mut Vec<AnyElement>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) {
        let project = &self.projects.built[at];
        let chosen = self.chosen_spot().filter(|spot| spot.0 == at).map(|spot| spot.1);
        let folded = self.projects.kept.is_folded(project);
        let panes_in = |c: usize| open.get(&(at, c)).map(Vec::as_slice).unwrap_or_default();
        let pending = self.projects.pending.iter().filter(|p| !project.hidden && p.is_of(project));
        let pending: Vec<_> = pending.map(|pending| self.pending_row(pending, 1, t, cx)).collect();
        if project.checkouts.len() == 1 {
            let mut below = Vec::new();
            self.push_checkout(project, 0, panes_in(0), 1, &mut below, t, cx);
            below.extend(pending);
            // The row of the active pane is the one to bring into view, while it is listed.
            let probed = chosen.is_some() && (folded || !self.lists_active(panes_in(0)));
            let line = Line {
                folds: (!below.is_empty()).then_some(folded),
                chosen: chosen.is_some(),
                probed,
                panes: if folded { panes_in(0) } else { &[] },
            };
            rows.push(self.project_row(at, line, t, cx));
            if !folded {
                rows.append(&mut below);
            }
            return;
        }
        let all: Vec<PaneId> = (0..project.checkouts.len()).flat_map(panes_in).copied().collect();
        let line = Line {
            folds: Some(folded),
            chosen: folded && chosen.is_some(),
            probed: folded && chosen.is_some(),
            panes: if folded { &all } else { &[] },
        };
        rows.push(self.project_row(at, line, t, cx));
        if folded {
            return;
        }
        let (shown, more) = self.shown_in(at, open);
        for c in shown {
            let checkout = &project.checkouts[c];
            let folded = self.projects.kept.is_checkout_folded(&checkout.folder, cfg!(windows));
            let mut below = Vec::new();
            self.push_checkout(project, c, panes_in(c), 2, &mut below, t, cx);
            let line = Line {
                folds: (!below.is_empty()).then_some(folded),
                chosen: chosen == Some(c),
                probed: chosen == Some(c) && (folded || !self.lists_active(panes_in(c))),
                panes: if folded { panes_in(c) } else { &[] },
            };
            rows.push(self.checkout_row((at, c), line, t, cx));
            if !folded {
                rows.append(&mut below);
            }
        }
        rows.extend(pending);
        if more > 0 {
            let id = project.id.clone();
            let more = row(SharedString::from(format!("more-{id}")), 1, None, false, t)
                .cursor_pointer()
                .text_color(hsla(t.text_faint))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.projects.all_shown.insert(id.clone());
                    cx.notify();
                }))
                .child(div().flex_none().size(px(tokens::ICON)))
                .child(name(format!("{more} more").into()));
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
        depth: usize,
        rows: &mut Vec<AnyElement>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) {
        for &id in panes {
            rows.push(self.pane_row(id, depth, t, cx).into_any_element());
        }
        for saved in self.closed_tabs(project, c, !panes.is_empty()) {
            rows.push(self.saved_row(saved, depth, t, cx));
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

    fn project_row(
        &self,
        at: usize,
        line: Line,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let project = &self.projects.built[at];
        let alone = project.checkouts.len() == 1;
        let own = &project.checkouts[0];
        let title = SharedString::from(visible_name(&project.name));
        let id = project.id.clone();
        let glyph = icon(icons::FOLDER, tokens::ICON).text_color(hsla(t.text_faint));
        let slot = match line.folds {
            Some(folded) => {
                let id = id.clone();
                twisty(format!("fold-{id}"), folded, t)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        // Folding must not also choose the row.
                        cx.stop_propagation();
                        this.fold_project(&id, cx);
                    }))
                    .into_any_element()
            }
            None => glyph.into_any_element(),
        };
        // A heading's checkouts say it themselves.
        let trouble = self.trouble((at, 0)).filter(|_| alone);
        let branch = branch_name(own).filter(|_| alone && trouble.is_none());
        let mut tip = vec![title.to_string(), shown_folder(&project.folder)];
        if alone {
            tip.extend(checkout_tip(own));
        }
        tip.extend(self.listing_error(project).map(visible_name));
        let tip = self.with_trouble(tip, trouble, &project.folder, (at, 0));
        let menu = RowMenu::Project(id.clone());
        let end = End { trouble, text: branch.map(|b| visible_name(&b).into()) };
        let (drag, onto) = (DraggedProject { id: id.clone(), title: title.clone() }, id.clone());
        let hover = t.hover;
        let row = self
            .place_row(format!("project-{id}"), (at, 0), 0, &line, menu.clone(), t, cx)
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
            .child(name(title).font_weight(FontWeight::SEMIBOLD))
            .child(self.row_end((at, 0), menu, end, &line, t, cx));
        Tip::new(SharedString::from(format!("project-tip-{}", project.id)), tip, row)
            .into_any_element()
    }

    fn checkout_row(
        &self,
        spot: (usize, usize),
        line: Line,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let project = &self.projects.built[spot.0];
        let checkout = &project.checkouts[spot.1];
        let key = format!("{}-{}", project.id, checkout.folder);
        let trouble = self.trouble(spot);
        // The own folder of an untrusted repository has no branch to go by.
        let title = checkout_name(checkout, false).unwrap_or_else(|| project.name.clone());
        let title = SharedString::from(visible_name(&title));
        let folder = checkout.folder.clone();
        let slot = match line.folds {
            Some(folded) => twisty(format!("fold-{key}"), folded, t)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.fold_checkout(&folder, cx);
                }))
                .into_any_element(),
            None => {
                icon(icons::BRANCH, tokens::ICON).text_color(hsla(t.text_faint)).into_any_element()
            }
        };
        let mut tip = vec![title.to_string(), shown_folder(&checkout.folder)];
        tip.extend(checkout_tip(checkout).into_iter().filter(|says| *says != title.as_ref()));
        let tip = self.with_trouble(tip, trouble, &checkout.folder, spot);
        let menu = RowMenu::Checkout(project.id.clone(), checkout.folder.clone());
        let end = match self.removal_says(&checkout.folder) {
            Some(says) => End { trouble: None, text: Some(says.into()) },
            None => End { trouble, text: self.distance(spot) },
        };
        let gone = trouble == Some(Trouble::Gone);
        let row = self
            .place_row(format!("checkout-{key}"), spot, 1, &line, menu.clone(), t, cx)
            .when(gone, |d| d.text_color(hsla(t.text_faint)))
            .child(slot)
            .child(name(title))
            .child(self.row_end(spot, menu, end, &line, t, cx));
        Tip::new(SharedString::from(format!("checkout-tip-{key}")), tip, row).into_any_element()
    }

    /// The row of a checkout before what stands in it: a click chooses it, and while it is the
    /// chosen one, with no page over it, it has the ground of a chosen row and a bar at its edge.
    #[allow(clippy::too_many_arguments)]
    fn place_row(
        &self,
        key: String,
        spot: (usize, usize),
        depth: usize,
        line: &Line,
        menu: RowMenu,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chosen = line.chosen && self.page.is_none();
        let fill = chosen.then(|| tab_fill(true, t, cx)).flatten();
        let place = self.place_at(spot);
        let bar = div()
            .absolute()
            .left_0()
            .top(px((tokens::ROW_H - tokens::ICON) / 2.0))
            .w(px(2.0))
            .h(px(tokens::ICON))
            .rounded(trunkr_ui::rpx(1.0))
            .bg(hsla(t.accent));
        let key = SharedString::from(key);
        row(key.clone(), depth, fill, chosen, t)
            .debug_selector(move || key.to_string())
            .cursor_pointer()
            .when(chosen, |d| d.child(bar))
            .when(line.probed, |d| d.child(onboarding::probe(&self.sidebar.active_row)))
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
                    trunkr_ui::open_menu(window, cx, MenuFamily::Context, e.position, items);
                }),
            )
    }

    /// What stands at the end of a checkout's row: the state of the panes folded in it, and its
    /// branch, how far it is from its upstream, or what is up with it. While the mouse is on the row
    /// its buttons are there instead; beside a word that can be clicked, before it.
    fn row_end(
        &self,
        spot: (usize, usize),
        menu: RowMenu,
        end: End,
        line: &Line,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let key = match &menu {
            RowMenu::Project(id) => id.clone(),
            RowMenu::Checkout(id, folder) => format!("{id}-{folder}"),
        };
        let id = |what: &str| SharedString::from(format!("{what}-{key}"));
        let place = self.place_at(spot);
        let plus = nav_button(id("new-tab"), icons::PLUS, t)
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
        let more = nav_button(id("row-menu"), icons::MORE, t)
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
        // Nothing can start in a folder that is not there.
        let away = matches!(end.trouble, Some(Trouble::Missing | Trouble::Gone));
        let plus = (!away).then(|| Tip::new(id("new-tab-tip"), "New tab", plus));
        let buttons = div().flex().gap(px(2.0)).children(plus).child(Tip::new(
            id("row-menu-tip"),
            "More",
            more,
        ));
        let chosen = line.chosen && self.page.is_none();
        let fill = chosen.then(|| tab_fill(true, t, cx)).flatten();
        let mark = self.rolled_up(line.panes, fill.unwrap_or(t.bg), t, cx);
        let mark = mark.map(|mark| div().debug_selector(|| "row-mark".into()).child(mark));
        let says = |text: SharedString| {
            div()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child(text)
        };
        let act = end.trouble.filter(|trouble| trouble.text().ends_with('\u{2026}'));
        let Some(act) = act else {
            let text = end.trouble.map(|trouble| trouble.text().into()).or(end.text);
            let rest = div()
                .flex()
                .items_center()
                .min_w(px(0.0))
                .gap(px(tokens::SPACE_XS))
                .pr(px(tokens::SPACE_XS))
                .children(mark)
                .children(text.map(says));
            return swap(BUTTONS, rest, buttons).max_w(gpui::relative(0.55));
        };
        let project = self.projects.built[spot.0].id.clone();
        let word = div()
            .id(id("trouble"))
            .debug_selector({
                let id = id("trouble");
                move || id.to_string()
            })
            .flex_none()
            .px(px(tokens::SPACE_XS))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .hover(|s| s.text_color(hsla(t.text)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                match act {
                    Trouble::Untrusted => this.ask_project_trust(&project, window, cx),
                    _ => this.pick_project_folder(&project, window, cx),
                }
            }))
            .child(act.text());
        let ground = fill.unwrap_or_else(|| hover_on(Some(t.bg), t));
        let beside = div()
            .absolute()
            .top_0()
            .right(gpui::relative(1.0))
            .h_full()
            .flex()
            .items_center()
            .bg(hsla(ground))
            .invisible()
            .group_hover(ROW, |s| s.visible())
            .child(buttons);
        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .h_full()
            .child(beside)
            .children(mark)
            .child(word)
    }

    /// How far checkout `spot` is ahead of its upstream and behind it, while a pane is open there:
    /// the panes' poll knows it, and nothing is asked for it here.
    fn distance(&self, spot: (usize, usize)) -> Option<SharedString> {
        let folder = &self.projects.built[spot.0].checkouts[spot.1].folder;
        let here = |p: &&crate::workspace::Pane| {
            p.git
                .root()
                .is_some_and(|root| trunkr_core::home::same_path(root, folder, cfg!(windows)))
        };
        let (ahead, behind) = self.panes.values().find(here)?.git.ahead_behind();
        let part = |arrow: char, n: i64| (n > 0).then(|| format!("{arrow}{n}"));
        let parts: Vec<String> =
            [part('\u{2191}', ahead), part('\u{2193}', behind)].into_iter().flatten().collect();
        (!parts.is_empty()).then(|| parts.join(" ").into())
    }

    fn with_trouble(
        &self,
        mut tip: Vec<String>,
        trouble: Option<Trouble>,
        folder: &str,
        spot: (usize, usize),
    ) -> SharedString {
        let tabs = || (0..self.tabs.count()).any(|index| self.spot_of_tab(index) == Some(spot));
        if let Some(trouble) = trouble {
            if trouble == Trouble::Missing {
                // It names the folder itself.
                tip.retain(|line| *line != shown_folder(folder));
            }
            tip.push(trouble.tip(&shown_folder(folder), tabs()));
        }
        tip.join("\n").into()
    }

    /// A closed saved tab: a click opens it.
    fn saved_row(
        &self,
        saved: &Saved,
        depth: usize,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = SharedString::from(visible_name(&saved.name));
        let panes = match saved.panes {
            1 => "1 pane".to_owned(),
            n => format!("{n} panes"),
        };
        let key = SharedString::from(format!("saved-{}", saved.id));
        let (open, menu) = (saved.id.clone(), saved.id.clone());
        let row = row(key.clone(), depth, None, false, t)
            .debug_selector({
                let key = key.clone();
                move || key.to_string()
            })
            .cursor_pointer()
            .text_color(hsla(t.text_faint))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.open_or_focus(&open, window, cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let items = this.saved_menu(&menu, cx);
                    trunkr_ui::open_menu(window, cx, MenuFamily::Context, e.position, items);
                }),
            )
            .child(icon(icons::SAVED, tokens::ICON).text_color(hsla(t.text_faint)))
            .child(name(title.clone()));
        let tip = format!("{title}\nSaved tab \u{b7} {panes}");
        Tip::new(SharedString::from(format!("{key}-tip")), tip, row).into_any_element()
    }
}

/// How a project's or a checkout's row is drawn.
struct Line<'a> {
    /// It has something under it, and whether that is folded.
    folds: Option<bool>,
    chosen: bool,
    /// It is the row to bring into view.
    probed: bool,
    /// The panes it speaks for: those of its folded rows.
    panes: &'a [PaneId],
}

/// What a row's end says.
struct End {
    trouble: Option<Trouble>,
    text: Option<SharedString>,
}

/// Whose menu a row opens.
#[derive(Clone)]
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

/// The branch of a checkout for its tooltip, and why it is locked.
fn checkout_tip(checkout: &Checkout) -> Vec<String> {
    let head = branch_name(checkout).map(|branch| visible_name(&branch));
    let head = match checkout.branch {
        Some(_) => head,
        None => head.map(|commit| format!("Detached at {commit}")),
    };
    let locked = checkout.locked.as_ref().map(|why| locked(why));
    head.into_iter().chain(locked).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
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
        // An Enter meant for something else trusts nothing.
        for answer in ["enter", "tab enter"] {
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
            assert_eq!(ws.row_label(ws.active, cx), Block::Files.name());
            ws.close_pane(1, window, cx);
        });
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.row_title(0, &ws.panes_in_tab(0), cx), Block::Files.name());
        });
    }
}
