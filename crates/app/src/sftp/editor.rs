//! The SFTP editor: one text file of either side, over the two columns. Read and written with the
//! Files editor's contract (`trunkr_sftp::text`): strict UTF-8, the line ending put back, a save
//! only over the version that was opened, so a file changed on the other side asks Reload / Cancel
//! / Overwrite. It looks like the Files editor: the same head, Save and syntax colours.

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, Render, SharedString,
    Subscription, Task, Window, actions, div, prelude::*, px, relative,
};
use trunkr_core::chrome::tokens;
use trunkr_core::file_stamp::{FileStamp, SaveExpect};
use trunkr_core::sftp::visible_name;
use trunkr_core::syntax::Lang;
use trunkr_core::text_eol::Eol;
use trunkr_core::unsaved::{At, Unsaved};
use trunkr_core::workspace_files::{BOM, FileText, Unreadable};
use trunkr_sftp::text::{Saved, is_gone, left_of, read_text, write_text};
use trunkr_ui::{IconButton, IconKind, Pressed, Problem, TextFieldEvent, TextInput, Tip, hsla};

use super::Place;
use crate::doc_head::{DocHead, EDGE, SAVE_TIP, save_button};
use crate::editor_dialogs::{
    CHANGED_SINCE, Conflict, GONE_SINCE, Leave, ask_over, ask_save, gone, unmark, unreadable,
};
use crate::files_panel::doc::{highlights, mixed_eol_line};
use crate::theme::ActiveTheme;
use crate::workspace::unsaved::{Done, NotBack};

actions!(sftp_editor, [SaveFile, LeaveFile]);

const CONTEXT: &str = "SftpEditor";

pub fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    vec![KeyBinding::new("secondary-s", SaveFile, c), KeyBinding::new("escape", LeaveFile, c)]
}

/// The editor closed: the folder of its file, to read again, and why the file did not open.
pub struct Closed {
    pub location: String,
    pub dir: String,
    pub why: Option<String>,
}

pub struct Editor {
    place: Place,
    path: String,
    lang: Lang,
    input: Entity<TextInput>,
    eol: Eol,
    /// The file mixes line endings: a save writes `eol` throughout, which the footer says.
    mixed_eol: bool,
    /// The file starts with a byte order mark, which the editor leaves out and a save puts back.
    bom: bool,
    /// The version shown, which a save asserts; `None` until it is read.
    stamp: Option<FileStamp>,
    saved: SharedString,
    /// What the last save sent, where it broke off: the file may have a part of it.
    cut_off: Option<String>,
    dirty: bool,
    saving: bool,
    /// Runs once the text as it is then is saved; a save that does not go through drops it.
    after_save: Option<AfterSave>,
    /// What the last run had unsaved here, laid over the file once it is read.
    back: Option<(Unsaved, Done)>,
    /// What the last save or reload failed at, under the head until the next one.
    problem: Problem,
    focus: FocusHandle,
    _task: Option<Task<()>>,
    _input: Subscription,
    _theme: Subscription,
}

type AfterSave = Box<dyn FnOnce(&mut Window, &mut App)>;

impl EventEmitter<Closed> for Editor {}

impl Editor {
    pub fn new(place: Place, path: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(true, "", cx);
            input.set_tab_width(4, cx);
            input.set_code(cx);
            input
        });
        let sub = cx.subscribe(&input, |this, input, e: &TextFieldEvent, cx| {
            if *e == TextFieldEvent::Changed {
                let changed = this.saved != input.read(cx).content() || this.cut_off.is_some();
                this.dirty = this.stamp.is_some() && changed;
                this.colour(cx);
            }
        });
        let theme = cx.observe_global::<ActiveTheme>(|this, cx| this.colour(cx));
        let lang = Lang::for_path(&path);
        let mut editor = Editor {
            place,
            path,
            lang,
            input,
            eol: Eol::Lf,
            mixed_eol: false,
            bom: false,
            stamp: None,
            saved: SharedString::default(),
            cut_off: None,
            dirty: false,
            saving: false,
            after_save: None,
            back: None,
            problem: Problem::default(),
            focus: cx.focus_handle(),
            _task: None,
            _input: sub,
            _theme: theme,
        };
        editor.load(window, cx);
        editor
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.problem.clear();
        cx.notify();
        let (fs, path) = (self.place.fs.clone(), self.path.clone());
        let read = cx.background_executor().spawn(async move {
            let read = read_text(fs.as_ref(), &path);
            let missing = matches!(&read, Err(e) if e.why == Unreadable::Missing);
            (read, missing && is_gone(fs.as_ref(), &path))
        });
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let (read, no_file) = read.await;
            let _ = this.update_in(cx, |this, window, cx| match (read, this.back.take()) {
                (Ok(file), None) => this.show(file, window, cx),
                (Ok(file), Some((was, done))) => {
                    this.show(file, window, cx);
                    this.lay_over(&was, cx);
                    done(Ok(()), cx);
                }
                (Err(_), Some((was, done))) if no_file => {
                    this.show(gone(was.eol), window, cx);
                    this.lay_over(&was, cx);
                    done(Ok(()), cx);
                }
                (Err(e), back) => {
                    // What the server named in it is shown as the file list shows it (#921).
                    let text = e.message.as_ref().map(|m| visible_name(m));
                    let text = text.unwrap_or_else(|| unreadable(e.why).to_string());
                    if let Some((_, done)) = back {
                        done(Err(NotBack::unread(e)), cx);
                    }
                    // A text already shown is the only copy left: it stays, and says so here.
                    match this.stamp {
                        Some(_) => this.failed(text, cx),
                        None => this.closed(Some(text), cx),
                    }
                }
            });
        }));
    }

    fn show(&mut self, file: FileText, window: &mut Window, cx: &mut Context<Self>) {
        let (text, bom) = file.without_bom();
        self.input.update(cx, |i, cx| {
            i.set_text(text, cx);
            i.select(0..0, cx);
        });
        self.saved = self.input.read(cx).text();
        self.eol = file.eol;
        self.mixed_eol = file.mixed_eol;
        self.bom = bom;
        self.stamp = Some(file.stamp);
        self.cut_off = None;
        self.dirty = false;
        self.colour(cx);
        window.focus(&self.input.focus_handle(cx), cx);
        cx.notify();
    }

    /// Lays `was`, what the last run had unsaved here, over the file just shown; undo brings the
    /// file's own text back. Where the file changed since, a save asks.
    fn lay_over(&mut self, was: &Unsaved, cx: &mut Context<Self>) {
        if self.saved.as_ref() == was.text {
            return;
        }
        match self.stamp {
            Some(FileStamp::Absent) => self.problem.set(GONE_SINCE),
            now if now != Some(was.seen) => {
                self.stamp = Some(was.seen);
                self.problem.set(CHANGED_SINCE);
            }
            _ => {}
        }
        (self.eol, self.bom) = (was.eol, was.bom);
        self.input.update(cx, |i, cx| {
            i.replace_text(&was.text, cx);
            i.select(0..0, cx);
        });
        self.dirty = true;
        self.colour(cx);
    }

    /// `was` over the file once that is read; `done` hears whether it was.
    pub(super) fn put_back(&mut self, was: Unsaved, done: Done) {
        self.back = Some((was, done));
    }

    /// The text while it is unsaved, with what its save needs, for the next start.
    pub(super) fn unsaved_text(&self, cx: &App) -> Option<Unsaved> {
        let seen = self.stamp.filter(|_| self.dirty)?;
        let server = self.place.host.clone().map(|host| (host, self.place.label.clone()));
        let at = At::Sftp { server, path: self.path.clone() };
        let text = self.input.read(cx).content().to_owned();
        Some(Unsaved { at, text, seen, eol: self.eol, bom: self.bom })
    }

    pub(super) fn save(
        &mut self,
        expect: Option<SaveExpect>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(stamp) = self.stamp else { return };
        if self.saving || (!self.dirty && expect.is_none()) {
            return;
        }
        self.saving = true;
        self.problem.clear();
        cx.notify();
        let text = self.input.read(cx).text();
        let (fs, path, eol) = (self.place.fs.clone(), self.path.clone(), self.eol);
        let expect = expect.unwrap_or(SaveExpect::Stamp(stamp));
        let content = if self.bom { format!("{BOM}{text}") } else { text.to_string() };
        let cut_off = self.cut_off.clone();
        let write = cx.background_executor().spawn(async move {
            // What came of a save that broke off is the user's own: this one goes over it.
            let left = cut_off.filter(|_| expect != SaveExpect::Overwrite);
            let left = left.and_then(|sent| left_of(fs.as_ref(), &path, &sent, eol));
            let expect = left.map_or(expect, SaveExpect::Stamp);
            (write_text(fs.as_ref(), &path, &content, eol, expect), content)
        });
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let (saved, content) = write.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match saved {
                    Saved::Written(stamp) => {
                        this.stamp = Some(stamp);
                        this.mixed_eol = false;
                        this.saved = text.clone();
                        this.cut_off = None;
                        this.dirty = this.input.read(cx).text() != text;
                        match this.after_save.take_if(|_| !this.dirty) {
                            Some(next) => window.defer(cx, next),
                            // Typed while it wrote: that is saved too.
                            None if this.after_save.is_some() => this.save(None, window, cx),
                            None => {}
                        }
                    }
                    Saved::Conflict => this.ask_conflict(window, cx),
                    Saved::Refused(message) => {
                        this.after_save = None;
                        this.failed(visible_name(&message), cx);
                    }
                    Saved::CutOff(message) => {
                        this.after_save = None;
                        (this.cut_off, this.dirty) = (Some(content), true);
                        this.failed(visible_name(&message), cx);
                    }
                }
                cx.notify();
            });
        }));
    }

    /// The syntax colours for the text as it is now, in the active theme.
    fn colour(&mut self, cx: &mut Context<Self>) {
        let highlights = highlights(self.input.read(cx).content(), self.lang, cx);
        self.input.update(cx, |input, cx| input.set_highlights(highlights, cx));
        cx.notify();
    }

    /// The file changed on the other side since it was opened: Cancel leaves both as they are.
    fn ask_conflict(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let cut_off = self.cut_off.is_some();
        ask_over(&self.name(), cut_off, None, window, cx, move |pick, window, cx| {
            let _ = this.update(cx, |e, cx| match pick {
                Conflict::Reload => {
                    e.after_save = None;
                    e.load(window, cx);
                }
                Conflict::Cancel => e.after_save = None,
                Conflict::Overwrite => e.save(Some(SaveExpect::Overwrite), window, cx),
            });
        });
    }

    /// Edits not saved yet.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    #[cfg(test)]
    pub fn problem_text(&self) -> Option<String> {
        self.problem.text().map(str::to_owned)
    }

    /// Types `text` at the caret, as a key press would.
    #[cfg(test)]
    pub fn type_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.insert_text(text, cx));
    }

    pub(super) fn name(&self) -> String {
        trunkr_core::sftp::visible_name(&self.place.fs.basename(&self.path))
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        self.leave(window, cx, move |_, cx| {
            let _ = this.update(cx, |e, cx| e.close_now(cx));
        });
    }

    /// Esc: what is marked, then back to the lists the text lies over. A changed text stays, and
    /// asks nothing: it closes with ✕.
    fn on_leave(&mut self, _: &LeaveFile, window: &mut Window, cx: &mut Context<Self>) {
        if !unmark(&self.input, cx) && !self.dirty {
            self.close(window, cx);
        }
    }

    /// Runs `then` once the unsaved changes are out of the way, after this update: at once without
    /// any, else after the question; not at all where the user stays, or a save does not go through.
    pub(super) fn leave(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Window, &mut App) + 'static,
    ) {
        if !self.dirty {
            return window.defer(cx, then);
        }
        let this = cx.weak_entity();
        ask_save(&self.name(), false, None, window, cx, move |choice, window, cx| {
            let _ = this.update(cx, |e, cx| match choice {
                Leave::Stay => window.focus(&e.input.focus_handle(cx), cx),
                Leave::DontSave => window.defer(cx, then),
                Leave::Save => {
                    e.after_save = Some(Box::new(then));
                    // One on its way runs it when it lands.
                    e.save(None, window, cx);
                }
            });
        });
    }

    fn close_now(&mut self, cx: &mut Context<Self>) {
        self.closed(None, cx);
    }

    fn closed(&mut self, why: Option<String>, cx: &mut Context<Self>) {
        let dir = self.place.fs.parent(&self.path);
        cx.emit(Closed { location: self.place.id.clone(), dir, why });
    }

    fn failed(&mut self, why: String, cx: &mut Context<Self>) {
        self.problem.set(why);
        cx.notify();
    }
}

impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = crate::theme::paper(cx).chrome;
        let save = save_button("sftp-save", self.dirty).on_press(cx.listener(
            |e, _: &Pressed, window, cx| {
                // The keyboard stays with the text.
                window.focus(&e.input.focus_handle(cx), cx);
                e.save(None, window, cx);
            },
        ));
        let close = IconButton::close("sftp-close-editor", IconKind::Header)
            .on_press(cx.listener(|e, _: &Pressed, window, cx| e.close(window, cx)));
        let close_tip = if self.dirty { "Close" } else { "Close (Esc)" };
        let folder = visible_name(&self.place.fs.parent(&self.path));
        let head = DocHead {
            id: "sftp-editor-path",
            name: self.name().into(),
            place: Some(format!("{} \u{b7} {folder}", self.place.label).into()),
            dirty: self.dirty,
            on_name_twice: None,
        };
        let bar = head
            .draw(
                &t,
                [
                    Tip::new("sftp-save-tip", SAVE_TIP, save).into_any_element(),
                    Tip::new("sftp-close-tip", close_tip, close).into_any_element(),
                ],
            )
            .debug_selector(|| "sftp-editor-head".into());
        let clear = cx.listener(|e, _: &Pressed, _, cx| {
            e.problem.clear();
            cx.notify();
        });
        div()
            .track_focus(&self.focus)
            .key_context(CONTEXT)
            .on_action(cx.listener(|e, _: &SaveFile, window, cx| e.save(None, window, cx)))
            .on_action(cx.listener(Self::on_leave))
            .size_full()
            .flex()
            .flex_col()
            .bg(hsla(t.bg))
            .child(bar)
            .children(self.problem.row("sftp-editor-problem", &t, clear))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .px(px(EDGE))
                    .py(px(tokens::SPACE_SM))
                    .font_family(trunkr_ui::mono_font())
                    .text_size(px(tokens::UI_FONT_SM))
                    .line_height(relative(1.5))
                    .text_color(hsla(t.text))
                    .child(self.input.clone()),
            )
            .children(self.mixed_eol.then(|| mixed_eol_line(self.eol, &t)))
    }
}
