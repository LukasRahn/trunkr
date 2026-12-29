//! The SFTP browser (#21) in a window of its own: two sides ([`column::Column`]), each this device
//! or a host, the transfers under them, the editor over them, and the questions (ssh's, and a taken
//! name's) as this window's dialogs.
//!
//! A host is the system `ssh` (`trunkr_sftp`): every question ssh asks comes through the
//! askpass broker's asking lease to the window's prompter, one dialog at a time. The transfers
//! live app-wide ([`SftpEngine`]): closing the window does not stop them, and a question one of
//! them asks with no window to ask in is a Cancel.

pub(crate) mod column;
mod editor;

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use gpui::{
    App, AppContext, Bounds, Context, Entity, FocusHandle, Focusable, Global, Pixels, Render,
    StyleRefinement, Task, WeakEntity, Window, WindowBounds, WindowOptions, actions, div, point,
    prelude::*, px, size,
};
use trunkr_askpass::Prompter;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::sftp::{format_rate, format_size, visible_name};
use trunkr_core::ssh::SshRef;
use trunkr_core::unsaved::{At, Unsaved};
use trunkr_core::window_layout::Block;
use trunkr_sftp::engine::{Ask, ConflictAction, Endpoint, Engine, Snapshot, State};
use trunkr_ui::{
    Button, ButtonVariant, CardHandle, Checkbox, Choice, ChoiceKind, DialogOptions, IconButton,
    IconKind, OverlayHost, Pressed, Tip, chrome, flash_refused, hsla, open_dialog_handle, ui_font,
};

pub use column::{Column, Place, bindings as column_bindings};
pub use editor::bindings as editor_bindings;

use crate::window_chrome;
use crate::workspace::unsaved::{Done, NotBack};
use crate::workspace::{Message, Workspace};

actions!(workspace, [OpenSftp]);

/// For screenshots and check runs: the SFTP window with the left side at `local` and the right
/// on OpenSSH's own `sftp-server` of this device as its "host", at `remote` (the real protocol,
/// without ssh). Debug builds only.
#[cfg(debug_assertions)]
#[derive(Clone, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
#[action(namespace = workspace)]
pub struct OpenSftpTest {
    pub local: Option<String>,
    pub remote: Option<String>,
    /// Names on the left copied to the right once both are shown, as many times as listed.
    #[serde(default)]
    pub copy: Vec<String>,
    /// The right side connects to this SSH profile instead (over the real ssh).
    pub profile: Option<String>,
}

/// The window's title.
const TITLE: &str = "Copy files \u{2014} Trunkr";
/// The window's smallest size, which it also opens at on a small screen.
const MIN_SIZE: (f32, f32) = (720.0, 420.0);
/// How often the window looks for questions and transfer progress.
const TICK: Duration = Duration::from_millis(120);

/// The transfers, app-wide: they go on when the window closes.
#[derive(Default)]
pub struct SftpEngine(pub Engine);

impl Global for SftpEngine {}

/// Rows being dragged to the other side.
#[derive(Clone)]
pub struct DraggedFiles {
    pub side: usize,
    pub paths: Arc<[String]>,
    pub label: String,
}

impl Render for DraggedFiles {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        div()
            .px(px(8.0))
            .py(px(3.0))
            .rounded(trunkr_ui::rpx(6.0))
            .bg(hsla(t.bg_active))
            .border_1()
            .border_color(hsla(t.border))
            .font_family(ui_font())
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text))
            .child(self.label.clone())
    }
}

/// What answers the questions of connection `label`'s ssh: this window's dialogs.
fn prompter_for(tx: Sender<Question>, label: String) -> Prompter {
    crate::ssh_ask::prompter_for(tx, Question::Ssh, label)
}

/// Under this width the two sides stand one over the other: a pane beside others.
const STACK_BELOW: f32 = 620.0;

/// Notes in `width` how wide the view it lies in was drawn, and has it drawn again when that changed:
/// what a view shows by its width is one frame behind it.
fn measured<V: 'static>(
    width: &Rc<Cell<Pixels>>,
    cx: &mut Context<V>,
) -> impl IntoElement + use<V> {
    let (width, view) = (width.clone(), cx.entity_id());
    gpui::canvas(
        move |bounds, window, _| {
            if width.replace(bounds.size.width) != bounds.size.width {
                window.on_next_frame(move |_, cx| cx.notify(view));
            }
        },
        |_, _, _, _| (),
    )
    .absolute()
    .inset_0()
}

/// A question that waits for the user.
pub(crate) enum Question {
    Ssh(crate::ssh_ask::SshQuestion),
    Conflict {
        name: String,
        dest: String,
        is_dir: bool,
        answer: Sender<(ConflictAction, bool)>,
        /// Its transfer was cancelled meanwhile: nobody waits for the answer.
        cancelled: Arc<AtomicBool>,
    },
}

pub struct SftpWindow {
    columns: [Entity<Column>; 2],
    engine: Engine,
    snaps: Vec<Snapshot>,
    seen: u64,
    /// Where each transfer lands (location, folder): that folder is read again when it is done.
    landing: HashMap<u64, (String, String)>,
    editor: Option<Entity<editor::Editor>>,
    /// A file with a text from the last run, until its server is connected.
    to_put_back: Option<(SshRef, String, Unsaved, Done)>,
    /// The close was confirmed: unsaved edits go with the window.
    closing: bool,
    ask_tx: Sender<Question>,
    ask_rx: Receiver<Question>,
    /// A question's dialog is up: the next waits.
    asking: bool,
    /// The one about a taken name, and whether its transfer was cancelled meanwhile.
    conflict: Option<(CardHandle, Arc<AtomicBool>)>,
    transfer_scroll: gpui::ScrollHandle,
    overlay: Entity<OverlayHost>,
    focus: FocusHandle,
    /// Drawn in a pane of the main window (#940): no window of its own.
    embedded: bool,
    /// How wide it was drawn last.
    width: Rc<Cell<Pixels>>,
    _tick: Task<()>,
}

/// A server for the browser's right side.
#[derive(Clone)]
pub(crate) struct Host {
    pub to: SshRef,
    pub label: String,
    /// Shown first; `None`: the home folder there.
    pub folder: Option<String>,
}

impl Workspace {
    /// The SFTP browser (`openSftp`): the pane that shows it (#940), else its window; with
    /// `host`, the right side connects to it at once.
    pub(crate) fn open_sftp_to(
        &mut self,
        host: Option<Host>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.go_to_block_pane(Block::Sftp, window, cx) {
            return self.open_sftp_window(host, window, cx);
        }
        if let Some((view, host)) = self.sftp_view().zip(host) {
            let column = view.read(cx).columns[1].clone();
            cx.defer(move |cx| column.update(cx, |c, cx| c.connect_to(host, cx)));
        }
    }

    /// The SFTP window, opened or brought forward; with `host`, connected to it.
    pub(crate) fn open_sftp_window(
        &mut self,
        host: Option<Host>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(handle) = self.sftp_window()
            && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
        {
            // After this update: the column asks the workspace how to open the host.
            if let Some(host) = host {
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |w, _, cx| {
                        w.columns[1].update(cx, |c, cx| c.connect_to(host, cx));
                    });
                });
            }
            return;
        }
        let origin = window.bounds().origin + point(px(40.0), px(40.0));
        let mut bounds = Bounds { origin, size: size(px(1040.0), px(660.0)) };
        if let Some(area) = window.display(cx).map(|d| d.visible_bounds()) {
            let room = (f32::from(area.size.width), f32::from(area.size.height));
            let (w, h) = trunkr_core::tearoff::sftp_window_size(room, MIN_SIZE);
            bounds.size = size(px(w), px(h));
            let far = area.origin + point(area.size.width, area.size.height);
            bounds.origin.x = bounds.origin.x.min(far.x - bounds.size.width).max(area.origin.x);
            bounds.origin.y = bounds.origin.y.min(far.y - bounds.size.height).max(area.origin.y);
        }
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(window_chrome::titlebar(TITLE)),
            window_min_size: Some(size(px(MIN_SIZE.0), px(MIN_SIZE.1))),
            app_id: crate::linux_app_id(),
            ..WindowOptions::default()
        };
        let workspace = cx.entity().downgrade();
        let opened = cx.open_window(options, |window, cx| {
            cx.new(|cx| SftpWindow::new(workspace, host, false, window, cx))
        });
        match opened {
            Ok(handle) => self.set_sftp_window(Some(handle)),
            Err(e) => {
                log::error!("the SFTP window did not open: {e:#}");
                self.say(Message::failed(trunkr_core::sftp::NAME, "Its window did not open"), cx);
            }
        }
    }

    /// The SFTP browser with the file of `was` in its editor, that text as unsaved.
    pub(crate) fn put_back_in_sftp(
        &mut self,
        was: Unsaved,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: Done,
    ) {
        if self.go_to_block_pane(Block::Sftp, window, cx) {
            let Some(view) = self.sftp_view() else { return };
            let view = view.clone();
            return window.defer(cx, move |window, cx| {
                view.update(cx, |w, cx| w.put_back(was, window, cx, done));
            });
        }
        self.open_sftp_window(None, window, cx);
        let Some(handle) = self.sftp_window() else { return };
        // After this update: the column asks the workspace how to open the host.
        cx.defer(move |cx| {
            let _ = handle.update(cx, |w, window, cx| w.put_back(was, window, cx, done));
        });
    }

    pub(crate) fn open_sftp(&mut self, _: &OpenSftp, window: &mut Window, cx: &mut Context<Self>) {
        self.open_sftp_to(None, window, cx);
    }

    #[cfg(debug_assertions)]
    pub(crate) fn open_sftp_test(
        &mut self,
        a: &OpenSftpTest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_sftp_to(None, window, cx);
        let Some(handle) = self.sftp_window() else { return };
        let (local, remote, copy) = (a.local.clone(), a.remote.clone(), a.copy.clone());
        let profile = a.profile.clone();
        cx.defer(move |cx| {
            let _ = handle.update(cx, |w, _, cx| {
                w.columns[0].update(cx, |c, cx| c.show_local(local, cx));
                w.columns[1].update(cx, |c, cx| match profile {
                    Some(id) => c.connect(SshRef::Profile { id }, "profile".into(), cx),
                    None => c.show_test_server(remote, cx),
                });
            });
        });
        for (i, name) in copy.into_iter().enumerate() {
            cx.spawn(async move |_, cx| {
                let wait = Duration::from_millis(1500 + 1500 * i as u64);
                cx.background_executor().timer(wait).await;
                let _ = handle.update(cx, |w, window, cx| {
                    let left = w.columns[0].read(cx);
                    let Some(src) = left.place.as_ref().map(|p| p.fs.join(&left.path, &name))
                    else {
                        return;
                    };
                    w.copy_across(0, vec![src], None, window, cx);
                });
            })
            .detach();
        }
    }
}

impl SftpWindow {
    /// The browser in `window`: its own (`embedded` false), or the main window where a pane shows
    /// it (#940), whose overlay, keyboard and close stay the workspace's.
    pub(crate) fn new(
        workspace: WeakEntity<Workspace>,
        host: Option<Host>,
        embedded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let overlay = match OverlayHost::for_window(window, cx).filter(|_| embedded) {
            Some(overlay) => overlay,
            None => {
                let overlay = OverlayHost::install(window, cx);
                overlay.update(cx, |h, _| h.set_root_focus(focus.clone()));
                overlay
            }
        };
        if !embedded {
            // A side's button that had the keyboard goes with what it did: the side has it then.
            cx.on_focus_lost(window, |w, window, cx| {
                let near = window.focus_lost_restore_target(cx).filter(|near| *near != w.focus);
                window.focus(&near.unwrap_or_else(|| w.columns[0].focus_handle(cx)), cx);
            })
            .detach();
        }
        let me = cx.weak_entity();
        let (ask_tx, ask_rx) = mpsc::channel();
        let columns = [0, 1].map(|side| {
            let (me, workspace, ask_tx) = (me.clone(), workspace.clone(), ask_tx.clone());
            cx.new(|cx| Column::new(side, me, ask_tx, workspace, cx))
        });
        // Each side's button to copy names the other one.
        for (side, column) in columns.iter().enumerate() {
            cx.observe(column, move |w: &mut Self, _, cx| {
                let label = w.other_label(1 - side, cx);
                w.columns[1 - side].update(cx, |c, cx| c.set_other(label, cx));
            })
            .detach();
        }
        cx.observe_in(&columns[1], window, |w, _, window, cx| w.right_side_moved(window, cx))
            .detach();
        // The left side starts on this device; the right on the host asked for, or the hosts.
        columns[0].update(cx, |c, cx| c.show_local(None, cx));
        if !embedded {
            window.focus(&columns[0].read(cx).focus_handle(cx), cx);
        }
        let engine = cx.default_global::<SftpEngine>().0.clone();
        let tick = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this.update_in(cx, |w, window, cx| w.tick(window, cx)).is_err() {
                    return;
                }
            }
        });
        let w = SftpWindow {
            columns,
            engine,
            snaps: Vec::new(),
            seen: u64::MAX,
            landing: HashMap::new(),
            editor: None,
            to_put_back: None,
            closing: false,
            ask_tx,
            ask_rx,
            asking: false,
            conflict: None,
            transfer_scroll: gpui::ScrollHandle::new(),
            overlay,
            focus,
            embedded,
            width: Rc::default(),
            _tick: tick,
        };
        // Unsaved edits are not lost with the window: the editor is asked first. Embedded, the main
        // window's quit names them (`Workspace::unsaved_docs`).
        if !embedded {
            let me = cx.weak_entity();
            window.on_window_should_close(cx, move |window, cx| {
                me.update(cx, |w, cx| w.should_close(window, cx)).unwrap_or(true)
            });
        }
        if let Some(host) = host {
            // Once this window is built.
            let column = w.columns[1].clone();
            window.defer(cx, move |_, cx| column.update(cx, |c, cx| c.connect_to(host, cx)));
        }
        w
    }

    /// What asks about a taken name for a transfer started here.
    fn asker(&self) -> Ask {
        let tx = self.ask_tx.clone();
        Arc::new(move |q: trunkr_sftp::engine::Question| {
            let (answer, rx) = mpsc::channel();
            let cancelled = q.cancelled.clone();
            let question = Question::Conflict {
                name: q.name,
                dest: q.dest,
                is_dir: q.is_dir,
                answer,
                cancelled: cancelled.clone(),
            };
            if tx.send(question).is_err() {
                return (ConflictAction::Cancel, false);
            }
            // The transfer may be cancelled while its question is up: then it stops waiting, and the
            // dialog goes with the next tick.
            loop {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(answer) => return answer,
                    Err(mpsc::RecvTimeoutError::Timeout) if !cancelled.load(Ordering::Relaxed) => {}
                    Err(_) => return (ConflictAction::Cancel, false),
                }
            }
        })
    }

    /// The other side's name, if it can take a copy.
    pub fn other_label(&self, side: usize, cx: &App) -> Option<String> {
        let other = self.columns[1 - side].read(cx);
        other.can_receive().then(|| other.place.as_ref().map(|p| p.label.clone())).flatten()
    }

    /// Copies `sources` of side `from` into `dir` (the other side's folder without one).
    pub fn copy_across(
        &mut self,
        from: usize,
        sources: Vec<String>,
        dir: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let to = 1 - from;
        let Some(source) = self.columns[from].read(cx).place.clone() else { return };
        let target = self.columns[to].read(cx);
        let (Some(dest), true) = (target.place.clone(), target.can_receive()) else {
            flash_refused(window, cx, "Open a folder on the other side first");
            return;
        };
        let dir = dir.unwrap_or_else(|| target.path.clone());
        self.start(source, sources, dest, dir, cx);
    }

    /// Uploads files dropped from the system onto side `to`, folder `dir`.
    pub fn copy_from_disk(
        &mut self,
        sources: Vec<String>,
        to: usize,
        dir: String,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dest) = self.columns[to].read(cx).place.clone() else { return };
        self.start(Place::local(), sources, dest, dir, cx);
    }

    fn start(
        &mut self,
        from: Place,
        sources: Vec<String>,
        to: Place,
        dir: String,
        cx: &mut Context<Self>,
    ) {
        let endpoint =
            |p: &Place| Endpoint { fs: p.fs.clone(), label: p.label.clone(), id: p.id.clone() };
        let (from_end, to_end) = (endpoint(&from), endpoint(&to));
        let id = self.engine.start(from_end, sources, to_end, dir.clone(), self.asker());
        self.landing.insert(id, (to.id.clone(), dir));
        cx.notify();
    }

    /// The open file's name while it has unsaved changes: what quitting the app would lose.
    pub(crate) fn unsaved(&self, cx: &App) -> Option<String> {
        let editor = self.editor.as_ref()?.read(cx);
        editor.is_dirty().then(|| editor.name())
    }

    /// The open file's text while it is unsaved, for the next start.
    pub(crate) fn unsaved_text(&self, cx: &App) -> Option<Unsaved> {
        self.editor.as_ref()?.read(cx).unsaved_text(cx)
    }

    /// Opens the file `was` was typed into, that text over it as unsaved; one on a server once the
    /// right side is connected to that.
    pub(crate) fn put_back(
        &mut self,
        was: Unsaved,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: Done,
    ) {
        if let Some(open) = self.unsaved(cx) {
            return done(Err(NotBack::after(&open)), cx);
        }
        let At::Sftp { server, path } = was.at.clone() else { return };
        let Some((host, label)) = server else {
            return self.lay_back(Place::local(), path, was, window, cx, done);
        };
        let column = self.columns[1].clone();
        if let Some(Ok(place)) = column.read(cx).is_on(&host)
            && !place.fs.closed()
        {
            return self.lay_back(place, path, was, window, cx, done);
        }
        let folder = path.rsplit_once('/').map(|(folder, _)| folder);
        let folder = folder.map(|folder| if folder.is_empty() { "/" } else { folder }.to_owned());
        self.to_put_back = Some((host.clone(), path, was, done));
        column.update(cx, |c, cx| c.connect_to(Host { to: host, label, folder }, cx));
    }

    /// The right side changed: the file that waits for its server opens, or hears why it cannot.
    fn right_side_moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((host, ..)) = &self.to_put_back else { return };
        let Some(on) = self.columns[1].read(cx).is_on(host) else { return };
        let Some((_, path, was, done)) = self.to_put_back.take() else { return };
        match (on, self.unsaved(cx)) {
            (Err(why), _) => done(Err(NotBack::for_now(visible_name(&why))), cx),
            (_, Some(open)) => done(Err(NotBack::after(&open)), cx),
            (Ok(place), None) => self.lay_back(place, path, was, window, cx, done),
        }
    }

    fn lay_back(
        &mut self,
        place: Place,
        path: String,
        was: Unsaved,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: Done,
    ) {
        self.open_editor(place, path, window, cx);
        if let Some(editor) = &self.editor {
            editor.update(cx, |e, _| e.put_back(was, done));
        }
    }

    /// Whether it can go with nothing lost: no unsaved file, and no transfer waiting to ask about
    /// a name taken where it lands (#940: its pane closed).
    pub(crate) fn can_go(&self, cx: &App) -> bool {
        self.unsaved(cx).is_none() && self.landing.is_empty()
    }

    /// Opens `path` of this device in the editor.
    #[cfg(test)]
    pub(crate) fn edit_for_test(
        &mut self,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_editor(Place::local(), path, window, cx);
    }

    /// Types `text` into the open editor, as a key press would.
    #[cfg(test)]
    pub(crate) fn type_for_test(&self, text: &str, cx: &mut App) {
        if let Some(editor) = &self.editor {
            editor.update(cx, |e, cx| e.type_text(text, cx));
        }
    }

    /// The window's ×: unsaved edits are asked about first, the window staying until the answer.
    pub(crate) fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let changed = self.editor.clone().filter(|e| e.read(cx).is_dirty());
        let Some(editor) = changed.filter(|_| !self.closing) else { return true };
        let this = cx.weak_entity();
        editor.update(cx, |e, cx| {
            e.leave(window, cx, move |window, cx| {
                let _ = this.update(cx, |w, _| w.closing = true);
                window.remove_window();
            })
        });
        false
    }

    pub fn open_editor(
        &mut self,
        place: Place,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = cx.new(|cx| editor::Editor::new(place, path, window, cx));
        cx.subscribe_in(&editor, window, |this, _, event: &editor::Closed, window, cx| {
            this.editor = None;
            let (id, dir) = (event.location.clone(), event.dir.clone());
            for c in &this.columns {
                c.update(cx, |c, cx| {
                    if let Some(why) = event.why.clone() {
                        c.not_opened(&id, why, cx);
                    }
                    c.refresh_if_showing(&id, &dir, cx);
                });
            }
            window.focus(&this.columns[0].read(cx).focus_handle(cx), cx);
            cx.notify();
        })
        .detach();
        window.focus(&editor.read(cx).focus_handle(cx), cx);
        self.editor = Some(editor);
        cx.notify();
    }

    // ---- the tick -----------------------------------------------------------------------------

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Nobody waits for that answer any more: the question goes, and the next one comes.
        if let Some((card, _)) =
            self.conflict.take_if(|(_, cancelled)| cancelled.load(Ordering::Relaxed))
        {
            card.close(window, cx);
            self.asking = false;
        }
        if !self.asking
            && let Ok(q) = self.ask_rx.try_recv()
        {
            self.ask(q, window, cx);
        }
        let changes = self.engine.changes();
        let running = self.snaps.iter().any(|s| s.state == State::Running);
        if changes == self.seen && !running {
            return;
        }
        self.seen = changes;
        let snaps = self.engine.snapshot();
        // A finished transfer's folder is read again, once: also one that finished between two
        // looks, never seen running.
        for s in snaps.iter().filter(|s| s.state.finished()) {
            if let Some((id, dir)) = self.landing.remove(&s.id) {
                for c in &self.columns {
                    c.update(cx, |c, cx| c.refresh_if_showing(&id, &dir, cx));
                }
            }
        }
        self.snaps = snaps;
        cx.notify();
    }

    // ---- questions ----------------------------------------------------------------------------

    fn ask(&mut self, q: Question, window: &mut Window, cx: &mut Context<Self>) {
        match q {
            Question::Ssh(q) => {
                let this = cx.weak_entity();
                let done = move |cx: &mut App| {
                    let _ = this.update(cx, |w, cx| {
                        w.asking = false;
                        cx.notify();
                    });
                };
                self.asking = crate::ssh_ask::ask(q, window, cx, done);
            }
            // Asked no more.
            Question::Conflict { cancelled, .. } if cancelled.load(Ordering::Relaxed) => {}
            Question::Conflict { name, dest, is_dir, answer, cancelled } => {
                let card = self.ask_conflict(name, dest, is_dir, answer, window, cx);
                self.asking = card.is_some();
                self.conflict = card.map(|card| (card, cancelled));
            }
        }
    }

    fn ask_conflict(
        &mut self,
        name: String,
        dest: String,
        is_dir: bool,
        answer: Sender<(ConflictAction, bool)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<CardHandle> {
        let all = cx.new(|_| ApplyToAll(false));
        // Esc and Enter skip: the one answer that loses nothing and lets the rest run on.
        // Replace, the destructive one, sits away from the primary corner.
        let mut opts = DialogOptions::new(
            format!("“{}” already exists", trunkr_core::sftp::visible_name(&name)),
            vec![
                Choice::new("Cancel transfer", ChoiceKind::Normal, ConflictAction::Cancel),
                Choice::new("Replace", ChoiceKind::Danger, ConflictAction::Replace),
                Choice::new("Keep both", ChoiceKind::Normal, ConflictAction::KeepBoth),
                Choice::new("Skip", ChoiceKind::Primary, ConflictAction::Skip),
            ],
        );
        let what = if is_dir { "A folder" } else { "A file" };
        let folder = dest.rsplit_once(['/', '\\']).map_or(dest.as_str(), |(dir, _)| dir);
        let folder = trunkr_core::sftp::visible_name(folder);
        opts.body = Some(format!("{what} with this name is already in {folder}.").into());
        opts.content = Some(all.clone().into());
        opts.dismiss = 3;
        opts.focus = 3;
        opts.width = 560.0;
        // #926: it comes mid-transfer, also behind another app; Replace overwrites.
        opts.guarded = true;
        let this = cx.weak_entity();
        open_dialog_handle(window, cx, opts, move |action, _, cx| {
            let for_all = all.read(cx).0 && !matches!(action, ConflictAction::Cancel);
            let _ = answer.send((action, for_all));
            let _ = this.update(cx, |w, cx| {
                (w.asking, w.conflict) = (false, None);
                cx.notify();
            });
        })
    }

    // ---- drawing ------------------------------------------------------------------------------

    fn render_transfers(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if self.snaps.is_empty() {
            return None;
        }
        let any_done = self.snaps.iter().any(|s| s.state.finished());
        let rows: Vec<gpui::AnyElement> =
            self.snaps.iter().map(|s| self.render_transfer(s, t, cx)).collect();
        let clear = Button::new("sftp-clear", "Clear finished")
            .variant(ButtonVariant::Text)
            .on_press(cx.listener(|w, _: &Pressed, _, cx| {
                w.engine.clear_finished();
                w.snaps.retain(|s| !s.state.finished());
                cx.notify();
            }));
        let head = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(tokens::SIDE_HEAD_H))
            .pl(px(tokens::SPACE_MD))
            .pr(px(tokens::SPACE_XS))
            .text_size(px(tokens::UI_FONT_XS))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(hsla(t.text_dim))
            .child("Transfers")
            .when(any_done, |d| d.child(clear));
        Some(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .max_h(px(200.0))
                .mx(px(tokens::SPACE_SM))
                .mb(px(tokens::SPACE_SM))
                .pb(px(tokens::SPACE_XS))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
                .bg(hsla(t.bg_elev))
                .overflow_hidden()
                .child(head)
                .child(
                    trunkr_ui::ScrollArea::new("sftp-transfer-rows", &self.transfer_scroll)
                        .fit()
                        .children(rows),
                )
                .into_any_element(),
        )
    }

    fn render_transfer(
        &self,
        s: &Snapshot,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let fraction = match s.bytes_total {
            Some(total) if total > 0 => (s.bytes_done as f32 / total as f32).clamp(0.0, 1.0),
            Some(_) if s.state == State::Done => 1.0,
            _ => 0.0,
        };
        let files = match s.files_total {
            // Its size says how far it is.
            Some(1) if s.bytes_total.is_some() => None,
            Some(total) => Some(format!("{} of {total} files", s.files_done)),
            None => Some(format!("Preparing\u{2026} {} found", s.files_found)),
        };
        let status = match s.state {
            State::Queued => "Waiting".to_string(),
            State::Running => {
                let bytes = s.bytes_total.map(|b| {
                    format!("{} of {}", format_size(s.bytes_done as f64), format_size(b as f64))
                });
                let rate = (s.bytes_per_sec > 0.0).then(|| format_rate(s.bytes_per_sec));
                let parts: Vec<String> = [files, bytes, rate].into_iter().flatten().collect();
                parts.join(" \u{b7} ")
            }
            State::Done if s.skipped + s.failed == 0 => "Done".into(),
            State::Done => format!("Done \u{b7} {} skipped \u{b7} {} failed", s.skipped, s.failed),
            State::Failed => failed_status(s.error.as_deref()),
            State::Cancelled => "Cancelled".into(),
        };
        let colour = match s.state {
            State::Failed => t.danger,
            State::Done => t.text_dim,
            _ => t.text,
        };
        let bar = div()
            .w(px(120.0))
            .flex_none()
            .h(px(4.0))
            .rounded(trunkr_ui::rpx(2.0))
            .bg(hsla(t.button()))
            .child(
                div()
                    .h_full()
                    .rounded(trunkr_ui::rpx(2.0))
                    .w(gpui::relative(fraction))
                    .bg(hsla(colour)),
            );
        let id = s.id;
        let cancel = (!s.state.finished()).then(|| {
            let button = IconButton::close(("sftp-cancel-transfer", id as usize), IconKind::Nav)
                .on_press(cx.listener(move |w, _: &Pressed, _, cx| {
                    w.engine.cancel(id);
                    cx.notify();
                }));
            Tip::new(("sftp-cancel-tip", id as usize), "Cancel", button).flex_none()
        });
        // Its room stays, or the bars of the rows would not stand below each other.
        let cancel = div().flex().flex_none().w(px(tokens::SPACE_XL)).children(cancel);
        let what = trunkr_core::sftp::visible_name(&s.label);
        let way = format!("{} \u{2192} {}", s.from_label, s.to_label);
        let status_colour = if s.state == State::Failed { t.danger } else { t.text_dim };
        let line = div()
            .id(("sftp-transfer", id as usize))
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_MD))
            .h(px(tokens::ROW_H))
            .pl(px(tokens::SPACE_MD))
            .pr(px(tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_SM))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .items_baseline()
                    .gap(px(tokens::SPACE_SM))
                    .child(
                        trunkr_ui::cut_text(("sftp-transfer-what", id as usize), what)
                            .flex_initial()
                            .text_color(hsla(t.text)),
                    )
                    .child(
                        trunkr_ui::cut_text(("sftp-transfer-way", id as usize), way)
                            .flex_initial()
                            .text_size(px(tokens::UI_FONT_XS))
                            .text_color(hsla(t.text_faint)),
                    ),
            )
            .child(bar)
            .child(
                trunkr_ui::cut_text(("sftp-transfer-status", id as usize), status)
                    .flex_1()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(status_colour)),
            )
            .child(cancel);
        match s.notes.is_empty() {
            true => line.into_any_element(),
            false => {
                Tip::new(("sftp-notes", id as usize), notes_tip(&s.notes), line).into_any_element()
            }
        }
    }
}

/// A failed transfer's status. Its error may name what the server sent (#921), shown as the file
/// list shows it.
fn failed_status(error: Option<&str>) -> String {
    format!("Failed: {}", trunkr_core::sftp::visible_name(error.unwrap_or_default()))
}

/// A transfer's notes, one a line, each shown as [`failed_status`] shows an error.
fn notes_tip(notes: &[String]) -> String {
    let notes: Vec<String> = notes.iter().map(|n| trunkr_core::sftp::visible_name(n)).collect();
    notes.join("\n")
}

/// The conflict dialog's "Apply to all" box.
struct ApplyToAll(bool);

impl Render for ApplyToAll {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let checked = self.0;
        let this = cx.weak_entity();
        div().mb(px(tokens::SPACE_LG)).child(
            Checkbox::new("sftp-apply-all", checked)
                .dense()
                .title("Do the same for every other conflict in this transfer")
                .on_toggle(move |on, _, cx| {
                    let _ = this.update(cx, |a, cx| {
                        a.0 = *on;
                        cx.notify();
                    });
                }),
        )
    }
}

impl Render for SftpWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let transfers = self.render_transfers(&t, cx);
        // The window's title bar (`body.sftp-window .settings-header`): it moves the window.
        let header = window_chrome::drag_bar(&t, window_chrome::TITLE_BAR_HEIGHT, 12.0, window)
            .gap(px(tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_MD))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .child(crate::icons::mark(16.0))
            .child(trunkr_core::sftp::NAME);
        // In a window of its own the two sides are cards on the ground, as the panes are; in a pane
        // they are the pane's, the ground between them. Cached: a transfer's tick draws the transfer
        // rows again, not every row of both sides (#416).
        let stacked = (1.0..STACK_BELOW).contains(&f32::from(self.width.get()));
        let side = |column: &Entity<Column>| {
            let cached = column.clone().cached(StyleRefinement::default().size_full());
            div()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .bg(hsla(t.bg))
                .when(!self.embedded, |d| {
                    d.border(trunkr_ui::line())
                        .border_color(hsla(t.border))
                        .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
                        .overflow_hidden()
                })
                .child(cached)
        };
        let columns = div()
            .relative()
            .flex()
            .when(stacked, |d| d.flex_col())
            .flex_1()
            .min_h(px(0.0))
            .gap(px(tokens::SPACE_SM))
            .when(self.embedded, |d| d.bg(hsla(t.ground)))
            .when(!self.embedded, |d| d.px(px(tokens::SPACE_SM)).pb(px(tokens::SPACE_SM)))
            .child(measured(&self.width, cx))
            .child(side(&self.columns[0]))
            .child(side(&self.columns[1]));
        // Everything under the title bar. The editor lies over all of it (`.sf-editor`, inset 0),
        // never over the title bar and the window's buttons in it.
        let body = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .child(columns)
            .children(transfers)
            .children(self.editor.clone().map(|e| {
                div()
                    .id("sftp-editor-layer")
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .occlude()
                    .bg(hsla(t.ground))
                    // As the cards it covers.
                    .when(self.embedded, |d| d.child(e.clone()))
                    .when(!self.embedded, |d| {
                        d.px(px(tokens::SPACE_SM)).pb(px(tokens::SPACE_SM)).child(
                            div()
                                .size_full()
                                .border(trunkr_ui::line())
                                .border_color(hsla(t.border))
                                .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
                                .overflow_hidden()
                                .child(e),
                        )
                    })
            }));
        let content = div()
            .track_focus(&self.focus)
            .key_context("Sftp")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(hsla(t.ground))
            .font_family(ui_font())
            .text_color(hsla(t.text));
        // Embedded, the card is the browser's: no title bar of a window.
        if self.embedded {
            let content = content.debug_selector(|| "sftp-view".to_owned()).child(body);
            return content.into_any_element();
        }
        let me = cx.weak_entity();
        trunkr_ui::window_root(content.child(header).child(body), &self.overlay)
            .children(window_chrome::frame(window, &t, None, move |window, cx| {
                me.update(cx, |w, cx| w.should_close(window, cx)).unwrap_or(true)
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #921: WHEN an SFTP transfer fails or notes something about a server name that holds
    /// control or bidi characters, THEN its row and its tooltip show those characters as visible
    /// marks, as the file list does.
    #[test]
    fn a_transfers_error_and_notes_show_a_servers_controls() {
        let name = "a\u{202e}gpj.exe\nx";
        // The RLO spelled out as a backslash and its code, the newline as its picture.
        let shown =
            format!("a{}u{{202E}}gpj.exe{}x", char::from(92), char::from_u32(0x240a).unwrap());
        let error = format!("Could not create the folder {name}");
        assert_eq!(
            failed_status(Some(&error)),
            format!("Failed: Could not create the folder {shown}")
        );
        let notes = [format!("kept as {name}"), "broken links (2)".to_owned()];
        assert_eq!(notes_tip(&notes), format!("kept as {shown}\nbroken links (2)"));
    }
}
