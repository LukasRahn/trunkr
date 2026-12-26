//! "Browse…" for a folder on a server: the folders of one folder there, a click further each time.

use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, ClickEvent, Context, FocusHandle, KeyBinding, ScrollStrategy, SharedString,
    Task, UniformListScrollHandle, Window, actions, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::sftp::{Kind, LinkTo, visible_name};
use trunkr_sftp::fs::{Fs, MAX_LIST_ENTRIES, RemoteFs};
use trunkr_ui::{
    Button, ButtonVariant, CardHandle, CardOptions, Checkbox, Size, UniformScroll, chrome,
    cut_text, hsla, open_card,
};

use crate::icons::{self, icon};
use crate::servers;

actions!(server_folders, [Previous, Next, Open, Up]);

const CONTEXT: &str = "ServerFolders";
const WIDTH: f32 = 520.0;
/// How many rows the list has room for.
const ROOM: f32 = 12.0;
/// How many folders are asked whether they are repositories, and how many of them at a time.
const ASKED: usize = 200;
const AT_ONCE: usize = 8;

pub(in crate::workspace) fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    vec![
        KeyBinding::new("up", Previous, c),
        KeyBinding::new("down", Next, c),
        KeyBinding::new("enter", Open, c),
        KeyBinding::new("right", Open, c),
        KeyBinding::new("left", Up, c),
        KeyBinding::new("backspace", Up, c),
    ]
}

type Choose = Rc<dyn Fn(String, &mut Window, &mut App)>;

struct Folders {
    profile: String,
    fs: Option<Arc<RemoteFs>>,
    /// The folder that shows; empty until the first one is known.
    path: String,
    names: Vec<String>,
    repos: HashSet<String>,
    /// There are more than a listing has.
    too_many: bool,
    problem: Option<String>,
    loading: bool,
    hidden: bool,
    /// The marked one of the rows, the way up among them.
    marked: usize,
    seq: u64,
    work: Option<Task<()>>,
    list: UniformListScrollHandle,
    focus: FocusHandle,
    choose: Choose,
    card: Option<CardHandle>,
}

/// Lists the folders on server `id`, `from` or else the home folder first. `choose` gets the path of
/// the one the user takes.
pub(super) fn open(
    id: &str,
    from: Option<String>,
    window: &mut Window,
    cx: &mut App,
    choose: impl Fn(String, &mut Window, &mut App) + 'static,
) {
    let name = servers::name(id, cx).unwrap_or_default();
    let view = cx.new(|cx| Folders {
        profile: id.to_owned(),
        fs: None,
        path: String::new(),
        names: Vec::new(),
        repos: HashSet::new(),
        too_many: false,
        problem: None,
        loading: true,
        hidden: false,
        marked: 0,
        seq: 0,
        work: None,
        list: UniformListScrollHandle::new(),
        focus: cx.focus_handle(),
        choose: Rc::new(choose),
        card: None,
    });
    let opts = CardOptions {
        title: format!("Folders on {name}").into(),
        content: view.clone().into(),
        focus: view.read(cx).focus.clone(),
        width: WIDTH,
        form: false,
        can_dismiss: None,
        close_button: false,
    };
    let card = open_card(window, cx, opts, |_, _| {});
    view.update(cx, |view, cx| {
        view.card = card;
        view.start(from, cx);
    });
}

/// The folders among what `dir` holds, by name.
fn folders_in(fs: &RemoteFs, dir: &str) -> Result<(String, Vec<String>, bool), String> {
    let listing = fs.list(dir, MAX_LIST_ENTRIES).map_err(|e| match e.kind {
        trunkr_sftp::ErrorKind::Permission => "Not allowed to open it".to_owned(),
        _ => visible_name(e.message.lines().next().unwrap_or_default()),
    })?;
    let is_folder = |entry: &trunkr_core::sftp::Entry| {
        entry.kind == Kind::Dir || entry.link_to == Some(LinkTo::Dir)
    };
    let folders = listing.entries.into_iter().filter(is_folder).map(|entry| entry.name);
    let mut names: Vec<String> = folders.collect();
    names.sort_by_cached_key(|name| (name.to_lowercase(), name.clone()));
    Ok((listing.path, names, listing.truncated))
}

impl Folders {
    fn start(&mut self, from: Option<String>, cx: &mut Context<Self>) {
        let files = servers::files(&self.profile, cx);
        self.work = Some(cx.spawn(async move |this, cx| {
            let files = files.recv().await.unwrap_or_else(|_| Err("Not connected".into()));
            let fs = match files {
                Ok(fs) => fs,
                Err(why) => {
                    let _ = this.update(cx, |this, cx| {
                        (this.loading, this.problem) = (false, Some(visible_name(&why)));
                        cx.notify();
                    });
                    return;
                }
            };
            let asks = fs.clone();
            let home = cx.background_spawn(async move { asks.home() });
            let start = match from {
                Some(from) => from,
                None => home.await.unwrap_or_else(|_| "/".into()),
            };
            let _ = this.update(cx, |this, cx| {
                this.fs = Some(fs);
                this.go(start, None, cx);
            });
        }));
    }

    /// Shows folder `path`, the row of `mark` marked where it has one.
    fn go(&mut self, path: String, mark: Option<String>, cx: &mut Context<Self>) {
        let Some(fs) = self.fs.clone() else { return };
        self.seq += 1;
        let seq = self.seq;
        self.loading = true;
        cx.notify();
        self.work = Some(cx.spawn(async move |this, cx| {
            let asks = fs.clone();
            let listed = cx.background_spawn(async move { folders_in(&asks, &path) }).await;
            let ours = this.update(cx, |this, cx| {
                if this.seq != seq {
                    return None;
                }
                this.loading = false;
                cx.notify();
                match listed {
                    // The folder that showed stays, and what is wrong is said under it.
                    Err(why) => {
                        this.problem = Some(why);
                        None
                    }
                    Ok((path, names, too_many)) => {
                        (this.path, this.names, this.too_many) = (path, names, too_many);
                        this.repos.clear();
                        this.problem = None;
                        let shown: Vec<String> = this.shown().into_iter().cloned().collect();
                        let at = mark.and_then(|mark| shown.iter().position(|n| *n == mark));
                        let up = usize::from(this.has_up());
                        this.marked = at.map_or(0, |at| at + up);
                        this.list.scroll_to_item(this.marked, ScrollStrategy::Center);
                        Some((this.path.clone(), shown))
                    }
                }
            });
            if let Ok(Some((path, names))) = ours {
                find_repos(this, fs, path, names, cx).await;
            }
        }));
    }

    fn has_up(&self) -> bool {
        !self.path.is_empty() && self.path != "/"
    }

    fn shown(&self) -> Vec<&String> {
        self.names.iter().filter(|name| self.hidden || !name.starts_with('.')).collect()
    }

    fn count(&self) -> usize {
        self.shown().len() + usize::from(self.has_up())
    }

    /// Goes to what row `at` stands for.
    fn open_row(&mut self, at: usize, cx: &mut Context<Self>) {
        let up = usize::from(self.has_up());
        if at < up {
            return self.up(cx);
        }
        let name = self.shown().get(at - up).map(|name| (*name).clone());
        if let Some((name, fs)) = name.zip(self.fs.clone()) {
            self.go(fs.join(&self.path, &name), None, cx);
        }
    }

    fn up(&mut self, cx: &mut Context<Self>) {
        let Some(fs) = self.fs.clone().filter(|_| self.has_up()) else { return };
        let left = fs.basename(&self.path);
        self.go(fs.parent(&self.path), Some(left), cx);
    }

    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let last = self.count().saturating_sub(1);
        self.marked =
            if down { (self.marked + 1).min(last) } else { self.marked.saturating_sub(1) };
        self.list.scroll_to_item(self.marked, ScrollStrategy::Top);
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(card) = self.card.take() {
            card.close(window, cx);
        }
    }

    fn take(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.path.is_empty() {
            return;
        }
        let (choose, path) = (self.choose.clone(), self.path.clone());
        self.close(window, cx);
        // Not within this view's own update: the dialog under it gets the focus.
        window.defer(cx, move |window, cx| choose(path, window, cx));
    }

    fn row(&self, at: usize, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let up = usize::from(self.has_up());
        let name = at.checked_sub(up).and_then(|at| self.shown().get(at).map(|n| (*n).clone()));
        let repo = name.as_ref().is_some_and(|name| self.repos.contains(name));
        let glyph = if name.is_some() { icons::FOLDER } else { icons::UP };
        let says = name.map_or_else(|| "Up one folder".to_owned(), |name| visible_name(&name));
        let hover = t.hover_on(t.bg_elev);
        let marked = self.marked == at;
        div()
            .id(("server-folder", at))
            .debug_selector(move || format!("server-folder-{at}"))
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .w_full()
            .h(px(tokens::ROW_H))
            .px(px(tokens::SPACE_SM))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .text_size(px(tokens::UI_FONT_SM))
            .cursor_pointer()
            .when(marked, |d| d.bg(hsla(t.bg_active)))
            .when(!marked, |d| d.hover(move |s| s.bg(hsla(hover))))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open_row(at, cx)))
            .child(icon(glyph, tokens::ICON).text_color(hsla(t.text_faint)))
            .child(cut_text(("server-folder-name", at), says).flex_1())
            .when(repo, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(tokens::UI_FONT_XS))
                        .text_color(hsla(t.text_faint))
                        .child("git"),
                )
            })
            .into_any_element()
    }

    /// What stands under the list: why there is nothing, or that not all of it is there.
    fn note(&self) -> SharedString {
        match &self.problem {
            Some(why) => why.clone().into(),
            None if self.loading && self.path.is_empty() => "Connecting\u{2026}".into(),
            None if self.too_many => "Too many to show: type the path".into(),
            None if !self.loading && self.shown().is_empty() => "No folders in it".into(),
            None => "".into(),
        }
    }
}

/// Marks the repositories among the folders `names` of `path`, for as long as that shows.
async fn find_repos(
    this: gpui::WeakEntity<Folders>,
    fs: Arc<RemoteFs>,
    path: String,
    names: Vec<String>,
    cx: &mut gpui::AsyncApp,
) {
    for some in names[..names.len().min(ASKED)].chunks(AT_ONCE) {
        let asks: Vec<Task<Option<String>>> = some
            .iter()
            .map(|name| {
                let (fs, name) = (fs.clone(), name.clone());
                let git = fs.join(&fs.join(&path, &name), ".git");
                cx.background_spawn(async move {
                    fs.stat(&git).ok().flatten().is_some().then_some(name)
                })
            })
            .collect();
        let mut found = Vec::new();
        for ask in asks {
            found.extend(ask.await);
        }
        let shows = this.update(cx, |this, cx| {
            let shows = this.path == path;
            if shows && !found.is_empty() {
                this.repos.extend(found);
                cx.notify();
            }
            shows
        });
        if !shows.unwrap_or(false) {
            return;
        }
    }
}

impl Render for Folders {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let view = cx.weak_entity();
        let rows = move |range: Range<usize>, _: &mut Window, cx: &mut App| {
            let made = view.update(cx, |this, cx| {
                let t = *chrome(cx);
                range.map(|at| this.row(at, &t, cx)).collect()
            });
            made.unwrap_or_default()
        };
        let list = UniformScroll::new("server-folders", &self.list, self.count(), rows);
        let hidden = Checkbox::new("server-folders-hidden", self.hidden)
            .dense()
            .title("Show hidden")
            .on_toggle(cx.listener(|this, on: &bool, _, cx| {
                this.hidden = *on;
                this.marked = 0;
                cx.notify();
            }));
        let cancel = Button::new("server-folders-cancel", "Cancel")
            .size(Size::Regular)
            .on_press(cx.listener(|this, _, window, cx| this.close(window, cx)));
        let choose = Button::new("server-folders-choose", "Choose this folder")
            .size(Size::Regular)
            .variant(ButtonVariant::Primary)
            .disabled(self.path.is_empty())
            .on_press(cx.listener(|this, _, window, cx| this.take(window, cx)));
        let bad = self.problem.is_some();
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &Next, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &Open, _, cx| this.open_row(this.marked, cx)))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.up(cx)))
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_SM))
            .child(
                cut_text("server-folders-path", visible_name(&self.path))
                    .h(px(tokens::UI_FONT_SM * tokens::LINE_HEIGHT))
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text_dim)),
            )
            .child(div().flex().h(px(ROOM * tokens::ROW_H)).child(list))
            .child(
                cut_text("server-folders-note", self.note())
                    .h(px(tokens::UI_FONT_SM * tokens::LINE_HEIGHT))
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(if bad { t.danger } else { t.text_faint })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(hidden)
                    .child(div().flex_1())
                    .child(cancel)
                    .child(choose),
            )
    }
}
