//! The SFTP editor: one text file of either side, over the two columns. Read and written with the
//! Files editor's contract (`trunkr_sftp::text`): strict UTF-8, the line ending put back, a save
//! only over the version that was opened, so a file changed on the other side asks Reload / Cancel
//! / Overwrite. It looks like the Files editor: the same head, Save and syntax colours.

use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, Render,
    SharedString, Subscription, Task, Window, actions, div, prelude::*, px, relative,
};
use trunkr_core::chrome::tokens;
use trunkr_core::file_stamp::{FileStamp, SaveExpect};
use trunkr_core::sftp::visible_name;
use trunkr_core::syntax::Lang;
use trunkr_core::text_eol::Eol;
use trunkr_core::workspace_files::BOM;
use trunkr_sftp::text::{Saved, read_text, write_text};
use trunkr_ui::{Pressed, Problem, TextFieldEvent, TextInput, Tip, chrome, hsla};

use super::Place;
use crate::editor_dialogs::{Conflict, ask_conflict, ask_discard, unreadable};
use crate::files_panel::doc::{highlights, mixed_eol_line, save_button};
use crate::theme::ActiveTheme;

actions!(sftp_editor, [SaveFile, CloseFile]);

const CONTEXT: &str = "SftpEditor";

pub fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    vec![KeyBinding::new("secondary-s", SaveFile, c), KeyBinding::new("escape", CloseFile, c)]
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
    dirty: bool,
    saving: bool,
    /// What the last save or reload failed at, under the head until the next one.
    problem: Problem,
    focus: FocusHandle,
    _task: Option<Task<()>>,
    _input: Subscription,
    _theme: Subscription,
}

impl EventEmitter<Closed> for Editor {}

impl Editor {
    pub fn new(place: Place, path: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(true, "", cx);
            input.set_tab_width(4, cx);
            input
        });
        let sub = cx.subscribe(&input, |this, input, e: &TextFieldEvent, cx| {
            if *e == TextFieldEvent::Changed {
                this.dirty = this.stamp.is_some() && this.saved != input.read(cx).content();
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
            dirty: false,
            saving: false,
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
        let read = cx.background_executor().spawn(async move { read_text(fs.as_ref(), &path) });
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            let _ = this.update_in(cx, |this, window, cx| match read {
                Ok(file) => {
                    let (text, bom) = file.without_bom();
                    this.input.update(cx, |i, cx| {
                        i.set_text(text, cx);
                        i.select(0..0, cx);
                    });
                    this.saved = this.input.read(cx).text();
                    this.eol = file.eol;
                    this.mixed_eol = file.mixed_eol;
                    this.bom = bom;
                    this.stamp = Some(file.stamp);
                    this.dirty = false;
                    this.colour(cx);
                    window.focus(&this.input.focus_handle(cx), cx);
                    cx.notify();
                }
                Err(e) => {
                    // What the server named in it is shown as the file list shows it (#921).
                    let text = e.message.map(|m| visible_name(&m));
                    let text = text.unwrap_or_else(|| unreadable(e.why).to_string());
                    // A text already shown is the only copy left: it stays, and says so here.
                    match this.stamp {
                        Some(_) => this.failed(text, cx),
                        None => this.closed(Some(text), cx),
                    }
                }
            });
        }));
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
        let write = cx
            .background_executor()
            .spawn(async move { write_text(fs.as_ref(), &path, &content, eol, expect) });
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let saved = write.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match saved {
                    Saved::Written(stamp) => {
                        this.stamp = Some(stamp);
                        this.mixed_eol = false;
                        this.saved = text.clone();
                        this.dirty = this.input.read(cx).text() != text;
                    }
                    Saved::Conflict => this.ask_conflict(window, cx),
                    Saved::Refused(message) => this.failed(visible_name(&message), cx),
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
        ask_conflict(&self.name(), window, cx, move |pick, window, cx| {
            let _ = this.update(cx, |e, cx| match pick {
                Conflict::Reload => e.load(window, cx),
                Conflict::Cancel => {}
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
        if !self.dirty {
            return self.close_now(cx);
        }
        let this = cx.weak_entity();
        ask_discard(&self.name(), window, cx, move |_, cx| {
            let _ = this.update(cx, |e, cx| e.close_now(cx));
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
        let t = *chrome(cx);
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .flex_none()
                .px(px(8.0))
                .py(px(2.0))
                .rounded(trunkr_ui::rpx(5.0))
                .cursor_pointer()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .hover(|s| s.bg(hsla(t.hover)).text_color(hsla(t.text)))
                .child(label)
        };
        let save = save_button("sftp-save", self.dirty, &t)
            .on_click(cx.listener(|e, _: &ClickEvent, window, cx| e.save(None, window, cx)));
        let close = button("sftp-close-editor", "\u{2715}")
            .on_click(cx.listener(|e, _: &ClickEvent, window, cx| e.close(window, cx)));
        let name = trunkr_core::sftp::visible_name(&self.path);
        let place = format!("{} \u{b7} {}", self.place.label, name);
        let bar = div()
            .debug_selector(|| "sftp-editor-head".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.0))
            .px(px(10.0))
            .py(px(6.0))
            .child(
                div()
                    .size(px(7.0))
                    .rounded_full()
                    .bg(hsla(t.text_dim))
                    .when(!self.dirty, |d| d.invisible()),
            )
            .child(
                trunkr_ui::cut_text("sftp-editor-path", place)
                    .flex_1()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_dim)),
            )
            .child(Tip::new("sftp-save-tip", "Save (Ctrl+S)", save))
            .child(Tip::new("sftp-close-tip", "Close file", close));
        let clear = cx.listener(|e, _: &Pressed, _, cx| {
            e.problem.clear();
            cx.notify();
        });
        div()
            .track_focus(&self.focus)
            .key_context(CONTEXT)
            .on_action(cx.listener(|e, _: &SaveFile, window, cx| e.save(None, window, cx)))
            .on_action(cx.listener(|e, _: &CloseFile, window, cx| e.close(window, cx)))
            // Flush with the columns it covers.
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
                    .px(px(10.0))
                    .py(px(8.0))
                    .font_family(trunkr_ui::mono_font())
                    .text_size(px(tokens::UI_FONT_SM))
                    .line_height(relative(1.5))
                    .text_color(hsla(t.text))
                    .child(self.input.clone()),
            )
            .children(self.mixed_eol.then(|| mixed_eol_line(self.eol, &t)))
    }
}
