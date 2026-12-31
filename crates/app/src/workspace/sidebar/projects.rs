//! The projects, a box for each: its row with its picture, and below that, moved in, its checkouts, the
//! project's own folder first. One with a single checkout is that checkout's row too. A checkout lists
//! its panes and its closed saved tabs while the user is in it or has unfolded it; else its panes are
//! the chips at the end of its row.

use std::collections::HashMap;

use gpui::Div;
use trunkr_core::projects::{
    Checkout, Project, Saved, Trouble, branch_name, checkout_name, shown_checkouts,
};
use trunkr_core::sftp::visible_name;
use trunkr_core::sidebar::NAME_MIN;
use trunkr_ui::{Button, open_dropdown};

use super::chips::{BEFORE, Chips, text_width};
use super::work::{MARK_W, texts, words};
use super::*;
use crate::workspace::projects::{JustStart, Pending, SETUP_FAILED, There, on_disk};
use crate::workspace::{AddProject, onboarding};

/// What a row says while another step on the same server holds up its own; its tooltip says which.
const WAITS: &str = "Waiting\u{2026}";

/// What a long name keeps where the row also says one thing of the work there, and where it says
/// both: some 10 and 15 letters.
const NAME_KEEPS: [f32; 2] = [72.0, 104.0];
/// How much of a name's room is for what is being done with the row right now.
const NOW_SAID: f32 = 0.5;

/// A word at the end of a row that can be clicked.
#[derive(Clone, Copy)]
enum Word {
    Trouble(Trouble),
    SetupFailed,
}

impl Word {
    fn text(self) -> &'static str {
        match self {
            Word::Trouble(trouble) => trouble.text(),
            Word::SetupFailed => SETUP_FAILED,
        }
    }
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
            .child(menu_anchor(Align::Left))
            .on_click(cx.listener(|this, e: &ClickEvent, window, cx| {
                let items = this.begin_items(cx);
                open_dropdown(window, cx, MenuFamily::Floating, e.position(), items);
            }));
        let add = rail.hint("add-project-tip", "Just start or add a project", add);
        let heading = section("Projects", t).child(div().flex_1()).child(add);
        div().flex_none().px(px(LIST_PAD)).child(heading)
    }

    /// The projects, without the hidden ones, in a box each.
    pub(super) fn project_rows(
        &self,
        tabs: &[Vec<PaneId>],
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut boxes = Vec::new();
        if self.projects.built.is_empty() && self.projects.pending.is_empty() {
            let none = self.no_projects(&rail.t, cx).relative();
            let drawn = rail.keys.then(|| onboarding::probe(&self.sidebar.arrivals.none));
            boxes.push(none.children(drawn).into_any_element());
        } else if rail.keys {
            self.sidebar.arrivals.none.take();
        }
        let open = self.open_panes_by_checkout(tabs);
        let shown = self.projects.built.iter().enumerate().filter(|(_, p)| !p.hidden);
        boxes.extend(shown.filter_map(|(at, project)| match self.is_arriving(&project.id, rail) {
            true => self.arrival_room(self.open_in(at, &open).len()),
            false => {
                let row = self.project_box(at, &open, rail, cx);
                Some(self.gives_way(project.id.clone(), row, rail))
            }
        }));
        // Those of a project are among its rows, as long as it has some.
        let listed = |pending: &&Pending| {
            let mut shown = self.projects.built.iter().filter(|p| !p.hidden);
            shown.any(|p| pending.is_of(p))
        };
        let of_box = rail.in_a_box();
        for pending in self.projects.pending.iter().filter(|pending| !listed(pending)) {
            let row = self.pending_row(pending, Place::Project, &of_box, cx);
            boxes.push(boxed(&of_box, false, vec![row]).into_any_element());
        }
        boxes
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
        let lines = pending.failed.as_ref().unwrap_or(&pending.line);
        let cut = Cut::default();
        let mut tip = vec![
            Said::cut(title.clone(), &cut),
            Said::always(self.shown_folder(&pending.begun.folder)),
        ];
        tip.extend(lines.lines().map(visible_name).map(Said::always));
        tip.extend(waits.map(Said::always));
        let glyph = |glyph| icon(glyph, tokens::ICON).text_color(hsla(t.text_faint));
        let mark = match place {
            Place::Project => tile(glyph(icons::FOLDER)).into_any_element(),
            Place::Worktree => glyph(icons::BRANCH).into_any_element(),
        };
        let label = |_| {
            let label = name(title.clone(), &cut, false, t).text_color(hsla(t.text_dim));
            if place == Place::Project { heads(label) } else { label }
        };
        let more = rail.hint(id("pending-menu-tip"), "More", more);
        let body = body(label, false, Some(says.into_any_element()), Some(more), None);
        let row_key = id("pending");
        let lit = self.has_row_menu(&row_key, cx);
        let row = row_in(id("pending"), place.inset(), None, rail)
            .h(px(place.height()))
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
            .children(self.keyed(RowIs::Pending(key), None, place.inset(), rail))
            .child(mark)
            .child(body);
        rail.tip(id("pending-tip"), tip, row).into_any_element()
    }

    pub(super) fn no_projects(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let start = Button::new("just-start-first", "Just start")
            .size(trunkr_ui::Size::Compact)
            .on_press(cx.listener(|this, _, window, cx| {
                this.just_start(&JustStart::default(), window, cx);
            }));
        let add = Button::new("add-first-project", "Add project")
            .size(trunkr_ui::Size::Compact)
            .on_press(cx.listener(|this, _, window, cx| {
                this.add_project(&AddProject, window, cx);
            }));
        let ways = div().flex().flex_wrap().gap(px(tokens::SPACE_SM)).child(start).child(add);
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
            .children((!self.on_first_step(cx)).then_some(ways))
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
        let heading = row("hidden-projects", None, t)
            .debug_selector(|| "hidden-projects".into())
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
            .cursor_pointer()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.fold_row(&RowIs::Hidden, cx);
            }))
            .children(self.keyed(RowIs::Hidden, Some(folded), Inset::TOP, rail))
            .child(twisty("hidden-fold".into(), tokens::ICON, folded, chevron, t))
            .child(body(
                |_| name(title.clone(), &Cut::default(), false, t),
                false,
                None,
                None::<Div>,
                mark,
            ));
        let mut rows = vec![heading.into_any_element()];
        if !folded {
            rows.extend(hidden.into_iter().map(|at| self.project_box(at, &open, rail, cx)));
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

    /// Whether the checkout in `folder` lists what is in it; `here`: the user is in it.
    fn lists_panes(&self, folder: &str, here: bool, panes: &[PaneId]) -> bool {
        self.projects.kept.lists_panes(folder, here, cfg!(windows)) || self.names_one_of(panes)
    }

    /// Project `at`: its row and, unfolded, what is in it. A project let go on it goes to its place.
    fn project_box(
        &self,
        at: usize,
        open: &Open,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let project = &self.projects.built[at];
        let rail = &rail.in_a_box();
        let (here, rows) = self.rows_in_box(at, open, rail, cx);
        let (id, onto) = (project.id.clone(), project.id.clone());
        let ring = hsla(rail.t.ring());
        boxed(rail, here, rows)
            .on_drop(cx.listener(move |this, dragged: &DraggedProject, _, cx| {
                this.move_project(&dragged.id, &onto, cx)
            }))
            .drag_over::<DraggedProject>(
                move |s, drag, _, _| {
                    if drag.id == id { s } else { s.border_color(ring) }
                },
            )
            .into_any_element()
    }

    /// Whether the user is in project `at`, and the rows in its box.
    fn rows_in_box(
        &self,
        at: usize,
        open: &Open,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> (bool, Vec<AnyElement>) {
        let here = self.chosen_spot().is_some_and(|spot| spot.0 == at);
        let rows = if self.projects.built[at].checkouts.len() == 1 {
            self.project_alone(at, open, rail, cx)
        } else {
            self.project_with_worktrees(at, open, rail, cx)
        };
        (here, rows)
    }

    /// The panes open in project `at`, in the order of its rows.
    fn open_in(&self, at: usize, open: &Open) -> Vec<PaneId> {
        let checkouts = 0..self.projects.built[at].checkouts.len();
        checkouts.flat_map(|c| panes_in(open, (at, c))).copied().collect()
    }

    /// The box of the project that is on its way into the list, over the list.
    pub(super) fn arriving_box(
        &self,
        tabs: &[Vec<PaneId>],
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut built = self.projects.built.iter();
        let Some(at) = built.position(|project| self.is_arriving(&project.id, rail)) else {
            return Vec::new();
        };
        let open = self.open_panes_by_checkout(tabs);
        let rail = &rail.in_a_box();
        let (here, rows) = self.rows_in_box(at, &open, rail, cx);
        // With worktrees the rows under its head are theirs.
        let alone = self.projects.built[at].checkouts.len() == 1;
        let panes = if alone { self.open_in(at, &open) } else { Vec::new() };
        self.arriving(rows, &panes, here, rail, cx)
    }

    /// The rows of project `at`, which has a single checkout: they share the first.
    fn project_alone(
        &self,
        at: usize,
        open: &Open,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let project = &self.projects.built[at];
        let chosen = self.chosen_spot() == Some((at, 0));
        let panes = panes_in(open, (at, 0));
        let lists = self.lists_panes(&project.checkouts[0].folder, chosen, panes);
        let saved = !self.closed_tabs(project, 0, !panes.is_empty()).is_empty();
        let line = Line {
            place: Place::Project,
            folds: (saved || !panes.is_empty()).then_some(!lists),
            chosen,
            // The row of the active pane is the one to bring into view, while it is listed.
            probed: chosen && !(lists && self.lists_active(panes)),
            panes: if lists { &[] } else { panes },
        };
        let mut rows = vec![self.project_row(at, line, rail, cx)];
        if lists {
            self.push_checkout(project, 0, panes, &mut rows, rail, cx);
        }
        self.push_pending(project, &mut rows, rail, cx);
        rows
    }

    /// The rows of project `at` and of its checkouts.
    fn project_with_worktrees(
        &self,
        at: usize,
        open: &Open,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let project = &self.projects.built[at];
        let chosen = self.chosen_spot().filter(|spot| spot.0 == at).map(|spot| spot.1);
        let all = self.open_in(at, open);
        let folded = self.projects.kept.is_folded(project) && !self.names_one_of(&all);
        let line = Line {
            place: Place::Project,
            folds: Some(folded),
            chosen: folded && chosen.is_some(),
            probed: folded && chosen.is_some(),
            panes: if folded { &all } else { &[] },
        };
        let mut rows = vec![self.project_row(at, line, rail, cx)];
        if folded {
            return rows;
        }
        let (shown, more) = self.shown_in(at, open);
        for c in shown {
            let panes = panes_in(open, (at, c));
            let lists = self.lists_panes(&project.checkouts[c].folder, chosen == Some(c), panes);
            let saved = !self.closed_tabs(project, c, !panes.is_empty()).is_empty();
            let line = Line {
                place: Place::Worktree,
                folds: (saved || !panes.is_empty()).then_some(!lists),
                chosen: chosen == Some(c),
                probed: chosen == Some(c) && !(lists && self.lists_active(panes)),
                panes: if lists { &[] } else { panes },
            };
            rows.push(self.checkout_row((at, c), line, rail, cx));
            if lists {
                self.push_checkout(project, c, panes, &mut rows, rail, cx);
            }
        }
        self.push_pending(project, &mut rows, rail, cx);
        if more > 0 {
            let t = &rail.t;
            let id = project.id.clone();
            // Under the names, without an icon.
            let inset = Inset::WORKTREE.past_icon();
            let more = row_in(SharedString::from(format!("more-{id}")), inset, None, rail)
                .debug_selector({
                    let id = id.clone();
                    move || format!("more-{id}")
                })
                .cursor_pointer()
                .text_color(hsla(t.text_faint))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.projects.all_shown.insert(id.clone());
                    cx.notify();
                }))
                .children(self.keyed(RowIs::More(project.id.clone()), None, inset, rail))
                .child(name(format!("{more} more").into(), &Cut::default(), false, t));
            rows.push(more.into_any_element());
        }
        rows
    }

    /// What git is making for `project`.
    fn push_pending(
        &self,
        project: &Project,
        rows: &mut Vec<AnyElement>,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) {
        let its = self.projects.pending.iter().filter(|p| !project.hidden && p.is_of(project));
        rows.extend(its.map(|pending| self.pending_row(pending, Place::Worktree, rail, cx)));
    }

    /// Whether the row of the active pane is among those of `panes`.
    fn lists_active(&self, panes: &[PaneId]) -> bool {
        panes.iter().any(|&id| self.is_active_row(id))
    }

    /// What is in checkout `c`: the rows of its open panes, then its closed saved tabs.
    fn push_checkout(
        &self,
        project: &Project,
        c: usize,
        panes: &[PaneId],
        rows: &mut Vec<AnyElement>,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) {
        rows.extend(panes.iter().map(|&id| self.pane_row(id, Inset::PANE, rail, cx)));
        let saved = self.closed_tabs(project, c, !panes.is_empty());
        rows.extend(saved.into_iter().map(|saved| self.saved_row(saved, rail, cx)));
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

    /// Project `at`'s row.
    fn project_row(
        &self,
        at: usize,
        line: Line,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &rail.t;
        let project = &self.projects.built[at];
        let alone = project.checkouts.len() == 1;
        let own = &project.checkouts[0];
        let title = SharedString::from(visible_name(&project.name));
        let id = project.id.clone();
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
        // Nothing else counts while its folder gets another name.
        let renames = self.projects.rename_says(&project.folder);
        let (trouble, text) = match renames {
            Some(says) => (None, Some(says.into())),
            None => (trouble, text.or_else(|| self.went_says_shortly(at).map(Into::into))),
        };
        let now = renames.is_some();
        let work = if alone { self.work_at((at, 0)) } else { Default::default() };
        let more = if trouble.is_none() && !now { texts(&work) } else { Vec::new() };
        let (server, failed) = (there.is_some(), false);
        let end = End { trouble, text, more, server, now, failed, cut: Cut::default() };
        let cut = Cut::default();
        let mut tip = vec![Said::cut(title.clone(), &cut)];
        tip.extend(self.place_says(&project.folder, trouble, (at, 0)));
        if alone {
            let shown = end.text.as_ref().map(|text| (text, Some(&end.cut)));
            tip.extend(checkout_says(own, shown));
            tip.extend(words(&work).into_iter().map(Said::always));
        }
        if let Some(text) = end.text.as_ref().filter(|_| end.server) {
            tip.push(Said::cut(text.clone(), &end.cut));
        }
        if let Some((why, all)) = there.and_then(There::why) {
            let why = if live { format!("Git and files: {why}") } else { why };
            tip.extend([Some(why), all].into_iter().flatten().map(Said::always));
        }
        tip.extend(self.listing_error(project).map(visible_name).map(Said::always));
        let menu = RowMenu::Project(id.clone());
        let drag = DraggedProject { id: id.clone(), title: title.clone() };
        // Its chips say that something is folded; a heading's worktrees are gone without a word.
        let hides = !alone && line.folds == Some(true);
        let (large, flies) = self.head_comes(&project.id, rail);
        let picture = self.picture_of(project).draw(&project.name);
        let picture = if large == 1.0 { picture } else { arrival::popping(picture, large) };
        let label = Label {
            icon: picture.into_any_element(),
            width: text_width(&title, HEAD_FONT, FontWeight::SEMIBOLD, cx)
                + if hides { BEHIND_NAME + CHEVRON } else { 0.0 },
            draw: Box::new({
                let t = *t;
                move |rest| {
                    let name = heads(name(title.clone(), &cut, hides && rest, &t));
                    name.when(flies, |d| d.opacity(0.0))
                }
            }),
        };
        self.place_row((at, 0), label, menu, tip, end, &line, rail, cx)
            .on_drag(drag, |project, grab, _, cx| trunkr_ui::drag_chip(project.clone(), grab, cx))
            .into_any_element()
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
        // That its server is unknown the project's own row says.
        let trouble = self.trouble(spot).filter(|trouble| *trouble != Trouble::NoServer);
        // The own folder of an untrusted repository has no branch to go by.
        let title = checkout_name(checkout, false).unwrap_or_else(|| project.name.clone());
        let title = SharedString::from(visible_name(&title));
        let here = line.chosen && self.page.is_none();
        let cut = Cut::default();
        let mut tip = vec![Said::cut(title.clone(), &cut)];
        tip.extend(self.place_says(&checkout.folder, trouble, spot));
        tip.extend(checkout_says(checkout, Some((&title, None))));
        let work = self.work_at(spot);
        tip.extend(words(&work).into_iter().map(Said::always));
        let menu = RowMenu::Checkout(project.id.clone(), checkout.folder.clone());
        let goes = self.removal_says(&checkout.folder);
        let goes = goes.or_else(|| self.updated_says(&checkout.folder));
        tip.extend(self.follows_later(&checkout.folder).map(Said::always));
        tip.extend(self.clash_words(spot).into_iter().map(Said::always));
        let waits = goes.and_then(|_| self.waits_in(&checkout.folder, cx));
        let goes = if waits.is_some() { Some(WAITS) } else { goes };
        tip.extend(waits.map(Said::always));
        let sets_up = self.setup_says(&checkout.folder).filter(|_| goes.is_none());
        let failed = self.setup_failed(&checkout.folder).filter(|_| goes.is_none());
        let setup_says = sets_up.iter().flat_map(|(_, more)| more.clone()).chain(failed.clone());
        tip.extend(setup_says.map(Said::always));
        let (trouble, text, more) = match (goes, sets_up) {
            (Some(says), _) => (None, Some(says.into()), Vec::new()),
            (None, Some((says, _))) => (None, Some(says.into()), Vec::new()),
            _ if trouble.is_some() => (trouble, None, Vec::new()),
            _ => (None, None, texts(&work)),
        };
        let failed = failed.is_some() && trouble.is_none();
        let now = text.is_some();
        let end = End { trouble, text, more, server: false, now, failed, cut: Cut::default() };
        let live = project.server().is_some_and(|at| self.is_live_on(&at.profile));
        let old = !live && self.projects.is_old(project);
        let faint = self.trouble(spot) == Some(Trouble::Gone) || old;
        let weight = if here { FontWeight::SEMIBOLD } else { FontWeight::NORMAL };
        let glyph = if here { t.text_dim } else { t.text_faint };
        let label = Label {
            icon: icon(icons::BRANCH, tokens::ICON).text_color(hsla(glyph)).into_any_element(),
            width: text_width(&title, tokens::UI_FONT_MD, weight, cx),
            draw: Box::new({
                let t = *t;
                move |_| name(title.clone(), &cut, false, &t).font_weight(weight)
            }),
        };
        self.place_row(spot, label, menu, tip, end, &line, rail, cx)
            .when(faint, |d| d.text_color(hsla(t.text_faint)))
            .into_any_element()
    }

    /// The row of a project or a checkout: a click chooses it. While it is the chosen one, with no page
    /// over it, and the active pane has no row of its own, it is the one that is filled.
    ///
    /// Its icon folds what is under it; what `tip` says is for all of it but its end, where the
    /// chips of its panes are, and a word that can be clicked: that stays while the pointer is on its
    /// way there.
    #[allow(clippy::too_many_arguments)]
    fn place_row(
        &self,
        spot: (usize, usize),
        label: Label,
        menu: RowMenu,
        tip: Vec<Said>,
        end: End,
        line: &Line,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = &rail.t;
        let key = match &menu {
            RowMenu::Project(id) => id.clone(),
            RowMenu::Checkout(id, folder) => format!("{id}-{folder}"),
        };
        let is = RowIs::Place(menu.clone());
        let (inset, wide) = (line.place.inset(), line.place.icon());
        let filled = line.probed && self.page.is_none();
        let fill = filled.then(|| tab_fill(true, t, cx)).flatten();
        let ground = fill.map_or(t.bg, |fill| fill.over(t.bg));
        let act = end.trouble.filter(|trouble| trouble.can_be_clicked());
        let act = act.map(Word::Trouble).or(end.failed.then_some(Word::SetupFailed));
        let word = act.map(|act| self.word(spot, act, &key, t, cx));
        let alone = self.projects.built[spot.0].checkouts.len() == 1;
        // While something is done there, only that is of interest.
        let shows_work = (line.place == Place::Worktree || alone) && !end.now;
        let pull = shows_work.then(|| self.pull_mark(spot, &key, rail, cx)).flatten();
        let clash = shows_work.then(|| self.clash_mark(spot, &key, rail, cx)).flatten();
        let taken = act.map_or(0.0, |act| {
            let word = text_width(act.text(), tokens::UI_FONT_SM, FontWeight::NORMAL, cx);
            word + 2.0 * AROUND_WORD
        });
        let marks = usize::from(pull.is_some()) + usize::from(clash.is_some());
        let taken = taken + MARK_W * marks as f32;
        // What is behind the icon, less what the name keeps of it. Under the pointer the menu's button
        // stands beside the name, not on it.
        let room = rail.room(inset) - wide - GAP - AROUND_WORD - taken;
        let keeps = (label.width + GAP + BUTTON).min(NAME_MIN);
        let chips = self.row_chips(&is, line.panes, room - keeps, ground, rail, cx);
        let (chips, width) = chips.map_or((None, 0.0), |Chips { row, width }| (Some(row), width));
        let slot = match line.folds {
            Some(folded) => twisty(format!("fold-{key}"), wide, folded, label.icon, t)
                .on_click(cx.listener({
                    let is = is.clone();
                    move |this, _: &ClickEvent, _, cx| {
                        // Folding must not also choose the row.
                        cx.stop_propagation();
                        this.fold_row(&is, cx);
                    }
                }))
                .into_any_element(),
            None => label.icon,
        };
        let buttons = self.place_buttons(spot, &menu, &key, room - width, act.is_some(), rail, cx);
        let left = room - width;
        let most = (left - label.width).min(left * MOST_SAID);
        let most = if end.now { most.max(left * NOW_SAID) } else { most };
        let says = self.end_says(&end, act.is_some(), [most, left], t, cx);
        let (says, takes) = says.map_or((None, None), |(says, width)| (Some(says), width));
        // Any longer, the name would push it out of the row.
        let ends = takes.map(|takes| px((left - takes - tokens::SPACE_MD).max(0.0)));
        let draw = label.draw;
        let title = move |rests: bool| match ends.filter(|_| rests) {
            Some(ends) => draw(rests).max_w(ends),
            None => draw(rests),
        };
        let left = div().flex().items_center().gap(px(GAP)).size_full().child(slot);
        let left = left.child(body(title, true, says, Some(buttons), None));
        let selector = SharedString::from(match line.place {
            Place::Project => format!("project-{key}"),
            Place::Worktree => format!("checkout-{key}"),
        });
        let left = rail.tip(SharedString::from(format!("{selector}-tip")), tip, left);
        let lit = self.has_row_menu(&selector, cx);
        let of_menu = selector.clone();
        let opens = menu.clone();
        // What is let go here moves here, unless it is here.
        let its_tabs = (0..self.tabs.count()).filter(|&tab| self.spot_of_tab(tab) == Some(spot));
        let own_tabs: Vec<_> = its_tabs.clone().filter_map(|tab| self.tabs.tab_key(tab)).collect();
        let own_panes: Vec<_> = its_tabs.flat_map(|tab| self.panes_in_tab(tab)).collect();
        let onto = hsla(hover_on(fill, t));
        let [for_pane, for_tab] = [self.place_at(spot), self.place_at(spot)];
        row_in(selector.clone(), inset, fill, rail)
            .debug_selector(move || selector.to_string())
            .h(px(line.place.height()))
            .gap(px(0.0))
            .when(lit, |d| d.bg(hsla(hover_on(fill, t))))
            .cursor_pointer()
            .when(line.probed, |d| d.child(onboarding::probe(&self.sidebar.active_row)))
            .children(self.keyed(is, line.folds, inset, rail))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                if e.click_count() < 2 {
                    this.open_place(&opens, window, cx);
                }
            }))
            .on_drop(cx.listener(move |this, dragged: &PaneDrag, window, cx| {
                this.drop_pane_in(dragged.pane, for_pane.clone(), window, cx)
            }))
            .drag_over::<PaneDrag>(
                move |s, drag, _, _| {
                    if own_panes.contains(&drag.pane) { s } else { s.bg(onto) }
                },
            )
            .on_drop(cx.listener(move |this, dragged: &DraggedTab, window, cx| {
                this.drop_tab_in(dragged.key, for_tab.clone(), window, cx)
            }))
            .drag_over::<DraggedTab>(
                move |s, drag, _, _| {
                    if own_tabs.contains(&drag.key) { s } else { s.bg(onto) }
                },
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let items = this.place_menu(&menu, cx);
                    this.open_row_menu(of_menu.clone(), e.position, items, window, cx);
                }),
            )
            .child(left.flex_1().min_w(px(0.0)).h_full())
            .children(word)
            .children(clash)
            .children(pull)
            .children(chips)
    }

    /// A header let go on the row of `place`: the pane joins the tab there that was active last, or
    /// has one of its own where nothing is open.
    fn drop_pane_in(
        &mut self,
        pane: PaneId,
        place: Option<trunkr_core::projects::Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.take_header_drop(pane);
        let Some(place) = place else { return };
        let tab = self.tab_index_of_pane(pane);
        if tab.is_some_and(|tab| self.spot_of_tab(tab) == self.spot_of_place(&place)) {
            return;
        }
        if let Some(beside) = self.last_pane_in(Some(&place)) {
            return self.move_pane_to_tab_of(pane, beside, window, cx);
        }
        if self.tabs.move_pane_to_new_tab(pane, Some(place)) {
            self.maximized.remove(&pane);
            self.activate(pane, window, cx);
            self.tab_went(cx);
        }
    }

    /// A tab let go on the row of `place` belongs there now and comes to the front.
    fn drop_tab_in(
        &mut self,
        key: TabKey,
        place: Option<trunkr_core::projects::Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((index, place)) = self.tabs.index_of_key(key).zip(place) else { return };
        if self.spot_of_tab(index) == self.spot_of_place(&place) {
            return;
        }
        if self.tabs.tab(index).is_some_and(|tab| tab.workspace_id.is_some()) {
            return trunkr_ui::flash_refused(window, cx, "A saved tab stays in its project");
        }
        self.tabs.set_place(index, Some(place));
        if let Some(&first) = self.panes_in_tab(index).first() {
            self.select_tab_of(first, window, cx);
        }
        self.tab_went(cx);
    }

    /// What a place's row has under the pointer: ＋ where there is `room` for it beside the name, and
    /// "…", which has it too.
    #[allow(clippy::too_many_arguments)]
    fn place_buttons(
        &self,
        spot: (usize, usize),
        menu: &RowMenu,
        key: &str,
        room: f32,
        has_word: bool,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = &rail.t;
        let id = |what: &str| SharedString::from(format!("{what}-{key}"));
        let place = self.place_at(spot);
        // Nothing can start in a folder that is not there; and a name needs its room beside a word.
        let away = self.trouble(spot).is_some_and(Trouble::has_no_folder);
        let plus = !away && !has_word && room - 2.0 * BUTTON >= NAME_MIN / 2.0;
        let plus = plus.then(|| {
            let selector = id("new-tab");
            let plus = row_button(id("new-tab"), icons::PLUS, t)
                .debug_selector(move || selector.to_string())
                .child(menu_anchor(Align::Left))
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if let Some(place) = place.clone() {
                        let items = this.new_tab_items(Some(place), cx);
                        open_dropdown(window, cx, MenuFamily::Floating, e.position(), items);
                    }
                }));
            rail.hint(id("new-tab-tip"), "New tab", plus)
        });
        let (selector, menu) = (id("row-menu"), menu.clone());
        let more = row_button(id("row-menu"), icons::MORE, t)
            .debug_selector(move || selector.to_string())
            .child(menu_anchor(Align::Left))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                cx.stop_propagation();
                let items = this.place_menu(&menu, cx);
                open_dropdown(window, cx, MenuFamily::Floating, e.position(), items);
            }));
        let more = rail.hint(id("row-menu-tip"), "More", more);
        div().flex().gap(px(2.0)).children(plus).child(more)
    }

    /// What a place's row says at its end in `room` px beside its name: what is up with it, how the
    /// work there stands (for which a long name leaves some of the `whole` room), its branch, or its
    /// server, whose icon says it where the name of that has no room. What is longer than its room is
    /// cut, or left to the tooltip. With how wide it is where the name is to end for it.
    fn end_says(
        &self,
        end: &End,
        has_word: bool,
        [room, whole]: [f32; 2],
        t: &ChromeTheme,
        cx: &App,
    ) -> Option<(AnyElement, Option<f32>)> {
        let trouble = end.trouble.filter(|_| !has_word).map(|trouble| trouble.text().into());
        let text: Option<SharedString> = trouble.or_else(|| end.text.clone());
        let small = tokens::UI_FONT_SM;
        let wide = |text: &SharedString| text_width(text, small, FontWeight::NORMAL, cx);
        // Of the work there as much as there is room for, the most telling first.
        let gap = tokens::SPACE_SM;
        let mut width = text.as_ref().map_or(0.0, wide);
        let mut work: Vec<AnyElement> = Vec::new();
        for (at, more) in end.more.iter().enumerate() {
            let with = width + if width > 0.0 { gap } else { 0.0 } + wide(more);
            if with + tokens::SPACE_MD > room.max(whole - NAME_KEEPS[at.min(1)]) {
                break;
            }
            width = with;
            work.push(div().flex_none().child(more.clone()).into_any_element());
        }
        if !work.is_empty() {
            let says = div().flex().items_center().gap(px(gap)).children(work).children(text);
            let says = says.text_size(px(small)).text_color(hsla(t.text_faint)).whitespace_nowrap();
            return Some((says.into_any_element(), Some(width)));
        }
        let text = text?;
        let width = wide(&text);
        let says = end.cut.text(text).text_size(px(small)).text_color(hsla(t.text_faint));
        // Any wider, it would go to a line of its own, which nobody sees. The buttons of a row
        // under the pointer stand in its place, so it is noted here that the tooltip says it.
        let icon_takes = if end.server { SERVER_ICON + BEFORE } else { 0.0 };
        let room = room - tokens::SPACE_MD - icon_takes;
        end.cut.note(room < width);
        let shows = room >= width.min(LEAST_WORD);
        let says = shows.then(|| says.max_w(px(room)));
        if !end.server {
            let takes = end.now.then_some(width.min(room));
            return says.map(|says| (says.into_any_element(), takes));
        }
        let glyph = icon(icons::SERVER, SERVER_ICON).flex_none().text_color(hsla(t.text_faint));
        let row = div().flex().items_center().min_w(px(0.0)).gap(px(BEFORE)).child(glyph);
        Some((row.children(says).into_any_element(), None))
    }

    /// The word at the end of a row that says what is up there and does something about it.
    fn word(
        &self,
        spot: (usize, usize),
        act: Word,
        key: &str,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let project = self.projects.built[spot.0].id.clone();
        let folder = self.projects.built[spot.0].checkouts[spot.1].folder.clone();
        let id = SharedString::from(format!("trouble-{key}"));
        let word = div()
            .id(id.clone())
            .debug_selector(move || id.to_string())
            .flex_none()
            .px(px(AROUND_WORD))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
            .hover(|s| s.text_color(hsla(t.text)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                match act {
                    Word::SetupFailed => this.show_setup_output(&folder, window, cx),
                    Word::Trouble(Trouble::Untrusted) => {
                        this.ask_project_trust(&project, window, cx)
                    }
                    Word::Trouble(Trouble::NoServer) => {
                        this.pick_project_server(&project, window, cx)
                    }
                    Word::Trouble(Trouble::Moved) => this.follow_project(&project, window, cx),
                    Word::Trouble(_) => this.pick_project_folder(&project, window, cx),
                }
            }))
            .child(act.text());
        div().flex_none().h_full().flex().items_center().child(word)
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
        if let Some(now) = self.went_says(spot.0).filter(|_| spot.1 == 0) {
            return vec![Said::always(now), Said::always(format!("Was {plain}"))];
        }
        let trouble_says = trouble.map(|trouble| trouble.tip(&plain, tabs()));
        // One that is missing names the folder itself.
        let folder = (trouble != Some(Trouble::Missing)).then_some(shown);
        folder.into_iter().chain(trouble_says).map(Said::always).collect()
    }

    /// A closed saved tab: a click opens it.
    fn saved_row(&self, saved: &Saved, rail: &Rail, cx: &mut Context<Self>) -> AnyElement {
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
        let row = row_in(key.clone(), Inset::PANE, None, rail)
            .h(px(PANE_H))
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
            .children(self.keyed(RowIs::Saved(saved.id.clone()), None, Inset::PANE, rail))
            .child(icon(icons::SAVED, tokens::ICON).text_color(hsla(t.text_faint)))
            .child(name(title.clone(), &cut, false, t));
        let tip = vec![Said::cut(title, &cut), Said::always(format!("Saved tab \u{b7} {panes}"))];
        rail.tip(SharedString::from(format!("{key}-tip")), tip, row).into_any_element()
    }
}

/// The panes open in the checkout at `spot`.
fn panes_in(open: &Open, spot: (usize, usize)) -> &[PaneId] {
    open.get(&spot).map(Vec::as_slice).unwrap_or_default()
}

/// Whether a row is that of a project or of a checkout.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Project,
    Worktree,
}

impl Place {
    fn inset(self) -> Inset {
        match self {
            Place::Project => Inset::PROJECT,
            Place::Worktree => Inset::WORKTREE,
        }
    }

    fn height(self) -> f32 {
        match self {
            Place::Project => HEAD_H,
            Place::Worktree => tokens::SIDE_ROW_H,
        }
    }

    /// How wide its icon is.
    fn icon(self) -> f32 {
        match self {
            Place::Project => TILE,
            Place::Worktree => tokens::ICON,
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

/// What stands for a project or a checkout.
struct Label {
    icon: AnyElement,
    /// How wide its name is.
    width: f32,
    /// The name; whether at rest, or beside the buttons under the pointer.
    draw: Box<dyn Fn(bool) -> Div>,
}

/// What a row's end says, whether that is a server, and whether it was cut.
struct End {
    trouble: Option<Trouble>,
    text: Option<SharedString>,
    /// Said before it where there is room for all of it: how the work there stands.
    more: Vec<SharedString>,
    server: bool,
    /// `text` is what is being done with the row right now.
    now: bool,
    /// Its setup failed, and nobody looked at why.
    failed: bool,
    cut: Cut,
}

/// Of a word at the end of a row that is longer: less than this says nothing.
const LEAST_WORD: f32 = 40.0;

/// The icon before the name of a project's server.
const SERVER_ICON: f32 = 13.0;

/// On both sides of a word that can be clicked, and between a row's name and its chips.
const AROUND_WORD: f32 = PAD - END;

/// Whose menu a row opens.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum RowMenu {
    /// A project, by its id.
    Project(String),
    /// A checkout, by its project's id and its folder.
    Checkout(String, String),
}

/// Why git keeps a worktree someone locked.
pub(in crate::workspace) fn locked(why: &str) -> String {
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

    /// The rows and the chips of the panes 1 to `N`, as the list has them now.
    fn listed<const N: usize>(cx: &mut VisualTestContext) -> [&'static str; N] {
        cx.simulate_mouse_move(gpui::point(px(900.0), px(500.0)), None, Modifiers::none());
        draw(cx);
        std::array::from_fn(|n| {
            let there = |what: &str, cx: &mut VisualTestContext| {
                row_of(&format!("pane-{what}-{}", n + 1), cx).is_some()
            };
            match (there("row", cx), there("chip", cx)) {
                (true, false) => "row",
                (false, true) => "chip",
                (false, false) => "",
                (true, true) => "both",
            }
        })
    }

    /// Two checkouts of a project with a pane each, and one with none.
    fn shop(cx: &mut TestAppContext) -> (Entity<Workspace>, [String; 3], &mut VisualTestContext) {
        let root = tempfile::tempdir().unwrap();
        let all = folders(&root, ["shop", "fix", "idle"]);
        repository(&all, true, cx);
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": all[0],
            "grid": {"rows": 1, "cols": 1}}]);
        let tabs = vec![tab(1, "1", &all[0], None), tab(2, "2", &all[1], None)];
        let (view, cx) = window(entries, tabs, cx);
        (view, all.map(|folder| format!("checkout-shop-{folder}")), cx)
    }

    /// A click on a checkout shows its panes, and their rows go there with the user. One with nothing
    /// open shows that it has none and starts nothing, and a new tab there opens in its folder.
    #[gpui::test]
    fn a_click_on_a_checkout_switches_to_it(cx: &mut TestAppContext) {
        let (view, [shop, fix, idle], cx) = shop(cx);
        click(&fix, cx);
        assert_eq!((active(&view, cx), listed(cx)), (2, ["chip", "row"]));
        click(&shop, cx);
        assert_eq!((active(&view, cx), listed(cx)), (1, ["row", "chip"]));
        // In git's order, each pane under its checkout or in its row.
        let at = |selector: &str, cx: &mut VisualTestContext| row_of(selector, cx).unwrap();
        let tops = [&shop, "pane-row-1", &fix, &idle].map(|row| at(row, cx).top());
        assert!(tops.is_sorted(), "{tops:?}");
        let (row, chip) = (at(&fix, cx), at("pane-chip-2", cx));
        assert!(row.contains(&chip.origin) && row.contains(&chip.bottom_right()));

        click(&idle, cx);
        assert_eq!(listed(cx), ["chip"; 2]);
        assert!(row_of("empty-checkout", cx).is_some(), "nothing says it is empty");
        cx.update(|_, cx| assert_eq!(view.read(cx).tabs.count(), 2, "the click opened a tab"));
        click("pane-chip-1", cx);
        assert_eq!((active(&view, cx), listed(cx)), (1, ["row", "chip"]));
        assert!(row_of("empty-checkout", cx).is_none(), "the empty view stayed over the pane");
        click(&idle, cx);
        change(&view, cx, |ws, window, cx| ws.new_tab(&crate::workspace::NewTab, window, cx));
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(!ws.on_empty_place());
            let folder = ws.chosen_place().unwrap().folder.clone();
            assert!(idle.ends_with(&folder), "{folder}");
            assert_eq!(ws.panes[&ws.active].launch.cwd, Some((&folder).into()));
        });
    }

    /// A checkout the user unfolded lists its panes wherever they are, one they folded does not.
    #[gpui::test]
    fn a_fold_by_hand_stays(cx: &mut TestAppContext) {
        let (_, [shop, fix, _], cx) = shop(cx);
        click(&shop, cx);
        let fold = |row: &str| row.replace("checkout-", "fold-");
        click(&fold(&fix), cx);
        assert_eq!(listed(cx), ["row"; 2]);
        click(&fold(&shop), cx);
        assert_eq!(listed(cx), ["chip", "row"], "folded where the user is");
        click(&fix, cx);
        assert_eq!(listed(cx), ["chip", "row"]);
        click(&fold(&fix), cx);
        click(&shop, cx);
        assert_eq!(listed(cx), ["chip"; 2]);
        click(&fold(&shop), cx);
        assert_eq!(listed(cx), ["row", "chip"]);
    }

    /// A chip has its pane's menu, whose Rename types over the pane's row: that is there meanwhile.
    /// Where a row has more panes than room, the last chip lists them all.
    #[gpui::test]
    fn a_chip_stands_for_its_pane(cx: &mut TestAppContext) {
        let (view, [shop, _, _], cx) = shop(cx);
        click(&shop, cx);
        let chip = row_of("pane-chip-2", cx).unwrap().center();
        cx.simulate_mouse_down(chip, MouseButton::Right, Modifiers::none());
        draw(cx);
        cx.update(|_, cx| assert!(view.read(cx).overlay.read(cx).menu_open()));
        cx.simulate_keystrokes("escape");
        assert_eq!((active(&view, cx), listed(cx)), (1, ["row", "chip"]), "a look changes nothing");
        change(&view, cx, |ws, window, cx| ws.rename_in_row(2, window, cx));
        assert_eq!(listed(cx), ["row"; 2]);
        cx.simulate_keystrokes("escape");
        assert_eq!(listed(cx), ["row", "chip"]);

        change(&view, cx, |ws, _, _| {
            for pane in 3..=6 {
                let beside = trunkr_core::shell::PaneLaunch::default();
                assert!(ws.tabs.split_beside(2, Dir::Row, pane, &beside));
            }
        });
        // The name keeps room for the menu's button, which comes up beside it under the pointer.
        assert_eq!(listed(cx), ["row", "chip", "", "", "", "chip"], "the last of its tab are not");
        click("more-panes-5", cx);
        assert_eq!(listed(cx), ["row"; 6]);
    }

    /// Drags what `from` names onto the row or the chip `onto`.
    fn drag(from: &str, onto: &str, cx: &mut VisualTestContext) {
        draw(cx);
        let [from, onto] = [from, onto].map(|row| row_of(row, cx).unwrap().center());
        let none = Modifiers::none();
        cx.simulate_mouse_down(from, MouseButton::Left, none);
        let begins = from + gpui::point(px(9.0), px(9.0));
        cx.simulate_mouse_move(begins, MouseButton::Left, none);
        cx.simulate_mouse_move(onto, MouseButton::Left, none);
        cx.simulate_mouse_up(onto, MouseButton::Left, none);
        draw(cx);
    }

    /// A header let go on a chip, or beside it on the checkout's row, takes its pane into the tab
    /// there. Where nothing is open the pane has a tab of its own, and a tab from the strip goes
    /// there whole.
    #[gpui::test]
    fn what_is_let_go_on_a_row_goes_there(cx: &mut TestAppContext) {
        for onto_chip in [true, false] {
            let (view, [shop, fix, idle], cx) = shop(cx);
            click(&shop, cx);
            drag("pane-title-1", if onto_chip { "pane-chip-2" } else { &fix }, cx);
            let place = |pane, cx: &mut VisualTestContext| {
                cx.update(|_, cx| {
                    let ws = view.read(cx);
                    let tab = ws.tab_index_of_pane(pane).unwrap();
                    (ws.tabs.count(), ws.place_of_tab(tab).unwrap().folder)
                })
            };
            let is = |(count, folder): (usize, String), n, row: &str| {
                assert_eq!((count, row.ends_with(&folder)), (n, true), "{folder}");
            };
            is(place(1, cx), 1, &fix);
            drag("pane-title-1", &idle, cx);
            is(place(1, cx), 2, &idle);
            assert_eq!(active(&view, cx), 1);
            is(place(2, cx), 2, &fix);
            drag("tab-chip-1", &shop, cx);
            is(place(1, cx), 2, &shop);
            assert_eq!((active(&view, cx), listed(cx)), (1, ["row", "chip"]));
        }
    }

    /// The panes above a clicked checkout fold: its row stays under the pointer, and the second
    /// click of a double click does nothing on what came there.
    #[gpui::test]
    fn the_clicked_row_stays_under_the_pointer(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let all = folders(&root, ["shop", "fix", "idle"]);
        repository(&all, true, cx);
        let more = (0..12).map(|n| {
            json!({"id": format!("p{n}"), "name": format!("P{n}"),
            "rootCwd": format!("/none/{n}"), "grid": {"rows": 1, "cols": 1}})
        });
        let shop = json!({"id": "shop", "name": "Shop", "rootCwd": all[0],
            "grid": {"rows": 1, "cols": 1}});
        let entries = [shop].into_iter().chain(more).collect::<Vec<_>>();
        let tabs = vec![tab(1, "1", &all[0], None), tab(2, "2", &all[1], None)];
        let (view, cx) = window(entries.into(), tabs, cx);
        cx.simulate_resize(gpui::size(px(1200.0), px(420.0)));
        change(&view, cx, |ws, _, _| {
            for pane in 3..=6 {
                let beside = trunkr_core::shell::PaneLaunch::default();
                assert!(ws.tabs.split_beside(1, Dir::Row, pane, &beside));
            }
        });
        let [_, fix, _] = all.map(|folder| format!("checkout-shop-{folder}"));
        click("pane-row-1", cx);
        change(&view, cx, |ws, _, _| {
            ws.sidebar.scroll.set_offset(gpui::point(px(0.0), px(-160.0)));
            ws.sidebar.by_hand.set(true);
        });
        draw(cx);
        let before = row_of(&fix, cx).unwrap();
        // On its chip, where the row has its buttons after that.
        let at = row_of("pane-chip-2", cx).unwrap().center();
        cx.simulate_click(at, Modifiers::none());
        draw(cx);
        assert_eq!(active(&view, cx), 2);
        assert_eq!(row_of(&fix, cx).unwrap().top(), before.top(), "it went from under the pointer");
        for (count, menu) in [(2, false), (1, true)] {
            let (button, modifiers) = (MouseButton::Left, Modifiers::none());
            cx.simulate_event(MouseDownEvent {
                button,
                position: at,
                modifiers,
                click_count: count,
                first_mouse: false,
            });
            let up = gpui::MouseUpEvent { button, position: at, modifiers, click_count: count };
            cx.simulate_event(up);
            draw(cx);
            let open = cx.update(|_, cx| view.read(cx).overlay.read(cx).menu_open());
            assert_eq!(open, menu, "press {count}");
        }
    }

    /// A folded project brings up the worktree used last. The user is in it already: it unfolds.
    #[gpui::test]
    fn a_click_on_a_folded_project_goes_where_the_user_was(cx: &mut TestAppContext) {
        let (view, [_, fix, idle], cx) = shop(cx);
        click(&fix, cx);
        change(&view, cx, |ws, window, cx| ws.show_home(window, cx));
        click("fold-shop", cx);
        click("project-shop", cx);
        assert_eq!((active(&view, cx), listed(cx)), (2, ["chip"; 2]));
        cx.update(|_, cx| assert!(view.read(cx).page.is_none()));
        click("project-shop", cx);
        assert!(row_of(&idle, cx).is_some(), "it is folded still");
    }

    /// Resting on a pane's chip or its row shows a look into it, right of the list, until the pointer
    /// goes; nobody finds a tooltip there too.
    #[gpui::test]
    fn a_look_into_a_pane_stands_beside_the_list(cx: &mut TestAppContext) {
        let (view, [shop, _, _], cx) = shop(cx);
        click(&shop, cx);
        let right = px(cx.update(|_, cx| view.read(cx).sidebar.width()));
        for over in ["pane-chip-2", "pane-row-1"] {
            let row = row_of(over, cx).unwrap();
            cx.simulate_mouse_move(row.center(), None, Modifiers::none());
            crate::workspace::pulse::tests::rest(trunkr_core::timers::LookClock::DELAY_MS, cx);
            draw(cx);
            let look = row_of("look", cx).unwrap_or_else(|| panic!("no look from {over}"));
            assert!(look.left() >= right, "{look:?} lies over the list");
            assert!(look.top() < row.center().y && row.center().y < look.bottom());
            assert!(row_of("tooltip", cx).is_none());
            assert!(listed::<2>(cx) == ["row", "chip"] && row_of("look", cx).is_none());
        }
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
        assert!(row_of("other-tabs", cx).is_some(), "the other tab is gone from the list");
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

    /// Folded, a project is its row alone, with the chips of all its panes and their states.
    #[gpui::test]
    fn a_folded_project_is_one_row(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [notes] = &folders(&root, ["notes"]);
        let entries = json!([{"id": "notes", "name": "Notes", "rootCwd": notes,
            "grid": {"rows": 1, "cols": 1}}]);
        let (view, cx) = window(entries, vec![tab(1, "1", notes, None)], cx);
        crate::workspace::ssh_exit::wait_until_ended(&view, cx);
        crate::workspace::pulse::tests::set_status(&view, 1, trunkr_pulse::Status::Working, cx);
        let shown = |cx: &mut VisualTestContext| {
            (listed::<1>(cx)[0], row_of("pane-chip-mark-1", cx).is_some())
        };
        assert_eq!(shown(cx), ("row", false));
        click("fold-notes", cx);
        assert_eq!(shown(cx), ("chip", true));
        click("fold-notes", cx);
        assert_eq!(shown(cx), ("row", false));
    }

    #[gpui::test]
    fn a_folded_project_has_the_chips_of_its_worktrees(cx: &mut TestAppContext) {
        let (view, [_, fix, idle], cx) = shop(cx);
        click(&fix, cx);
        assert!(row_of("folded", cx).is_none());
        click("fold-shop", cx);
        assert_eq!(listed(cx), ["chip"; 2]);
        assert!(row_of(&fix, cx).is_none() && row_of(&idle, cx).is_none());
        // That it has worktrees is said without the pointer.
        assert!(row_of("folded", cx).is_some());
        click("pane-chip-1", cx);
        assert_eq!((active(&view, cx), listed(cx)), (1, ["chip"; 2]), "it stays folded");
    }

    /// One row is filled: the active pane's, or while that is not listed the one that holds it.
    #[gpui::test]
    fn one_row_is_filled(cx: &mut TestAppContext) {
        let (view, [shop, fix, idle], cx) = shop(cx);
        let filled = |cx: &mut VisualTestContext| {
            listed::<2>(cx);
            let at = cx.update(|_, cx| view.read(cx).sidebar.active_row.get());
            let panes = ["project-shop", "pane-row-1", "pane-row-2"].map(str::to_owned);
            let mut rows = panes.into_iter().chain([&shop, &fix, &idle].map(String::clone));
            rows.find(|row| row_of(row, cx) == Some(at)).expect("no row is filled")
        };
        click(&shop, cx);
        assert_eq!(filled(cx), "pane-row-1");
        click(&shop.replace("checkout-", "fold-"), cx);
        assert_eq!(filled(cx), shop, "its panes are folded");
        click(&fix, cx);
        assert_eq!(filled(cx), "pane-row-2");
        click(&idle, cx);
        assert_eq!(filled(cx), idle, "nothing is open there");
        click("fold-shop", cx);
        assert_eq!(filled(cx), "project-shop");
    }

    /// The tabs of no project have a box, which lists them while the user is in one.
    #[gpui::test]
    fn the_other_tabs_have_a_box(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [notes] = &folders(&root, ["notes"]);
        let entries = json!([{"id": "notes", "name": "Notes", "rootCwd": notes,
            "grid": {"rows": 1, "cols": 1}}]);
        let loose = root.path().to_string_lossy().into_owned();
        let tabs = vec![tab(1, "1", notes, None), tab(2, "2", &loose, None)];
        let (_, cx) = window(entries, tabs, cx);
        let tab_row = |cx: &mut VisualTestContext| {
            listed::<2>(cx);
            (row_of("tab-row-1", cx).is_some(), row_of("pane-chip-2", cx).is_some())
        };
        assert_eq!(tab_row(cx), (false, true));
        click("pane-chip-2", cx);
        assert_eq!(tab_row(cx), (true, false));
        click("other-tabs", cx);
        assert_eq!(tab_row(cx), (false, true));
        click("project-notes", cx);
        click("other-tabs", cx);
        assert_eq!(tab_row(cx), (true, false));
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
        let (tip, _, _) = says("other-tabs", cx);
        assert!(tip.is_none(), "{tip:?}");
    }

    /// A branch too long for the end of its project's row is cut there, or left out beside a long
    /// name; the tooltip has all of it then, though the row's buttons stand in its place.
    #[gpui::test]
    fn a_long_branch_is_in_the_tooltip(cx: &mut TestAppContext) {
        use crate::workspace::projects::tests::{plain, real_repository};
        use crate::workspace::pulse::tests::tip_at;
        let long = "feat/season-cards-for-every-theatre";
        let of = |name: &str, branch: &str, cx: &mut TestAppContext| {
            let root = tempfile::tempdir().unwrap();
            let [folder] = &folders(&root, ["season"]);
            real_repository(folder, true, cx);
            plain(folder, &["checkout", "-qB", branch]);
            let entries = json!([{"id": "season", "name": name, "rootCwd": folder,
                "grid": {"rows": 1, "cols": 1}}]);
            let loose = root.path().to_string_lossy().into_owned();
            let (view, cx) = window(entries, vec![tab(1, "1", &loose, None)], cx);
            cx.update(|window, _| window.record_painted_text(true));
            draw(cx);
            let lines = cx.update(|window, _| {
                window.painted_text().iter().map(|line| line.text.to_string()).collect::<Vec<_>>()
            });
            let row = row_of("project-season", cx).unwrap();
            let tip = tip_at(&view, gpui::point(row.left() + px(90.0), row.center().y), cx);
            let tip = tip.unwrap().replace(&shown_folder(folder), "~");
            (lines.iter().any(|line| line.starts_with(&branch[..4])), tip)
        };
        assert_eq!(of("Season", "main", cx), (true, "~".into()));
        assert_eq!(of("Season", long, cx), (true, format!("~\n{long}")));
        // The buttons cut the name as well.
        let name = "The season's cards, all";
        assert_eq!(of(name, long, cx), (false, format!("{name}\n~\n{long}")));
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
