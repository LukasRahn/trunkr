//! The keyboard in the sidebar's list (Ctrl+Shift+B): the arrows go from row to row, Enter does
//! what a click does, F2 renames, the menu key opens the row's menu and Esc leads back. Each row
//! says what it is as it is drawn ([`Workspace::keyed`]); the keys go by where the rows then stand.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{FocusHandle, KeyDownEvent, MouseUpEvent, point};
use trunkr_ui::{RowKey, open_menu, row_ring};

use super::projects::RowMenu;
use super::*;
use crate::workspace::projects::JustStart;
use crate::workspace::{GoToProjects, onboarding};

/// What a row stands for.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum RowIs {
    /// A project or a checkout.
    Place(RowMenu),
    Pane(PaneId),
    /// A tab of no project, by its first pane.
    Tab(PaneId),
    /// What heads the tabs of no project.
    Others,
    /// A closed saved tab.
    Saved(String),
    /// What git is making.
    Pending(u64),
    /// The hidden projects' heading.
    Hidden,
    /// "3 more" of a project.
    More(String),
    /// "Just start", where no tab is loose.
    Begin,
    /// A closed draft, by its folder.
    Draft(String),
    /// "Make it a project" under the tab with that first pane.
    Offer(PaneId),
}

/// A row as it was drawn last.
#[derive(Clone)]
struct Listed {
    is: RowIs,
    /// It has something under it, and whether that is folded.
    folds: Option<bool>,
    /// How far in it its icon is.
    left: f32,
    at: Rc<Cell<Bounds<Pixels>>>,
}

pub(super) struct Keys {
    pub(super) focus: FocusHandle,
    /// The list has the keyboard.
    on: bool,
    /// The row the keys are at, and which it was from the top: where they go on once it is gone.
    mark: Option<(RowIs, usize)>,
    /// The rows, in the order they were made, which is not that on screen.
    rows: RefCell<Vec<Listed>>,
}

impl Keys {
    pub(super) fn new(cx: &App) -> Self {
        Self { focus: cx.focus_handle(), on: false, mark: None, rows: RefCell::default() }
    }

    /// The list is made anew.
    pub(super) fn begin(&self) {
        self.rows.borrow_mut().clear();
    }

    /// The rows from top to bottom. What is made and not drawn (in a folded project) has no place.
    fn rows(&self) -> Vec<Listed> {
        let mut rows = self.rows.borrow().clone();
        rows.retain(|row| !row.at.get().is_empty());
        rows.sort_by_key(|row| row.at.get().top());
        rows
    }

    pub(super) fn top_of(&self, is: &RowIs) -> Option<Pixels> {
        self.place_of(is).map(|at| at.top())
    }

    /// Where the row was drawn last.
    pub(super) fn place_of(&self, is: &RowIs) -> Option<Bounds<Pixels>> {
        self.place_where(|row| row == is)
    }

    pub(super) fn place_where(&self, is: impl Fn(&RowIs) -> bool) -> Option<Bounds<Pixels>> {
        self.rows().into_iter().find(|row| is(&row.is)).map(|row| row.at.get())
    }
}

impl Workspace {
    /// Into every row of the list: where it is, and the ring while the keys are at it.
    pub(super) fn keyed(
        &self,
        is: RowIs,
        folds: Option<bool>,
        inset: Inset,
        rail: &Rail,
    ) -> Vec<AnyElement> {
        let keys = &self.sidebar.keys;
        if !rail.keys {
            return Vec::new();
        }
        let here = keys.on && keys.mark.as_ref().is_some_and(|(mark, _)| *mark == is);
        let at = Rc::<Cell<Bounds<Pixels>>>::default();
        let probe = onboarding::probe(&at).into_any_element();
        keys.rows.borrow_mut().push(Listed { is, folds, left: rail.step(inset.left), at });
        let ring = || {
            let ring = row_ring(tokens::RADIUS_SM, &rail.t);
            ring.debug_selector(|| "row-keys".into()).into_any_element()
        };
        [probe].into_iter().chain(here.then(ring)).collect()
    }

    pub(super) fn with_list_keys(&self, list: Div, cx: &mut Context<Self>) -> Div {
        list.track_focus(&self.sidebar.keys.focus)
            .on_key_down(cx.listener(Self::list_key))
            .capture_any_mouse_down(cx.listener(Self::pressed_in_list))
            .capture_any_mouse_up(cx.listener(Self::let_go_in_list))
    }

    /// A click can move the rows: the second press of a double click then lies on what the user did
    /// not point at, and does nothing. On a place's row its buttons and its chips changed places.
    fn pressed_in_list(&mut self, e: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.sidebar.by_hand.set(true);
        if e.button != MouseButton::Left {
            return;
        }
        let mut rows = self.sidebar.keys.rows().into_iter();
        let row = rows.find(|row| row.at.get().contains(&e.position));
        let active = self.spot_now();
        if e.click_count < 2 {
            let pressed = |row: Listed| Pressed { top: row.at.get().top(), row: row.is, active };
            self.sidebar.pressed = row.map(pressed);
            return;
        }
        let same = match (&self.sidebar.pressed, &row) {
            (Some(first), Some(row)) => {
                let stays = matches!(row.is, RowIs::Pane(_) | RowIs::Tab(_));
                first.row == row.is && (stays || first.active == active)
            }
            (None, None) => true,
            _ => false,
        };
        if !same {
            cx.stop_propagation();
        }
    }

    /// After a click no look comes up until the pointer moves: it would lie over what the click
    /// opened. And where that is something else, the row stays under the pointer.
    fn let_go_in_list(&mut self, e: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if e.button != MouseButton::Left {
            return;
        }
        trunkr_ui::rest_pointer(window, cx);
        let this = cx.entity();
        // By then the click is done.
        cx.defer(move |cx| {
            this.update(cx, |this, _| {
                let now = this.spot_now();
                let went = this.sidebar.pressed.as_ref().filter(|first| first.active != now);
                this.sidebar.holds.set(went.map(|first| (first.row.clone(), first.top)));
            });
        });
    }

    /// The list's ring comes and goes with the keyboard.
    pub(in crate::workspace) fn watch_list_keys(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = self.sidebar.keys.focus.clone();
        cx.on_focus(&focus, window, |this, _, cx| {
            this.sidebar.keys.on = true;
            this.mark_active_row();
            cx.notify();
        })
        .detach();
        cx.on_blur(&focus, window, |this, _, cx| {
            this.sidebar.keys.on = false;
            cx.notify();
        })
        .detach();
    }

    /// The keys begin at the row of what the user is in, unless they were left at one that is there
    /// (a dialog it opened is closed).
    fn mark_active_row(&mut self) {
        let keys = &self.sidebar.keys;
        let rows = keys.rows();
        if keys.mark.as_ref().is_some_and(|(mark, _)| rows.iter().any(|row| row.is == *mark)) {
            return;
        }
        let active = self.sidebar.active_row.get();
        let at = rows.iter().position(|row| !active.is_empty() && row.at.get() == active);
        let at = at.unwrap_or(0);
        self.sidebar.keys.mark = rows.get(at).map(|row| (row.is.clone(), at));
    }

    /// Ctrl+Shift+B: the keyboard into the list, which shows for it; in it, back again.
    pub(in crate::workspace) fn go_to_projects(
        &mut self,
        _: &GoToProjects,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sidebar.keys.focus.is_focused(window) {
            return self.keys_home(window, cx);
        }
        self.leave_overview(window, cx);
        self.sidebar.visible = true;
        self.sidebar.keys.mark = None;
        window.focus(&self.sidebar.keys.focus, cx);
        cx.notify();
    }

    /// Whether the list has the keyboard: a name typed over one of its rows gives it back there.
    pub(in crate::workspace) fn list_has_keys(&self, window: &Window) -> Option<FocusHandle> {
        let focus = &self.sidebar.keys.focus;
        focus.is_focused(window).then(|| focus.clone())
    }

    fn list_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = RowKey::of(&e.keystroke) else { return };
        if !self.sidebar.keys.focus.is_focused(window) {
            return;
        }
        cx.stop_propagation();
        self.sidebar.by_hand.set(true);
        if key == RowKey::Leave {
            return self.keys_home(window, cx);
        }
        let rows = self.sidebar.keys.rows();
        let Some(last) = rows.len().checked_sub(1) else { return };
        let mark = self.sidebar.keys.mark.as_ref();
        let at = mark.map(|(is, at)| {
            rows.iter().position(|row| row.is == *is).unwrap_or_else(|| (*at).min(last))
        });
        let page = f32::from(self.sidebar.scroll.bounds().size.height) / tokens::SIDE_ROW_H;
        if let Some(to) = key.to(at, rows.len(), page as usize) {
            return self.mark_row(&rows, to, cx);
        }
        let Some(at) = at else { return };
        let row = rows[at].clone();
        match (key, row.folds) {
            (RowKey::In, Some(true)) | (RowKey::Out, Some(false)) => self.fold_row(&row.is, cx),
            (RowKey::In, Some(false)) => self.mark_row(&rows, (at + 1).min(last), cx),
            (RowKey::Out, _) => {
                let begins = |row: &Listed| row.at.get().left() + px(row.left);
                let outer = rows[..at].iter().rposition(|above| begins(above) < begins(&row));
                if let Some(outer) = outer {
                    self.mark_row(&rows, outer, cx);
                }
            }
            (RowKey::Open, _) => {
                // The row goes with it: on from the one above, at what comes in its place.
                if matches!(row.is, RowIs::More(_)) && at > 0 {
                    self.mark_row(&rows, at - 1, cx);
                }
                self.open_row(&row.is, window, cx);
            }
            (RowKey::Rename, _) => self.rename_row(&row.is, window, cx),
            (RowKey::Menu, _) => {
                let at = row.at.get();
                let from = point(at.left() + px(row.left), at.top());
                let at = Bounds::from_corners(from, at.bottom_right());
                self.open_menu_of(&row.is, at, window, cx);
            }
            _ => {}
        }
    }

    fn mark_row(&mut self, rows: &[Listed], to: usize, cx: &mut Context<Self>) {
        let row = &rows[to];
        self.sidebar.keys.mark = Some((row.is.clone(), to));
        self.sidebar.bring_into_view(row.at.get());
        cx.notify();
    }

    pub(super) fn fold_row(&mut self, row: &RowIs, cx: &mut Context<Self>) {
        match row {
            RowIs::Place(RowMenu::Project(id)) => self.fold_project(id, cx),
            RowIs::Place(RowMenu::Checkout(_, folder)) => self.fold_checkout(folder, cx),
            RowIs::Tab(first) => self.fold_tab(*first, cx),
            RowIs::Others => self.fold_other_tabs(cx),
            RowIs::Hidden => {
                self.sidebar.hidden_open = !self.sidebar.hidden_open;
                if self.sidebar.hidden_open {
                    self.show_hidden();
                }
                cx.notify();
            }
            _ => {}
        }
    }

    /// The heading of the hidden projects is the last row: the list goes up until what is under it now
    /// is seen, or the heading is at the top.
    fn show_hidden(&self) {
        let rows = self.sidebar.keys.rows.borrow();
        let Some(heading) = rows.iter().find(|row| row.is == RowIs::Hidden) else { return };
        let (heading, scroll) = (heading.at.get(), &self.sidebar.scroll);
        let hidden = self.projects.built.iter().filter(|project| project.hidden).count();
        let under = hidden as f32 * (BETWEEN + HEAD_H + 2.0 * (BOX_PAD + 1.0)) + FADE_OUT;
        let unseen = heading.bottom() + px(under) - scroll.bounds().bottom();
        let up = unseen.min(heading.top() - scroll.bounds().top() - px(FADE_OUT));
        if up > px(0.0) {
            scroll.set_offset(point(scroll.offset().x, scroll.offset().y - up));
        }
    }

    /// The panes of the tab that holds `pane` listed under its row or not.
    pub(super) fn fold_tab(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index_of_pane(pane) else { return };
        let here = index == self.tabs.active_index() && self.in_other_tabs();
        if let Some(key) = self.tabs.tab_key(index) {
            self.sidebar.tabs.turn(key, here);
        }
        cx.notify();
    }

    /// As a click on it.
    fn open_row(&mut self, row: &RowIs, window: &mut Window, cx: &mut Context<Self>) {
        match row {
            RowIs::Place(menu) => self.open_place(menu, window, cx),
            RowIs::Pane(id) => self.pick_pane_row(*id, false, window, cx),
            RowIs::Tab(first) => self.show_tab_of(*first, window, cx),
            RowIs::Saved(id) => self.open_or_focus(id, window, cx),
            RowIs::Pending(key) => {
                let mut all = self.projects.pending.iter();
                if all.any(|p| p.key == *key && p.failed.is_some()) {
                    self.retry_pending(*key, window, cx);
                }
            }
            RowIs::Hidden | RowIs::Others => self.fold_row(row, cx),
            RowIs::More(project) => {
                self.projects.all_shown.insert(project.clone());
                cx.notify();
            }
            RowIs::Begin => self.just_start(&JustStart::default(), window, cx),
            RowIs::Draft(folder) => self.go_on_with(folder, window, cx),
            RowIs::Offer(first) => self.ask_to_make(*first, window, cx),
        }
    }

    /// A click on the row of a project or a checkout chooses that. A folded project stands for all of
    /// its worktrees: the one used last comes up, or the project unfolds where none has anything open
    /// or the user is in it already.
    pub(super) fn open_place(
        &mut self,
        menu: &RowMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (RowMenu::Project(id) | RowMenu::Checkout(id, _)) = menu;
        let Some(at) = self.projects.built.iter().position(|p| p.id == *id) else { return };
        let project = &self.projects.built[at];
        let spot = match menu {
            RowMenu::Project(_) => {
                if project.checkouts.len() > 1 && self.projects.kept.is_folded(project) {
                    let in_it = |spot: Option<(usize, usize)>| spot.is_some_and(|s| s.0 == at);
                    let here = self.page.is_none() && in_it(self.chosen_spot());
                    let open = (0..self.tabs.count()).any(|index| in_it(self.spot_of_tab(index)));
                    return match open && !here {
                        true => self.go_to_project(id, window, cx),
                        false => self.fold_project(id, cx),
                    };
                }
                Some(0)
            }
            RowMenu::Checkout(_, folder) => {
                project.checkouts.iter().position(|c| c.folder == *folder)
            }
        };
        if let Some(place) = spot.and_then(|c| self.place_at((at, c))) {
            self.choose(place, window, cx);
        }
    }

    fn rename_row(&mut self, row: &RowIs, window: &mut Window, cx: &mut Context<Self>) {
        match row {
            RowIs::Place(RowMenu::Project(id)) => self.ask_rename_project(id, window, cx),
            RowIs::Saved(id) => self.ask_rename_saved(id, window, cx),
            RowIs::Place(RowMenu::Checkout(_, folder)) => {
                self.ask_rename_checkout(folder, window, cx)
            }
            RowIs::Pane(id) => self.rename_in_row(*id, window, cx),
            RowIs::Tab(first) => self.begin_rename_tab(*first, window, cx),
            RowIs::Offer(first) => self.ask_to_make(*first, window, cx),
            RowIs::Pending(_)
            | RowIs::Hidden
            | RowIs::Others
            | RowIs::More(_)
            | RowIs::Begin
            | RowIs::Draft(_) => {}
        }
    }

    /// As a right-click on it, hanging off its row.
    fn open_menu_of(
        &mut self,
        row: &RowIs,
        at: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = match row {
            RowIs::Place(menu) => self.place_menu(menu, cx),
            RowIs::Saved(id) => self.saved_menu(id, cx),
            RowIs::Pending(key) => self.pending_menu(*key, cx),
            RowIs::Pane(id) => self.row_menu_items(*id, at.bottom_left(), cx),
            RowIs::Tab(first) => self.tab_menu(*first, cx),
            RowIs::Draft(folder) => self.draft_menu(folder, cx),
            RowIs::Offer(first) => self.offer_menu(*first, cx),
            RowIs::Hidden | RowIs::Others | RowIs::More(_) | RowIs::Begin => return,
        };
        open_menu(window, cx, MenuFamily::Context, at, items);
    }
}
