//! The branch list under the branch's name: one field over the branches, built as the prompt list
//! ([`crate::prompt_list`]) is. The local ones come first, the one last committed to at the top,
//! then those of a remote nobody has here yet. A name no branch has makes a new one.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, Entity, EventEmitter, Focusable, KeyBinding, KeyDownEvent,
    MouseButton, MouseDownEvent, Pixels, Point, ScrollHandle, Subscription, Window, div,
    prelude::*, px,
};
use trunkr_core::chrome::tokens;
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::git_names::validate_branch_name;
use trunkr_core::home::age;
use trunkr_core::picker::label_from_cwd;
use trunkr_core::sftp::visible_name;
use trunkr_git::branches::{Branch, Branches};
use trunkr_ui::{
    FocusNext, FocusPrev, MenuFamily, MenuItem, OverlayHost, PickerRow, TextFieldEvent, TextInput,
    chrome, hsla, open_menu, rpx, shadow,
};

use crate::icons::{self, icon};
use crate::picker::{
    Dismiss, PageDown, PageUp, SelectDown, SelectUp, field_box, heading, list_box,
};

use crate::list_keys::{asks_for_menu, off_row};
use crate::workspace::onboarding::probe;

const CONTEXT: &str = "GitBranches";
/// PageUp/PageDown step, as the picker's.
const PAGE: isize = 8;
/// The most branches that are listed: whoever looks for another one types.
const MOST: usize = 100;
const WIDTH: f32 = 320.0;

/// The list's keys, the picker's.
pub(super) fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    vec![
        KeyBinding::new("up", SelectUp, c),
        KeyBinding::new("down", SelectDown, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("escape", Dismiss, c),
    ]
}

/// What came of the list.
#[derive(Clone, Debug)]
pub(super) enum Pick {
    /// Esc, or a press outside, there.
    Nothing(Option<Point<Pixels>>),
    /// Tab, `back` with Shift: on from the branch's name, as if the list had not been open.
    Tab {
        back: bool,
    },
    Branch(Box<Branch>),
    New(String),
    /// Delete this local branch.
    Delete(String),
}

/// One line of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Line {
    /// A branch, by its place among them.
    Branch(usize),
    New(String),
}

pub(super) struct BranchList {
    input: Entity<TextInput>,
    /// The local ones, then the others.
    all: Vec<Branch>,
    /// The full name of the one checked out.
    here: Option<String>,
    lines: Vec<Line>,
    /// Why what is typed makes no new branch, where another branch stands in its way.
    clash: Option<String>,
    /// More match than are listed.
    more: usize,
    selected: Option<usize>,
    /// Where that row was drawn.
    selected_at: Rc<Cell<Bounds<Pixels>>>,
    scroll: ScrollHandle,
    _events: Subscription,
}

impl EventEmitter<Pick> for BranchList {}

/// The local branches, then the remote ones without a local branch of their name, both as git lists
/// them: the newest commit first.
fn in_order(branches: Vec<Branch>) -> Vec<Branch> {
    let (mut local, mut remote): (Vec<Branch>, Vec<Branch>) =
        branches.into_iter().partition(|branch| branch.remote.is_none());
    remote.retain(|far| !local.iter().any(|near| near.name == far.name));
    local.append(&mut remote);
    local
}

/// The local branch that stands in the way of a new one `name`: git keeps a branch as a file, so
/// none can be called as the folder of another, or the other way round.
fn clash<'a>(all: &'a [Branch], name: &str) -> Option<&'a str> {
    let under = |name: &str, folder: &str| {
        name.strip_prefix(folder).is_some_and(|rest| !folder.is_empty() && rest.starts_with('/'))
    };
    let mut local = all.iter().filter(|branch| branch.remote.is_none()).map(|b| b.name.as_str());
    local.find(|other| under(other, name) || under(name, other))
}

/// The lines for what is typed, and how many more match: each word is in the name, or in the
/// remote's. A new branch is offered where the text is a name nobody has here.
fn lines(all: &[Branch], typed: &str) -> (Vec<Line>, usize) {
    let words: Vec<String> = typed.split_whitespace().map(str::to_lowercase).collect();
    let fits = |branch: &Branch| {
        let name = format!("{} {}", branch.name, branch.remote.as_deref().unwrap_or_default());
        let name = name.to_lowercase();
        words.iter().all(|word| name.contains(word))
    };
    let found = all.iter().enumerate().filter(|(_, branch)| fits(branch)).map(|(at, _)| at);
    let mut found: Vec<usize> = found.collect();
    let name = typed.trim();
    // The one that is typed in full comes first among its own.
    found.sort_by_key(|&at| (all[at].remote.is_some(), all[at].name != name));
    let more = found.len().saturating_sub(MOST);
    found.truncate(MOST);
    let mut found: Vec<Line> = found.into_iter().map(Line::Branch).collect();
    let taken = all.iter().any(|branch| branch.name == name);
    let free = !taken && clash(all, name).is_none();
    if !name.is_empty() && free && validate_branch_name(name).is_none() {
        found.push(Line::New(name.to_owned()));
    }
    (found, more)
}

impl BranchList {
    /// Opens over `branches` and takes the keyboard.
    pub(super) fn new(branches: Branches, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(false, "", cx);
            input.set_placeholder("Find or create a branch".into(), cx);
            input
        });
        window.focus(&input.focus_handle(cx), cx);
        let events =
            cx.subscribe_in(&input, window, |this, _, event: &TextFieldEvent, _, cx| match event {
                TextFieldEvent::Changed => this.refilter(cx),
                TextFieldEvent::Submit => {
                    if let Some(at) = this.selected {
                        this.choose(at, cx);
                    }
                }
            });
        let mut this = BranchList {
            input,
            all: in_order(branches.all),
            here: branches.here,
            lines: Vec::new(),
            clash: None,
            more: 0,
            selected: None,
            selected_at: Rc::default(),
            scroll: ScrollHandle::new(),
            _events: events,
        };
        this.refilter(cx);
        this
    }

    pub(super) fn has_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        self.input.read(cx).is_focused(window)
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let typed = self.input.read(cx).text();
        (self.lines, self.more) = lines(&self.all, &typed);
        let name = typed.trim();
        self.clash = clash(&self.all, name).map(|other| {
            let (name, other) = (visible_name(name), visible_name(other));
            format!("No new branch \u{201c}{name}\u{201d}: there is a \u{201c}{other}\u{201d}")
        });
        let exact = |line: &Line| matches!(line, Line::Branch(at) if self.all[*at].name == name);
        // The one here is no choice, so Enter right away takes the next.
        let first = self.lines.iter().position(exact);
        let first = first.or_else(|| self.lines.iter().position(|line| !self.is_here(line)));
        self.select(first.or((!self.lines.is_empty()).then_some(0)), cx);
        self.scroll.scroll_to_item(0);
    }

    fn is_here(&self, line: &Line) -> bool {
        matches!(line, Line::Branch(at) if Some(&self.all[*at].full) == self.here.as_ref())
    }

    /// The row of a line: a heading stands over the remote ones.
    fn row_of(&self, line: usize) -> usize {
        let is_remote =
            |line: &Line| matches!(line, Line::Branch(at) if self.all[*at].remote.is_some());
        let heads = self.lines[..=line].iter().any(is_remote);
        line + usize::from(heads)
    }

    fn select(&mut self, at: Option<usize>, cx: &mut Context<Self>) {
        self.selected = at;
        if let Some(at) = at {
            self.scroll.scroll_to_item(self.row_of(at));
        }
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.lines.is_empty() {
            return;
        }
        let last = self.lines.len() as isize - 1;
        let at = self.selected.map_or(0, |at| (at as isize + delta).clamp(0, last));
        self.select(Some(at as usize), cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.step(-1, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.step(1, cx);
    }

    fn page_up(&mut self, _: &PageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.step(-PAGE, cx);
    }

    fn page_down(&mut self, _: &PageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.step(PAGE, cx);
    }

    fn dismiss(&mut self, _: &Dismiss, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(Pick::Nothing(None));
    }

    fn choose(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(line) = self.lines.get(at) else { return };
        let pick = match line {
            line if self.is_here(line) => Pick::Nothing(None),
            Line::Branch(at) => Pick::Branch(Box::new(self.all[*at].clone())),
            Line::New(name) => Pick::New(name.clone()),
        };
        cx.emit(pick);
    }

    /// A right-click on a local branch.
    fn row_menu(
        &mut self,
        branch: &Branch,
        at: impl Into<trunkr_ui::Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if branch.remote.is_some() {
            return;
        }
        let (this, name) = (cx.weak_entity(), branch.name.clone());
        let delete = MenuItem::item("Delete branch", move |_, cx| {
            let _ = this.update(cx, |_, cx| cx.emit(Pick::Delete(name.clone())));
        });
        let delete = delete.icon(icons::TRASH);
        let why_not = match &branch.worktree {
            _ if Some(&branch.full) == self.here.as_ref() => Some("You are on this branch"),
            Some(_) => Some("It is checked out in a worktree"),
            None => None,
        };
        let delete = match why_not {
            Some(why) => delete.disabled().tip(why),
            None => delete,
        };
        open_menu(window, cx, MenuFamily::Floating, at, vec![delete]);
    }

    /// The menu key: the menu of the row the arrows are at.
    fn menu_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let line = self.selected.and_then(|at| self.lines.get(at));
        if asks_for_menu(e)
            && let Some(Line::Branch(at)) = line
        {
            let branch = self.all[*at].clone();
            self.row_menu(&branch, off_row(&self.selected_at), window, cx);
            cx.stop_propagation();
        }
    }

    fn row(&self, at: usize, line: &Line, cx: &mut Context<Self>) -> AnyElement {
        let t = *chrome(cx);
        let mark = |glyph, colour| icon(glyph, 14.0).text_color(hsla(colour)).into_any_element();
        let end = |text: String| {
            let end = div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint));
            end.child(text).into_any_element()
        };
        let id = ("git-branch-row", at);
        let (row, branch) = match line {
            Line::New(name) => {
                let label = format!("New branch \u{201c}{}\u{201d}", visible_name(name));
                (PickerRow::new(id, label).lead(mark(icons::PLUS, t.text_dim)), None)
            }
            Line::Branch(at) => {
                let branch = &self.all[*at];
                let here = self.is_here(line);
                let when = u64::try_from(branch.when).unwrap_or(0) * 1000;
                let said = match (&branch.worktree, &branch.remote) {
                    (Some(folder), _) if !here => {
                        format!("in {}", visible_name(&label_from_cwd(folder)))
                    }
                    (_, Some(remote)) => visible_name(remote),
                    _ => age(when, epoch_now_ms()).unwrap_or_default(),
                };
                let lead = match (&branch.worktree, &branch.remote) {
                    _ if here => mark(icons::CHECK, t.text_dim),
                    (Some(_), _) => mark(icons::FOLDER, t.text_faint),
                    (_, Some(_)) => mark(icons::DOWN, t.text_faint),
                    _ => mark(icons::BRANCH, t.text_faint),
                };
                let row = PickerRow::new(id, visible_name(&branch.name)).lead(lead).end(end(said));
                (row, Some(branch.clone()))
            }
        };
        let selector = match line {
            Line::Branch(at) => format!("git-branch-{}", self.all[*at].full),
            Line::New(_) => "git-branch-new".into(),
        };
        div()
            .debug_selector(move || selector)
            .relative()
            .children((self.selected == Some(at)).then(|| probe(&self.selected_at)))
            .cursor_pointer()
            .rounded(rpx(tokens::RADIUS_XS))
            .hover(|s| s.bg(hsla(t.hover_on(t.bg_elev))))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, _, cx| this.choose(at, cx)),
            )
            .when_some(branch, |d, branch| {
                d.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                        this.row_menu(&branch, e.position, window, cx)
                    }),
                )
            })
            .child(row.selected(self.selected == Some(at)))
            .into_any_element()
    }

    fn list(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = *chrome(cx);
        let note = |text: String| {
            div()
                .px(px(tokens::SPACE_SM))
                .py(px(tokens::SPACE_XS))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
                .child(text)
                .into_any_element()
        };
        if self.lines.is_empty() && self.clash.is_none() {
            let typed = self.input.read(cx).text();
            // Why it is no name for a new one either.
            let why = validate_branch_name(typed.trim()).filter(|_| !typed.trim().is_empty());
            return vec![note(why.unwrap_or("No branches yet").to_owned())];
        }
        let mut rows = Vec::new();
        let mut far = false;
        for (at, line) in self.lines.iter().enumerate() {
            let is_far = matches!(line, Line::Branch(at) if self.all[*at].remote.is_some());
            if is_far && !far {
                rows.push(heading("Remote", rows.is_empty(), t.text_faint).into_any_element());
                far = true;
            }
            let row = self.row(at, line, cx);
            // Not one of the remote's.
            let apart = far && !is_far;
            rows.push(if apart { div().pt(px(12.0)).child(row).into_any_element() } else { row });
        }
        if self.more > 0 {
            rows.push(note(format!("{} more. Type to find them", self.more)));
        }
        if let Some(clash) = self.clash.clone() {
            let clash = div().debug_selector(|| "git-branch-clash".into()).child(note(clash));
            rows.push(clash.into_any_element());
        }
        rows
    }
}

impl Render for BranchList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let focused = self.has_focus(window, cx);
        let list = self.list(cx);
        div()
            .id("git-branches")
            .debug_selector(|| "git-branches".into())
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::page_up))
            .on_action(cx.listener(Self::page_down))
            .on_action(cx.listener(Self::dismiss))
            .on_key_down(cx.listener(Self::menu_key))
            .on_action(cx.listener(|_, _: &FocusNext, _, cx| cx.emit(Pick::Tab { back: false })))
            .on_action(cx.listener(|_, _: &FocusPrev, _, cx| cx.emit(Pick::Tab { back: true })))
            .on_mouse_down_out(cx.listener(|_, e: &MouseDownEvent, window, cx| {
                // The press may be on a row's menu, which lies over the list.
                let host = OverlayHost::for_window(window, cx);
                if !host.is_some_and(|host| host.read(cx).menu_open()) {
                    cx.emit(Pick::Nothing(Some(e.position)));
                }
            }))
            // Nothing under it gets the mouse.
            .occlude()
            .flex()
            .flex_col()
            .w(px(WIDTH))
            .p(px(tokens::SPACE_SM))
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(t.border))
            .rounded(rpx(tokens::RADIUS_MD))
            .shadow(vec![shadow(tokens::SHADOW_POPOVER)])
            .child(field_box(&self.input, focused, &t))
            .child(list_box("git-branch-rows", &self.scroll, list))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn branch(full: &str, remote: Option<&str>) -> Branch {
        let start = match remote {
            Some(remote) => format!("refs/remotes/{remote}/"),
            None => "refs/heads/".into(),
        };
        Branch {
            full: full.into(),
            name: full.strip_prefix(&start).unwrap().into(),
            remote: remote.map(str::to_owned),
            id: String::new(),
            upstream: None,
            upstream_remote: None,
            push: None,
            push_remote: None,
            worktree: None,
            when: 0,
        }
    }

    #[test]
    fn the_local_ones_come_first_and_a_remote_one_only_without_them() {
        let all = in_order(vec![
            branch("refs/remotes/origin/far", Some("origin")),
            branch("refs/heads/new", None),
            branch("refs/remotes/origin/new", Some("origin")),
            branch("refs/heads/main", None),
        ]);
        let names: Vec<&str> = all.iter().map(|branch| branch.full.as_str()).collect();
        assert_eq!(names, ["refs/heads/new", "refs/heads/main", "refs/remotes/origin/far"]);
    }

    #[test]
    fn a_name_nobody_has_makes_a_new_branch() {
        let all = [
            branch("refs/heads/feat/login", None),
            branch("refs/remotes/origin/feat/logout", Some("origin")),
        ];
        let shown = |typed: &str| lines(&all, typed).0;
        let new = |name: &str| Line::New(name.into());
        assert_eq!(shown(""), [Line::Branch(0), Line::Branch(1)]);
        assert_eq!(shown("LOG"), [Line::Branch(0), Line::Branch(1), new("LOG")]);
        assert_eq!(shown("feat/login"), [Line::Branch(0)]);
        assert_eq!(shown(" fix/a "), [new("fix/a")]);
        // Two words find, but make no name.
        assert_eq!(shown("origin feat"), [Line::Branch(1)]);
        assert_eq!(shown("a..b"), []);
        // Enter takes the one typed in full, not a newer one with more to its name.
        let both = [branch("refs/heads/main-2", None), branch("refs/heads/main", None)];
        assert_eq!(lines(&both, "main").0, [Line::Branch(1), Line::Branch(0)]);
        // git makes none beside one that is, or has, its folder.
        assert_eq!(shown("feat"), [Line::Branch(0), Line::Branch(1)]);
        assert_eq!(clash(&all, "feat"), Some("feat/login"));
        assert_eq!(
            (shown("feat/login/x"), clash(&all, "feat/login/x")),
            (vec![], Some("feat/login"))
        );
        assert_eq!(
            (clash(&all, "fea"), clash(&all, "feat/log"), clash(&all, "")),
            (None, None, None)
        );
        // One of a remote is followed, not made anew.
        assert_eq!(shown("feat/logout"), [Line::Branch(1)]);
    }

    #[test]
    fn a_long_list_is_cut_and_says_so() {
        let all: Vec<Branch> =
            (0..150).map(|n| branch(&format!("refs/heads/b{n}"), None)).collect();
        let (shown, more) = lines(&all, "");
        assert_eq!((shown.len(), more), (MOST, 50));
    }
}
