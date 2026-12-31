//! The editable text inside a text field or text area: draws the text, the selection and the
//! caret, takes keys (in the key context `UiTextField`), the mouse and the IME. What an edit does
//! to the text is `trunkr_core::text_edit`; this file only puts it on screen.

use std::ops::Range;
use std::time::Duration;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, Font, GlobalElementId,
    HighlightStyle, Hsla, IndentAdjustment, InspectorElementId, KeyBinding, LayoutId, LineFragment,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    ScrollWheelEvent, ShapedLine, SharedString, Style, Task, TextAlign, TextRun, TruncateFrom,
    UTF16Selection, UnderlineStyle, Window, actions, div, fill, point, prelude::*, px, relative,
    size,
};
use trunkr_core::text_edit::{EditBuffer, indent_unit, row_of, utf16_to_byte};
use unicode_segmentation::UnicodeSegmentation;

use crate::scroll::{GUTTER, offset_for_thumb, page, thumb_metrics};
use crate::{OverlayHost, chrome, hsla};

actions!(
    text_input,
    [
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteWordRight,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        Up,
        Down,
        SelectUp,
        SelectDown,
        PageUp,
        PageDown,
        ImeKey,
        Home,
        End,
        SelectHome,
        SelectEnd,
        DocStart,
        DocEnd,
        SelectDocStart,
        SelectDocEnd,
        SelectAll,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        Enter,
        Newline,
    ]
);

/// The key context of a focused text field. Its keys never reach a terminal pane.
pub const CONTEXT: &str = "UiTextField";

/// The longest text a field hands an accessibility client, in bytes.
const A11Y_VALUE_MAX: usize = 64 * 1024;

/// A password field shows one of these per character.
const MASK: &str = "•";

/// The room between a line's number and the text, in the size of the text.
const NUMBERS_AIR: f32 = 1.4;

/// Half the blink period of the caret.
const BLINK: Duration = Duration::from_millis(500);

/// The keys of a text field: Windows' and Linux' conventions, macOS' where they differ.
pub(crate) fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    let mut keys = vec![
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("shift-backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("escape", ImeKey, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("secondary-a", SelectAll, c),
        KeyBinding::new("secondary-c", Copy, c),
        KeyBinding::new("secondary-x", Cut, c),
        KeyBinding::new("secondary-v", Paste, c),
        KeyBinding::new("secondary-z", Undo, c),
        KeyBinding::new("secondary-shift-z", Redo, c),
        KeyBinding::new("enter", Enter, c),
        KeyBinding::new("shift-enter", Newline, c),
    ];
    if cfg!(target_os = "macos") {
        keys.extend([
            KeyBinding::new("alt-backspace", DeleteWordLeft, c),
            KeyBinding::new("alt-delete", DeleteWordRight, c),
            KeyBinding::new("alt-left", WordLeft, c),
            KeyBinding::new("alt-right", WordRight, c),
            KeyBinding::new("alt-shift-left", SelectWordLeft, c),
            KeyBinding::new("alt-shift-right", SelectWordRight, c),
            KeyBinding::new("cmd-left", Home, c),
            KeyBinding::new("cmd-right", End, c),
            KeyBinding::new("cmd-shift-left", SelectHome, c),
            KeyBinding::new("cmd-shift-right", SelectEnd, c),
            KeyBinding::new("cmd-up", DocStart, c),
            KeyBinding::new("cmd-down", DocEnd, c),
            KeyBinding::new("cmd-shift-up", SelectDocStart, c),
            KeyBinding::new("cmd-shift-down", SelectDocEnd, c),
        ]);
    } else {
        keys.extend([
            KeyBinding::new("ctrl-backspace", DeleteWordLeft, c),
            KeyBinding::new("ctrl-delete", DeleteWordRight, c),
            KeyBinding::new("ctrl-left", WordLeft, c),
            KeyBinding::new("ctrl-right", WordRight, c),
            KeyBinding::new("ctrl-shift-left", SelectWordLeft, c),
            KeyBinding::new("ctrl-shift-right", SelectWordRight, c),
            KeyBinding::new("home", Home, c),
            KeyBinding::new("end", End, c),
            KeyBinding::new("shift-home", SelectHome, c),
            KeyBinding::new("shift-end", SelectEnd, c),
            KeyBinding::new("ctrl-home", DocStart, c),
            KeyBinding::new("ctrl-end", DocEnd, c),
            KeyBinding::new("ctrl-shift-home", SelectDocStart, c),
            KeyBinding::new("ctrl-shift-end", SelectDocEnd, c),
            KeyBinding::new("ctrl-y", Redo, c),
            KeyBinding::new("ctrl-insert", Copy, c),
            KeyBinding::new("shift-insert", Paste, c),
            KeyBinding::new("shift-delete", Cut, c),
        ]);
    }
    keys
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextFieldEvent {
    Changed,
    /// Enter in a single-line field, unless it only finished an IME composition.
    Submit,
}

/// Whether Enter submits: not while the IME still composes (Enter commits the composition).
pub fn submit_on_enter(composing: bool) -> bool {
    !composing
}

/// What the last frame drew, for the mouse and the IME. Only the rows in view were shaped; these
/// shape any other row the same way.
struct Layout {
    /// Where row 0 is drawn (above the bounds once scrolled).
    origin: Point<Pixels>,
    line_height: Pixels,
    font: Font,
    font_size: Pixels,
    color: Hsla,
    /// PageUp and PageDown move by the rows this shows.
    view_height: Pixels,
    /// The width the rows wrap at, in a field that wraps.
    wrap: Option<Pixels>,
    bar: Option<Bar>,
}

/// The scrollbar of the last frame: its gutter and the heights its thumb stands for.
#[derive(Clone, Copy)]
struct Bar {
    gutter: Bounds<Pixels>,
    view: f32,
    content: f32,
}

pub struct TextInput {
    buffer: EditBuffer,
    focus: FocusHandle,
    multiline: bool,
    placeholder: SharedString,
    masked: bool,
    /// A tab is drawn as spaces up to the next multiple of this many columns; 0: as the font
    /// draws it.
    tabs: usize,
    /// Its lines have their numbers beside them.
    numbers: bool,
    /// A new line begins as far in as the one before it.
    keeps_indent: bool,
    /// What Tab moves its lines in with, once the text says it. Lines that were moved say another.
    unit: Option<&'static str>,
    /// Long lines go on in the next row, not sideways.
    wrap: bool,
    /// A text to read: it is selected and copied, never changed ([`crate::ReadText`]).
    read_only: bool,
    /// Colours over parts of the text: byte ranges, in order, not overlapping.
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    /// Selected, this part has no ground of a selection ([`Self::set_found`]).
    found: Option<Range<usize>>,
    scroll: Point<Pixels>,
    /// Scroll the caret into view on the next frame (it moved or the text changed).
    reveal: bool,
    /// ... even without the focus: a find's match, while the keys stay in the find field.
    reveal_unfocused: bool,
    /// Without the focus the view stands at the text's end.
    end_shown: bool,
    /// How often the text changed: whoever judged it knows whether it still is that text.
    edits: u64,
    layout: Option<Layout>,
    /// The widest row drawn since the text last changed: how far the view scrolls sideways.
    widest: Pixels,
    selecting: bool,
    /// The scrollbar's thumb is dragged: where the pointer and the thumb's top were at the press.
    thumb_drag: Option<(Pixels, f32)>,
    caret_on: bool,
    blink: Option<Task<()>>,
    /// What the caret, the selection and the placeholder draw in instead of the window's chrome
    /// (#815).
    pub(crate) chrome: Option<trunkr_core::chrome::ChromeTheme>,
}

impl EventEmitter<TextFieldEvent> for TextInput {}

impl TextInput {
    pub fn new(multiline: bool, text: &str, cx: &mut Context<Self>) -> Self {
        TextInput {
            buffer: EditBuffer::new(text, multiline),
            focus: cx.focus_handle().tab_stop(true),
            multiline,
            placeholder: SharedString::default(),
            masked: false,
            tabs: 0,
            numbers: false,
            keeps_indent: false,
            unit: None,
            wrap: false,
            read_only: false,
            highlights: Vec::new(),
            found: None,
            scroll: Point::default(),
            reveal: true,
            reveal_unfocused: false,
            end_shown: false,
            edits: 0,
            layout: None,
            widest: px(0.0),
            selecting: false,
            thumb_drag: None,
            caret_on: true,
            blink: None,
            chrome: None,
        }
    }

    /// Draws in `t`, not the window's chrome (#815: ssh's questions keep the base theme's).
    pub fn set_chrome(&mut self, t: trunkr_core::chrome::ChromeTheme) {
        self.chrome = Some(t);
    }

    /// Long lines go on in the next row instead of scrolling sideways.
    pub fn set_wrap(&mut self, on: bool) {
        self.wrap = on;
    }

    pub(crate) fn edits(&self) -> u64 {
        self.edits
    }

    pub fn wraps(&self) -> bool {
        self.wrap
    }

    /// A long text to be read: no key and no other program changes it, there is no caret, and what
    /// only moves one is left to whoever is around it.
    pub(crate) fn reading(text: &str, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        TextInput { focus, wrap: true, read_only: true, ..TextInput::new(true, text, cx) }
    }

    pub fn text(&self) -> SharedString {
        self.buffer.text().to_owned().into()
    }

    /// The text, borrowed: [`text`](Self::text) copies it, which a large file feels per keystroke.
    pub fn content(&self) -> &str {
        self.buffer.text()
    }

    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.unit = None;
        self.buffer.set_text(text);
        self.changed(true, cx);
    }

    /// Replaces the text, the caret, the selection and the view kept as far as they reach.
    pub fn set_text_keep_caret(&mut self, text: &str, cx: &mut Context<Self>) {
        self.buffer.set_text_keep_caret(text);
        self.changed(true, cx);
        self.reveal = false;
    }

    /// Inserts at the caret, replacing the selection, with the same undo and change event as typing.
    pub fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.buffer.insert(text);
        self.changed(true, cx);
    }

    /// Puts `text` in the place of all that stands here; undo brings that back.
    pub fn replace_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.buffer.select_all();
        self.insert_text(text, cx);
    }

    pub fn set_placeholder(&mut self, text: SharedString, cx: &mut Context<Self>) {
        if self.placeholder != text {
            self.placeholder = text;
            cx.notify();
        }
    }

    /// For a path: while nobody types in the field it shows the end of a text that does not fit,
    /// as the end says where one is, from a whole folder on: "…\\src\\lib".
    pub fn set_end_shown(&mut self, on: bool, cx: &mut Context<Self>) {
        self.end_shown = on;
        cx.notify();
    }

    pub fn set_masked(&mut self, masked: bool, cx: &mut Context<Self>) {
        self.masked = masked;
        self.widest = px(0.0);
        cx.notify();
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.buffer.select_all();
        self.changed(false, cx);
    }

    pub fn is_composing(&self) -> bool {
        self.buffer.marked().is_some()
    }

    pub fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    /// The caret is at the end, nothing selected.
    pub fn caret_at_end(&self) -> bool {
        let end = self.buffer.text().len();
        self.buffer.selection() == (end..end)
    }

    /// Draws a tab as spaces up to the next multiple of `width` columns (0: as the font draws it).
    pub fn set_tab_width(&mut self, width: usize, cx: &mut Context<Self>) {
        self.tabs = width;
        self.buffer.set_tab_width(width);
        self.widest = px(0.0);
        cx.notify();
    }

    /// The text of a file: its lines are numbered, and a new one begins as far in as the one before.
    pub fn set_code(&mut self, cx: &mut Context<Self>) {
        (self.numbers, self.keeps_indent) = (true, true);
        cx.notify();
    }

    /// Tab (`out`: Shift+Tab) in the text of a file: on to the next stop, or the lines selected
    /// further in or out, by what the text itself is moved in with.
    pub fn indent(&mut self, out: bool, cx: &mut Context<Self>) {
        self.unit = self.unit.or_else(|| indent_unit(self.buffer.text()));
        let unit = self.unit.unwrap_or("\t");
        if out {
            self.buffer.move_out(unit)
        } else {
            self.buffer.move_in(unit)
        }
        self.changed(true, cx);
    }

    fn break_line(&mut self, cx: &mut Context<Self>) {
        if self.keeps_indent {
            self.buffer.break_line()
        } else {
            self.buffer.insert("\n")
        }
        self.changed(true, cx);
    }

    /// Colours parts of the text (the Files editor's syntax highlighting): byte ranges, in order,
    /// not overlapping. One that no longer fits the text is drawn plain.
    pub fn set_highlights(
        &mut self,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
        cx: &mut Context<Self>,
    ) {
        self.highlights = highlights;
        cx.notify();
    }

    /// The part a search stands on, whose highlight says so: while exactly that is selected, it is no
    /// selection that shows.
    pub fn set_found(&mut self, found: Option<Range<usize>>, cx: &mut Context<Self>) {
        self.found = found;
        cx.notify();
    }

    /// `text` typed over the selection.
    pub fn insert(&mut self, text: &str, cx: &mut Context<Self>) {
        self.buffer.insert(text);
        self.changed(true, cx);
    }

    pub fn selection(&self) -> Range<usize> {
        self.buffer.selection()
    }

    /// Selects `range` (a caret where it is empty), within the text.
    pub fn select(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        self.buffer.set_cursor(range.start, false);
        self.buffer.set_cursor(range.end, true);
        self.changed(false, cx);
    }

    /// Selects `range` and brings it into view with the lines around it, also while another element
    /// has the focus.
    pub fn select_into_view(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        self.select(range, cx);
        self.reveal_unfocused = true;
    }

    /// After every edit or caret move: show the caret, bring it into view, repaint.
    fn changed(&mut self, edited: bool, cx: &mut Context<Self>) {
        self.reveal = true;
        self.caret_on = true;
        if edited {
            self.edits += 1;
            self.widest = px(0.0);
            cx.emit(TextFieldEvent::Changed);
        }
        cx.notify();
    }

    fn line_ranges(&self) -> Vec<Range<usize>> {
        if self.multiline {
            self.buffer.lines()
        } else {
            std::iter::once(0..self.buffer.text().len()).collect()
        }
    }

    /// The rows the text is drawn in: its lines, each cut where it passes `wrap`.
    fn rows(
        &self,
        wrap: Option<Pixels>,
        font: &Font,
        font_size: Pixels,
        window: &Window,
    ) -> Vec<Range<usize>> {
        let lines = self.line_ranges();
        let Some(width) = wrap else { return lines };
        let mut wrapper = window.text_system().line_wrapper(font.clone(), font_size);
        let mut rows = Vec::new();
        for line in lines {
            let mut start = line.start;
            loop {
                let rest = &self.buffer.text()[start..line.end];
                let text = [LineFragment::text(rest)];
                let cut = wrapper.wrap_line(&text, width, IndentAdjustment::NoIndent).next();
                let Some(cut) = cut else { break };
                // Never inside a shown character (an emoji of several); one wider than the row
                // has a row of its own.
                let at = self.buffer.floor_grapheme(start + cut.ix);
                let first = rest.graphemes(true).next().map_or(rest.len(), str::len);
                let at = at.max(start + first);
                if at >= line.end {
                    break;
                }
                rows.push(start..at);
                start = at;
            }
            rows.push(start..line.end);
        }
        rows
    }

    /// The rows as the last frame's width cuts the text as it is now.
    fn rows_of(&self, layout: &Layout, window: &Window) -> Vec<Range<usize>> {
        self.rows(layout.wrap, &layout.font, layout.font_size, window)
    }

    /// How many rows the text takes, as wide as it was drawn last.
    pub(crate) fn row_count(&self, window: &Window) -> usize {
        let rows = self.layout.as_ref().map(|layout| self.rows_of(layout, window));
        rows.unwrap_or_else(|| self.line_ranges()).len()
    }

    /// Before a key that moves by rows: what the rows are, in a field that wraps.
    fn tell_rows(&mut self, window: &Window) {
        if self.wrap
            && let Some(layout) = &self.layout
        {
            let rows = self.rows_of(layout, window);
            self.buffer.set_rows(rows);
        }
    }

    /// The text of `line` as drawn: dots in a password field.
    fn display(&self, line: &Range<usize>) -> SharedString {
        let text = &self.buffer.text()[line.clone()];
        if self.masked {
            MASK.repeat(text.graphemes(true).count()).into()
        } else if self.tabs > 0 && text.contains('\t') {
            expand_tabs(text, self.tabs).into()
        } else {
            text.to_owned().into()
        }
    }

    /// A text offset inside `line` as an offset into its drawn text.
    fn text_to_display(&self, line: &Range<usize>, offset: usize) -> usize {
        let local = offset.clamp(line.start, line.end) - line.start;
        shown_offset(&self.buffer.text()[line.clone()], local, self.masked, self.tabs)
    }

    fn display_to_text(&self, line: &Range<usize>, display: usize) -> usize {
        line.start + text_offset(&self.buffer.text()[line.clone()], display, self.masked, self.tabs)
    }

    /// `line`'s runs with the highlights on it, in the drawn text's offsets: `run` where none is,
    /// `run` in a highlight's colour and weight where one is.
    fn colour_runs(&self, line: &Range<usize>, shown_len: usize, run: TextRun) -> Vec<TextRun> {
        let text = self.buffer.text();
        let from = self.highlights.partition_point(|(r, _)| r.end <= line.start);
        let mut runs = Vec::new();
        let mut at = 0;
        for (range, style) in &self.highlights[from..] {
            if range.start >= line.end {
                break;
            }
            let (start, end) = (range.start.max(line.start), range.end.min(line.end));
            if start >= end || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
                continue;
            }
            let (a, b) = (self.text_to_display(line, start), self.text_to_display(line, end));
            if a < at {
                continue;
            }
            if a > at {
                runs.push(TextRun { len: a - at, ..run.clone() });
            }
            let mut font = run.font.clone();
            font.weight = style.font_weight.unwrap_or(font.weight);
            font.style = style.font_style.unwrap_or(font.style);
            let color = style.color.unwrap_or(run.color);
            let background_color = style.background_color;
            runs.push(TextRun { len: b - a, color, font, background_color, ..run.clone() });
            at = b;
        }
        if at < shown_len || runs.is_empty() {
            runs.push(TextRun { len: shown_len - at, ..run });
        }
        runs
    }

    /// `line` shaped as it is drawn: its colours, the IME's marked text underlined.
    fn shape(
        &self,
        line: &Range<usize>,
        font: &Font,
        font_size: Pixels,
        color: Hsla,
        window: &Window,
    ) -> ShapedLine {
        let text = self.display(line);
        let run = TextRun {
            len: text.len(),
            font: font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        // The IME's marked text is underlined, as the platform shows it.
        let runs = match self.buffer.marked().filter(|m| m.start < line.end && m.end > line.start) {
            Some(m) => {
                let (a, b) =
                    (self.text_to_display(line, m.start), self.text_to_display(line, m.end));
                let underline =
                    UnderlineStyle { color: Some(color), thickness: px(1.0), wavy: false };
                [
                    TextRun { len: a, ..run.clone() },
                    TextRun { len: b - a, underline: Some(underline), ..run.clone() },
                    TextRun { len: text.len() - b, ..run },
                ]
                .into_iter()
                .filter(|r| r.len > 0)
                .collect()
            }
            None if !self.masked && !self.highlights.is_empty() => {
                self.colour_runs(line, text.len(), run)
            }
            None => vec![run],
        };
        window.text_system().shape_line(text, font_size, &runs, None)
    }

    /// `line` shaped as the last frame drew its rows (a cache hit for one it drew).
    fn shape_row(&self, layout: &Layout, line: &Range<usize>, window: &Window) -> ShapedLine {
        self.shape(line, &layout.font, layout.font_size, layout.color, window)
    }

    /// Where in the window the row of the byte `at` was drawn last; without a window the first row.
    pub(crate) fn drawn_at(&self, at: usize, window: Option<&Window>) -> Option<Pixels> {
        let layout = self.layout.as_ref()?;
        let row = window.map_or(0, |window| row_of(&self.rows_of(layout, window), at));
        Some(layout.origin.y + layout.line_height * row as f32)
    }

    pub(crate) fn index_at(&self, place: Point<Pixels>, window: &Window) -> usize {
        self.index_for_point(place, window)
    }

    /// The text offset under a window position, by the last frame's scroll.
    fn index_for_point(&self, position: Point<Pixels>, window: &Window) -> usize {
        let Some(layout) = &self.layout else { return 0 };
        if self.buffer.text().is_empty() {
            return 0;
        }
        let lines = self.rows_of(layout, window);
        let local = position - layout.origin;
        let row = (local.y / layout.line_height).floor().max(0.0) as usize;
        let row = row.min(lines.len() - 1);
        let line = &lines[row];
        let display = self.shape_row(layout, line, window).closest_index_for_x(local.x);
        self.display_to_text(line, display).min(self.buffer.row_end(&lines, row))
    }

    fn start_blink(&mut self, cx: &mut Context<Self>) {
        self.blink = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BLINK).await;
                let alive = this.update(cx, |this, cx| {
                    this.caret_on = !this.caret_on;
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
    }

    // Keys. Each one edits or moves through the buffer, then repaints.

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.backspace();
        self.changed(true, cx);
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.delete();
        self.changed(true, cx);
    }

    fn delete_word_left(&mut self, _: &DeleteWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.delete_word_left();
        self.changed(true, cx);
    }

    fn delete_word_right(&mut self, _: &DeleteWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.delete_word_right();
        self.changed(true, cx);
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.move_left(false);
        self.changed(false, cx);
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.move_right(false);
        self.changed(false, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.move_left(true);
        self.changed(false, cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.move_right(true);
        self.changed(false, cx);
    }

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.word_left(false);
        self.changed(false, cx);
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.word_right(false);
        self.changed(false, cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.word_left(true);
        self.changed(false, cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.word_right(true);
        self.changed(false, cx);
    }

    /// Up and Down belong to a text area. A single-line field passes them on, so a picker
    /// around it can move its list.
    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        self.vertical(false, false, window, cx);
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        self.vertical(true, false, window, cx);
    }

    fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        self.vertical(false, true, window, cx);
    }

    fn select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        self.vertical(true, true, window, cx);
    }

    /// Esc drops the IME's candidate, so while it composes Esc goes no further: not to the dialog
    /// or picker around the field. Otherwise it is not ours.
    fn ime_key(&mut self, _: &ImeKey, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_composing() {
            cx.propagate();
        }
    }

    fn page_up(&mut self, _: &PageUp, window: &mut Window, cx: &mut Context<Self>) {
        self.page_key(false, window, cx);
    }

    fn page_down(&mut self, _: &PageDown, window: &mut Window, cx: &mut Context<Self>) {
        self.page_key(true, window, cx);
    }

    /// PageUp and PageDown move the caret and the view by the rows in view. While the IME composes
    /// they turn its list; a single-line field passes them on (a picker pages its list).
    fn page_key(&mut self, down: bool, window: &Window, cx: &mut Context<Self>) {
        if self.is_composing() {
            return;
        }
        if !self.multiline {
            cx.propagate();
            return;
        }
        let Some(layout) = &self.layout else { return };
        let rows = (layout.view_height / layout.line_height).floor().max(1.0) as usize;
        let step = layout.line_height * rows as f32;
        // The caret keeps its place on screen; the next frame clamps the view to the text.
        self.scroll.y = if down { self.scroll.y + step } else { self.scroll.y - step };
        self.tell_rows(window);
        self.buffer.page(down, rows, false);
        self.changed(false, cx);
    }

    fn vertical(&mut self, down: bool, extend: bool, window: &Window, cx: &mut Context<Self>) {
        // They pick the IME's candidate.
        if self.is_composing() {
            return;
        }
        if !self.multiline {
            cx.propagate();
            return;
        }
        self.tell_rows(window);
        if down {
            self.buffer.down(extend);
        } else {
            self.buffer.up(extend);
        }
        self.changed(false, cx);
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.tell_rows(window);
        self.buffer.home(false);
        self.changed(false, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.tell_rows(window);
        self.buffer.end(false);
        self.changed(false, cx);
    }

    fn select_home(&mut self, _: &SelectHome, window: &mut Window, cx: &mut Context<Self>) {
        self.tell_rows(window);
        self.buffer.home(true);
        self.changed(false, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.tell_rows(window);
        self.buffer.end(true);
        self.changed(false, cx);
    }

    pub(crate) fn caret_to_start(&mut self) {
        self.buffer.doc_start(false);
    }

    fn doc_start(&mut self, _: &DocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.doc_start(false);
        self.changed(false, cx);
    }

    fn doc_end(&mut self, _: &DocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.doc_end(false);
        self.changed(false, cx);
    }

    fn select_doc_start(&mut self, _: &SelectDocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.doc_start(true);
        self.changed(false, cx);
    }

    fn select_doc_end(&mut self, _: &SelectDocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.doc_end(true);
        self.changed(false, cx);
    }

    fn on_select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.select_all(cx);
    }

    fn selected_text(&self) -> Option<String> {
        let sel = self.buffer.selection();
        // A password never leaves its field, as in a browser.
        (!self.masked && !sel.is_empty()).then(|| self.buffer.text()[sel].to_owned())
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.buffer.backspace();
            self.changed(true, cx);
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.buffer.insert(&text);
            self.changed(true, cx);
        }
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.undo() {
            self.changed(true, cx);
        }
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.redo() {
            self.changed(true, cx);
        }
    }

    fn enter(&mut self, _: &Enter, _: &mut Window, cx: &mut Context<Self>) {
        // An Enter that only commits an IME composition goes nowhere else: not to a dialog either,
        // and in a text area it must not break the line over the candidate.
        if !submit_on_enter(self.is_composing()) {
            return;
        }
        if self.multiline {
            return self.break_line(cx);
        }
        cx.emit(TextFieldEvent::Submit);
        // A dialog around the field takes Enter as its default button.
        cx.propagate();
    }

    /// Shift+Enter: a line break in a multi-line field; elsewhere nothing of the field's.
    fn newline(&mut self, _: &Newline, _: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline || self.is_composing() {
            cx.propagate();
            return;
        }
        self.break_line(cx);
    }

    // The mouse.

    /// Also called by the field around it for a click on its padding, as a browser's input
    /// takes those.
    pub(crate) fn mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        window.focus(&self.focus, cx);
        // On the scrollbar: drag its thumb or page, as a scroll area does; the caret stays.
        if let Some(bar) = self.layout.as_ref().and_then(|l| l.bar)
            && bar.gutter.contains(&event.position)
        {
            let (top, length) = thumb_metrics(bar.view, bar.content, self.scroll.y.as_f32());
            let at = (event.position.y - bar.gutter.top()).as_f32();
            if at < top || at > top + length {
                let to = page(self.scroll.y.as_f32(), bar.view, bar.content, at > top + length);
                self.scroll.y = px(to);
            } else {
                self.thumb_drag = Some((event.position.y, top));
            }
            cx.notify();
            return;
        }
        let at = self.index_for_point(event.position, window);
        match event.click_count {
            1 => {
                self.buffer.set_cursor(at, event.modifiers.shift);
                self.selecting = true;
            }
            2 => self.buffer.select_word_at(at),
            _ => {
                if self.multiline {
                    let (_, line) = self.buffer.line_of(at);
                    self.buffer.set_cursor(line.start, false);
                    self.buffer.set_cursor(line.end, true);
                } else {
                    self.buffer.select_all();
                }
            }
        }
        self.changed(false, cx);
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.selecting && event.pressed_button == Some(MouseButton::Left) {
            let at = self.index_for_point(event.position, window);
            self.buffer.set_cursor(at, true);
            self.changed(false, cx);
        }
    }

    /// The pointer moved while the thumb is dragged, anywhere in the window.
    fn drag_thumb(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some((pointer, top)) = self.thumb_drag else { return };
        let Some(bar) = self.layout.as_ref().and_then(|l| l.bar) else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            self.thumb_drag = None;
            return;
        }
        let top = top + (event.position.y - pointer).as_f32();
        self.scroll.y = px(offset_for_thumb(top, bar.view, bar.content));
        cx.notify();
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.selecting = false;
        if self.thumb_drag.take().is_some() {
            cx.notify();
        }
    }

    fn scroll_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.multiline {
            return;
        }
        let delta = event.delta.pixel_delta(window.line_height());
        self.scroll = point(self.scroll.x - delta.x, self.scroll.y - delta.y);
        cx.stop_propagation();
        cx.notify();
    }

    fn utf16_range_to_bytes(&self, range: &Range<usize>) -> Range<usize> {
        self.buffer.from_utf16(range.start)..self.buffer.from_utf16(range.end)
    }
}

/// `line` with each tab as spaces up to the next multiple of `tabs` columns.
fn expand_tabs(line: &str, tabs: usize) -> String {
    let mut out = String::with_capacity(line.len());
    let mut col = 0;
    for c in line.chars() {
        if c == '\t' {
            let n = tabs - col % tabs;
            out.extend(std::iter::repeat_n(' ', n));
            col += n;
        } else {
            out.push(c);
            col += 1;
        }
    }
    out
}

/// Offset `local` of `line` in the drawn line: the same, one dot per character before it, or
/// with the tabs before it drawn as spaces.
fn shown_offset(line: &str, local: usize, masked: bool, tabs: usize) -> usize {
    if masked {
        return line[..local].graphemes(true).count() * MASK.len();
    }
    if tabs == 0 || !line[..local].contains('\t') {
        return local;
    }
    expand_tabs(&line[..local], tabs).len()
}

/// The other way: an offset in the drawn line as an offset into `line`. Inside a tab's spaces it
/// goes to the nearer side of the tab.
fn text_offset(line: &str, shown: usize, masked: bool, tabs: usize) -> usize {
    if masked {
        return line.grapheme_indices(true).nth(shown / MASK.len()).map_or(line.len(), |(i, _)| i);
    }
    if tabs == 0 || !line.contains('\t') {
        return shown.min(line.len());
    }
    let (mut at, mut col) = (0, 0);
    for (i, c) in line.char_indices() {
        let width = if c == '\t' { tabs - col % tabs } else { c.len_utf8() };
        if shown < at + width {
            return if c == '\t' && 2 * (shown - at) >= width { i + 1 } else { i };
        }
        at += width;
        col += if c == '\t' { width } else { 1 };
    }
    line.len()
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        // A password never leaves its field, not to the IME either.
        if self.masked {
            return None;
        }
        let range = self.utf16_range_to_bytes(&range_utf16);
        actual_range.replace(self.buffer.to_utf16(range.start)..self.buffer.to_utf16(range.end));
        Some(self.buffer.text()[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let sel = self.buffer.selection();
        Some(UTF16Selection {
            range: self.buffer.to_utf16(sel.start)..self.buffer.to_utf16(sel.end),
            reversed: self.buffer.reversed(),
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.buffer.marked().map(|r| self.buffer.to_utf16(r.start)..self.buffer.to_utf16(r.end))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.unmark();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16.map(|r| self.utf16_range_to_bytes(&r));
        self.buffer.replace(range, text);
        self.changed(true, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16.map(|r| self.utf16_range_to_bytes(&r));
        let selected = new_selected_range_utf16
            .map(|r| utf16_to_byte(text, r.start)..utf16_to_byte(text, r.end));
        self.buffer.replace_and_mark(range, text, selected);
        self.changed(true, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let range = self.utf16_range_to_bytes(&range_utf16);
        let lines = self.rows_of(layout, window);
        let row = row_of(&lines, range.start);
        let line = &lines[row];
        let shaped = self.shape_row(layout, line, window);
        let top = layout.origin.y + layout.line_height * row as f32;
        let x0 = shaped.x_for_index(self.text_to_display(line, range.start));
        let x1 = shaped.x_for_index(self.text_to_display(line, range.end));
        Some(Bounds::from_corners(
            point(layout.origin.x + x0, top),
            point(layout.origin.x + x1, top + layout.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let at = self.index_for_point(point, window);
        Some(self.buffer.to_utf16(at))
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The caret blinks only while the field has the focus.
        if self.focus.is_focused(window) && !self.read_only {
            if self.blink.is_none() {
                self.caret_on = true;
                self.start_blink(cx);
            }
        } else {
            self.blink = None;
            // The IME went with the focus: what it left here is text. A
            // mark with no IME behind it would hold the field's keys for ever.
            self.buffer.unmark();
        }
        // An editable text field to Windows' accessibility interface, so dictation apps type
        // into it (#1201); a password field shows no value, a big text none either (pasting
        // needs only the field, and a client keeps the tree on for the run).
        let value =
            if self.masked || !window.is_a11y_active() || self.buffer.text().len() > A11Y_VALUE_MAX
            {
                SharedString::default()
            } else {
                self.buffer.text().to_string().into()
            };
        div()
            .id("text-input")
            .role(if self.read_only {
                gpui::Role::Paragraph
            } else if self.masked {
                gpui::Role::PasswordInput
            } else if self.multiline {
                gpui::Role::MultilineTextInput
            } else {
                gpui::Role::TextInput
            })
            .aria_value(value)
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .when(!self.read_only, |d| {
                d.on_action(cx.listener(Self::ime_key))
                    .on_action(cx.listener(Self::backspace))
                    .on_action(cx.listener(Self::delete))
                    .on_action(cx.listener(Self::delete_word_left))
                    .on_action(cx.listener(Self::delete_word_right))
                    .on_action(cx.listener(Self::left))
                    .on_action(cx.listener(Self::right))
                    .on_action(cx.listener(Self::word_left))
                    .on_action(cx.listener(Self::word_right))
                    .on_action(cx.listener(Self::up))
                    .on_action(cx.listener(Self::down))
                    .on_action(cx.listener(Self::page_up))
                    .on_action(cx.listener(Self::page_down))
                    .on_action(cx.listener(Self::home))
                    .on_action(cx.listener(Self::end))
                    .on_action(cx.listener(Self::doc_start))
                    .on_action(cx.listener(Self::doc_end))
                    .on_action(cx.listener(Self::cut))
                    .on_action(cx.listener(Self::paste))
                    .on_action(cx.listener(Self::undo))
                    .on_action(cx.listener(Self::redo))
                    .on_action(cx.listener(Self::enter))
                    .on_action(cx.listener(Self::newline))
            })
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::select_doc_start))
            .on_action(cx.listener(Self::select_doc_end))
            .on_action(cx.listener(Self::on_select_all))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_scroll_wheel(cx.listener(Self::scroll_wheel))
            .size_full()
            .child(TextElement { input: cx.entity() })
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

/// Where a path whose start does not fit begins to show: at the first separator from `x` on, which
/// is no use as its last character, or wherever `x` is in a long last name. `x_of`: where a byte of
/// it is drawn.
fn path_from(text: &str, x: Pixels, x_of: impl Fn(usize) -> Pixels) -> usize {
    let fits = |i: &usize| x_of(*i) >= x;
    let inside = text.char_indices().filter(|(i, c)| matches!(c, '/' | '\\') && i + 1 < text.len());
    let all = || text.char_indices().map(|(i, _)| i).find(fits);
    inside.map(|(i, _)| i).find(fits).or_else(all).unwrap_or(text.len())
}

struct Prepaint {
    /// The numbers of the lines in view, where each stands.
    numbers: Vec<(Point<Pixels>, ShapedLine)>,
    /// The rows in view, shaped, from row `first` on (an empty field's placeholder from row 0).
    lines: Vec<ShapedLine>,
    first: usize,
    /// How far right of the text's own place they are painted: a placeholder leaves the caret free.
    aside: Pixels,
    selection: Vec<PaintQuad>,
    caret: Option<PaintQuad>,
    scroll: Point<Pixels>,
    widest: Pixels,
    /// Where the text shows: the bounds less the scrollbar's gutter, and less `cut`.
    mask: Bounds<Pixels>,
    /// The "…" in front of a path whose start does not fit.
    cut: Option<ShapedLine>,
    thumb: Option<PaintQuad>,
    layout: Option<Layout>,
}

/// The rows a view `height` tall shows of `rows` rows `line` tall, scrolled `offset` down: from
/// the first one it cuts to the last one it cuts.
fn rows_in_view(offset: f32, height: f32, line: f32, rows: usize) -> Range<usize> {
    if line <= 0.0 {
        return 0..rows;
    }
    let first = ((offset / line).floor().max(0.0) as usize).min(rows);
    let last = ((offset + height) / line).ceil().max(0.0) as usize;
    first..last.clamp(first, rows)
}

impl IntoElement for TextElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = if self.input.read(cx).multiline {
            relative(1.).into()
        } else {
            window.line_height().into()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let window: &Window = window;
        let input = self.input.read(cx);
        let t = input.chrome.unwrap_or(*chrome(cx));
        let style = window.text_style();
        let font = style.font();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        // The numbers stand in a margin of their own, which the text never goes under.
        let whole = bounds;
        let numeral = |text: String, color: Hsla| {
            let run = TextRun {
                len: text.len(),
                font: font.clone(),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window.text_system().shape_line(text.into(), font_size, &[run], None)
        };
        let margin = if input.numbers {
            let lines = input.buffer.text().bytes().filter(|b| *b == b'\n').count() + 1;
            let digits = lines.ilog10() as usize + 1;
            numeral("0".repeat(digits.max(3)), style.color).width
        } else {
            px(0.0)
        };
        let mut bounds = bounds;
        if input.numbers {
            let aside = margin + font_size * NUMBERS_AIR;
            bounds.origin.x += aside;
            bounds.size.width = (bounds.size.width - aside).max(px(1.0));
        }
        // A caret's width short of the edge, so the caret after the last character shows.
        let room = |width: Pixels| input.wrap.then(|| (width - px(1.0)).max(px(1.0)));
        let overflows = |rows: usize| line_height * rows as f32 > bounds.size.height + px(0.5);
        let mut wrap = room(bounds.size.width);
        let mut ranges = input.rows(wrap, &font, font_size, window);
        if input.wrap && overflows(ranges.len()) {
            // The scrollbar takes room from the rows.
            wrap = room(bounds.size.width - px(GUTTER));
            ranges = input.rows(wrap, &font, font_size, window);
        }
        let empty = input.buffer.text().is_empty();
        let shape = |r: &Range<usize>| input.shape(r, &font, font_size, style.color, window);

        let cursor = input.buffer.cursor();
        let row = row_of(&ranges, cursor);
        // The caret's row is shaped even out of view: the view follows the caret.
        let caret_line = (!empty).then(|| shape(&ranges[row]));
        let caret_x = caret_line
            .as_ref()
            .map_or(px(0.0), |l| l.x_for_index(input.text_to_display(&ranges[row], cursor)));
        let caret_y = line_height * row as f32;
        // A placeholder taller than the field is cut, never scrolled.
        let rows = if empty { 1 } else { ranges.len() };
        let content_h = line_height * rows as f32;
        // Several lines that overflow get the slim bar of a scroll area at the right, in a gutter
        // of their own that the text keeps clear of. Half a pixel of slack: a border snapped to
        // device pixels can take a sliver of a row.
        let bar = input.multiline && overflows(rows);
        let mut view = bounds.size;
        if bar {
            view.width = (view.width - px(GUTTER)).max(px(0.0));
        }

        let mut scroll = input.scroll;
        // An unfocused field shows its start, wherever its caret is, or its end (`end_shown`).
        let out = caret_y < scroll.y || caret_y + line_height > scroll.y + view.height;
        if input.reveal && input.reveal_unfocused && input.multiline && out {
            // Come to from elsewhere: what follows it shows too.
            scroll.y = caret_y - view.height / 3.0;
        }
        if input.reveal && (input.reveal_unfocused || input.focus.is_focused(window)) {
            if caret_x - scroll.x > view.width - px(1.0) {
                scroll.x = caret_x - view.width + px(1.0);
            }
            if caret_x < scroll.x {
                scroll.x = caret_x;
            }
            if caret_y + line_height - scroll.y > view.height {
                scroll.y = caret_y + line_height - view.height;
            }
            if caret_y < scroll.y {
                scroll.y = caret_y;
            }
        }
        if input.end_shown && !input.focus.is_focused(window) {
            // As far as the text goes: held to that below.
            scroll.x = Pixels::MAX;
        }
        scroll.y = scroll.y.min((content_h - view.height).max(px(0.0))).max(px(0.0));

        // Only the rows in view are shaped and drawn: a long file costs what a screenful does.
        let (first, lines): (usize, Vec<ShapedLine>) = if empty {
            // A text area's placeholder can be an example of several lines.
            let placeholder = input.placeholder.lines().map(|line| {
                let run = TextRun {
                    len: line.len(),
                    font: font.clone(),
                    color: hsla(t.text_faint),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let (text, runs) = (window.text_system(), [run]);
                let line = SharedString::from(line.to_owned());
                let whole = text.shape_line(line.clone(), font_size, &runs, None);
                if whole.width <= view.width {
                    return whole;
                }
                let mut cutter = text.line_wrapper(font.clone(), font_size);
                // It lets a line pass that is less than a pixel too wide.
                let (room, end) = (view.width - px(1.0), TruncateFrom::End);
                let (cut, runs) = cutter.truncate_line(line, room, "\u{2026}", &runs, end);
                text.shape_line(cut, font_size, &runs, None)
            });
            (0, placeholder.collect())
        } else {
            let rows = rows_in_view(
                scroll.y.as_f32(),
                view.height.as_f32(),
                line_height.as_f32(),
                ranges.len(),
            );
            let shaped = rows.clone().map(|i| match &caret_line {
                Some(l) if i == row => l.clone(),
                _ => shape(&ranges[i]),
            });
            (rows.start, shaped.collect())
        };
        // How far the view scrolls sideways: the widest row drawn since the text changed.
        let drawn = lines.iter().chain(&caret_line).map(|l| l.width).fold(px(0.0), |a, b| a.max(b));
        // Rows drawn in another font or size no longer say how wide the text is.
        let same_font =
            input.layout.as_ref().is_some_and(|l| l.font == font && l.font_size == font_size);
        let widest = if same_font { input.widest.max(drawn) } else { drawn };
        scroll.x = scroll.x.min((widest - view.width + px(1.0)).max(px(0.0))).max(px(0.0));
        if input.wrap {
            scroll.x = px(0.0);
        }
        let mut cut = None;
        if input.end_shown && !input.focus.is_focused(window) && scroll.x > px(0.0) && !empty {
            let run = TextRun {
                len: "…".len(),
                font: font.clone(),
                color: style.color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let dots = window.text_system().shape_line("…".into(), font_size, &[run], None);
            let (text, line, all) = (input.buffer.text(), &lines[0], &ranges[0]);
            let x_of = |i: usize| line.x_for_index(input.text_to_display(all, i));
            scroll.x = x_of(path_from(text, scroll.x + dots.width, x_of)) - dots.width;
            cut = Some(dots);
        }
        let origin = bounds.origin - scroll;

        let sel = input.buffer.selection();
        let mut selection = Vec::new();
        if !sel.is_empty() && input.found.as_ref() != Some(&sel) {
            for (k, line) in lines.iter().enumerate() {
                let r = &ranges[first + k];
                if sel.end < r.start || sel.start > r.end {
                    continue;
                }
                let x0 = line.x_for_index(input.text_to_display(r, sel.start.max(r.start)));
                let mut x1 = line.x_for_index(input.text_to_display(r, sel.end.min(r.end)));
                // A selected line break shows as a little space after the line.
                if input.buffer.text()[r.end..].starts_with('\n') && sel.end > r.end {
                    x1 += font_size * 0.3;
                }
                let top = origin.y + line_height * (first + k) as f32;
                selection.push(fill(
                    Bounds::from_corners(
                        point(origin.x + x0, top),
                        point(origin.x + x1, top + line_height),
                    ),
                    hsla(t.selection()),
                ));
            }
        }
        let numbers = if input.numbers {
            let text = input.buffer.text();
            let starts = |row: &Range<usize>| row.start == 0 || text[..row.start].ends_with('\n');
            let shown = first..(first + lines.len().max(1)).min(ranges.len());
            let above = &text.as_bytes()[..ranges[shown.start].start];
            let mut number = above.iter().filter(|b| **b == b'\n').count();
            // The first row in view may go on a line that began above it.
            number += usize::from(!starts(&ranges[shown.start]));
            let on = input.focus.is_focused(window);
            let mut numbers = Vec::new();
            for i in shown.filter(|i| starts(&ranges[*i])) {
                number += 1;
                let here = on && row_of(&ranges, cursor) == i;
                let line =
                    numeral(number.to_string(), hsla(if here { t.text_dim } else { t.text_faint }));
                let x = whole.left() + margin - line.width;
                numbers.push((point(x, origin.y + line_height * i as f32), line));
            }
            numbers
        } else {
            Vec::new()
        };
        let caret_row =
            Bounds::new(point(origin.x + caret_x, origin.y + caret_y), size(px(1.0), line_height));
        if !input.read_only && input.focus.is_focused(window) {
            let row = point(bounds.left(), caret_row.top());
            let row = Bounds::new(row, size(bounds.size.width, line_height));
            if let Some(host) = OverlayHost::for_window(window, cx) {
                host.read(cx).caret_drawn(&input.focus, row);
            }
        }
        let caret = (sel.is_empty() && input.caret_on && !input.read_only)
            .then(|| fill(caret_row, hsla(t.text)));
        let thumb = bar.then(|| {
            let (top, length) =
                thumb_metrics(view.height.as_f32(), content_h.as_f32(), scroll.y.as_f32());
            // The thumb of `ScrollArea`: 2 px clear of the gutter's edges all round.
            fill(
                Bounds::new(
                    point(bounds.right() - px(GUTTER - 2.0), bounds.top() + px(top + 2.0)),
                    size(px(GUTTER - 4.0), px((length - 4.0).max(0.0))),
                ),
                hsla(t.scroll),
            )
            .corner_radii(crate::rpx(3.0))
        });
        let dots = cut.as_ref().map_or(px(0.0), |dots| dots.width);
        let mask = Bounds::from_corners(
            bounds.origin + point(dots, px(0.0)),
            bounds.origin + point(view.width, view.height),
        );
        let bar = bar.then(|| Bar {
            gutter: Bounds::new(
                point(bounds.right() - px(GUTTER), bounds.top()),
                size(px(GUTTER), bounds.size.height),
            ),
            view: view.height.as_f32(),
            content: content_h.as_f32(),
        });
        let layout = Layout {
            origin,
            line_height,
            font,
            font_size,
            color: style.color,
            view_height: view.height,
            wrap,
            bar,
        };
        Prepaint {
            numbers,
            lines,
            first,
            aside: px(if empty { 2.0 } else { 0.0 }),
            selection,
            caret,
            scroll,
            widest,
            mask,
            cut,
            thumb,
            layout: Some(layout),
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.input.read(cx).focus.clone();
        if !self.input.read(cx).read_only {
            window.handle_input(&focus, ElementInputHandler::new(bounds, self.input.clone()), cx);
        }
        let Some(layout) = prepaint.layout.take() else { return };
        let (origin, line_height, first) = (layout.origin, layout.line_height, prepaint.first);
        let lines = std::mem::take(&mut prepaint.lines);
        let mask = prepaint.mask;
        let numbers = std::mem::take(&mut prepaint.numbers);
        if !numbers.is_empty() {
            window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                for (at, line) in numbers {
                    let _ = line.paint(at, line_height, TextAlign::Left, None, window, cx);
                }
            });
        }
        window.with_content_mask(Some(gpui::ContentMask { bounds: mask }), |window| {
            for (k, line) in lines.iter().enumerate() {
                let x = origin.x + prepaint.aside;
                let at = point(x, origin.y + line_height * (first + k) as f32);
                let _ = line.paint_background(at, line_height, TextAlign::Left, None, window, cx);
            }
            for quad in prepaint.selection.drain(..) {
                window.paint_quad(quad);
            }
            for (k, line) in lines.iter().enumerate() {
                let x = origin.x + prepaint.aside;
                let at = point(x, origin.y + line_height * (first + k) as f32);
                let _ = line.paint(at, line_height, TextAlign::Left, None, window, cx);
            }
            if focus.is_focused(window)
                && let Some(caret) = prepaint.caret.take()
            {
                window.paint_quad(caret);
            }
        });
        if let Some(dots) = prepaint.cut.take() {
            let _ = dots.paint(bounds.origin, line_height, TextAlign::Left, None, window, cx);
        }
        if let Some(thumb) = prepaint.thumb.take() {
            window.paint_quad(thumb);
        }
        // A dragged thumb follows the pointer anywhere in the window, as a scroll area's does.
        if self.input.read(cx).thumb_drag.is_some() {
            let input = self.input.clone();
            window.on_mouse_event(move |e: &MouseMoveEvent, _, _, cx| {
                input.update(cx, |input, cx| input.drag_thumb(e, cx));
            });
        }
        let (scroll, widest) = (prepaint.scroll, prepaint.widest);
        self.input.update(cx, |input, _| {
            input.layout = Some(layout);
            input.scroll = scroll;
            input.widest = widest;
            input.reveal = false;
            input.reveal_unfocused = false;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{expand_tabs, shown_offset, submit_on_enter, text_offset};

    #[test]
    fn enter_that_ends_an_ime_composition_does_not_submit() {
        assert!(submit_on_enter(false));
        assert!(!submit_on_enter(true));
    }

    #[test]
    fn a_path_cut_at_its_start_begins_with_a_whole_folder() {
        use super::{path_from, px};
        // Ten wide per character, as a line that fits only from character `n` on asks it.
        let from = |text: &'static str, n: f32| {
            &text[path_from(text, px(n * 10.0), |i| px(i as f32 * 10.0))..]
        };
        assert_eq!(from(r"C:\work\shop\src", 1.0), r"\work\shop\src");
        assert_eq!(from(r"C:\work\shop\src", 3.0), r"\shop\src");
        assert_eq!(from("/srv/shop/", 2.0), "/shop/");
        // A last name longer than the field shows what fits of it.
        assert_eq!(from("/srv/a-long-name", 6.0), "-long-name");
        assert_eq!(from("/srv/shop/", 6.0), "hop/");
    }

    #[test]
    fn a_password_shows_one_dot_per_character() {
        // a (1 byte), é (2), 👍🏽 (8, one character): three dots of three bytes each.
        let line = "aé👍🏽";
        assert_eq!(shown_offset(line, 1, true, 0), 3);
        assert_eq!(shown_offset(line, 3, true, 0), 6);
        assert_eq!(shown_offset(line, 11, true, 0), 9);
        assert_eq!(text_offset(line, 6, true, 0), 3);
        assert_eq!(text_offset(line, 9, true, 0), 11);
        assert_eq!(shown_offset(line, 3, false, 0), 3);
        assert_eq!(text_offset(line, 99, false, 0), 11);
    }

    #[test]
    fn a_tab_is_drawn_as_spaces_to_its_next_stop() {
        // "a\tbc\td": the first tab fills columns 1-3, the second 6-7.
        let line = "a\tbc\td";
        assert_eq!(expand_tabs(line, 4), "a   bc  d");
        assert_eq!(shown_offset(line, 2, false, 4), 4);
        assert_eq!(shown_offset(line, 5, false, 4), 8);
        // A click inside a tab's spaces lands on its nearer side.
        assert_eq!(text_offset(line, 2, false, 4), 1);
        assert_eq!(text_offset(line, 3, false, 4), 2);
        assert_eq!(text_offset(line, 4, false, 4), 2);
        assert_eq!(text_offset(line, 9, false, 4), 6);
        assert_eq!(shown_offset(line, 6, false, 0), 6);
    }

    #[test]
    fn only_the_rows_a_view_cuts_are_drawn() {
        use super::rows_in_view;
        assert_eq!(rows_in_view(0.0, 100.0, 20.0, 1000), 0..5);
        // Scrolled half a row: the first and the last row are both cut.
        assert_eq!(rows_in_view(10.0, 100.0, 20.0, 1000), 0..6);
        assert_eq!(rows_in_view(19_900.0, 100.0, 20.0, 1000), 995..1000);
        // Fewer rows than room, or no line height to go by: all of them.
        assert_eq!(rows_in_view(0.0, 100.0, 20.0, 3), 0..3);
        assert_eq!(rows_in_view(0.0, 100.0, 0.0, 3), 0..3);
        // Scrolled past the end (a frame before the clamp): none.
        assert_eq!(rows_in_view(500.0, 100.0, 20.0, 3), 3..3);
    }
}

/// The text area in a window of its own: keys, the scrollbar and the mouse once it scrolled.
#[cfg(test)]
mod window_tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    fn frame(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    /// A text area holding `text`, filling a 400 x 300 window, focused, the caret at the start.
    fn area<'a>(
        text: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<TextInput>, &'a mut VisualTestContext) {
        cx.update(crate::init);
        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new(true, text, cx));
        cx.simulate_resize(size(px(400.0), px(300.0)));
        cx.update(|window, cx| {
            window.activate_window();
            window.focus(&input.focus_handle(cx), cx);
        });
        input.update(cx, |i, cx| i.select(0..0, cx));
        frame(cx);
        (input, cx)
    }

    fn numbered(lines: usize) -> String {
        (0..lines).map(|i| i.to_string()).collect::<Vec<_>>().join("\n")
    }

    /// Where line `row` of [`numbered`] starts.
    fn start_of(row: usize) -> usize {
        (0..row).map(|i| i.to_string().len() + 1).sum()
    }

    /// The rows in view and their height, from the last frame.
    fn view_rows(input: &Entity<TextInput>, cx: &mut VisualTestContext) -> (usize, Pixels) {
        input.read_with(cx, |i, _| {
            let l = i.layout.as_ref().expect("drawn");
            ((l.view_height / l.line_height).floor() as usize, l.line_height)
        })
    }

    /// What the window tells an accessibility client (a screen reader, a dictation app) about
    /// the focused item: its `aria` part of gpui's debug tree.
    fn focused_a11y(cx: &mut VisualTestContext) -> serde_json::Value {
        cx.simulate_a11y_activation();
        frame(cx);
        let json = cx.update(|window, _| window.debug_a11y_tree_json()).expect("a tree");
        let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
        let focus = tree["gpui_focus"].as_str().expect("a focused node");
        tree["nodes"][focus]["aria"].clone()
    }

    #[gpui::test]
    fn a_focused_field_reads_as_an_editable_text_field(cx: &mut TestAppContext) {
        let (_input, cx) = area("hello", cx);
        let aria = focused_a11y(cx);
        assert_eq!(aria["role"], "MultilineTextInput", "{aria}");
        assert_eq!(aria["value"], "hello", "{aria}");
    }

    #[gpui::test]
    fn a_big_text_is_not_handed_out(cx: &mut TestAppContext) {
        let (_input, cx) = area(&"x".repeat(A11Y_VALUE_MAX + 1), cx);
        let aria = focused_a11y(cx);
        assert_eq!(aria["role"], "MultilineTextInput", "{aria}");
        assert_eq!(aria["value"], "", "the whole text went out");
    }

    #[gpui::test]
    fn a_password_field_shows_no_value(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (input, cx) = cx.add_window_view(|_, cx| {
            let mut input = TextInput::new(false, "secret", cx);
            input.set_masked(true, cx);
            input
        });
        cx.update(|window, cx| {
            window.activate_window();
            window.focus(&input.focus_handle(cx), cx);
        });
        let aria = focused_a11y(cx);
        assert_eq!(aria["role"], "PasswordInput", "{aria}");
        assert!(!aria.to_string().contains("secret"), "{aria}");
    }

    #[gpui::test]
    fn page_keys_move_the_caret_and_the_view_by_the_rows_in_view(cx: &mut TestAppContext) {
        let (input, cx) = area(&numbered(100), cx);
        let (rows, line_height) = view_rows(&input, cx);
        assert!(rows > 1 && rows < 50, "{rows} rows in view");
        cx.simulate_keystrokes("pagedown");
        frame(cx);
        input.read_with(cx, |i, _| {
            assert_eq!(i.selection(), start_of(rows)..start_of(rows));
            assert_eq!(i.scroll.y, line_height * rows as f32, "the view stayed");
        });
        cx.simulate_keystrokes("pageup");
        frame(cx);
        input.read_with(cx, |i, _| assert_eq!((i.selection(), i.scroll.y), (0..0, px(0.0))));
    }

    #[gpui::test]
    fn the_scrollbar_pages_and_drags_and_the_caret_stays(cx: &mut TestAppContext) {
        let (input, cx) = area(&numbered(100), cx);
        let bar = input.read_with(cx, |i, _| i.layout.as_ref().and_then(|l| l.bar));
        let bar = bar.expect("100 rows overflow 300 px");
        let x = bar.gutter.left() + px(GUTTER / 2.0);
        // Below the thumb: a page down.
        let below = point(x, bar.gutter.bottom() - px(2.0));
        cx.simulate_mouse_down(below, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(below, MouseButton::Left, Modifiers::none());
        frame(cx);
        input.read_with(cx, |i, _| {
            assert_eq!(i.scroll.y, px(bar.view), "no page down");
            assert_eq!(i.selection(), 0..0, "a press on the bar moved the caret");
        });
        // The thumb, dragged past the bottom: the end of the text, also outside the field.
        let (top, length) = thumb_metrics(bar.view, bar.content, bar.view);
        let on = point(x, bar.gutter.top() + px(top + length / 2.0));
        cx.simulate_mouse_down(on, MouseButton::Left, Modifiers::none());
        frame(cx);
        let away = point(x, on.y + px(10_000.0));
        cx.simulate_mouse_move(away, MouseButton::Left, Modifiers::none());
        frame(cx);
        cx.simulate_mouse_up(away, MouseButton::Left, Modifiers::none());
        frame(cx);
        input.read_with(cx, |i, _| {
            assert_eq!(i.scroll.y, px(bar.content - bar.view), "the thumb did not drag");
            assert_eq!(i.selection(), 0..0, "the drag selected text");
            assert!(i.thumb_drag.is_none(), "the drag outlived the release");
        });
    }

    #[gpui::test]
    fn rows_out_of_view_answer_the_mouse_and_the_ime(cx: &mut TestAppContext) {
        let (input, cx) = area(&numbered(100), cx);
        let (rows, line_height) = view_rows(&input, cx);
        cx.simulate_keystrokes("pagedown pagedown");
        frame(cx);
        let scroll = input.read_with(cx, |i, _| i.scroll.y);
        assert_eq!(scroll, line_height * (2 * rows) as f32);
        // The second row in view takes a click at its left end.
        let at = point(px(0.0), line_height * 1.5);
        cx.simulate_click(at, Modifiers::none());
        frame(cx);
        let caret = start_of(2 * rows + 1);
        input.read_with(cx, |i, _| assert_eq!(i.selection(), caret..caret));
        // The IME asks where a row far above the view is: it is not drawn, but has a place.
        let first = input
            .update_in(cx, |i, window, cx| i.bounds_for_range(0..1, Bounds::default(), window, cx));
        assert_eq!(first.map(|b| b.top()), Some(-scroll));
    }

    /// A path that does not fit shows its end, also after its field got narrower; whoever types in
    /// it sees the caret.
    #[gpui::test]
    fn a_path_nobody_types_in_shows_its_end(cx: &mut TestAppContext) {
        let (input, cx) = area(&"folder/".repeat(12), cx);
        input.update(cx, |i, cx| i.set_end_shown(true, cx));
        frame(cx);
        let x = |cx: &mut VisualTestContext| input.read_with(cx, |i, _| i.scroll.x);
        assert_eq!(x(cx), px(0.0), "moved away from the caret");
        cx.update(|window, cx| window.blur(cx));
        frame(cx);
        let wide = x(cx);
        assert!(wide > px(0.0), "shows its start");
        cx.simulate_resize(size(px(250.0), px(300.0)));
        frame(cx);
        assert!(x(cx) > wide, "the end left the narrower field");
    }

    #[gpui::test]
    fn another_font_size_drops_the_old_sideways_range(cx: &mut TestAppContext) {
        let (input, cx) = area("short", cx);
        input.update(cx, |i, _| {
            // As if last drawn at twice the size, its rows far wider, and scrolled right.
            if let Some(l) = &mut i.layout {
                l.font_size *= 2.0;
            }
            i.widest = px(10_000.0);
            i.scroll.x = px(5_000.0);
        });
        frame(cx);
        input.read_with(cx, |i, _| assert_eq!(i.scroll.x, px(0.0), "the old range stayed"));
    }

    /// Acceptance (#1188): WHEN a line of a field that wraps is longer than the field THEN it goes
    /// on in the next row, and the keys, the mouse and the IME go by the rows on screen.
    #[gpui::test]
    fn a_long_line_wraps_and_the_caret_goes_by_its_rows(cx: &mut TestAppContext) {
        let text = format!("{}\nlast", "four ".repeat(60).trim_end());
        let (input, cx) = area(&text, cx);
        input.update(cx, |i, cx| {
            i.set_wrap(true);
            cx.notify();
        });
        frame(cx);
        let rows = input.update_in(cx, |i, window, _| {
            let layout = i.layout.as_ref().expect("drawn");
            let rows = i.rows_of(layout, window);
            for row in &rows {
                let width = i.shape_row(layout, row, window).width;
                assert!(width <= px(400.0), "row {row:?} is {width} wide");
            }
            rows
        });
        assert!(rows.len() > 3, "{rows:?}");
        assert_eq!(rows.last().map(|r| &text[r.clone()]), Some("last"));
        // Whole words: each row but the first starts one.
        assert!(rows[1..rows.len() - 1].iter().all(|r| text[r.clone()].starts_with("four")));
        let at = |cx: &mut VisualTestContext| input.read_with(cx, |i, _| i.selection());
        let mut key = |keys: &str| {
            cx.simulate_keystrokes(keys);
            frame(cx);
            at(cx)
        };
        let second = rows[1].clone();
        assert_eq!(key("down"), second.start..second.start);
        // End stays in the row it was pressed in, before the space it broke at.
        let end = second.end - 1;
        // The Mac's keys for the ends of a row; Home and End move no caret in its fields.
        let (to_start, to_end) =
            if cfg!(target_os = "macos") { ("cmd-left", "cmd-right") } else { ("home", "end") };
        assert_eq!((key(to_end), key(to_end)), (end..end, end..end));
        assert_eq!(key(to_start), second.start..second.start);
        assert_eq!(key("up"), 0..0);
        assert_eq!(key("shift-down"), 0..second.start);
        // A click right of the second row's text lands at that row's end.
        let line_height = input.read_with(cx, |i, _| i.layout.as_ref().expect("drawn").line_height);
        cx.simulate_click(point(px(399.0), line_height * 1.5), Modifiers::none());
        frame(cx);
        assert_eq!(at(cx), end..end);
        // The IME's window goes to the row, not far out to the right.
        let spot = input.update_in(cx, |i, window, cx| {
            let start = second.start;
            i.bounds_for_range(start..start, Bounds::default(), window, cx).expect("a place")
        });
        assert_eq!(spot.origin, point(px(0.0), line_height));
    }

    /// #1188: a row never breaks inside an emoji of several characters, and the rows after it are
    /// no wider than the field; a field narrower than one character still ends.
    #[gpui::test]
    fn a_row_never_breaks_inside_an_emoji(cx: &mut TestAppContext) {
        let emoji = "\u{2764}\u{fe0f}\u{1f469}\u{200d}\u{1f4bb}";
        let text = emoji.repeat(60);
        let (input, cx) = area(&text, cx);
        input.update(cx, |i, _| i.set_wrap(true));
        for width in [400.0, 1.0] {
            cx.simulate_resize(size(px(width), px(300.0)));
            frame(cx);
            let rows = input
                .update_in(cx, |i, window, _| i.rows_of(i.layout.as_ref().expect("drawn"), window));
            assert!(rows.len() > 1 && rows.len() <= 120, "{} rows", rows.len());
            let shown: usize = rows.iter().map(|r| text[r.clone()].graphemes(true).count()).sum();
            assert_eq!(shown, text.graphemes(true).count(), "an emoji was cut at {width} px");
        }
    }

    #[gpui::test]
    fn up_and_down_count_a_tab_as_the_area_draws_it(cx: &mut TestAppContext) {
        let (input, cx) = area("\tfoo\nabcdefgh", cx);
        input.update(cx, |i, cx| {
            i.set_tab_width(4, cx);
            i.select(2..2, cx);
        });
        frame(cx);
        cx.simulate_keystrokes("down");
        let after_e = "\tfoo\nabcde".len();
        input.read_with(cx, |i, _| assert_eq!(i.selection(), after_e..after_e));
    }
}
