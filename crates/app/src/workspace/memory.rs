//! The right panel's Memory tab: a read and write view over the notes Claude Code keeps for itself,
//! `<profile>/projects/<cwd>/memory/*.md`. One bucket (profile × project) at a time, the active
//! pane's unless the user picked another from the header, or All of them merged. The list is the
//! panel; the open note is a document over the panes (#1215), [`NoteDoc`]. Where a note lives and
//! what may be written is `trunkr_pulse::memory` and `notes`; this module addresses buckets by
//! [`BucketRef`], never by a path.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gpui::{
    AnyElement, AnyView, App, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle,
    Focusable, FontWeight, KeyBinding, KeyDownEvent, MouseButton, MouseDownEvent, Render,
    ScrollHandle, SharedString, Stateful, StyledText, Subscription, Task, TextRun, WeakEntity,
    Window, actions, div, prelude::*, px, relative,
};
use serde_json::Value;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::{epoch_ms, epoch_now_ms};
use trunkr_core::file_stamp::FileStamp;
use trunkr_core::folder_move::Past;
use trunkr_core::home::age;
use trunkr_core::layout::PaneId;
use trunkr_core::markdown::{self, Block, Link, Rich};
use trunkr_core::projects::project_name;
use trunkr_core::server_place::ServerPlace;
use trunkr_core::sftp::visible_name;
use trunkr_core::text_eol::Eol;
use trunkr_core::unsaved::{At, Unsaved};
use trunkr_git::agent_folder::checkout_of;
use trunkr_git::folder_move::RENAMING;
use trunkr_pulse::memory::sync::signature;
use trunkr_pulse::memory::{
    Bucket, BucketRef, Profile, create_memory_note, delete_memory_note, group_buckets,
    list_memory_buckets, mangle_project_dir, memory_dir_for, move_memory_note,
};
use trunkr_pulse::notes::{
    Expect, Graph, Note, NoteError, Stamp, normalize_slug, note_path_in, read_graph_from_dir,
    read_note_from_dir, search_notes_in_dir, slug_refusal, strip_frontmatter, write_note_in_dir,
};
use trunkr_pulse::send::note_line;
use trunkr_ui::{
    Button, ButtonVariant, Choice, ChoiceKind, DialogOptions, IconButton, IconKind, MenuFamily,
    MenuItem, Pressed, Problem, RowKey, ScrollArea, Size, TextField, TextFieldEvent,
    TextFieldOptions, TextInput, Tip, chrome, confirm, flash, flash_result, hsla, open_dialog,
    open_menu, pressable, tabbing_in,
};

use super::Workspace;
use super::about::note_card;
use super::send::AgentPane;
use super::side_panel::{DocEvent, DrawnAt, SideContext, SideTabView, is_asked};
use super::unsaved::NotBack;
use crate::config::AppConfig;
use crate::doc_head::{DocHead, EDGE, SAVE_TIP, close_tip, save_button};
use crate::editor_dialogs::{Conflict, Leave, ask_conflict, ask_save, unmark};
use crate::folder_move::is_kept_under_way;
use crate::icons::{self, icon};
use crate::list_keys::ListKeys;

pub(super) mod moved;

actions!(memory, [SaveNote, LeaveNote]);

/// How often the open folder is looked at.
// shortcut: a 1 s poll of one small folder; a file watcher if that ever shows in a profile.
const WATCH_EVERY: Duration = Duration::from_millis(1000);
/// The full-text search waits for the typing to pause.
const SEARCH_DELAY: Duration = Duration::from_millis(150);
/// Esc leads out of the open note to the list, Ctrl+S saves it. Bound with the app's own keys
/// (`bind_all_keys`), so a live rebinding, which clears every binding, keeps them.
pub(crate) fn bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("escape", LeaveNote, Some("NoteDoc")),
        KeyBinding::new("secondary-s", SaveNote, Some("NoteDoc")),
    ]
}

/// The All view: every bucket's notes in one list. A row keeps the bucket it came from.
#[derive(Default)]
struct AllView {
    refs: HashMap<String, BucketRef>,
    /// Every bucket's own notes: a wikilink names a note of the bucket it is written in.
    slugs: HashMap<BucketRef, HashSet<String>>,
}

/// The note open as the document.
struct OpenNote {
    slug: String,
    /// The bucket it was read from: in All that is not the panel's (#824).
    at: BucketRef,
    raw: String,
    /// The version read; `None` when the read failed, which refuses every save rather than
    /// guessing one (#541).
    stamp: Option<Stamp>,
    editing: bool,
    /// What the last save or reload failed at, under the note's bar until the next one.
    problem: Problem,
}

/// A way to another bucket that waits for a note to be saved, asked for at context `generation`.
struct Move {
    generation: u64,
    next: Option<BucketRef>,
    cwd: Option<String>,
}

pub struct MemoryPanel {
    /// Who runs the panes a note can be sent to.
    workspace: WeakEntity<Workspace>,
    profiles: Vec<Profile>,
    buckets: Vec<Bucket>,
    home: Option<String>,
    /// The bucket on screen; `None` without a pane.
    bucket: Option<BucketRef>,
    /// The bucket of the checkout the user is in, and the folder it is kept for: its repository's
    /// own, whichever worktree that is.
    pane_bucket: Option<BucketRef>,
    pane_cwd: Option<String>,
    /// What the user's projects are called, by the folder name Claude Code keeps their notes under.
    names: HashMap<String, String>,
    /// The user is in a server's folder, whose notes are on that server.
    there: bool,
    /// The name of the project the user is in.
    here: Option<String>,
    all: Option<AllView>,
    graph: Graph,
    search: Entity<TextInput>,
    query: String,
    /// The full-text hits of the last search; `None` while none is in.
    matches: Option<HashSet<String>>,
    list: ScrollHandle,
    /// The keyboard in it: a note by its id.
    keys: ListKeys<String>,
    /// What the last action on a note here failed at, under the header until the next one.
    problem: Problem,
    open: Option<OpenNote>,
    editor: Entity<TextInput>,
    doc: Entity<NoteDoc>,
    /// Where the open note lies over the panes.
    doc_at: DrawnAt,
    /// What the window was told last of its unsaved edit.
    told_unsaved: bool,
    shown: bool,
    /// Counts the contexts followed: an answer about unsaved changes from before the last one is
    /// out of date (#890).
    follow_gen: u64,
    /// The bucket the user did not want to go to over an unsaved edit: not asked again until the
    /// panel stands elsewhere, or the pane does, and gone to once the edit is out of the way
    /// ([`Self::move_on`]).
    declined: Option<Option<BucketRef>>,
    watching: Option<PathBuf>,
    _watch: Option<Task<()>>,
    _load: Option<Task<()>>,
    _lookup: Option<Task<()>>,
    _buckets: Option<Task<()>>,
    /// The bucket key "Sync Claude memory" stands for (#280), for the bucket it was looked up
    /// for: a saved workspace's whose memory it is, else a picked folder's; `None` where its
    /// folder cannot be picked. Looked up off the UI thread ([`MemoryPanel::find_sync_key`]).
    sync_key: Option<(BucketRef, Option<String>)>,
    _sync_key: Option<Task<()>>,
    _events: [Subscription; 3],
}

impl EventEmitter<DocEvent> for MemoryPanel {}

impl MemoryPanel {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            let mut input = TextInput::new(false, "", cx);
            input.set_placeholder("Search notes…".into(), cx);
            input
        });
        let editor = cx.new(|cx| TextInput::new(true, "", cx));
        let events = [
            cx.subscribe(&search, |this, _, e: &TextFieldEvent, cx| {
                if *e == TextFieldEvent::Changed {
                    this.search_changed(cx);
                }
            }),
            // The dirty dot and Save follow every keystroke.
            cx.subscribe(&editor, |this, _, _: &TextFieldEvent, cx| this.changed(cx)),
            // An agent wrote the project note, or the user did.
            cx.observe_global::<AppConfig>(|_, cx| cx.notify()),
        ];
        let panel = cx.weak_entity();
        let doc = cx.new(|cx| NoteDoc {
            panel,
            focus: cx.focus_handle(),
            body: ScrollHandle::new(),
            parsed: None,
        });
        cx.observe_in(&doc, window, |this, _, window, cx| this.move_on_later(window, cx)).detach();
        let keys = ListKeys::new(cx);
        let note = doc.read(cx).focus.clone();
        for focus in [&note, &keys.focus] {
            cx.on_focus_out(focus, window, |this, _, window, cx| this.move_on_later(window, cx))
                .detach();
        }
        MemoryPanel {
            workspace,
            profiles: Vec::new(),
            buckets: Vec::new(),
            home: trunkr_config::paths::home_dir().map(|h| h.to_string_lossy().into_owned()),
            bucket: None,
            pane_bucket: None,
            pane_cwd: None,
            names: HashMap::new(),
            there: false,
            here: None,
            all: None,
            graph: Graph::default(),
            search,
            query: String::new(),
            matches: None,
            list: ScrollHandle::new(),
            keys,
            problem: Problem::default(),
            open: None,
            editor,
            doc,
            doc_at: DrawnAt::default(),
            told_unsaved: false,
            shown: false,
            follow_gen: 0,
            declined: None,
            watching: None,
            _watch: None,
            _load: None,
            _lookup: None,
            _buckets: None,
            sync_key: None,
            _sync_key: None,
            _events: events,
        }
    }

    /// Repaints the panel and the open note. The note is told by its id and never updated: its own
    /// Esc and Ctrl+S come here from inside its update.
    fn changed(&mut self, cx: &mut Context<Self>) {
        gpui::App::notify(cx, self.doc.entity_id());
        if self.open.is_some() && self.dirty(cx) != self.told_unsaved {
            self.report(false, cx);
        }
        cx.notify();
    }

    /// The editor holds text the note on disk does not. Line breaks do not count: the editor holds
    /// every one as `\n`, as a text area does.
    fn dirty(&self, cx: &App) -> bool {
        self.open.as_ref().is_some_and(|o| {
            o.editing && self.editor.read(cx).text().as_ref() != as_edited(&o.raw).as_ref()
        })
    }

    /// The open note's name while its edit is unsaved: what quitting would lose.
    pub(super) fn unsaved(&self, cx: &App) -> Option<String> {
        self.open.as_ref().filter(|_| self.dirty(cx)).map(|o| o.slug.clone())
    }

    /// The open note's text while its edit is unsaved, for the next start.
    pub(super) fn unsaved_text(&self, cx: &App) -> Option<Unsaved> {
        let open = self.open.as_ref().filter(|_| self.dirty(cx))?;
        let BucketRef { profile, project } = open.at.clone();
        Some(Unsaved {
            at: At::Note { profile, project, slug: open.slug.clone() },
            text: self.editor.read(cx).content().to_owned(),
            seen: open.stamp.map_or(FileStamp::Absent, |stamp| stamp.kept()),
            eol: Eol::Lf,
            bom: false,
        })
    }

    /// Opens the note `was` was typed into, that text in its editor as unsaved. The panel stays on
    /// that note's bucket, as if the user had stayed for it, and then goes where they are, which
    /// `context` says.
    pub(super) fn put_back(
        &mut self,
        was: &Unsaved,
        context: &SideContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), NotBack> {
        if self.dirty(cx) {
            let slug = self.open.as_ref().map(|open| open.slug.clone()).unwrap_or_default();
            return Err(NotBack::after(&self.title_of(&slug)));
        }
        let At::Note { profile, project, slug } = was.at.clone() else { return Ok(()) };
        self.set_context(context, window, cx);
        let mut at = BucketRef { profile, project };
        let read = |at: &BucketRef| self.dir_of(at).and_then(|dir| read_note_from_dir(&dir, &slug));
        let read = read(&at).or_else(|| {
            // Its project's folder got another name since.
            at.project = renames(cx).name_now(&at.project, mangle_project_dir);
            read(&at)
        });
        let Some((raw, stamp)) = read else {
            return Err(NotBack::for_good("the note is gone"));
        };
        self.show_bucket(Some(at.clone()), cx);
        if self.bucket != self.pane_bucket {
            self.declined = Some(self.pane_bucket.clone());
        }
        let mut problem = Problem::default();
        let mut stamp = Some(stamp);
        if stamp.map(|stamp| stamp.kept()) != Some(was.seen) {
            // A save asks: it is another note by now.
            stamp = Some(Stamp::of_none());
            problem.set("The note changed since. Save asks first");
        }
        self.keys.mark(slug.clone());
        self.open = Some(OpenNote { slug, at, raw, stamp, editing: false, problem });
        self.rewatch(cx);
        self.report(true, cx);
        self.edit(window, cx);
        self.editor.update(cx, |e, cx| e.replace_text(&was.text, cx));
        self.changed(cx);
        Ok(())
    }

    fn dir_of(&self, r: &BucketRef) -> Option<PathBuf> {
        memory_dir_for(r, &self.profiles).ok()
    }

    // ---- what the panel looks at ----

    /// Follows the checkout the user is in. The same bucket again keeps the open note, any edit and
    /// the All view, and only refreshes: a context comes again whenever the panel is shown or
    /// hidden. Another bucket asks about an unsaved edit first.
    fn follow(&mut self, context: &SideContext, window: &mut Window, cx: &mut Context<Self>) {
        self.follow_gen += 1;
        let generation = self.follow_gen;
        self.profiles = profiles(cx);
        self.there = context.files.as_deref().and_then(ServerPlace::of_text).is_some();
        self.here = context.project.clone();
        let folder = context.folder.as_ref().map(|p| p.to_string_lossy().into_owned());
        // Claude Code keeps one memory for a repository, whichever of its worktrees it runs in.
        let cwd = folder.map(|folder| match checkout_of(&folder) {
            Some(own) => own.to_string_lossy().into_owned(),
            None => folder,
        });
        let project = cwd.as_deref().map(mangle_project_dir).filter(|p| !p.is_empty());
        self.names = project_names(cx);
        if let Some((bucket, name)) = project.clone().zip(context.project.clone()) {
            self.names.insert(bucket, name);
        }
        let profile = context.account.clone().unwrap_or_else(|| "default".into());
        let next = project.map(|project| BucketRef { profile, project });
        if next == self.bucket {
            self.declined = None;
            self.pane_cwd = cwd;
            self.pane_bucket = next;
            self.reload_buckets(cx);
            self.reload(cx);
            self.rewatch(cx);
            return;
        }
        if !self.dirty(cx) {
            self.switch_to(next, cwd, cx);
            return;
        }
        if self.declined.as_ref() == Some(&next) {
            return;
        }
        let slug = self.open.as_ref().map(|o| o.slug.clone()).unwrap_or_default();
        let this = cx.weak_entity();
        let within = Some(self.doc_at.within());
        ask_save(&self.title_of(&slug), true, within, window, cx, move |choice, window, cx| {
            let _ = this
                .update(cx, |p, cx| p.switch_answered(generation, choice, next, cwd, window, cx));
        });
    }

    /// The question about unsaved changes was answered, for the move to `next`, asked at context
    /// `generation`.
    fn switch_answered(
        &mut self,
        generation: u64,
        choice: Leave,
        next: Option<BucketRef>,
        cwd: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Another context came while this dialog was up (two dialogs stack): that one decides;
        // this one's folder is out of date (#890).
        if self.follow_gen != generation {
            return;
        }
        let stay = match choice {
            // Cancel abandons the switch, not the note.
            Leave::Stay => {
                self.declined = Some(next.clone());
                true
            }
            Leave::DontSave => false,
            // A save that fails keeps the edit, and the panel where it was. One that asks first, as
            // the note changed on disk, goes on by that answer.
            Leave::Save => {
                let then = Move { generation, next: next.clone(), cwd: cwd.clone() };
                !self.save(Some(then), window, cx)
            }
        };
        if !stay {
            self.switch_to(next, cwd, cx);
            return;
        }
        // The panel stays on the note but knows where the user is now: the bucket menu marks it,
        // the way there later.
        self.pane_bucket = next;
        self.pane_cwd = cwd;
        self.changed(cx);
    }

    /// The switch that waited for a note to be saved, unless another context came since.
    fn go_on(&mut self, then: Option<Move>, cx: &mut Context<Self>) {
        if let Some(to) = then.filter(|to| to.generation == self.follow_gen) {
            self.switch_to(to.next, to.cwd, cx);
        }
    }

    /// [`Self::move_on`], after what goes on now: the edit may be saved only to open another note.
    fn move_on_later(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.declined.is_some() {
            cx.defer_in(window, Self::move_on);
        }
    }

    /// Goes to the notes of where the user is, once the one they stayed for is saved or closed.
    /// Never away from under their hands: while the keyboard is in the note or in the panel, it
    /// waits.
    fn move_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let writes = self.doc.read(cx).focus.contains_focused(window, cx)
            || self.keys.focus.contains_focused(window, cx);
        if self.dirty(cx) || (self.open.is_some() && writes) || is_asked(window, cx) {
            return;
        }
        // Said as the user stayed, with the folder.
        if self.declined.take().is_some_and(|next| next == self.pane_bucket) {
            self.switch_to(self.pane_bucket.clone(), self.pane_cwd.clone(), cx);
        }
    }

    fn switch_to(&mut self, next: Option<BucketRef>, cwd: Option<String>, cx: &mut Context<Self>) {
        self.pane_bucket = next.clone();
        self.pane_cwd = cwd;
        self.reload_buckets(cx);
        self.show_bucket(next, cx);
    }

    /// A bucket the user picked from the header, as opposed to the active pane's.
    fn pick(&mut self, r: BucketRef, window: &mut Window, cx: &mut Context<Self>) {
        self.after_question(window, cx, move |p, _, cx| p.show_bucket(Some(r), cx));
    }

    /// Puts `r`'s list on screen, the open note closed. The search, if any, runs again there.
    fn show_bucket(&mut self, r: Option<BucketRef>, cx: &mut Context<Self>) {
        self.all = None;
        self.bucket = r;
        self.declined = None;
        self.close_now(cx);
        self.problem.clear();
        self.graph = Graph::default();
        self.reload(cx);
        self.rewatch(cx);
        self.search_changed(cx);
        self.find_sync_key(cx);
    }

    /// Looks up which bucket key "Sync Claude memory" stands for in the bucket on screen (#280):
    /// by its folder as the newest transcript names it, or the pane's own. The manager asks the
    /// disk for it, off the UI thread. Nothing while memory sync does not run.
    fn find_sync_key(&mut self, cx: &mut Context<Self>) {
        if !cx.try_global::<crate::sync::SettingsSync>().is_some_and(|s| s.memory) {
            return;
        }
        let Some(r) = self.bucket.clone().filter(|_| self.all.is_none()) else { return };
        let Some(dir) = self.dir_of(&r) else { return };
        let listed = self.buckets.iter().find(|b| b.id == r).and_then(|b| b.cwd.clone());
        let panes = self.pane_cwd.clone().filter(|_| self.pane_bucket.as_ref() == Some(&r));
        let (profile, cwd) = (r.profile.clone(), listed.or(panes));
        let task =
            crate::sync::run(cx, move |m| m.memory_panel_key(&profile, &dir, cwd.as_deref()));
        self._sync_key = Some(cx.spawn(async move |this, cx| {
            let key = task.await.flatten();
            let _ = this.update(cx, |p, _| p.sync_key = Some((r, key)));
        }));
    }

    /// The All view: one list merged from every bucket on disk, each row naming its project. The
    /// view Claude Code cannot produce for itself. A snapshot: nothing is watched.
    fn show_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.after_question(window, cx, |p, _, cx| {
            p.close_now(cx);
            p.all = Some(AllView::default());
            p.problem.clear();
            p.graph = Graph::default();
            p.rewatch(cx);
            p.load_all(cx);
            p.search_changed(cx);
        });
    }

    fn load_all(&mut self, cx: &mut Context<Self>) {
        let (profiles, past) = (self.profiles.clone(), renames(cx));
        let task = cx.background_executor().spawn(async move {
            let buckets = list_memory_buckets(&profiles, &past);
            let mut all = AllView::default();
            let mut notes: Vec<Note> = Vec::new();
            for b in &buckets {
                let Ok(dir) = memory_dir_for(&b.id, &profiles) else { continue };
                let graph = read_graph_from_dir(&dir);
                let own = graph.notes.iter().filter(|n| !n.ghost).map(|n| n.slug.clone());
                all.slugs.insert(b.id.clone(), own.collect());
                for n in graph.notes.into_iter().filter(|n| !n.ghost) {
                    // The first bucket wins a name both have; the row says which.
                    if all.refs.contains_key(&n.slug) {
                        continue;
                    }
                    all.refs.insert(n.slug.clone(), b.id.clone());
                    notes.push(n);
                }
            }
            (buckets, all, notes)
        });
        self._load = Some(cx.spawn(async move |this, cx| {
            let (buckets, all, notes) = task.await;
            let _ = this.update(cx, |p, cx| {
                if p.all.is_none() {
                    return;
                }
                p.buckets = buckets;
                p.all = Some(all);
                p.graph = Graph { notes, ..Graph::default() };
                p.changed(cx);
            });
        }));
    }

    fn reload_buckets(&mut self, cx: &mut Context<Self>) {
        let (profiles, past) = (self.profiles.clone(), renames(cx));
        let list = async move { list_memory_buckets(&profiles, &past) };
        let task = cx.background_executor().spawn(list);
        self._buckets = Some(cx.spawn(async move |this, cx| {
            let buckets = task.await;
            let _ = this.update(cx, |p, cx| {
                p.buckets = buckets;
                p.find_sync_key(cx);
                p.changed(cx);
            });
        }));
    }

    /// Reads the bucket's notes again. The open note follows: re-read when nothing is being
    /// edited, closed when it is gone; an edit is never touched, only a clean one takes the
    /// new text (#541).
    fn reload(&mut self, cx: &mut Context<Self>) {
        if self.waits_for_its_name(cx) {
            return;
        }
        let Some(r) = self.bucket.clone().filter(|_| self.all.is_none()) else {
            self.changed(cx);
            return;
        };
        let Some(dir) = self.dir_of(&r) else {
            self.graph = Graph::default();
            self.changed(cx);
            return;
        };
        let task = cx.background_executor().spawn(async move { read_graph_from_dir(&dir) });
        self._load = Some(cx.spawn(async move |this, cx| {
            let graph = task.await;
            let _ = this.update(cx, |p, cx| {
                // A switch landed meanwhile: this is another bucket's list.
                if p.bucket.as_ref() != Some(&r) || p.all.is_some() {
                    return;
                }
                p.graph = graph;
                p.refresh_open(cx);
                p.changed(cx);
            });
        }));
    }

    fn refresh_open(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        let (slug, at) = (open.slug.clone(), open.at.clone());
        if open.editing {
            if !self.dirty(cx) {
                self.sync_open(cx);
            }
            // The title follows a renamed `name:` while the note is edited, too.
            self.report(false, cx);
            return;
        }
        let real = self.graph.notes.iter().any(|n| n.slug == slug && !n.ghost);
        if !real && self.all.is_none() {
            self.close_now(cx);
            return;
        }
        self.read_into_open(&slug, &at);
        self.report(false, cx);
    }

    /// A clean editor takes what is on disk now, caret kept as far as it goes.
    fn sync_open(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        let Some(dir) = self.dir_of(&open.at) else { return };
        let Some((text, stamp)) = read_note_from_dir(&dir, &open.slug) else { return };
        if Some(stamp) == open.stamp {
            return;
        }
        self.editor.update(cx, |e, cx| e.set_text_keep_caret(&text, cx));
        if let Some(open) = &mut self.open {
            open.raw = text;
            open.stamp = Some(stamp);
        }
    }

    fn set_editor_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.editor.update(cx, |e, cx| e.set_text(text, cx));
    }

    fn read_into_open(&mut self, slug: &str, at: &BucketRef) {
        let read = self.dir_of(at).and_then(|dir| read_note_from_dir(&dir, slug));
        if let Some(open) = &mut self.open {
            match read {
                Some((text, stamp)) => {
                    open.raw = text;
                    open.stamp = Some(stamp);
                }
                None => {
                    open.raw.clear();
                    open.stamp = None;
                }
            }
        }
    }

    /// Watches the folder on screen: while the panel shows it, or a note of it is open. While the app
    /// is behind another it waits: the next look after that sees what came meanwhile.
    fn rewatch(&mut self, cx: &mut Context<Self>) {
        let wanted = self
            .bucket
            .as_ref()
            .filter(|_| self.all.is_none() && (self.shown || self.open.is_some()))
            .and_then(|r| self.dir_of(r));
        if wanted == self.watching {
            return;
        }
        self.watching = wanted.clone();
        self._watch = wanted.map(|dir| {
            cx.spawn(async move |this, cx| {
                let mut last = None;
                loop {
                    if last.is_some() && cx.update(|cx| cx.active_window().is_none()) {
                        cx.background_executor().timer(WATCH_EVERY).await;
                        continue;
                    }
                    let at = dir.clone();
                    let now = cx.background_executor().spawn(async move { signature(&at) }).await;
                    if last.as_ref().is_some_and(|l| *l != now)
                        && this.update(cx, |p, cx| p.reload(cx)).is_err()
                    {
                        break;
                    }
                    last = Some(now);
                    cx.background_executor().timer(WATCH_EVERY).await;
                }
            })
        });
    }

    // ---- search ----

    fn search_changed(&mut self, cx: &mut Context<Self>) {
        self.query = self.search.read(cx).text().trim().to_lowercase();
        self.matches = None;
        self.changed(cx);
        let dir = self.bucket.as_ref().filter(|_| self.all.is_none()).and_then(|r| self.dir_of(r));
        let (Some(dir), false) = (dir, self.query.is_empty()) else {
            self._lookup = None;
            return;
        };
        let (q, at) = (self.query.clone(), self.bucket.clone());
        self._lookup = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DELAY).await;
            let query = q.clone();
            let hits =
                cx.background_executor().spawn(async move { search_notes_in_dir(&dir, &query) });
            let hits = hits.await;
            let _ = this.update(cx, |p, cx| {
                // Hits of this query in this bucket: a switch meanwhile searches again.
                if p.query == q && p.bucket == at && p.all.is_none() {
                    p.matches = Some(hits.into_iter().collect());
                    p.changed(cx);
                }
            });
        }));
    }

    /// The rows: real notes, filtered by the query on title and tags at once and on the text once
    /// the search is in, newest first.
    fn visible(&self) -> Vec<&Note> {
        let q = &self.query;
        let hit = |n: &Note| {
            n.title.to_lowercase().contains(q.as_str())
                || n.tags.iter().any(|t| t.to_lowercase().contains(q.as_str()))
                || self.matches.as_ref().is_some_and(|m| m.contains(&n.slug))
        };
        let mut notes: Vec<&Note> =
            self.graph.notes.iter().filter(|n| !n.ghost && (q.is_empty() || hit(n))).collect();
        notes.sort_by_key(|n| std::cmp::Reverse(n.mtime));
        notes
    }

    // ---- the open note ----

    /// Opens `slug` from bucket `at` as the document; `front`: the user asked (a row, a new note),
    /// so it comes over the panes. The note already open only comes to the front.
    fn select(&mut self, slug: String, at: BucketRef, window: &mut Window, cx: &mut Context<Self>) {
        self.keys.mark(slug.clone());
        if self.open.as_ref().is_some_and(|o| o.slug == slug && o.at == at) {
            self.report(true, cx);
            return;
        }
        self.after_question(window, cx, move |p, _, cx| {
            p.open = Some(OpenNote {
                slug: slug.clone(),
                at: at.clone(),
                raw: String::new(),
                stamp: None,
                editing: false,
                problem: Problem::default(),
            });
            p.read_into_open(&slug, &at);
            p.rewatch(cx);
            p.report(true, cx);
            p.changed(cx);
        });
    }

    /// Tells the window about the open note: its title as its row shows it, whether it is unsaved.
    fn report(&mut self, front: bool, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            cx.emit(DocEvent::Closed);
            return;
        };
        let title = self.title_of(&open.slug);
        let unsaved = self.dirty(cx);
        self.told_unsaved = unsaved;
        cx.emit(DocEvent::Open { title: title.clone(), tip: title, unsaved, front });
    }

    fn title_of(&self, slug: &str) -> String {
        let note = self.graph.notes.iter().find(|n| n.slug == slug);
        note.map_or_else(|| slug.to_owned(), |n| n.title.clone())
    }

    /// Esc in the open note: what is marked while it is edited, then the keyboard is the list's
    /// again. It never closes the note.
    fn leave_note(&mut self, cx: &mut Context<Self>) {
        let editing = self.open.as_ref().is_some_and(|open| open.editing);
        if !(editing && unmark(&self.editor, cx)) {
            cx.emit(DocEvent::ToList);
        }
    }

    /// ✕, the document's row: closes the note, asking first about an unsaved edit.
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.is_some() {
            self.after_question(window, cx, |p, _, cx| p.close_now(cx));
        }
    }

    fn close_now(&mut self, cx: &mut Context<Self>) {
        if self.open.take().is_some() {
            cx.emit(DocEvent::Closed);
            self.rewatch(cx);
            self.changed(cx);
        }
    }

    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else { return };
        if open.editing {
            return;
        }
        open.editing = true;
        let raw = open.raw.clone();
        self.set_editor_text(&raw, cx);
        window.focus(&self.editor.focus_handle(cx), cx);
        self.changed(cx);
    }

    fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.after_question(window, cx, |p, window, cx| {
            if let Some(open) = &mut p.open {
                open.editing = false;
            }
            let focus = p.doc.read(cx).focus.clone();
            window.focus(&focus, cx);
            p.changed(cx);
        });
    }

    /// Writes the editor's text over the note, but only over the version it was opened as. True
    /// when it was written. Another version on disk asks what to do, and `then` follows once the
    /// answer left nothing unsaved.
    fn save(&mut self, then: Option<Move>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // Nothing unsaved: nothing to write (Save is greyed out then).
        if !self.dirty(cx) {
            return true;
        }
        let Some(open) = self.open.as_ref().filter(|o| o.editing) else { return false };
        let (slug, at) = (open.slug.clone(), open.at.clone());
        if is_kept_under_way(&at.project, cx) {
            self.note_failed(RENAMING, cx);
            return false;
        }
        // No version known: refuse rather than write over whatever is there.
        let (Some(stamp), Some(dir)) = (open.stamp, self.dir_of(&at)) else {
            self.note_failed("Could not save the note", cx);
            return false;
        };
        let text = self.editor.read(cx).text().to_string();
        match write_note_in_dir(&dir, &slug, &text, Expect::Version(stamp)) {
            Ok(stamp) => {
                self.saved(text, stamp, cx);
                true
            }
            Err(NoteError::Conflict) => {
                self.conflict(dir, slug, text, then, window, cx);
                false
            }
            Err(NoteError::Failed(e)) => {
                self.note_failed(e, cx);
                false
            }
            Err(NoteError::Collision) => false,
        }
    }

    fn saved(&mut self, text: String, stamp: Stamp, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.raw = text;
            open.stamp = Some(stamp);
            open.problem.clear();
        }
        self.reload(cx);
    }

    /// The open note's save or reload failed: said under its bar.
    fn note_failed(&mut self, why: impl Into<SharedString>, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.problem.set(why);
        }
        self.changed(cx);
    }

    /// An action on a note of the list failed: said over it.
    fn failed(&mut self, why: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.problem.set(why);
        self.changed(cx);
    }

    /// The note changed on disk since it was opened (the Files editor's dialog): Cancel leaves both
    /// sides as they are and is what Esc and Enter choose.
    fn conflict(
        &mut self,
        dir: PathBuf,
        slug: String,
        text: String,
        then: Option<Move>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let within = Some(self.doc_at.within());
        ask_conflict(&slug.clone(), within, window, cx, move |choice, _, cx| {
            let _ = this.update(cx, |p, cx| match choice {
                Conflict::Cancel => p.note_failed("Not saved: the note changed on disk", cx),
                // The one place a save writes regardless, and only once asked for by name.
                Conflict::Overwrite => {
                    match write_note_in_dir(&dir, &slug, &text, Expect::Overwrite) {
                        Ok(stamp) => {
                            p.saved(text, stamp, cx);
                            p.go_on(then, cx);
                        }
                        Err(e) => p.note_failed(error_text(e), cx),
                    }
                }
                Conflict::Reload => match read_note_from_dir(&dir, &slug) {
                    Some((disk, stamp)) => {
                        p.set_editor_text(&disk, cx);
                        if let Some(open) = &mut p.open {
                            open.raw = disk;
                            open.stamp = Some(stamp);
                            open.problem.clear();
                        }
                        p.changed(cx);
                        p.go_on(then, cx);
                    }
                    None => p.note_failed("Could not reload the note", cx),
                },
            });
        });
    }

    /// Runs `then` once an unsaved edit is out of the way: at once without one, else after the
    /// question. Cancel, and a save that does not go through, leave the note as it is.
    fn after_question(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if !self.dirty(cx) {
            then(self, window, cx);
            return;
        }
        let name = self.open.as_ref().map(|o| self.title_of(&o.slug)).unwrap_or_default();
        let this = cx.weak_entity();
        ask_save(
            &name,
            false,
            Some(self.doc_at.within()),
            window,
            cx,
            move |choice, window, cx| {
                let _ = this.update(cx, |p, cx| {
                    let goes = match choice {
                        Leave::Save => p.save(None, window, cx),
                        choice => choice == Leave::DontSave,
                    };
                    if goes {
                        then(p, window, cx);
                    } else if choice == Leave::Stay {
                        window.focus(&p.editor.focus_handle(cx), cx);
                    }
                });
            },
        );
    }

    // ---- notes: new, delete, move ----

    /// "New note": a title and an optional description, the line Claude Code's recall keys on
    /// (#667). Opens the note to edit. In All it goes into the bucket shown last.
    fn new_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.bucket.clone() else { return };
        self.after_question(window, cx, move |p, window, cx| {
            p.ask_new_note(target, None, window, cx)
        });
    }

    /// The notes of bucket `at` that exist (`realNotesIn`): in All the bucket's own, not the list's.
    fn real_notes_in(&self, at: &BucketRef) -> HashSet<String> {
        match &self.all {
            Some(all) => all.slugs.get(at).cloned().unwrap_or_default(),
            None => self.graph.notes.iter().filter(|n| !n.ghost).map(|n| n.slug.clone()).collect(),
        }
    }

    /// A wikilink in the open note was clicked: the note it names, in the bucket of the note it is
    /// written in; one that does not exist yet (a ghost) is offered for creation at its exact name.
    fn follow_wikilink(
        &mut self,
        slug: String,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.open.as_ref().map(|o| o.at.clone()) else { return };
        if self.real_notes_in(&at).contains(&slug) {
            return self.select(slug, at, window, cx);
        }
        self.after_question(window, cx, move |p, window, cx| {
            p.ask_new_note(at, Some((slug, label)), window, cx)
        });
    }

    /// The new-note dialog for bucket `target`; `forced`, a ghost link's name and the title it
    /// showed: the note gets exactly that name.
    fn ask_new_note(
        &mut self,
        target: BucketRef,
        forced: Option<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The names taken in the target: All's list mixes buckets, so it is read for them.
        let graph = match self.all.is_some() {
            true => self.dir_of(&target).map(|dir| read_graph_from_dir(&dir)).unwrap_or_default(),
            false => self.graph.clone(),
        };
        let taken: HashSet<String> =
            graph.notes.iter().filter(|n| !n.ghost).map(|n| n.slug.clone()).collect();
        let field = |placeholder: &str, cx: &mut App| {
            let opts = TextFieldOptions {
                placeholder: placeholder.to_owned().into(),
                ..Default::default()
            };
            cx.new(|cx| TextField::new(opts, cx))
        };
        let title = field("Note title", cx);
        let description = field("Description (optional)", cx);
        let (forced_slug, prefill) = forced.unzip();
        if let Some(prefill) = prefill {
            title.update(cx, |f, cx| f.set_text(&prefill, cx));
        }
        let form =
            cx.new(|_| NewNoteForm { title: title.clone(), description: description.clone() });
        let mut create = Choice::new("Create", ChoiceKind::Primary, true);
        let check_title = title.clone();
        let check_slug = forced_slug.clone();
        create.validate = Some(std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
            let text = check_title.read(cx).text(cx).trim().to_owned();
            let Some(why) = title_error(&text, check_slug.as_deref(), &taken) else { return true };
            check_title.update(cx, |title, cx| title.refuse(why, window, cx));
            false
        }));
        let mut opts = DialogOptions::new(
            "New note",
            vec![Choice::new("Cancel", ChoiceKind::Normal, false), create],
        );
        opts.content = Some(form.into());
        opts.close_button = true;
        opts.focus = 1;
        opts.focus_view = Some(title.focus_handle(cx));
        let this = cx.weak_entity();
        open_dialog(window, cx, opts, move |ok, window, cx| {
            if !ok {
                return;
            }
            let name = title.read(cx).text(cx).trim().to_owned();
            let line = description.read(cx).text(cx).trim().to_owned();
            let slug = forced_slug.clone().unwrap_or_else(|| normalize_slug(&name));
            let _ = this.update(cx, |p, cx| p.create(&target, &slug, &name, &line, window, cx));
        });
    }

    fn create(
        &mut self,
        target: &BucketRef,
        slug: &str,
        title: &str,
        description: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let slug = slug.to_owned();
        self.problem.clear();
        if let Err(e) = create_memory_note(target, &slug, title, description, &self.profiles) {
            return self.failed(error_text(e), cx);
        }
        // Read at once, so the list and the note do not wait for the watcher. All is rebuilt.
        if self.all.is_some() {
            self.load_all(cx);
        } else if let Some(dir) = self.dir_of(target) {
            self.graph = read_graph_from_dir(&dir);
        }
        self.reload_buckets(cx);
        self.open = Some(OpenNote {
            slug: slug.clone(),
            at: target.clone(),
            raw: String::new(),
            stamp: None,
            editing: false,
            problem: Problem::default(),
        });
        self.read_into_open(&slug, target);
        self.rewatch(cx);
        self.report(true, cx);
        self.edit(window, cx);
    }

    /// Deletes a note after asking: there is no undo, the notes are not versioned.
    fn delete(
        &mut self,
        slug: String,
        from: BucketRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = self.title_of(&slug);
        let body = format!("“{label}” will be deleted for good.");
        let this = cx.weak_entity();
        confirm(window, cx, "Delete note?", body, "Delete", "Cancel", move |ok, _, cx| {
            if ok {
                let _ = this.update(cx, |p, cx| p.delete_now(&slug, &from, cx));
            }
        });
    }

    fn delete_now(&mut self, slug: &str, from: &BucketRef, cx: &mut Context<Self>) {
        let file = self.note_file(slug, from);
        self.problem.clear();
        if let Err(e) = delete_memory_note(from, slug, &self.profiles) {
            return self.failed(error_text(e), cx);
        }
        self.meant(file, cx);
        if self.open.as_ref().is_some_and(|o| o.slug == slug && o.at == *from) {
            self.close_now(cx);
        }
        self.after_change(cx);
    }

    /// The memory folder and file name of the note `slug` in `at`, while it is there.
    fn note_file(&self, slug: &str, at: &BucketRef) -> Option<(PathBuf, String)> {
        let dir = self.dir_of(at)?;
        let name = note_path_in(&dir, slug)?.file_name()?.to_string_lossy().into_owned();
        Some((dir, name))
    }

    /// The note `file` ([`MemoryPanel::note_file`], asked before it went) left its memory folder
    /// by the user's own hand, a delete or a move: Settings Sync is told, so the delete reaches
    /// the other devices without its question about many deletes at once (#280). Told once the
    /// note is gone, and off the UI thread: the manager waits for a running round (#888).
    fn meant(&self, file: Option<(PathBuf, String)>, cx: &mut App) {
        if let Some((dir, name)) = file {
            crate::sync::run(cx, move |m| m.memory_meant(&dir, &name)).detach();
        }
    }

    /// Moves or copies a note to another bucket. A name taken there is said, never resolved.
    /// Moving the open note closes it: an unsaved edit of it is asked about first.
    fn transfer(
        &mut self,
        slug: String,
        from: BucketRef,
        to: BucketRef,
        copy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let moves_open =
            !copy && self.open.as_ref().is_some_and(|o| o.slug == slug && o.at == from);
        if moves_open && self.dirty(cx) {
            self.after_question(window, cx, move |p, window, cx| {
                p.transfer_now(slug, from, to, copy, window, cx)
            });
            return;
        }
        self.transfer_now(slug, from, to, copy, window, cx);
    }

    fn transfer_now(
        &mut self,
        slug: String,
        from: BucketRef,
        to: BucketRef,
        copy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A move takes the note out of its bucket: there it is a delete the user meant.
        let file = self.note_file(&slug, &from).filter(|_| !copy);
        match move_memory_note(&from, &to, &slug, copy, &self.profiles) {
            Err(e) => self.problem.set(error_text(e)),
            Ok(()) => {
                self.meant(file, cx);
                self.problem.clear();
                if !copy && self.open.as_ref().is_some_and(|o| o.slug == slug && o.at == from) {
                    self.close_now(cx);
                }
                self.after_change(cx);
                flash(window, cx, if copy { "Copied" } else { "Moved" });
            }
        }
        self.changed(cx);
    }

    fn after_change(&mut self, cx: &mut Context<Self>) {
        self.reload_buckets(cx);
        if self.all.is_some() {
            self.load_all(cx);
        } else {
            self.reload(cx);
        }
    }

    fn reveal(&self, cx: &mut Context<Self>) {
        let (r, slug) = match &self.open {
            Some(o) => (Some(&o.at), Some(o.slug.as_str())),
            None => (self.bucket.as_ref(), None),
        };
        let Some(dir) = r.and_then(|r| self.dir_of(r)) else { return };
        let note = slug.and_then(|s| note_path_in(&dir, s));
        crate::show_in_folder::show(&note.unwrap_or(dir), cx).detach();
    }

    // ---- menus ----

    /// The header's picker: every bucket under its account, then All.
    fn bucket_menu(
        &self,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.buckets.is_empty() {
            return;
        }
        let this = cx.weak_entity();
        let current = self.bucket.clone().filter(|_| self.all.is_none());
        let mut items = self.bucket_rows(true, |r| current.as_ref() == Some(r), false, {
            let this = this.clone();
            move |r| {
                let this = this.clone();
                Box::new(move |window: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |p, cx| p.pick(r.clone(), window, cx));
                })
            }
        });
        if self.buckets.len() > 1 {
            items.push(MenuItem::Separator);
            items.push(
                MenuItem::item("All memories", move |window, cx| {
                    let _ = this.update(cx, |p, cx| p.show_all(window, cx));
                })
                .icon(icons::NOTE)
                .current(self.all.is_some()),
            );
        }
        // "Sync Claude memory" (#280) for the bucket on screen: its workspace's switch, or a
        // picked folder's where no workspace has this memory.
        let looked_up = self.sync_key.as_ref().filter(|(r, _)| current.as_ref() == Some(r));
        let switch = looked_up.and_then(|(_, key)| crate::sync::memory_switch(key.as_deref(), cx));
        if let Some(switch) = switch {
            items.extend([MenuItem::Separator, switch]);
        }
        trunkr_ui::open_dropdown(window, cx, MenuFamily::Wide, at, items);
    }

    /// A note's right click (#583): which note and where it lives, Send to pane, Copy to and
    /// Move to as lists beside the menu, Delete note… (asks).
    fn note_menu(
        &self,
        slug: String,
        from: BucketRef,
        at: impl Into<trunkr_ui::Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let mut items = vec![
            MenuItem::Head(self.title_of(&slug).into()),
            MenuItem::Note(self.place_of(&from).into()),
            MenuItem::Separator,
            self.send_entry(slug.clone(), from.clone(), cx),
        ];
        if self.buckets.iter().any(|b| b.id != from) {
            for copy in [true, false] {
                let rows = self.target_rows(slug.clone(), from.clone(), copy, cx);
                let list = match copy {
                    true => MenuItem::submenu("Copy to", rows).icon(icons::COPY),
                    false => MenuItem::submenu("Move to", rows).icon(icons::FORWARD),
                };
                items.push(list);
            }
        }
        items.push(MenuItem::Separator);
        items.push(
            MenuItem::item("Delete note\u{2026}", move |window, cx| {
                let (slug, from) = (slug.clone(), from.clone());
                let _ = this.update(cx, |p, cx| p.delete(slug, from, window, cx));
            })
            .icon(icons::TRASH)
            .danger(),
        );
        // Wide, as the bucket lists were: a long folder path wraps instead of being cut.
        open_menu(window, cx, MenuFamily::Wide, at, items);
    }

    fn agent_panes(&self, cx: &App) -> Vec<AgentPane> {
        self.workspace.upgrade().map_or_else(Vec::new, |w| w.read(cx).agent_panes(cx))
    }

    /// Send to pane ▸: the agents to send the note to; greyed out with none to send to.
    pub(super) fn send_entry(
        &self,
        slug: String,
        from: BucketRef,
        cx: &mut Context<Self>,
    ) -> MenuItem {
        if self.agent_panes(cx).is_empty() {
            return MenuItem::item("Send to pane", |_, _| {}).icon(icons::PROMPT).disabled();
        }
        MenuItem::submenu("Send to pane", self.send_rows(&slug, &from, cx)).icon(icons::PROMPT)
    }

    /// A row per agent, its tab beside it unless that has the same name; one nothing can reach now
    /// is greyed out.
    pub(super) fn send_rows(
        &self,
        slug: &str,
        from: &BucketRef,
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        let mut items = Vec::new();
        for agent in self.agent_panes(cx) {
            let this = cx.weak_entity();
            let (slug, from, pane) = (slug.to_owned(), from.clone(), agent.pane);
            let tab = (agent.tab != agent.name).then_some(agent.tab);
            let item = MenuItem::item(agent.name, move |window, cx| {
                let (slug, from) = (slug.clone(), from.clone());
                let _ = this.update(cx, |p, cx| p.send_note(slug, from, pane, window, cx));
            });
            let item = match tab {
                Some(tab) => item.meta(tab),
                None => item,
            };
            let item = agent.mark.lead(item, cx);
            items.push(if agent.can_send { item } else { item.disabled() });
        }
        items
    }

    /// The line that points the agent in `pane` at the note, sent at its prompt.
    fn send_note(
        &mut self,
        slug: String,
        from: BucketRef,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(line) = self.line_for(&slug, &from) else {
            return self.failed("That note no longer exists", cx);
        };
        self.send_line(line, pane, window, cx);
    }

    pub(super) fn send_line(
        &self,
        line: String,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let said = self.workspace.update(cx, |ws, cx| ws.send_text(pane, &line, window, cx));
        if let Ok(said) = said {
            flash_result(window, cx, said);
        }
    }

    /// What points an agent at the note, by the path it has on this disk now.
    fn line_for(&self, slug: &str, from: &BucketRef) -> Option<String> {
        let path = note_path_in(&self.dir_of(from)?, slug)?;
        Some(note_line(&path.to_string_lossy()))
    }

    /// Where to copy or move a note to; its own bucket is listed too, inert, "here now".
    fn target_rows(
        &self,
        slug: String,
        from: BucketRef,
        copy: bool,
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        let this = cx.weak_entity();
        let here = from.clone();
        self.bucket_rows(
            false,
            move |r| *r == here,
            true,
            move |r| {
                let (this, slug, from) = (this.clone(), slug.clone(), from.clone());
                Box::new(move |window: &mut Window, cx: &mut App| {
                    let (slug, from, to) = (slug.clone(), from.clone(), r.clone());
                    let _ = this.update(cx, |p, cx| p.transfer(slug, from, to, copy, window, cx));
                })
            },
        )
    }

    /// The bucket rows both menus share: a caption per account where there are several, then each
    /// project by its name and, after it, faint, the folder it sits in, the note count when asked
    /// for, "here now" and "this project".
    fn bucket_rows(
        &self,
        counts: bool,
        marked: impl Fn(&BucketRef) -> bool,
        // The marked row cannot be picked: the note's own bucket in Copy to… and Move to….
        inert: bool,
        pick: impl Fn(BucketRef) -> Box<dyn Fn(&mut Window, &mut App)>,
    ) -> Vec<MenuItem> {
        let mut items = Vec::new();
        for group in group_buckets(&self.buckets, self.home.as_deref()) {
            if self.profiles.len() > 1 {
                items.push(MenuItem::Caption(group.profile_label.into()));
            }
            for row in group.rows {
                let mark = marked(&row.id);
                let here = mark && inert;
                let mut meta = vec![row.parent.clone()];
                if counts {
                    let s = if row.note_count == 1 { "" } else { "s" };
                    meta.push(format!("{} note{s}", row.note_count));
                }
                if here {
                    meta.push("here now".into());
                }
                if self.pane_bucket.as_ref() == Some(&row.id) {
                    meta.push("this project".into());
                }
                meta.retain(|m| !m.is_empty());
                let on = pick(row.id.clone());
                let name = self.names.get(&row.id.project).cloned().unwrap_or(row.name);
                let mut item = MenuItem::item(name, move |window, cx| on(window, cx));
                item = item.icon(icons::FOLDER).current(mark);
                if !meta.is_empty() {
                    item = item.meta(meta.join(" · "));
                }
                items.push(if here { item.inert() } else { item });
            }
        }
        items
    }

    /// "Shop, Claude's memory": whose note it is, as its head and its menu say it.
    fn place_of(&self, r: &BucketRef) -> String {
        self.with_account(format!("{}, Claude’s memory", self.name_and_path(r).0), r)
    }

    /// `says`, and the account of `r` where there are several.
    fn with_account(&self, says: String, r: &BucketRef) -> String {
        let label = self.profiles.iter().find(|p| p.id == r.profile).map(|p| p.label.as_str());
        match label.filter(|_| self.profiles.len() > 1) {
            Some(label) => format!("{says} · {label}"),
            None => says,
        }
    }

    /// What `r` is called, as its project is, else as its folder, and that folder. One with no notes
    /// yet is not on the disk's list: the folder the user is in names it.
    fn name_and_path(&self, r: &BucketRef) -> (String, String) {
        let listed = self.buckets.iter().find(|b| b.id == *r).and_then(|b| b.cwd.clone());
        let panes = || self.pane_cwd.clone().filter(|_| self.pane_bucket.as_ref() == Some(r));
        let path = listed.or_else(panes).unwrap_or_else(|| r.project.clone());
        let folder = path.split(['/', '\\']).rfind(|s| !s.is_empty()).unwrap_or(&path);
        let name = self.names.get(&r.project).cloned().unwrap_or_else(|| folder.to_owned());
        (name, path)
    }

    /// The header's title and its tooltip: the project, its whole path on hover.
    fn heading(&self) -> (String, String) {
        if self.all.is_some() {
            return ("All memories".into(), "The notes of every project".into());
        }
        let Some(r) = &self.bucket else {
            // One on a server has no notes here, but a project note.
            let title = self.here.clone().unwrap_or_else(|| "Memory".into());
            return (title, "What Claude Code notes down about a project".into());
        };
        let (name, path) = self.name_and_path(r);
        (name, self.with_account(path, r))
    }

    /// When the note `slug` was last changed: "3 h ago".
    fn changed_at(&self, slug: &str) -> Option<String> {
        let at: SystemTime = self.graph.notes.iter().find(|n| n.slug == slug)?.mtime?;
        age(epoch_ms(at), epoch_now_ms())
    }

    // ---- drawing ----

    fn render_header(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let (title, tip) = self.heading();
        let caret = (!self.buckets.is_empty())
            .then(|| icon(icons::CHEVRON, 12.0).flex_none().text_color(hsla(t.text_faint)));
        let picker = div()
            .id("memory-picker")
            .relative()
            .child(trunkr_ui::menu_anchor(trunkr_ui::Align::Left))
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .min_w(px(0.0))
            .h(px(tokens::SIDE_ROW_H))
            .px(px(tokens::SPACE_SM))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .text_size(px(tokens::UI_FONT_MD))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(t.text))
            .when(!self.buckets.is_empty(), |d| d.hover(|s| s.bg(hsla(t.hover))))
            .child(
                div()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(title),
            )
            .children(caret);
        let picker = match self.buckets.is_empty() {
            true => picker.into_any_element(),
            false => {
                let pick = cx.listener(|this, _: &Pressed, window, cx| {
                    this.bucket_menu(window.mouse_position(), window, cx)
                });
                pressable("memory-picker", picker, tokens::RADIUS_SM, pick).into_any_element()
            }
        };
        let (new_tip, reveal_tip) = ("New note", "Show in folder");
        let new = IconButton::svg("memory-new", IconKind::Header, icons::PLUS)
            .on_press(cx.listener(|this, _: &Pressed, window, cx| this.new_note(window, cx)));
        let reveal = IconButton::svg("memory-reveal", IconKind::Header, icons::FOLDER)
            .on_press(cx.listener(|this, _: &Pressed, _, cx| this.reveal(cx)));
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .p(px(tokens::SPACE_XS))
            .child(Tip::new("memory-title", tip, picker).min_w(px(0.0)))
            .child(div().flex_1())
            .when(self.has_notes_to_show(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(tokens::SPACE_XS))
                        .child(Tip::new("memory-new-tip", new_tip, new))
                        .child(Tip::new("memory-reveal-tip", reveal_tip, reveal)),
                )
            })
    }

    /// The project note of where the user is, while the panel is on that project: not over the notes of
    /// another one, nor over those of all.
    fn project_note(&self, cx: &App) -> Option<AnyElement> {
        if self.all.is_some() || self.bucket != self.pane_bucket {
            return None;
        }
        let note = self.workspace.upgrade()?.read(cx).project_note(cx)?;
        Some(note_card(note, &self.workspace, cx))
    }

    /// Some project's notes are on screen, or would be if it had any: there is something to search
    /// and to add to.
    fn has_notes_to_show(&self) -> bool {
        self.bucket.is_some() || self.all.is_some()
    }

    /// Said where no note is listed.
    fn empty_line(&self) -> &'static str {
        if !self.has_notes_to_show() {
            match self.there {
                true => "Memory of agents on a server is not shown here",
                false => "Open a project to see its notes",
            }
        } else if !self.query.is_empty() {
            "No matches"
        } else if self.buckets.is_empty() {
            "No memory yet"
        } else {
            "No notes yet"
        }
    }

    /// The bucket a listed note is in.
    fn bucket_of(&self, slug: &str) -> Option<BucketRef> {
        match &self.all {
            Some(all) => all.refs.get(slug).cloned(),
            None => self.bucket.clone(),
        }
    }

    /// The keys of the list, while the tab itself has the keyboard.
    fn list_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = RowKey::of(&e.keystroke) else { return };
        if !self.keys.focus.is_focused(window) {
            return;
        }
        let notes = self.visible();
        let Some(at) = self.keys.place(&notes, |n, slug| n.slug == *slug) else { return };
        // A row is two lines or three.
        let page = f32::from(self.list.bounds().size.height) / (2.0 * tokens::SIDE_ROW_H);
        let to = key.to(Some(at), notes.len(), page as usize);
        let slug = notes[to.unwrap_or(at)].slug.clone();
        self.keys.mark(slug.clone());
        match (key, self.bucket_of(&slug)) {
            _ if to.is_some() => cx.notify(),
            (RowKey::Open, Some(at)) => self.select(slug, at, window, cx),
            (RowKey::Menu, Some(at)) => self.note_menu(slug, at, self.keys.menu_at(), window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn render_rows(
        &self,
        window: &Window,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let notes = self.visible();
        if notes.is_empty() {
            let empty = div()
                .p(px(tokens::SPACE_MD))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
                .child(self.empty_line());
            return vec![empty.into_any_element()];
        }
        let mut links: HashMap<&str, usize> = HashMap::new();
        for l in self.graph.links.iter().filter(|l| l.from != l.to) {
            *links.entry(l.from.as_str()).or_default() += 1;
        }
        let keys = self.keys.show(window);
        let keys = keys.then(|| self.keys.place(&notes, |n, slug| n.slug == *slug)).flatten();
        notes
            .into_iter()
            .enumerate()
            .map(|(i, n)| {
                let at = self.bucket_of(&n.slug);
                let active = self
                    .open
                    .as_ref()
                    .is_some_and(|o| o.slug == n.slug && Some(&o.at) == at.as_ref());
                let badge = at.as_ref().filter(|_| self.all.is_some());
                let badge = badge.map(|at| self.with_account(self.name_and_path(at).0, at));
                let mentions = links.get(n.slug.as_str()).map(|count| mentions(*count));
                self.row(i, n, at, active, badge, mentions, t, cx)
                    .children((keys == Some(i)).then(|| self.keys.ring(i, t)))
                    .into_any_element()
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn row(
        &self,
        i: usize,
        n: &Note,
        at: Option<BucketRef>,
        active: bool,
        badge: Option<String>,
        mentions: Option<String>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        // `more` stands in the line's tooltip, under all of the line.
        let line = |key: &'static str, text: String, more: Option<String>, size: f32, colour| {
            let id = (gpui::ElementId::from(("memory-row", i)), key);
            match more {
                Some(more) => Tip::new(id, format!("{text}\n{more}"), text)
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis(),
                None => trunkr_ui::cut_text(id, text),
            }
            .text_size(px(size))
            .text_color(hsla(colour))
        };
        let (slug, slug_menu) = (n.slug.clone(), n.slug.clone());
        let (at_open, at_menu) = (at.clone(), at);
        // What it says, else at least what it is about.
        let about = n.description.as_deref().map(visible_name);
        let about = about.or_else(|| (!n.tags.is_empty()).then(|| n.tags.join(" · ")));
        div()
            .id(("memory-row", i))
            .relative()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .mx(px(tokens::SPACE_XS))
            .py(px(6.0))
            .px(px(tokens::SPACE_SM))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .cursor_pointer()
            .when(active, |d| d.bg(hsla(t.bg_active)))
            .hover(|s| s.bg(hsla(if active { t.hover_on(t.bg_active) } else { t.hover })))
            .child(line("title", n.title.clone(), mentions.clone(), tokens::UI_FONT_MD, t.text))
            .children(badge.map(|b| line("badge", b, None, tokens::UI_FONT_XS, t.text_dim)))
            .children(about.map(|a| line("about", a, mentions, tokens::UI_FONT_SM, t.text_dim)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                if let Some(at) = at_open.clone() {
                    this.select(slug.clone(), at, window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    if let Some(at) = at_menu.clone() {
                        this.note_menu(slug_menu.clone(), at, e.position, window, cx);
                    }
                }),
            )
    }

    /// How many notes a clashing id hides: which lost to which only fits in the tooltip.
    fn render_hidden(&self, t: &ChromeTheme) -> Option<AnyElement> {
        let clashes = &self.graph.collisions;
        let n = clashes.len();
        if n == 0 {
            return None;
        }
        let s = if n == 1 { "" } else { "s" };
        let text = format!("{n} note{s} hidden by a clashing note id");
        let tip = clashes
            .iter()
            .map(|c| format!("“{}” has the same note id as “{}”", c.dropped, c.kept))
            .collect::<Vec<_>>();
        let line = div()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.warning))
            .child(text);
        let line = Tip::new("memory-collisions", tip.join("; "), line);
        Some(line.px(px(tokens::SPACE_MD)).py(px(tokens::SPACE_XS)).into_any_element())
    }
}

/// The tooltip of a note that names others.
fn mentions(others: usize) -> String {
    format!("Mentions {others} other note{}", if others == 1 { "" } else { "s" })
}

/// The folders that were renamed on this device.
fn renames(cx: &App) -> Past {
    let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
    config.map(|config| Past::load(config, cfg!(windows))).unwrap_or_default()
}

/// What the user calls the projects on this device, by the folder name Claude Code keeps their notes
/// under.
fn project_names(cx: &App) -> HashMap<String, String> {
    let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
    let entries = config.and_then(|c| c.get("workspaces")).and_then(Value::as_array);
    let named = |entry: &Value| {
        let folder = entry.get("rootCwd").and_then(Value::as_str).filter(|f| !f.is_empty());
        let folder = folder.filter(|f| ServerPlace::of_text(f).is_none())?;
        Some((mangle_project_dir(folder), visible_name(project_name(entry))))
    };
    // The first entry on a folder is the one its project is called by.
    entries.into_iter().flatten().rev().filter_map(named).collect()
}

impl SideTabView for MemoryPanel {
    fn focus(&self) -> FocusHandle {
        self.keys.focus.clone()
    }

    fn doc_view(&self) -> AnyView {
        self.doc.clone().into()
    }

    /// The editor while the note is edited: a note brought to the front (a new one, a row) takes
    /// the keyboard there.
    fn doc_focus(&self, cx: &App) -> FocusHandle {
        match self.open.as_ref().is_some_and(|o| o.editing) {
            true => self.editor.focus_handle(cx),
            false => self.doc.read(cx).focus.clone(),
        }
    }

    fn close_doc(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
    }

    fn set_doc_at(&mut self, at: DrawnAt, _: &mut Context<Self>) {
        self.doc_at = at;
    }

    fn set_context(&mut self, context: &SideContext, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = context.shown;
        if context.shown {
            self.follow(context, window, cx);
        } else {
            self.rewatch(cx);
        }
    }
}

impl Render for MemoryPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let focused = self.search.read(cx).is_focused(window);
        let search = trunkr_ui::input_box(&self.search, focused, &t)
            .flex_none()
            .mx(px(tokens::SPACE_SM))
            .mt(px(tokens::SPACE_XS))
            .mb(px(tokens::SPACE_SM));
        let rows = self.render_rows(window, &t, cx);
        let clear = cx.listener(|this, _: &Pressed, _, cx| {
            this.problem.clear();
            cx.notify();
        });
        tabbing_in(div(), "MemoryPanel", &self.keys.focus)
            .track_focus(&self.keys.focus)
            .on_key_down(cx.listener(Self::list_key))
            .size_full()
            .flex()
            .flex_col()
            .min_h(px(0.0))
            .child(self.render_header(&t, cx))
            .children(self.project_note(cx))
            .children(self.problem.row("memory-problem", &t, clear))
            .children(self.render_hidden(&t))
            .when(self.has_notes_to_show(), |d| d.child(search))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(ScrollArea::new("memory-list", &self.list).children(rows)),
            )
    }
}

/// The open note over the panes: its head (name, unsaved dot, Edit or Cancel and Save, Close) over
/// the text, or the editor. The note's state is the panel's; this only draws it.
pub struct NoteDoc {
    panel: WeakEntity<MemoryPanel>,
    focus: FocusHandle,
    body: ScrollHandle,
    /// The open note's text as last drawn, and its blocks: read once per change, not per frame.
    parsed: Option<(String, Rc<Vec<Block>>)>,
}

impl NoteDoc {
    /// `raw`'s blocks, its frontmatter left out.
    fn blocks(&mut self, raw: &str) -> Rc<Vec<Block>> {
        if let Some((seen, blocks)) = &self.parsed
            && seen == raw
        {
            return blocks.clone();
        }
        let blocks = Rc::new(markdown::parse(strip_frontmatter(raw)));
        self.parsed = Some((raw.to_owned(), blocks.clone()));
        blocks
    }

    fn act(
        &self,
        f: impl Fn(&mut MemoryPanel, &mut Window, &mut Context<MemoryPanel>) + 'static,
    ) -> impl Fn(&Pressed, &mut Window, &mut App) + 'static {
        let panel = self.panel.clone();
        move |_, window, cx| {
            let _ = panel.update(cx, |p, cx| f(p, window, cx));
        }
    }
}

impl Render for NoteDoc {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The panel's state, read before this view's own cache is touched.
        let (raw, real) = match self.panel.upgrade() {
            Some(panel) => {
                let p = panel.read(cx);
                match p.open.as_ref().filter(|o| o.stamp.is_some() && !o.editing) {
                    Some(open) => (Some(open.raw.clone()), p.real_notes_in(&open.at)),
                    None => (None, HashSet::new()),
                }
            }
            None => (None, HashSet::new()),
        };
        let blocks = raw.map(|raw| self.blocks(&raw));
        let t = crate::theme::paper(cx).chrome;
        let root = div()
            .track_focus(&self.focus)
            .key_context("NoteDoc")
            .size_full()
            .flex()
            .flex_col()
            .min_h(px(0.0))
            .text_color(hsla(t.text));
        let Some(panel) = self.panel.upgrade() else { return root };
        let p = panel.read(cx);
        let Some(open) = &p.open else { return root };
        let dirty = p.dirty(cx);
        let title = p.title_of(&open.slug);
        let place = match p.changed_at(&open.slug) {
            Some(when) => format!("{} · changed {when}", p.place_of(&open.at)),
            None => p.place_of(&open.at),
        };
        let found = open.stamp.is_some();
        let mut buttons: Vec<AnyElement> = Vec::new();
        if open.editing {
            let cancel = Button::new("note-cancel", "Cancel")
                .variant(ButtonVariant::Ghost)
                .size(Size::Compact)
                .on_press(self.act(|p, window, cx| p.cancel_edit(window, cx)));
            let save = save_button("note-save", dirty).on_press(self.act(|p, window, cx| {
                // The keyboard stays with the text.
                window.focus(&p.editor.focus_handle(cx), cx);
                p.save(None, window, cx);
            }));
            buttons.push(cancel.into_any_element());
            buttons.push(Tip::new("note-save-tip", SAVE_TIP, save).into_any_element());
        } else if found {
            let edit = IconButton::svg("note-edit", IconKind::Header, icons::PENCIL)
                .chrome(t)
                .on_press(self.act(|p, window, cx| p.edit(window, cx)));
            buttons.push(Tip::new("note-edit-tip", "Edit", edit).into_any_element());
        }
        let close = IconButton::close("note-close", IconKind::Header)
            .chrome(t)
            .on_press(self.act(|p, window, cx| p.close(window, cx)));
        buttons.push(Tip::new("note-close-tip", close_tip(cx), close).into_any_element());
        let head = DocHead {
            id: "memory-doc-title",
            name: title.into(),
            place: Some(place.into()),
            dirty,
            on_name_twice: None,
        };
        let bar = head.draw(&t, buttons);
        let body = if open.editing {
            div()
                .flex_1()
                .min_h(px(0.0))
                .py(px(tokens::SPACE_SM))
                .px(px(EDGE))
                .font_family(trunkr_ui::mono_font())
                .text_size(px(tokens::UI_FONT_SM))
                .line_height(relative(1.5))
                .child(p.editor.clone())
        } else {
            // A note is prose: the column stops where a line is easy to read, and sits in the middle.
            let column = div()
                .w_full()
                .max_w(px(760.0))
                .mx_auto()
                .pt(px(tokens::SPACE_SM))
                .pb(px(tokens::SPACE_XL))
                .px(px(EDGE))
                .text_size(px(tokens::UI_FONT_MD))
                .line_height(relative(1.6))
                .map(|d| match blocks {
                    Some(blocks) if found => {
                        d.child(note_body(&blocks, &real, self.panel.clone(), &t))
                    }
                    _ => d.child("Note not found."),
                });
            div()
                .flex_1()
                .min_h(px(0.0))
                .child(ScrollArea::new("note-body", &self.body).child(column))
        };
        let panel = self.panel.clone();
        let problem = open.problem.row("note-problem", &t, move |_, _, cx| {
            let _ = panel.update(cx, |p, cx| {
                if let Some(open) = &mut p.open {
                    open.problem.clear();
                }
                p.changed(cx);
            });
        });
        root.on_action(cx.listener(|this, _: &LeaveNote, _, cx| {
            let _ = this.panel.update(cx, |p, cx| p.leave_note(cx));
        }))
        .on_action(cx.listener(|this, _: &SaveNote, window, cx| {
            let _ = this.panel.update(cx, |p, cx| p.save(None, window, cx));
        }))
        .child(bar)
        .children(problem)
        .child(body)
    }
}

/// A note's blocks as the preview shows them: headings, paragraphs, lists, quotes, rules and code,
/// its links clickable. A wikilink to a note that does not exist (not in `real`) is a dim ghost;
/// clicking it offers to create that note.
fn note_body(
    blocks: &[Block],
    real: &HashSet<String>,
    panel: WeakEntity<MemoryPanel>,
    t: &ChromeTheme,
) -> Div {
    let text = |i: usize, r: &Rich| rich_text(("md", i), r, false, real, panel.clone(), t);
    div().flex().flex_col().gap(px(tokens::SPACE_MD)).children(blocks.iter().enumerate().map(
        |(i, b)| {
            match b {
                Block::Heading { level, text: r } => {
                    // Three sizes are enough to see what stands under what.
                    let size = match level {
                        1 => 20.0,
                        2 => tokens::UI_FONT_LG,
                        _ => tokens::UI_FONT_MD,
                    };
                    div()
                        .when(i > 0, |d| d.mt(px(tokens::SPACE_MD)))
                        .text_size(px(size))
                        .line_height(relative(1.4))
                        .child(rich_text(("md", i), r, true, real, panel.clone(), t))
                        .into_any_element()
                }
                Block::Para(r) => div().child(text(i, r)).into_any_element(),
                Block::List { ordered, items } => div()
                    .flex()
                    .flex_col()
                    .gap(px(tokens::SPACE_XS))
                    .children(items.iter().enumerate().map(|(n, item)| {
                        let marker =
                            if *ordered { format!("{}.", n + 1) } else { "\u{2022}".into() };
                        div()
                            .flex()
                            .gap(px(tokens::SPACE_SM))
                            .child(
                                div()
                                    .flex_none()
                                    .min_w(px(16.0))
                                    .text_right()
                                    .text_color(hsla(t.text_dim))
                                    .child(marker),
                            )
                            .child(div().flex_1().min_w(px(0.0)).child(rich_text(
                                ("md-item", i * 10_000 + n),
                                item,
                                false,
                                real,
                                panel.clone(),
                                t,
                            )))
                    }))
                    .into_any_element(),
                // A bar beside it, which says where it ends.
                Block::Quote(r) => div()
                    .border_l_2()
                    .border_color(hsla(t.field_line()))
                    .pl(px(tokens::SPACE_MD))
                    .child(text(i, r))
                    .into_any_element(),
                Block::Rule => {
                    div().my(px(tokens::SPACE_XS)).h(px(1.0)).bg(hsla(t.border)).into_any_element()
                }
                Block::Code(code) => div()
                    .id(("md-code", i))
                    .overflow_x_scroll()
                    .p(px(tokens::SPACE_MD))
                    .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
                    .bg(hsla(t.bg_elev))
                    .font_family(trunkr_ui::mono_font())
                    .text_size(px(tokens::UI_FONT_SM))
                    .whitespace_nowrap()
                    .child(code.clone())
                    .into_any_element(),
            }
        },
    ))
}

/// One block's styled text: bold, italic, code in the monospace font, and underlined links
/// that act on a click (`a.wikilink`, `a[href]`). A heading's is bold all through.
fn rich_text(
    id: impl Into<gpui::ElementId>,
    r: &Rich,
    heading: bool,
    real: &HashSet<String>,
    panel: WeakEntity<MemoryPanel>,
    t: &ChromeTheme,
) -> AnyElement {
    let mut clicks: Vec<(std::ops::Range<usize>, Link, String)> = Vec::new();
    let runs = r
        .runs
        .iter()
        .map(|run| {
            let family = if run.code { trunkr_ui::mono_font() } else { trunkr_ui::ui_font() };
            let mut font = gpui::font(family);
            if run.bold || heading {
                font.weight = FontWeight::SEMIBOLD;
            }
            if run.italic {
                font.style = gpui::FontStyle::Italic;
            }
            let colour = match &run.link {
                None => t.text,
                Some(Link::Note(target)) if !real.contains(&normalize_slug(target)) => {
                    t.text_dim.with_alpha(t.text_dim.a * 0.65)
                }
                Some(_) => t.text,
            };
            if let Some(link) = &run.link {
                let label = r.text[run.range.clone()].to_owned();
                match clicks.last_mut() {
                    // One link's runs (a bold word in its label) act as one.
                    Some((range, last, text)) if last == link && range.end == run.range.start => {
                        range.end = run.range.end;
                        text.push_str(&label);
                    }
                    _ => clicks.push((run.range.clone(), link.clone(), label)),
                }
            }
            TextRun {
                len: run.range.len(),
                font,
                color: hsla(colour),
                // Code in a line lies on a ground of its own, as a block of it does.
                background_color: run.code.then(|| hsla(t.bg_elev)),
                underline: run.link.as_ref().map(|_| gpui::UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(hsla(t.link().1)),
                    wavy: false,
                }),
                strikethrough: None,
            }
        })
        .collect();
    let styled = StyledText::new(r.text.clone()).with_runs(runs);
    if clicks.is_empty() {
        return styled.into_any_element();
    }
    // A web link's target shows in a tooltip (#510); a note's is in the app.
    let tip = |link: &Link| match link {
        Link::Url(url) => Some(SharedString::from(url.trim().to_owned())),
        Link::Note(_) => None,
    };
    let links = clicks.iter().map(|(range, link, _)| (range.clone(), tip(link))).collect();
    trunkr_ui::link_text(id, styled, links, move |i, window, cx| {
        let Some((_, link, label)) = clicks.get(i) else { return };
        match link {
            Link::Note(target) => {
                let (slug, label) = (normalize_slug(target), label.clone());
                let _ = panel.update(cx, |p, cx| p.follow_wikilink(slug, label, window, cx));
            }
            // Out to the system's browser, http(s) only: a relative link leads nowhere here. A
            // label that names another host asks first (#510).
            Link::Url(url) => crate::pane::open_markdown_link(label, url, window, cx),
        }
    })
    .into_any_element()
}

/// The new-note form: a title, a description, and the line a refused title explains itself on.
struct NewNoteForm {
    title: Entity<TextField>,
    description: Entity<TextField>,
}

impl Render for NewNoteForm {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let form = div().flex().flex_col().gap(px(tokens::SPACE_SM)).mb(px(tokens::SPACE_LG));
        form.child(self.title.clone()).child(self.description.clone())
    }
}

/// Why a new note's title is refused in a bucket with the notes `taken`; `None` when it is fine.
/// Any other title names a note: one of only punctuation becomes `note-<hash>`. A ghost link's
/// note gets its `forced` name, whatever the title.
fn title_error(title: &str, forced: Option<&str>, taken: &HashSet<String>) -> Option<&'static str> {
    if title.is_empty() {
        return Some("Enter a title");
    }
    let slug = forced.map_or_else(|| normalize_slug(title), str::to_owned);
    // Said here, or the dialog would close and the typed text go with the refusal.
    if let Some(why) = slug_refusal(&slug) {
        return Some(why);
    }
    taken.contains(&slug).then_some("A note with that name already exists")
}

/// `raw` as the editor holds it: every line break `\n`, as the text area makes them.
fn as_edited(raw: &str) -> Cow<'_, str> {
    match raw.contains('\r') {
        true => Cow::Owned(raw.replace("\r\n", "\n").replace('\r', "\n")),
        false => Cow::Borrowed(raw),
    }
}

fn error_text(e: NoteError) -> String {
    match e {
        NoteError::Conflict => "The note changed on disk since you opened it".into(),
        NoteError::Collision => "A note with that name already exists there".into(),
        NoteError::Failed(e) => e,
    }
}

/// The profiles to look across: System, in Claude Code's own folder, then every Claude account.
fn profiles(cx: &App) -> Vec<Profile> {
    #[cfg(test)]
    if let Some(fixed) = cx.try_global::<tests::FixedProfiles>() {
        return fixed.0.clone();
    }
    let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
    config.map(crate::pulse::memory_profiles).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use std::fs;
    use trunkr_core::own_login::OWN_LOGIN;

    /// The profiles a test's panel looks across, instead of the user's Claude folders.
    pub(super) struct FixedProfiles(pub Vec<Profile>);
    impl gpui::Global for FixedProfiles {}

    /// A window with the panel and its dialogs.
    struct Host {
        panel: Entity<MemoryPanel>,
        overlay: Entity<trunkr_ui::OverlayHost>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            trunkr_ui::window_root(self.panel.clone(), &self.overlay)
        }
    }

    /// A panel over one System profile in a temp folder, following a pane in `cwd`; `notes` are
    /// written into that pane's bucket first.
    fn setup<'a>(
        cx: &'a mut TestAppContext,
        notes: &[(&str, &str)],
    ) -> (Entity<MemoryPanel>, &'a mut VisualTestContext, SideContext, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let cwd = "C:/work/proj";
        let dir = root.path().join("projects").join(mangle_project_dir(cwd)).join("memory");
        fs::create_dir_all(&dir).unwrap();
        for (name, text) in notes {
            fs::write(dir.join(name), text).unwrap();
        }
        let profile =
            Profile { id: "default".into(), label: OWN_LOGIN.into(), root: root.path().into() };
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(FixedProfiles(vec![profile]));
        });
        let (host, cx) = cx.add_window_view(|window, cx| Host {
            panel: cx.new(|cx| MemoryPanel::new(WeakEntity::new_invalid(), window, cx)),
            overlay: trunkr_ui::OverlayHost::install(window, cx),
        });
        let panel = cx.update(|_, cx| host.read(cx).panel.clone());
        let context = SideContext { shown: true, folder: Some(cwd.into()), ..Default::default() };
        cx.update(|window, cx| panel.update(cx, |p, cx| p.follow(&context, window, cx)));
        cx.run_until_parked();
        (panel, cx, context, root)
    }

    fn here(cx: &mut VisualTestContext, panel: &Entity<MemoryPanel>) -> BucketRef {
        cx.update(|_, cx| panel.read(cx).bucket.clone().expect("the pane's bucket"))
    }

    /// An agent gets the note's whole path, by the bucket it is in, and never a guess (#292).
    #[gpui::test]
    fn a_note_goes_out_as_its_path_on_this_disk(cx: &mut TestAppContext) {
        let (panel, cx, _, root) = setup(cx, &[("auth.md", "---\nname: auth\n---\n\nBody\n")]);
        let at = here(cx, &panel);
        cx.update(|_, cx| {
            let line = panel.read(cx).line_for("auth", &at).expect("the note is there");
            let (folder, file) = (root.path().to_string_lossy(), "auth.md");
            assert!(line.contains(&*folder) && line.contains(file), "{line}");
            assert!(!line.contains("Body"));
            assert_eq!(panel.read(cx).line_for("gone", &at), None);
        });
    }

    /// The notes of a project on a server are on that server: said, not shown as a missing pane.
    #[gpui::test]
    fn a_servers_project_says_that_its_memory_is_not_here(cx: &mut TestAppContext) {
        let (panel, cx, _, _root) = setup(cx, &[]);
        let mut says = |files: Option<&str>| {
            let files = files.map(str::to_owned);
            let context = SideContext { shown: true, files, ..Default::default() };
            cx.update(|window, cx| {
                panel.update(cx, |p, cx| p.follow(&context, window, cx));
                panel.read(cx).empty_line()
            })
        };
        let there = "Memory of agents on a server is not shown here";
        assert_eq!(says(Some("ssh:p1:/srv/api")), there);
        assert_eq!(says(None), "Open a project to see its notes");
    }

    /// Claude Code keeps one memory for a repository: in a worktree the panel shows that one, under
    /// the project's name, and a new note goes there.
    #[gpui::test]
    fn a_worktree_shows_its_projects_notes(cx: &mut TestAppContext) {
        let (panel, cx, context, root) = setup(cx, &[]);
        // As git writes it: macOS's temp folder lies behind a link.
        let base = root.path().canonicalize().unwrap();
        let plain = base.to_string_lossy().strip_prefix(r"\\?\").map(PathBuf::from);
        let base = plain.unwrap_or(base);
        let (own, beside) = (base.join("shop"), base.join("fix"));
        let git_dir = own.join(".git").join("worktrees").join("fix");
        fs::create_dir_all(&git_dir).unwrap();
        fs::create_dir_all(&beside).unwrap();
        let text = |p: &std::path::Path| p.to_string_lossy().replace('\\', "/");
        fs::write(beside.join(".git"), format!("gitdir: {}\n", text(&git_dir))).unwrap();
        fs::write(git_dir.join("gitdir"), format!("{}\n", text(&beside.join(".git")))).unwrap();
        fs::write(git_dir.join("commondir"), "../..\n").unwrap();
        for folder in [&own, &beside] {
            let project = Some("Shop".to_owned());
            let to = SideContext { folder: Some(folder.clone()), project, ..context.clone() };
            cx.update(|window, cx| panel.update(cx, |p, cx| p.follow(&to, window, cx)));
            cx.run_until_parked();
            cx.update(|_, cx| {
                let p = panel.read(cx);
                let bucket = p.bucket.clone().expect("a bucket");
                assert_eq!(bucket.project, mangle_project_dir(&own.to_string_lossy()));
                assert_eq!(p.heading().0, "Shop");
                assert_eq!(p.place_of(&bucket), "Shop, Claude’s memory");
            });
        }
    }

    #[gpui::test]
    fn a_crlf_note_is_clean_until_typed_in(cx: &mut TestAppContext) {
        let note = "---\r\nname: crlf\r\n---\r\n\r\nOne\r\nTwo\r\n";
        let (panel, cx, _, _root) = setup(cx, &[("crlf.md", note)]);
        let at = here(cx, &panel);
        // What its tab was told.
        let told = std::rc::Rc::new(std::cell::Cell::new(None));
        let hears = told.clone();
        cx.update(|_, cx| {
            let hear = move |_: Entity<MemoryPanel>, event: &DocEvent, _: &mut App| {
                if let DocEvent::Open { unsaved, .. } = event {
                    hears.set(Some(*unsaved));
                }
            };
            cx.subscribe(&panel, hear).detach();
        });
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.select("crlf".into(), at, window, cx);
                p.edit(window, cx);
                assert!(p.open.as_ref().is_some_and(|o| o.editing && o.stamp.is_some()));
                assert!(!p.dirty(cx), "opening a CRLF note to edit made it dirty");
                assert_eq!(p.unsaved(cx), None);
                // Brought to the front now, the note gives the keyboard to the editor.
                assert!(p.doc_focus(cx) == p.editor.focus_handle(cx));
            })
        });
        assert_eq!(told.get(), Some(false));
        cx.update(|_, cx| {
            panel.update(cx, |p, cx| {
                p.editor.update(cx, |e, cx| e.insert_text("x", cx));
                assert!(p.dirty(cx));
                // What a quit or a restart names (#414).
                assert_eq!(p.unsaved(cx).as_deref(), Some("crlf"));
            })
        });
        assert_eq!(told.get(), Some(true), "its tab does not say so");
    }

    /// Acceptance (#890): the pane's folder changes twice while the question is up; the
    /// older question, answered last, changes nothing: the panel ends where the pane is.
    #[gpui::test]
    fn an_older_unsaved_changes_answer_leaves_the_panel_where_the_pane_is(cx: &mut TestAppContext) {
        let note = "---
name: kept
---

Body
";
        let (panel, cx, context, _root) = setup(cx, &[("kept.md", note)]);
        let at = here(cx, &panel);
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.select("kept".into(), at, window, cx);
                p.edit(window, cx);
                p.editor.update(cx, |e, cx| e.insert_text("x", cx));
                assert!(p.dirty(cx));
            })
        });
        let to = |cwd: &str| SideContext { folder: Some(cwd.into()), ..context.clone() };
        let bucket =
            |cwd: &str| BucketRef { profile: "default".into(), project: mangle_project_dir(cwd) };
        let (b, c) = ("C:/work/b", "C:/work/c");
        // To B, then to C while B's question is up: two questions.
        let mut asked = Vec::new();
        for cwd in [b, c] {
            asked.push(cx.update(|window, cx| {
                panel.update(cx, |p, cx| {
                    p.follow(&to(cwd), window, cx);
                    p.follow_gen
                })
            }));
        }
        // C's answered first (Don't save), then B's (Save).
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.switch_answered(
                    asked[1],
                    Leave::DontSave,
                    Some(bucket(c)),
                    Some(c.into()),
                    window,
                    cx,
                );
                p.switch_answered(
                    asked[0],
                    Leave::Save,
                    Some(bucket(b)),
                    Some(b.into()),
                    window,
                    cx,
                );
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let p = panel.read(cx);
            assert_eq!(p.bucket, Some(bucket(c)), "the older answer moved the panel");
            assert_eq!(p.pane_bucket, Some(bucket(c)));
        });
    }

    /// The pane goes to the folder `cwd` while the note `kept` is being edited: how many dialogs
    /// are up then.
    fn goes_to(
        cwd: &str,
        panel: &Entity<MemoryPanel>,
        context: &SideContext,
        cx: &mut VisualTestContext,
    ) -> usize {
        let to = SideContext { folder: Some(cwd.into()), ..context.clone() };
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| p.follow(&to, window, cx));
            trunkr_ui::OverlayHost::for_window(window, cx).unwrap().read(cx).dialog_count()
        })
    }

    fn edited(panel: &Entity<MemoryPanel>, cx: &mut VisualTestContext) {
        let at = here(cx, panel);
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.select("kept".into(), at, window, cx);
                p.edit(window, cx);
                p.editor.update(cx, |e, cx| e.insert_text("x", cx));
                assert!(p.dirty(cx));
            })
        });
    }

    /// A click on the open dialog's button number `choice`, once it takes one: the question comes by
    /// itself.
    fn choose(choice: usize, cx: &mut VisualTestContext) {
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(550));
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let button = format!("button:dialog-choice-{choice}").leak();
        let at = cx.debug_bounds(button).expect("no dialog");
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    }

    /// WHEN the user answers "Unsaved changes" with Cancel THEN the panel does not ask again until
    /// the pane is in yet another project.
    #[gpui::test]
    fn a_switch_said_no_to_is_not_asked_about_again(cx: &mut TestAppContext) {
        let (panel, cx, context, _root) = setup(cx, &[("kept.md", "Body\n")]);
        edited(&panel, cx);
        assert_eq!(goes_to("C:/work/b", &panel, &context, cx), 1);
        choose(1, cx); // Cancel
        assert_eq!(goes_to("C:/work/b", &panel, &context, cx), 0, "asked again");
        assert_eq!(goes_to("C:/work/c", &panel, &context, cx), 1, "not asked about another one");
        choose(1, cx);
        // Back where the note is, the next way out is a new one.
        assert_eq!(goes_to("C:/work/proj", &panel, &context, cx), 0);
        assert_eq!(goes_to("C:/work/c", &panel, &context, cx), 1, "never asked again");
    }

    /// Once the edit the user stayed for is saved, the panel is where they are, but not while the
    /// keyboard is still in that note.
    #[gpui::test]
    fn the_panel_moves_on_once_the_note_it_stayed_for_is_saved(cx: &mut TestAppContext) {
        let (panel, cx, context, _root) = setup(cx, &[("kept.md", "Body\n")]);
        edited(&panel, cx);
        assert_eq!(goes_to("C:/work/b", &panel, &context, cx), 1);
        choose(1, cx); // Cancel
        let note = here(cx, &panel);
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                window.focus(&p.doc.read(cx).focus.clone(), cx);
                assert!(p.save(None, window, cx));
            })
        });
        cx.run_until_parked();
        assert_eq!(here(cx, &panel), note, "taken from under the user's hands");
        cx.update(|window, cx| {
            window.blur(cx);
            panel.update(cx, |p, cx| p.doc.update(cx, |_, cx| cx.notify()));
        });
        cx.run_until_parked();
        assert_eq!(here(cx, &panel).project, mangle_project_dir("C:/work/b"));
        cx.update(|_, cx| assert!(panel.read(cx).open.is_none()));
    }

    /// An edit of the last run is in the note's editor again, unsaved, while the user is elsewhere.
    /// Where the note changed since, a save asks first; where it is gone, the text cannot go back.
    #[gpui::test]
    fn an_edit_of_the_last_run_comes_back(cx: &mut TestAppContext) {
        let (panel, cx, context, root) = setup(cx, &[("kept.md", "Body\n")]);
        edited(&panel, cx);
        let note = here(cx, &panel);
        let was = cx.update(|_, cx| {
            panel.update(cx, |p, cx| {
                let was = p.unsaved_text(cx).expect("nothing is unsaved");
                p.close_now(cx);
                assert_eq!(p.unsaved_text(cx), None);
                was
            })
        });
        let project = root.path().join("projects").join(&note.project);
        let file = project.join("memory").join("kept.md");
        let b = SideContext { folder: Some("C:/work/b".into()), ..context };
        let put_back = |cx: &mut VisualTestContext| {
            let back = cx.update(|window, cx| {
                panel.update(cx, |p, cx| p.put_back(&was, &b, window, cx).is_ok())
            });
            cx.run_until_parked();
            back
        };
        for changed in [false, true] {
            if changed {
                fs::write(&file, "An agent's, and longer\n").unwrap();
            }
            assert!(put_back(cx));
            assert_eq!(here(cx, &panel), note);
            let asked = cx.update(|window, cx| {
                let p = panel.read(cx);
                assert_eq!(p.editor.read(cx).content(), was.text);
                assert_eq!(p.unsaved(cx).as_deref(), Some("kept"));
                window.blur(cx);
                panel.update(cx, |p, cx| p.save(None, window, cx));
                trunkr_ui::OverlayHost::for_window(window, cx).unwrap().read(cx).dialog_count()
            });
            assert_eq!(asked, usize::from(changed), "changed: {changed}");
            let on_disk = fs::read_to_string(&file).unwrap();
            let want = if changed { "An agent's, and longer\n" } else { was.text.as_str() };
            assert_eq!(on_disk, want);
            if changed {
                cx.simulate_keystrokes("escape");
                cx.update(|_, cx| panel.update(cx, |p, cx| p.close_now(cx)));
            }
            cx.run_until_parked();
        }
        fs::remove_file(&file).unwrap();
        assert!(!put_back(cx), "there is no such note");
    }

    /// An edit of the last run in the notes of where the user is: nobody waits elsewhere, so the note
    /// stays open once it is saved.
    #[gpui::test]
    fn an_edit_that_came_back_where_the_user_is_stays_open(cx: &mut TestAppContext) {
        let (panel, cx, context, _root) = setup(cx, &[("kept.md", "Body\n")]);
        edited(&panel, cx);
        let was = cx.update(|_, cx| {
            panel.update(cx, |p, cx| {
                let was = p.unsaved_text(cx).expect("nothing is unsaved");
                p.close_now(cx);
                was
            })
        });
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| assert!(p.put_back(&was, &context, window, cx).is_ok()));
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| assert!(p.save(None, window, cx)));
            window.blur(cx);
            panel.update(cx, |p, cx| p.doc.update(cx, |_, cx| cx.notify()));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let p = panel.read(cx);
            assert!(!p.dirty(cx));
            assert_eq!(p.open.as_ref().map(|open| open.slug.as_str()), Some("kept"), "it closed");
        });
    }

    /// WHEN "Save" before a switch meets a note that changed on disk THEN Overwrite saves the edit
    /// and the panel goes where the pane is.
    #[gpui::test]
    fn a_switch_goes_on_once_a_conflict_is_answered(cx: &mut TestAppContext) {
        let (panel, cx, context, root) = setup(cx, &[("kept.md", "Body\n")]);
        edited(&panel, cx);
        let project = root.path().join("projects").join(mangle_project_dir("C:/work/proj"));
        let note = project.join("memory").join("kept.md");
        fs::write(&note, "An agent's, and longer\n").unwrap();
        assert_eq!(goes_to("C:/work/b", &panel, &context, cx), 1);
        choose(2, cx); // Save
        choose(2, cx); // Overwrite
        let saved = fs::read_to_string(&note).unwrap();
        assert!(saved.contains("Body") && saved.contains('x'), "not saved: {saved}");
        let b = BucketRef { profile: "default".into(), project: mangle_project_dir("C:/work/b") };
        assert_eq!(here(cx, &panel), b, "the panel stayed");
    }

    /// The note's own keys reach the panel from inside the note's update: the panel updating the
    /// note in turn ended the app.
    #[gpui::test]
    fn a_note_closes_from_inside_its_own_update(cx: &mut TestAppContext) {
        let (panel, cx, _, _root) = setup(cx, &[("kept.md", "---\nname: kept\n---\n\nBody\n")]);
        let at = here(cx, &panel);
        cx.update(|window, cx| panel.update(cx, |p, cx| p.select("kept".into(), at, window, cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let doc = panel.read(cx).doc.clone();
            doc.update(cx, |_, cx| panel.update(cx, |p, cx| p.close(window, cx)));
            assert!(panel.read(cx).open.is_none());
        });
    }

    #[gpui::test]
    fn the_same_pane_again_keeps_all_and_the_open_note(cx: &mut TestAppContext) {
        let note = "---\nname: kept\n---\n\nBody\n";
        let (panel, cx, context, _root) = setup(cx, &[("kept.md", note)]);
        let at = here(cx, &panel);
        cx.update(|window, cx| panel.update(cx, |p, cx| p.show_all(window, cx)));
        cx.run_until_parked();
        cx.update(|window, cx| panel.update(cx, |p, cx| p.select("kept".into(), at, window, cx)));
        // The Files tab and back: the panel hidden, then shown, the pane the same.
        for shown in [false, true] {
            let again = SideContext { shown, ..context.clone() };
            cx.update(|window, cx| panel.update(cx, |p, cx| p.follow(&again, window, cx)));
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            let p = panel.read(cx);
            assert!(p.all.is_some(), "All was dropped");
            assert_eq!(p.open.as_ref().map(|o| o.slug.as_str()), Some("kept"));
        });
    }

    #[gpui::test]
    fn a_wikilink_opens_its_note_and_a_ghost_is_told_apart(cx: &mut TestAppContext) {
        let a = "---
name: A
---

See [[B note]] and [[Missing one]].
";
        let b = "---
name: B note
---

B
";
        let (panel, cx, _, _root) = setup(cx, &[("a.md", a), ("b-note.md", b)]);
        let at = here(cx, &panel);
        // In All, the bucket's own notes count, not the merged list's.
        cx.update(|window, cx| panel.update(cx, |p, cx| p.show_all(window, cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| p.select("a".into(), at.clone(), window, cx))
        });
        let (b_slug, ghost) = (normalize_slug("B note"), normalize_slug("Missing one"));
        cx.update(|_, cx| {
            let real = panel.read(cx).real_notes_in(&at);
            assert!(real.contains(&b_slug) && real.contains("a"), "{real:?}");
            assert!(!real.contains(&ghost));
        });
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| p.follow_wikilink(b_slug.clone(), "B note".into(), window, cx))
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let open = panel.read(cx).open.as_ref().map(|o| (o.slug.clone(), o.at.clone()));
            assert_eq!(open, Some((b_slug.clone(), at.clone())));
        });
        // A ghost opens nothing: it asks to create the note instead.
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.follow_wikilink(ghost.clone(), "Missing one".into(), window, cx)
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(panel.read(cx).open.as_ref().map(|o| o.slug.clone()), Some(b_slug.clone()));
        });
    }

    #[test]
    fn a_new_notes_title_needs_a_letter_and_a_free_name() {
        let taken: HashSet<String> = ["deploy-steps".to_owned()].into();
        assert_eq!(title_error("", None, &taken), Some("Enter a title"));
        // Only punctuation still names a note: `note-<hash>`.
        assert_eq!(title_error("!!!", None, &taken), None);
        assert_eq!(
            title_error("Deploy steps", None, &taken),
            Some("A note with that name already exists")
        );
        assert_eq!(title_error("Deploy notes", None, &taken), None);
        // An index's name is refused in the dialog, which keeps the typed text.
        let index = Some("That name is reserved for the index");
        assert_eq!(title_error("Memory", None, &taken), index);
        assert_eq!(title_error("Index", None, &taken), index);
        // A ghost link's note gets the link's name, whatever the title says.
        let taken_by_link = title_error("Deploy notes", Some("deploy-steps"), &taken);
        assert_eq!(taken_by_link, Some("A note with that name already exists"));
        assert_eq!(title_error("Deploy steps", Some("deploy-later"), &taken), None);
    }

    /// #888: the panel's "Sync Claude memory" is the switch of the workspace whose memory is on
    /// screen, and a delete made in the panel reaches the other devices without the question the
    /// same deletes made by Claude Code are held back for.
    #[gpui::test]
    fn the_panels_switch_is_its_workspaces_and_its_deletes_are_not_held(cx: &mut TestAppContext) {
        use crate::sync::tests::{after_the_debounce, claude_writes, signed_in_with_memory};
        let (vault, _dir, cx, notes) = signed_in_with_memory(cx);
        for name in ["b.md", "c.md", "d.md", "e.md"] {
            claude_writes(&notes, name);
        }
        cx.update(|_, cx| crate::sync::set_memory_switch(cx, "ws:w1", true));
        after_the_debounce(cx);
        let rev = || vault.lock().unwrap().notes.as_ref().map(|n| n.1);
        assert_eq!(rev(), Some(1), "the five notes synced");

        // `<claude>/projects/<project>/memory`: the panel on that bucket of System's.
        let root = notes.ancestors().nth(3).unwrap().to_path_buf();
        let project = notes.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
        let at = BucketRef { profile: "default".into(), project };
        let system = Profile { id: "default".into(), label: OWN_LOGIN.into(), root };
        cx.update(|_, cx| cx.set_global(FixedProfiles(vec![system])));
        let (panel, cx) = cx
            .cx
            .add_window_view(|window, cx| MemoryPanel::new(WeakEntity::new_invalid(), window, cx));
        cx.update(|_, cx| {
            panel.update(cx, |p, cx| {
                p.profiles = profiles(cx);
                p.bucket = Some(at.clone());
                p.find_sync_key(cx);
            })
        });
        cx.run_until_parked();
        let key = cx.update(|_, cx| panel.read(cx).sync_key.clone().and_then(|(_, key)| key));
        assert_eq!(key.as_deref(), Some("ws:w1"));

        cx.update(|_, cx| {
            panel.update(cx, |p, cx| {
                for slug in ["a", "b", "c", "d"] {
                    p.delete_now(slug, &at, cx);
                }
            })
        });
        cx.run_until_parked();
        assert!(!notes.join("a.md").exists() && notes.join("e.md").exists());
        cx.update(|_, cx| crate::sync::run(cx, |m| m.sync_now()).detach());
        cx.run_until_parked();
        let held = cx.update(|_, cx| crate::sync::state(cx).unwrap().memory.clone().unwrap().held);
        assert!(held.is_empty(), "the panel's own deletes waited for the question");
        assert_eq!(rev(), Some(2), "the deletes went out");
    }
}
