//! "Add project": a folder of this device, one on a server or a repository to clone, a tile for each,
//! and under the tile what that asks. For a folder of this device a field that finds it by its name
//! or completes a path. And the way of any folder into the list of projects, wherever it came from:
//! this dialog, the system's own, a drop on the sidebar, a tab of no project.

use std::collections::VecDeque;
use std::path::{MAIN_SEPARATOR, Path};

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, ExternalPaths, FocusHandle, Focusable,
    KeyBinding, PathPromptOptions, SharedString, Subscription, WeakEntity, Window, actions, div,
    prelude::*, px,
};
use serde_json::Value;
use trunkr_config::repair::Config;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::folder_input::{completing, completion, resolve_folder_input};
use trunkr_core::home::{inside, same_path, short_path};
use trunkr_core::layout::TabKey;
use trunkr_core::path_links::{effective_path, fav_link_key, is_network_path};
use trunkr_core::projects::{
    self, Candidate, CloneAddress, NO_FILES, OFFERED, Place, clone_address, folder_candidates,
    folder_name, has_no_files, is_path_text, matching, own_git,
};
use trunkr_core::sftp::visible_name;
use trunkr_core::workspaces;
use trunkr_git::agent_folder::checkout_of;
use trunkr_git::preflight;
use trunkr_git::service::{Disk, Git};
use trunkr_ui::{
    Button, ButtonVariant, CardHandle, CardOptions, Choice, ChoiceKind, DialogOptions, Size,
    TextField, TextFieldEvent, TextFieldOptions, agree_later, chrome, cut_text, flash_refused,
    hsla, open_card, open_dialog, pressable,
};

use super::clone::{Begun, CloneForm, ClonePart};
use super::make::Making;
use super::watch::is_whole;
use super::{WINDOWS, home, on_disk};
use crate::config::{self, AppConfig};
use crate::icons::{self, icon};
use crate::workspace::saved::{new_id, with_recent};
use crate::workspace::server_folder::{FolderEvent, Found as FoundThere, HEIGHT, ServerFolder};
use crate::workspace::{AddProject, AddServerProject, Workspace};

actions!(add_project, [Previous, Next, Complete]);

const CONTEXT: &str = "AddProject";
const WIDTH: f32 = 560.0;
/// How many of the folders agents worked in are offered at most.
const WORKED: usize = 40;
const GONE: &str = "This folder does not exist";
pub(super) const HOME: &str = "Your home folder cannot be a project";
/// The longest name a button has room for.
const ON_BUTTON: usize = 24;

/// The list's keys while the field has the keyboard: it passes ↑↓ on, and Tab is the dialog's
/// otherwise.
pub(crate) fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    let mut all = vec![
        KeyBinding::new("up", Previous, c),
        KeyBinding::new("down", Next, c),
        KeyBinding::new("tab", Complete, c),
    ];
    all.extend(crate::workspace::server_folder::bindings());
    all
}

/// "Folder on this computer" does not fit its tile in the wide fonts Linux has.
const FOLDER_HERE: &str = if cfg!(any(windows, target_os = "macos")) {
    concat!("Folder on ", trunkr_core::here!())
} else {
    "Local folder"
};

/// Where a new project comes from: the tiles of the dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Way {
    Here,
    Server,
    Clone,
}

const WAYS: [(Way, &str, &[u8]); 3] = [
    (Way::Here, FOLDER_HERE, icons::FOLDER),
    (Way::Server, "Folder on a server", icons::SERVER),
    (Way::Clone, "Clone a repository", icons::BRANCH),
];

/// A row under the first tile.
#[derive(Clone, Debug, PartialEq)]
enum Offer {
    Folder(Candidate),
    Clone(CloneAddress),
}

/// The address `text` is, where it cannot be a folder's: `owner/name` is one of those too.
fn address_in(text: &str) -> Option<CloneAddress> {
    let sure = text.contains("://") || text.contains('@') || text.starts_with("github.com/");
    sure.then(|| clone_address(text).ok())?
}

/// The subfolders of `dir` that begin with `prefix`, the first few without one.
pub(crate) fn subfolders(dir: &str, prefix: &str) -> Vec<Candidate> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let folders =
        entries.flatten().filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()));
    let mut names: Vec<String> =
        folders.map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
    if prefix.is_empty() {
        names.retain(|name| !name.starts_with('.'));
        names.sort_by_key(|name| name.to_lowercase());
        names.truncate(OFFERED);
    } else {
        names = completing(prefix, &names, OFFERED);
    }
    let candidate = |name: String| {
        let folder = Path::new(dir).join(name);
        let repo = own_git(&folder).is_some();
        Candidate { folder: folder.to_string_lossy().into_owned(), repo, added: false }
    };
    names.into_iter().map(candidate).collect()
}

pub(super) struct AddDialog {
    workspace: WeakEntity<Workspace>,
    way: Way,
    server: Entity<ServerFolder>,
    clone: Entity<ClonePart>,
    field: Entity<TextField>,
    home: String,
    /// The folders to offer by name; `None` while the disk is asked.
    folders: Option<Vec<Candidate>>,
    offers: Vec<Offer>,
    selected: Option<usize>,
    /// The typed path up to the name the rows complete, while the text is a path.
    lead: Option<String>,
    /// Whether the typed path can be a project, else why not; `None` while the disk is asked, or for
    /// no path.
    there: Option<Result<(), &'static str>>,
    /// Counts the looks at the disk: the answer of an older one is dropped.
    seq: u64,
    checking: bool,
    card: Option<CardHandle>,
    _events: [Subscription; 3],
}

impl AddDialog {
    fn new(
        workspace: WeakEntity<Workspace>,
        way: Way,
        clone: Entity<ClonePart>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let opts =
            TextFieldOptions { placeholder: "Search or type a path".into(), ..Default::default() };
        let field = cx.new(|cx| TextField::new(opts, cx));
        let events = cx.subscribe_in(&field, window, |this, _, event, window, cx| match event {
            TextFieldEvent::Changed => this.changed(cx),
            TextFieldEvent::Submit => this.submit(window, cx),
        });
        let server = cx.new(|cx| ServerFolder::of_new(workspace.clone(), window, cx));
        let on_there = cx.subscribe_in(&server, window, |this, _, event, window, cx| match event {
            FolderEvent::Moved => cx.notify(),
            FolderEvent::Take(found) => {
                this.close(window, cx);
                let found = found.clone();
                let _ = this.workspace.update(cx, |ws, cx| ws.add_there(found, window, cx));
            }
        });
        let begun = cx.subscribe_in(&clone, window, |this, _, _: &Begun, window, cx| {
            this.close(window, cx);
        });
        // Whether there is something to add is theirs to say.
        cx.observe(&server, |_, _, cx| cx.notify()).detach();
        cx.observe(&clone, |_, _, cx| cx.notify()).detach();
        AddDialog {
            workspace,
            way,
            server,
            clone,
            field,
            home: home(),
            folders: None,
            offers: Vec::new(),
            selected: None,
            lead: None,
            there: None,
            seq: 0,
            checking: false,
            card: None,
            _events: [events, on_there, begun],
        }
    }

    /// Where the keyboard goes on the tile that is picked.
    fn focus(&self, cx: &App) -> FocusHandle {
        match self.way {
            Way::Here => self.field.focus_handle(cx),
            Way::Server => self.server.read(cx).focus(cx),
            Way::Clone => self.clone.read(cx).focus(cx),
        }
    }

    fn go(&mut self, way: Way, window: &mut Window, cx: &mut Context<Self>) {
        self.way = way;
        window.focus(&self.focus(cx), cx);
        cx.notify();
    }

    fn text(&self, cx: &Context<Self>) -> String {
        self.field.read(cx).text(cx).to_string()
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.seq += 1;
        self.checking = false;
        self.offer(cx);
        cx.notify();
    }

    fn offer(&mut self, cx: &mut Context<Self>) {
        let text = self.text(cx);
        self.selected = None;
        self.there = None;
        if let Some(address) = address_in(&text) {
            self.lead = None;
            self.offers = vec![Offer::Clone(address)];
            self.selected = Some(0);
        } else if is_path_text(&text, WINDOWS) {
            self.complete(&text, cx);
        } else {
            self.lead = None;
            let folders = self.folders.as_deref().unwrap_or_default();
            let found = matching(folders, text.trim(), &self.home, WINDOWS);
            self.offers = found.into_iter().map(Offer::Folder).collect();
            self.selected = (!text.trim().is_empty() && !self.offers.is_empty()).then_some(0);
        }
    }

    /// Lists the folders that complete the path typed so far. The old rows stay until the new ones
    /// are known.
    fn complete(&mut self, text: &str, cx: &mut Context<Self>) {
        let base = completion(text, &self.home, &self.home, WINDOWS);
        let Some(base) = base.filter(|base| !is_network_path(&base.dir)) else {
            self.lead = None;
            // One on the network is taken as typed.
            let on_network = self.typed_folder(text).filter(|path| is_network_path(path));
            self.there = Some(on_network.map(|_| ()).ok_or(GONE));
            return self.offers.clear();
        };
        if self.lead.is_none() {
            self.offers.clear();
        }
        self.lead = Some(base.lead);
        let seq = self.seq;
        let (dir, prefix) = (base.dir, base.prefix);
        let (named, begun) = (prefix.to_lowercase(), !prefix.is_empty());
        let typed = self.typed_folder(text);
        let look = cx.background_executor().spawn(async move {
            let there = typed.map_or(Err(GONE), |path| usable(Path::new(&path)));
            (subfolders(&dir, &prefix), there)
        });
        cx.spawn(async move |this, cx| {
            let (mut found, there) = look.await;
            let _ = this.update(cx, |this, cx| {
                if this.seq == seq {
                    if let Some(ws) = this.workspace.upgrade() {
                        let ws = ws.read(cx);
                        found.iter_mut().for_each(|f| f.added = ws.has_checkout(&f.folder));
                    }
                    this.there = Some(there);
                    // Behind a separator the folder typed is the one that is meant, else the one
                    // the name begins or is.
                    let is = |f: &Candidate| folder_name(&f.folder).to_lowercase() == named;
                    let at = found.iter().position(is).unwrap_or(0);
                    this.selected = (begun && !found.is_empty()).then_some(at);
                    this.offers = found.into_iter().map(Offer::Folder).collect();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The folder the path `text` names.
    fn typed_folder(&self, text: &str) -> Option<String> {
        resolve_folder_input(text, &self.home, &self.home, WINDOWS)
    }

    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(last) = self.offers.len().checked_sub(1) else { return };
        self.selected = match (self.selected, down) {
            (None, true) => Some(0),
            (None, false) => Some(last),
            (Some(at), true) => Some((at + 1).min(last)),
            (Some(at), false) => Some(at.saturating_sub(1)),
        };
        cx.notify();
    }

    /// Tab writes the marked folder's name, or the first one's, into a path. Elsewhere it goes on to
    /// the next control.
    fn on_tab(&mut self, _: &Complete, _: &mut Window, cx: &mut Context<Self>) {
        let offer = self.offers.get(self.selected.unwrap_or(0));
        let (Some(lead), Some(Offer::Folder(found))) = (&self.lead, offer) else {
            return cx.propagate();
        };
        let name = Path::new(&found.folder).file_name().unwrap_or_default().to_string_lossy();
        let path = format!("{lead}{name}{MAIN_SEPARATOR}");
        self.field.update(cx, |field, cx| field.set_text(&path, cx));
    }

    /// Whether there is something to add.
    fn can_add(&self, cx: &App) -> bool {
        match self.way {
            Way::Here => !self.checking && (self.selected.is_some() || self.there == Some(Ok(()))),
            Way::Server => self.server.read(cx).can_take(),
            Way::Clone => self.clone.read(cx).can_submit(cx),
        }
    }

    /// The button's yes.
    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.way {
            Way::Here => self.submit(window, cx),
            Way::Server => self.server.update(cx, |server, cx| server.take(window, cx)),
            Way::Clone => self.clone.update(cx, |clone, cx| clone.submit(window, cx)),
        }
    }

    /// The marked row, else the path as it was typed.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.checking {
            return;
        }
        if let Some(at) = self.selected {
            return self.take(at, window, cx);
        }
        let text = self.text(cx);
        if !is_path_text(&text, WINDOWS) {
            return;
        }
        match self.typed_folder(&text) {
            Some(folder) => self.check(folder, window, cx),
            None => self.refuse(GONE, cx),
        }
    }

    fn take(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        match self.offers.get(at).cloned() {
            Some(Offer::Folder(found)) => self.check(found.folder, window, cx),
            Some(Offer::Clone(to)) => {
                self.clone.update(cx, |clone, cx| clone.set_address(&to.address, cx));
                self.go(Way::Clone, window, cx);
            }
            None => {}
        }
    }

    /// Hands `folder` on if it can be a project. One on the network is taken as typed, never looked
    /// at.
    fn check(&mut self, folder: String, window: &mut Window, cx: &mut Context<Self>) {
        if is_network_path(&folder) {
            return self.hand_on(vec![folder], window, cx);
        }
        self.checking = true;
        self.seq += 1;
        let seq = self.seq;
        let path = folder.clone();
        let look = cx.background_executor().spawn(async move { usable(Path::new(&path)) });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let there = look.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.seq != seq {
                    return;
                }
                this.checking = false;
                match there {
                    Ok(()) => this.hand_on(vec![folder], window, cx),
                    Err(why) => this.refuse(why, cx),
                }
            });
        })
        .detach();
    }

    fn refuse(&mut self, why: &'static str, cx: &mut Context<Self>) {
        self.offers.clear();
        (self.selected, self.there) = (None, Some(Err(why)));
        cx.notify();
    }

    fn hand_on(&mut self, folders: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
        let _ = self.workspace.update(cx, |ws, cx| ws.add_projects(folders, window, cx));
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(card) = self.card.take() {
            card.close(window, cx);
        }
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Add".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let paths: Vec<String> =
                paths.iter().map(|path| path.to_string_lossy().into_owned()).collect();
            if !paths.is_empty() {
                let _ = this.update_in(cx, |this, window, cx| this.hand_on(paths, window, cx));
            }
        })
        .detach();
    }

    fn row(
        &self,
        at: usize,
        offer: &Offer,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = |part: &str| SharedString::from(format!("add-{part}-{at}"));
        let (glyph, name, detail, end) = match offer {
            Offer::Folder(found) => (
                icons::FOLDER,
                visible_name(&folder_name(&found.folder)),
                visible_name(&short_path(&found.folder, &self.home, WINDOWS)),
                if found.added { Some("Already added") } else { found.repo.then_some("git") },
            ),
            Offer::Clone(to) if to.name.is_empty() => {
                (icons::BRANCH, "Clone".to_owned(), to.address.clone(), None)
            }
            Offer::Clone(to) => (
                icons::BRANCH,
                format!("Clone \u{201c}{}\u{201d}", to.name),
                to.address.clone(),
                None,
            ),
        };
        let hover = t.hover_on(t.bg_elev);
        let faint = |text: &'static str| {
            div()
                .flex_none()
                .text_color(hsla(t.text_faint))
                .text_size(px(tokens::UI_FONT_XS))
                .child(text)
        };
        div()
            .id(id("offer"))
            .debug_selector(move || format!("add-offer-{at}"))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(tokens::ROW_H))
            .px(px(tokens::SPACE_SM))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .text_size(px(tokens::UI_FONT_SM))
            .cursor_pointer()
            .when(self.selected == Some(at), |d| d.bg(hsla(t.bg_active)))
            .when(self.selected != Some(at), |d| d.hover(move |s| s.bg(hsla(hover))))
            .on_click(
                cx.listener(move |this, _: &ClickEvent, window, cx| this.take(at, window, cx)),
            )
            .child(icon(glyph, tokens::ICON).text_color(hsla(t.text_faint)))
            .child(cut_text(id("name"), name).max_w(gpui::relative(0.5)))
            .child(
                cut_text(id("detail"), detail)
                    .flex_1()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint)),
            )
            .children(end.map(faint))
    }

    /// The rows, at the most as many as there is room for.
    fn list(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let list = div().flex().flex_col();
        if !self.offers.is_empty() {
            let offers = self.offers.iter().enumerate();
            let rows: Vec<_> =
                offers.map(|(at, offer)| self.row(at, offer, t, cx).into_any_element()).collect();
            return list.children(rows).into_any_element();
        }
        let text = self.text(cx);
        let note = match &self.folders {
            _ if self.there.is_some_and(|there| there.is_err()) => {
                self.there.and_then(Result::err).unwrap_or_default()
            }
            _ if is_path_text(&text, WINDOWS) => "",
            None => "",
            Some(_) if text.trim().is_empty() => "Type a path, or try Browse\u{2026}",
            Some(_) => "No folder matches. Try Browse\u{2026}",
        };
        let note = div()
            .px(px(tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_faint))
            .child(note);
        list.child(note).into_any_element()
    }
}

impl AddDialog {
    /// A folder of this device: its field, and the folders that match.
    fn here(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let browse = Button::new("add-browse", "Browse\u{2026}")
            .size(Size::Regular)
            .on_press(cx.listener(|this, _, window, cx| this.browse(window, cx)));
        let field = div()
            .flex_1()
            .min_w(px(0.0))
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &Next, _, cx| this.step(true, cx)))
            .on_action(cx.listener(Self::on_tab))
            .child(self.field.clone());
        div()
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_SM))
            .child(div().flex().gap(px(tokens::SPACE_SM)).child(field).child(browse))
            .child(self.list(t, cx))
    }

    fn tile(&self, at: usize, t: &ChromeTheme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (way, label, glyph) = WAYS[at];
        let on = self.way == way;
        let (fill, hover) = (t.hover_on(t.bg_elev), t.bg_active);
        let edge = if on { hsla(t.accent) } else { gpui::transparent_black() };
        let tile = div()
            .id(("add-way", at))
            .debug_selector(move || format!("add-way-{at}"))
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .flex_col()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .pt(px(14.0))
            .pb(px(11.0))
            .px(px(tokens::SPACE_XS))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
            .border_1()
            .bg(hsla(fill))
            .border_color(edge)
            .text_color(hsla(if on { t.text } else { t.text_dim }))
            .text_size(px(tokens::UI_FONT_SM))
            .cursor_pointer()
            .when(!on, |d| d.hover(move |s| s.bg(hsla(hover))))
            .child(icon(glyph, 26.0).text_color(hsla(if on { t.text } else { t.text_dim })))
            .child(cut_text(("add-way-name", at), label));
        let go = cx.listener(move |this, _: &_, window, cx| this.go(way, window, cx));
        pressable(("add-way", at), tile, tokens::RADIUS_MD, go)
    }
}

impl Render for AddDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let tiles = (0..WAYS.len()).map(|at| self.tile(at, &t, cx)).collect::<Vec<_>>();
        let asks = match self.way {
            Way::Here => self.here(&t, cx).into_any_element(),
            Way::Server => self.server.clone().into_any_element(),
            Way::Clone => self.clone.clone().into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_LG))
            .child(div().flex().gap(px(tokens::SPACE_SM)).children(tiles))
            // The tiles stay where they are, whatever is under them.
            .child(div().min_h(px(HEIGHT)).child(asks))
    }
}

/// The dialog's buttons: in view however long the server's form is.
struct Buttons(Entity<AddDialog>);

impl Render for Buttons {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.0.update(cx, |dialog, cx| dialog.buttons(cx))
    }
}

impl AddDialog {
    fn buttons(&self, cx: &mut Context<Self>) -> Div {
        let yes = match self.way {
            Way::Here => "Add",
            Way::Server => self.server.read(cx).yes().unwrap_or("Add"),
            Way::Clone => "Clone",
        };
        let cancel = Button::new("add-cancel", "Cancel")
            .size(Size::Regular)
            .on_press(cx.listener(|this, _, window, cx| this.close(window, cx)));
        let add = Button::new("add-add", yes)
            .size(Size::Regular)
            .variant(ButtonVariant::Primary)
            .disabled(!self.can_add(cx))
            .on_press(cx.listener(|this, _, window, cx| this.add(window, cx)));
        let buttons = div().mt(px(tokens::SPACE_LG)).flex().justify_end();
        buttons.gap(px(tokens::SPACE_SM)).child(cancel).child(add)
    }
}

/// Whether `folder` can be a project, as the disk says, else why not.
fn usable(folder: &Path) -> Result<(), &'static str> {
    match folder.is_dir() {
        false => Err(GONE),
        true if has_no_files(folder) => Err(NO_FILES),
        true => Ok(()),
    }
}

/// What a folder is, as the disk and git say.
#[derive(Debug, PartialEq)]
pub(super) enum Found {
    /// Nothing that can be a project, and why.
    Not(&'static str),
    /// `untrusted`: it is a repository the user has not vouched for.
    Own { folder: String, untrusted: bool },
    /// It belongs to the repository in `whole`: a folder in it, or a worktree of it.
    Part { folder: String, untrusted: bool, whole: String },
}

pub(super) fn look_into(git: &Git, folder: &str, home: &str) -> Found {
    if same_path(folder, home, WINDOWS) {
        return Found::Not(HOME);
    }
    let own = |folder: String, untrusted| Found::Own { folder, untrusted };
    if is_network_path(folder) {
        return own(folder.to_owned(), false);
    }
    if let Err(why) = usable(Path::new(folder)) {
        return Found::Not(why);
    }
    // As the disk spells it: its name becomes the project's.
    let real = preflight::real(Path::new(folder)).to_string_lossy().into_owned();
    let folder = if same_path(&real, folder, WINDOWS) { real } else { folder.to_owned() };
    let Ok(root) = git.resolve_root(&folder) else { return own(folder, false) };
    let is_root = is_whole(git, &root, &folder);
    let untrusted = is_root && !git.is_trusted(&root);
    let Some(whole) = checkout_of(&root) else { return own(folder, untrusted) };
    let whole = whole.to_string_lossy().into_owned();
    let whole = if WINDOWS { whole.replace('/', "\\") } else { whole };
    // A bare repository has no folder to work in, and one in the home folder is nobody's project.
    let none = own_git(Path::new(&whole)).is_none() || same_path(&whole, home, WINDOWS);
    if none || is_whole(git, &whole, &folder) {
        return own(folder, untrusted);
    }
    Found::Part { folder, untrusted, whole }
}

/// Folders on their way into the list.
#[derive(Default)]
struct Adding {
    left: VecDeque<String>,
    /// What is chosen at the end.
    place: Option<Place>,
    /// The entries whose repositories the user has to vouch for.
    untrusted: Vec<String>,
    /// The tab the project is made of.
    making: Option<Making>,
}

/// What to do with a folder that is a part of a repository.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Skip,
    Alone,
    Whole,
}

/// The folders the user knows, for the dialog's list: opened lately, favourites, those agents worked
/// in.
fn known_folders(config: &Config, worked: Vec<String>) -> Vec<String> {
    let list = |key: &str| config.get(key).and_then(Value::as_array).into_iter().flatten();
    let recents = list("recents").filter_map(Value::as_str).map(str::to_owned);
    let favourites = list("favorites").filter_map(|f| f.get("path")?.as_str());
    let favourites =
        favourites.map(|path| effective_path(config, path, &fav_link_key(path)).to_owned());
    recents.chain(favourites).chain(worked).collect()
}

impl Workspace {
    pub(in crate::workspace) fn add_project(
        &mut self,
        _: &AddProject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clone = self.clone_part(CloneForm::default(), None, None, window, cx);
        self.ask_project(Way::Here, clone, window, cx);
    }

    pub(in crate::workspace) fn add_server_project(
        &mut self,
        _: &AddServerProject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clone = self.clone_part(CloneForm::default(), None, None, window, cx);
        self.ask_project(Way::Server, clone, window, cx);
    }

    /// The dialog on server `profile` already.
    pub(in crate::workspace) fn add_project_on(
        &mut self,
        profile: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clone = self.clone_part(CloneForm::default(), None, None, window, cx);
        let dialog = self.ask_project(Way::Server, clone, window, cx);
        let server = dialog.read(cx).server.clone();
        server.update(cx, |server, cx| server.pick(profile, window, cx));
    }

    /// The dialog on the tile of `way`.
    pub(super) fn ask_project(
        &mut self,
        way: Way,
        clone: Entity<ClonePart>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<AddDialog> {
        let this = cx.weak_entity();
        let dialog = cx.new(|cx| AddDialog::new(this, way, clone, window, cx));
        let opts = CardOptions {
            title: "Add project".into(),
            content: dialog.clone().into(),
            focus: dialog.read(cx).focus(cx),
            width: WIDTH,
            form: true,
            can_dismiss: None,
            close_button: true,
        };
        let card = open_card(window, cx, opts, |_, _| {});
        if let Some(card) = &card {
            card.footer(cx.new(|_| Buttons(dialog.clone())), cx);
        }
        dialog.update(cx, |dialog, _| dialog.card = card);

        let worked = crate::workspace::home::worked_folders(WORKED, cx);
        let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
        let known = config.map(|c| known_folders(c, worked)).unwrap_or_default();
        let (built, home) = (self.projects.built.clone(), home());
        let look = cx
            .background_executor()
            .spawn(async move { folder_candidates(&known, &built, &home, WINDOWS) });
        let shown = dialog.clone();
        cx.spawn(async move |_, cx| {
            let folders = look.await;
            shown.update(cx, |dialog, cx| {
                dialog.folders = Some(folders);
                // A path being typed has its own rows.
                if dialog.lead.is_none() {
                    dialog.offer(cx);
                }
                cx.notify();
            });
        })
        .detach();
        dialog
    }

    /// Makes projects of `folders`, one after the other. One that is a project already, or a checkout
    /// of one, is chosen; one that is a part of a repository asks which of the two is meant.
    pub(in crate::workspace) fn add_projects(
        &mut self,
        folders: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_next(Adding { left: folders.into(), ..Adding::default() }, window, cx);
    }

    /// Makes a project of the folder `found` on a server, or chooses the one it is in already.
    fn add_there(&mut self, found: FoundThere, window: &mut Window, cx: &mut Context<Self>) {
        let FoundThere { place, untrusted, whole, .. } = found;
        let folder = place.text();
        let found = match whole {
            Some(whole) => Found::Part { folder, untrusted, whole: whole.text() },
            None => Found::Own { folder, untrusted },
        };
        self.take_in(found, Adding::default(), window, cx);
    }

    /// Folders from the system's file manager let go on the sidebar.
    pub(in crate::workspace) fn drop_folders(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths: Vec<String> =
            paths.paths().iter().map(|path| path.to_string_lossy().into_owned()).collect();
        let work = move |_: &Git| {
            let folder = |path: &String| is_network_path(path) || Path::new(path).is_dir();
            paths.into_iter().filter(folder).collect::<Vec<_>>()
        };
        self.in_background(window, cx, work, |ws, folders, window, cx| {
            if folders.is_empty() {
                return flash_refused(window, cx, "Drop a folder, not a file");
            }
            ws.add_projects(folders, window, cx);
        });
    }

    fn add_next(&mut self, mut adding: Adding, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = adding.left.pop_front() else { return self.added(adding, window, cx) };
        let home = home();
        let (disk, path) = on_disk(&folder);
        let work = move |git: &Git| match git.is_here() {
            true => look_into(git, &folder, &home),
            // Only the whole repository of a folder comes this way, which was looked at already.
            false => Found::Own { untrusted: !git.is_trusted(&path), folder },
        };
        self.in_background_on(&disk, window, cx, work, |ws, found, window, cx| {
            ws.take_in(found, adding, window, cx)
        });
    }

    fn take_in(
        &mut self,
        found: Found,
        mut adding: Adding,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let found = match found {
            // It lies in that repository only because its folder was made there.
            Found::Part { folder, untrusted, .. }
                if adding.making.as_ref().is_some_and(|making| making.draft) =>
            {
                Found::Own { folder, untrusted }
            }
            found => found,
        };
        match found {
            Found::Not(why) => flash_refused(window, cx, why),
            Found::Own { folder, untrusted } => {
                if let Err(why) = self.add_folder(&folder, untrusted, &mut adding, window, cx) {
                    flash_refused(window, cx, why);
                    adding.left.clear();
                }
            }
            Found::Part { folder, untrusted, whole } => match self.checkout_with(&folder, &whole) {
                Some(place) => adding.place = Some(self.shown(place, window, cx)),
                None => return self.ask_part(folder, untrusted, whole, adding, window, cx),
            },
        }
        self.add_next(adding, window, cx);
    }

    /// `place`, its project out of Hidden.
    fn shown(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) -> Place {
        let project = self.spot_of_place(&place).map(|(at, _)| &self.projects.built[at]);
        if let Some(id) = project.filter(|project| project.hidden).map(|p| p.id.clone()) {
            self.hide_project(&id, false, window, cx);
        }
        place
    }

    /// The checkout on `folder`, or the one it lies in, of the project that has the repository in
    /// `whole`.
    pub(super) fn checkout_with(&self, folder: &str, whole: &str) -> Option<Place> {
        let built = &self.projects.built;
        let is = |path: &str, other: &str| same_path(path, other, WINDOWS);
        let has = |p: &&projects::Project| {
            is(&p.folder, whole)
                || is(&p.folder, folder)
                || p.checkouts.iter().any(|c| is(&c.folder, whole) || is(&c.folder, folder))
        };
        let project = built.iter().find(has)?;
        let holds = project.checkouts.iter().filter(|c| inside(folder, &c.folder, WINDOWS));
        let deepest = holds.max_by_key(|c| c.folder.len());
        Some(Place::here(&project.folder, deepest.map_or(&project.folder, |c| &c.folder)))
    }

    /// Whether `folder` is a project's, or a worktree of one: adding it leads there.
    fn has_checkout(&self, folder: &str) -> bool {
        let mut checkouts = self.projects.built.iter().flat_map(|project| &project.checkouts);
        checkouts.any(|checkout| same_path(&checkout.folder, folder, WINDOWS))
    }

    fn ask_part(
        &mut self,
        folder: String,
        untrusted: bool,
        whole: String,
        mut adding: Adding,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = |folder: &str| visible_name(&folder_name(folder));
        let (part, repo) = (name(&folder), name(&whole));
        let mut on_button: String = repo.chars().take(ON_BUTTON).collect();
        if on_button.len() < repo.len() {
            on_button.push('\u{2026}');
        }
        let choices = vec![
            Choice::new("Cancel", ChoiceKind::Normal, Part::Skip),
            Choice::new("Only this folder", ChoiceKind::Normal, Part::Alone),
            Choice::new(format!("Add {on_button}"), ChoiceKind::Primary, Part::Whole),
        ];
        let mut opts = DialogOptions::new("Add the whole repository?", choices);
        let body =
            format!("\u{201c}{part}\u{201d} is part of the repository \u{201c}{repo}\u{201d}.");
        opts.body = Some(body.into());
        opts.focus = 2;
        let this = cx.weak_entity();
        open_dialog(window, cx, opts, move |answer, window, cx| {
            let _ = this.update(cx, |ws, cx| match answer {
                Part::Skip => ws.add_next(adding, window, cx),
                Part::Alone => ws.take_in(Found::Own { folder, untrusted }, adding, window, cx),
                Part::Whole => {
                    adding.left.push_front(whole);
                    ws.add_next(adding, window, cx);
                }
            });
        });
    }

    /// `folder` as a project, or the project it is already.
    fn add_folder(
        &mut self,
        folder: &str,
        untrusted: bool,
        adding: &mut Adding,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if let Some(place) = self.checkout_with(folder, folder) {
            adding.place = Some(self.shown(place, window, cx));
            return Ok(());
        }
        let Some(making) = &adding.making else {
            let id = self.add_entry(folder, cx)?;
            self.arrives(&id, None, cx);
            adding.place = Some(Place::here(folder, folder));
            adding.untrusted.extend(untrusted.then_some(id));
            return Ok(());
        };
        adding.place = Some(self.add_as(folder, &making.name, Some(making.tab), cx)?);
        Ok(())
    }

    /// `folder` as the project `name`, which comes out of the row of the `tab` it is made of.
    pub(super) fn add_as(
        &mut self,
        folder: &str,
        name: &str,
        tab: Option<TabKey>,
        cx: &mut Context<Self>,
    ) -> Result<Place, &'static str> {
        let from = self.leaves_loose(tab);
        let was_draft = self.is_draft(folder);
        let id = self.add_entry_named(folder, name, cx)?;
        if was_draft {
            self.offer_folder_name(&id, cx);
        }
        self.arrives(&id, from, cx);
        Ok(Place::here(folder, folder))
    }

    /// The folder of a tab as the project the user named.
    pub(super) fn add_named(
        &mut self,
        folder: String,
        making: Making,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let left = VecDeque::from([folder]);
        self.add_next(Adding { left, making: Some(making), ..Adding::default() }, window, cx);
    }

    /// The entry of a new project on `folder`: a plain terminal, called as the folder is. The list
    /// is full: why nothing was added.
    pub(super) fn add_entry(
        &mut self,
        folder: &str,
        cx: &mut Context<Self>,
    ) -> Result<String, &'static str> {
        let none = Config::new();
        let config = cx.try_global::<AppConfig>().map_or(&none, |c| &c.0.config);
        let taken = projects::names(config, None);
        let taken: Vec<&str> = taken.iter().map(String::as_str).collect();
        let name = projects::free_name(&folder_name(folder), &taken);
        self.add_entry_named(folder, &name, cx)
    }

    /// [`Self::add_entry`] called `name`.
    fn add_entry_named(
        &mut self,
        folder: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<String, &'static str> {
        let none = Config::new();
        let config = cx.try_global::<AppConfig>().map_or(&none, |c| &c.0.config);
        let (id, now) = (new_id(), epoch_now_ms());
        let entry = workspaces::new_workspace(&id, name, folder, (1, 1), now, None, None, None);
        let next = match on_disk(folder).0 {
            Disk::Here => workspaces::upsert(config, &entry)?,
            // Not under the folders of this device.
            Disk::Server(_) => projects::save_entry(config, &entry, WINDOWS)?,
        };
        let next = with_recent(next, folder);
        config::update(cx, |_| next);
        self.refresh_projects(cx);
        self.look_at_project(folder, true, cx);
        cx.notify();
        Ok(id)
    }

    /// All folders are in the list: the last one is chosen, and the user is asked once about the
    /// repositories among them.
    fn added(&mut self, adding: Adding, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(making) = adding.making {
            return self.made(making.tab, adding.place, window, cx);
        }
        if let Some(place) = adding.place {
            self.go_to_place(place, window, cx);
        }
        match adding.untrusted.as_slice() {
            [] => {}
            [id] => self.ask_trust_of(id, true, window, cx),
            ids => self.ask_trust_of_all(ids, window, cx),
        }
    }

    fn ask_trust_of_all(&mut self, ids: &[String], window: &mut Window, cx: &mut Context<Self>) {
        let projects = ids.iter().filter_map(|id| self.project_of_entry(id));
        let (ids, names): (Vec<(String, String)>, Vec<String>) =
            projects.map(|p| ((p.id.clone(), p.folder.clone()), visible_name(&p.name))).unzip();
        let (title, body) = projects::trust_question(&names);
        let this = cx.weak_entity();
        agree_later(window, cx, title, body, "Trust", "Not now", move |yes, window, cx| {
            if yes {
                let _ = this.update(cx, |ws, cx| {
                    ids.into_iter().for_each(|(id, on)| ws.trust_project(&id, on, window, cx));
                });
            }
        });
    }
}

#[cfg(test)]
pub(super) mod tests {
    use gpui::{FileDropEvent, Modifiers, TestAppContext, VisualTestContext};
    use serde_json::json;
    use trunkr_config::repair::Platform;
    use trunkr_core::projects::GitState;
    use trunkr_git::run::{Call, Failed, Output};
    use trunkr_git::trust::TrustStore;

    use super::*;
    use crate::workspace::projects::tests::{change, folders, tab, window};

    /// A git that knows the repositories in `roots`, none of which the user has vouched for.
    pub(in crate::workspace::projects) fn untrusted(roots: &[&String], cx: &mut TestAppContext) {
        let roots: Vec<String> = roots.iter().map(|root| root.to_string()).collect();
        for root in &roots {
            std::fs::create_dir(Path::new(root).join(".git")).unwrap();
        }
        let run = move |call: &Call| {
            let root = roots.iter().find(|root| inside(call.cwd, root, WINDOWS));
            let (code, stdout) = match (call.args[2], root) {
                ("rev-parse", Some(root)) => (0, format!("{root}\ntrue\n")),
                ("worktree", Some(root)) => {
                    (0, format!("worktree {root}\0HEAD abc1234\0branch refs/heads/main\0\0"))
                }
                _ => (128, String::new()),
            };
            Ok::<_, Failed>(Output { code, stdout, ..Output::default() })
        };
        let git = Git::new(Box::new(run), TrustStore::open(None, Platform::current()));
        cx.update(|cx| crate::workspace::git::use_git(git, cx));
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }

    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        draw(cx);
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}"));
        cx.simulate_click(at.center(), Modifiers::none());
        cx.run_until_parked();
    }

    /// The projects: name, folder and whether it is hidden.
    fn listed(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<(String, String, bool)> {
        cx.update(|_, cx| {
            let built = view.read(cx).projects.built.iter();
            built.map(|p| (p.name.clone(), p.folder.clone(), p.hidden)).collect()
        })
    }

    fn row(name: &str, folder: &str) -> (String, String, bool) {
        (name.to_owned(), folder.to_owned(), false)
    }

    /// The question or dialog on top, and what the last short word said.
    fn asked(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> [Option<String>; 2] {
        cx.update(|_, cx| {
            let overlay = view.read(cx).overlay.read(cx);
            let title = overlay.top_dialog_title(cx);
            [title, overlay.last_flash()].map(|said| said.map(String::from))
        })
    }

    /// What the user is asked of one folder with git in it, and of several.
    const ONE: &str = "Trust this folder?";
    const ALL: &str = "Trust these folders?";

    fn add(view: &Entity<Workspace>, folders: &[&String], cx: &mut VisualTestContext) {
        let folders = folders.iter().map(|folder| folder.to_string()).collect();
        change(view, cx, |ws, window, cx| ws.add_projects(folders, window, cx));
    }

    /// The dialog finds a folder by a part of its name, or completes a path with Tab. Enter makes a
    /// project of it, which is where the user is then. A path that leads nowhere is said in the
    /// dialog.
    #[gpui::test]
    fn a_name_or_a_path_and_enter_make_a_project(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop, docs] = &folders(&root, ["shop", "docs"]);
        untrusted(&[], cx);
        let (view, cx) = window(json!([]), vec![tab(1, "1", "/elsewhere", None)], cx);
        let recents = json!([docs, shop]);
        cx.update(|_, cx| {
            config::update(cx, |c| {
                let mut next = c.clone();
                next.insert("recents".into(), recents);
                next
            })
        });
        let open = |cx: &mut VisualTestContext| {
            change(&view, cx, |ws, window, cx| ws.add_project(&AddProject, window, cx));
            draw(cx);
        };
        open(cx);
        assert!(cx.debug_bounds("button:dialog-close").is_some(), "no \u{d7}");
        cx.simulate_input("sho");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(listed(&view, cx), [row("shop", shop)]);
        let chosen = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).chosen_place().map(|place| place.folder))
        };
        assert_eq!(chosen(cx), Some(shop.clone()));
        assert_eq!(asked(&view, cx)[0], None, "the dialog stayed, or something is asked");

        open(cx);
        let nowhere = format!("{docs}x");
        cx.simulate_input(&nowhere);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(asked(&view, cx)[0].as_deref(), Some("Add project"), "it says nothing");
        assert_eq!(listed(&view, cx).len(), 1);
        // Back to "...do", which is enough for Enter; Tab writes the name out.
        cx.simulate_keystrokes("backspace backspace backspace");
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(listed(&view, cx), [row("shop", shop), row("docs", docs)]);
        assert_eq!(chosen(cx), Some(docs.clone()));

        open(cx);
        cx.simulate_input(&nowhere[..nowhere.len() - 3]);
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        std::fs::create_dir(Path::new(docs).join("web")).unwrap();
        cx.simulate_input("w");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let web = Path::new(docs).join("web").to_string_lossy().into_owned();
        assert_eq!(chosen(cx), Some(web));

        // The path of one that is in the list says so, and leads to it.
        open(cx);
        cx.simulate_input(shop);
        cx.run_until_parked();
        let lines = crate::workspace::projects::tests::shown(cx);
        assert!(lines.iter().any(|line| line == "Already added"), "{lines:?}");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!((listed(&view, cx).len(), chosen(cx)), (3, Some(shop.clone())));
        assert_eq!(asked(&view, cx)[0], None);
    }

    /// An address in the field leads on to the tile that clones.
    #[gpui::test]
    fn an_address_leads_to_the_clone(cx: &mut TestAppContext) {
        untrusted(&[], cx);
        let (view, cx) = window(json!([]), vec![tab(1, "1", "/elsewhere", None)], cx);
        change(&view, cx, |ws, window, cx| ws.add_project(&AddProject, window, cx));
        cx.simulate_input("https://example.test/acme/shop.git");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(asked(&view, cx)[0].as_deref(), Some("Add project"));
        let lines = crate::workspace::projects::tests::shown(cx);
        assert!(lines.iter().any(|line| line == "Name of the new folder"), "{lines:?}");
        assert!(lines.iter().any(|line| line.ends_with("acme/shop.git")), "{lines:?}");
        assert!(listed(&view, cx).is_empty());
    }

    /// A repository is in the list at once and the user is asked to vouch for it; a plain folder
    /// asks nothing. Several are asked about once.
    #[gpui::test]
    fn a_new_repository_asks_for_trust(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [notes, shop, docs, api] = &folders(&root, ["notes", "shop", "docs", "api"]);
        untrusted(&[shop, docs, api], cx);
        let (view, cx) = window(json!([]), vec![tab(1, "1", "/elsewhere", None)], cx);
        add(&view, &[notes], cx);
        assert_eq!(asked(&view, cx)[0], None);
        let state = |name: &str, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let built = &view.read(cx).projects.built;
                built.iter().find(|p| p.name == name).map(|p| p.git)
            })
        };
        add(&view, &[shop], cx);
        assert_eq!(asked(&view, cx)[0].as_deref(), Some(ONE));
        assert_eq!(state("shop", cx), Some(GitState::Untrusted));
        crate::workspace::pulse::tests::activate_window(cx);
        // An Enter meant for what was open before trusts nothing.
        cx.simulate_keystrokes("enter");
        assert_eq!(asked(&view, cx)[0].as_deref(), Some(ONE));
        std::thread::sleep(trunkr_ui::GUARD);
        click("button:dialog-choice-1", cx);
        assert_eq!(state("shop", cx), Some(GitState::Repo));

        add(&view, &[docs, api], cx);
        assert_eq!(asked(&view, cx)[0].as_deref(), Some(ALL));
        std::thread::sleep(trunkr_ui::GUARD);
        click("button:dialog-choice-1", cx);
        for name in ["docs", "api"] {
            assert_eq!(state(name, cx), Some(GitState::Repo), "{name}");
        }
        assert_eq!(asked(&view, cx)[0], None);
    }

    /// A folder in a repository asks which of the two the project is. One the list has already is
    /// chosen, out of Hidden, and asks nothing.
    #[gpui::test]
    fn a_part_of_a_repository_asks_for_the_whole(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        let part = |name: &str| {
            let folder = Path::new(shop).join(name);
            std::fs::create_dir(&folder).unwrap();
            folder.to_string_lossy().into_owned()
        };
        let (web, api) = (part("web"), part("api"));
        untrusted(&[shop], cx);
        let (view, cx) = window(json!([]), vec![tab(1, "1", "/elsewhere", None)], cx);
        let question = Some("Add the whole repository?");

        add(&view, &[&web], cx);
        assert_eq!(asked(&view, cx)[0].as_deref(), question);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(listed(&view, cx).is_empty(), "Esc added something");

        add(&view, &[&web], cx);
        click("button:dialog-choice-1", cx);
        assert_eq!(listed(&view, cx), [row("web", &web)]);
        assert_eq!(asked(&view, cx)[0], None, "a part of it cannot be vouched for");

        add(&view, &[&api], cx);
        click("button:dialog-choice-2", cx);
        assert_eq!(listed(&view, cx), [row("web", &web), row("shop", shop)]);
        assert_eq!(asked(&view, cx)[0].as_deref(), Some(ONE));
        cx.simulate_keystrokes("escape");

        let id = cx.update(|_, cx| view.read(cx).projects.built[1].id.clone());
        for again in [shop, &api] {
            change(&view, cx, |ws, window, cx| ws.hide_project(&id, true, window, cx));
            assert!(listed(&view, cx)[1].2);
            add(&view, &[again], cx);
            assert_eq!(listed(&view, cx), [row("web", &web), row("shop", shop)]);
            assert_eq!(asked(&view, cx)[0], None);
        }
    }

    /// Dropped folders are projects, files are none. The home folder is none either, and a full
    /// list takes no more.
    #[gpui::test]
    fn what_cannot_be_a_project_says_why(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop, docs, bare] = &folders(&root, ["shop", "docs", "shop.git"]);
        for part in ["objects", "refs"] {
            std::fs::create_dir(Path::new(bare).join(part)).unwrap();
        }
        std::fs::write(Path::new(bare).join("HEAD"), "ref: refs/heads/main\n").unwrap();
        untrusted(&[], cx);
        let (view, cx) = window(json!([]), vec![tab(1, "1", "/elsewhere", None)], cx);
        let drop = |path: &str, cx: &mut VisualTestContext| {
            let paths = ExternalPaths([Path::new(path).to_path_buf()].into_iter().collect());
            draw(cx);
            // Anywhere on the sidebar.
            let position = cx.debug_bounds("library-row").unwrap().center();
            cx.simulate_event(FileDropEvent::Entered { position, paths });
            draw(cx);
            cx.simulate_event(FileDropEvent::Submit { position });
            cx.run_until_parked();
            asked(&view, cx)[1].clone()
        };
        let file = root.path().join("notes.txt");
        std::fs::write(&file, "").unwrap();
        assert_eq!(drop(file.to_str().unwrap(), cx).as_deref(), Some("Drop a folder, not a file"));
        assert_eq!(drop(&home(), cx).as_deref(), Some(HOME));
        assert_eq!(drop(bare, cx).as_deref(), Some(NO_FILES));
        assert!(listed(&view, cx).is_empty());
        drop(shop, cx);
        assert_eq!(listed(&view, cx), [row("shop", shop)]);

        let filler = |n: usize| {
            json!({"id": format!("w{n}"), "name": format!("W{n}"),
            "rootCwd": format!("/w{n}"), "grid": {"rows": 1, "cols": 1}})
        };
        cx.update(|_, cx| {
            config::update(cx, |c| {
                let mut next = c.clone();
                let saved = next["workspaces"].as_array_mut().unwrap();
                saved.extend((1..workspaces::MAX_WORKSPACES).map(filler));
                next
            })
        });
        assert_eq!(drop(docs, cx).as_deref(), Some(workspaces::FULL));
        assert!(!listed(&view, cx).iter().any(|(name, ..)| name == "docs"));
    }
}
