//! An agent's words as they are drawn: Markdown, code and changed lines, and the text of all of
//! them that can be selected. A selection runs over blocks and rows: each piece of text is at a
//! place ([`At`]), says where it lies as it is drawn, and paints its own part of what is chosen.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Bounds, Div, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Pixels, Point, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, StyledText,
    TextLayout, TextRun, WeakEntity, Window, canvas, div, px, relative,
};
use trunkr_chat::model::FileChange;
use trunkr_chat::text::{Align, Block, Mark, Source};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::diff_lines::DiffKind;
use trunkr_core::file_links::{Lead, lead};
use trunkr_core::markdown::{Link, Rich};
use trunkr_core::syntax::Lang;
use trunkr_core::terminal_paths::parse_terminal_path;
use trunkr_ui::{IconButton, IconKind, LinkTip, Pressed, Tip, hsla, mono_font, ui_font};

use super::ChatView;
use super::pictures::{Tile, gallery};
use crate::found::{FoundLook, layered};
use crate::icons;

/// A row's key, and the piece of text in it.
pub(crate) type At = ((u8, u64), usize);

/// The links of a piece of text: where, what to, and the words on it.
pub(super) type Links = Rc<Vec<(Range<usize>, To, String)>>;

/// A piece of text on screen.
struct Drawn {
    at: At,
    layout: TextLayout,
    bounds: Bounds<Pixels>,
    links: Links,
    /// The whole of a block of code.
    code: bool,
}

/// The texts on screen, and those a selection passed.
#[derive(Default)]
pub(crate) struct Texts {
    drawn: Vec<Drawn>,
    passed: HashMap<At, SharedString>,
}

impl Texts {
    pub(crate) fn begin(&mut self) {
        self.drawn.clear();
    }

    /// How many are on screen.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.drawn.len()
    }

    /// The place in the text under `at`; the nearest one above or below for a drag (`near`).
    pub(crate) fn hit(&self, at: Point<Pixels>, near: bool) -> Option<(At, usize)> {
        let index = |layout: &TextLayout| layout.index_for_position(at).unwrap_or_else(|i| i);
        if let Some(d) = self.drawn.iter().find(|d| d.bounds.contains(&at)) {
            return Some((d.at, index(&d.layout)));
        }
        let away = |b: &Bounds<Pixels>| {
            let gap = |v: Pixels, lo: Pixels, hi: Pixels| (lo - v).max(v - hi).max(px(0.0));
            // The line counts first, then the column.
            gap(at.y, b.top(), b.bottom()) * 16.0 + gap(at.x, b.left(), b.right())
        };
        let nearest = |a: &&Drawn, b: &&Drawn| {
            let (a, b) = (away(&a.bounds), away(&b.bounds));
            a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal)
        };
        let d = self.drawn.iter().filter(|_| near).min_by(nearest)?;
        Some((d.at, index(&d.layout)))
    }

    /// The link under `at`, with its words.
    pub(crate) fn link(&self, at: Point<Pixels>) -> Option<(To, String)> {
        let d = self.drawn.iter().find(|d| d.bounds.contains(&at))?;
        let byte = d.layout.index_for_position(at).ok()?;
        let hit = d.links.iter().find(|(range, ..)| range.contains(&byte))?;
        Some((hit.1.clone(), hit.2.clone()))
    }

    /// Where the link under `at` stands, in the window.
    pub(super) fn word(&self, at: Point<Pixels>) -> Option<Bounds<Pixels>> {
        let d = self.drawn.iter().find(|d| d.bounds.contains(&at))?;
        let byte = d.layout.index_for_position(at).ok()?;
        let (range, ..) = d.links.iter().find(|(range, ..)| range.contains(&byte))?;
        let from = d.layout.position_for_index(range.start)?;
        let to = d.layout.position_for_index(range.end);
        let high = d.layout.line_height();
        // One that goes on in the next line has the pointer's line.
        let line = d.bounds.top() + high * ((at.y - d.bounds.top()) / high).floor();
        let same = (from.y - line).abs() < px(1.0);
        let left = if same { from.x } else { d.bounds.left() };
        let right = to.filter(|to| (to.y - line).abs() < px(1.0)).map_or(d.bounds.right(), |p| p.x);
        Some(Bounds::from_corners(gpui::point(left, line), gpui::point(right, line + high)))
    }

    /// Where byte `byte` of the text at `at` stands, in the window.
    pub(crate) fn place(&self, at: At, byte: usize) -> Option<Bounds<Pixels>> {
        let d = self.drawn.iter().find(|d| d.at == at)?;
        let origin = d.layout.position_for_index(byte)?;
        Some(Bounds { origin, size: gpui::size(px(1.0), d.layout.line_height()) })
    }

    /// The block of code under `at`.
    pub(super) fn code(&self, at: Point<Pixels>) -> Option<(At, String)> {
        let d = self.drawn.iter().find(|d| d.code && d.bounds.contains(&at))?;
        Some((d.at, d.layout.text()))
    }

    pub(super) fn forget(&mut self) {
        self.passed.clear();
    }

    pub(super) fn text(&self, at: &At) -> Option<&SharedString> {
        self.passed.get(at)
    }

    pub(super) fn places(&self) -> impl Iterator<Item = &At> {
        self.passed.keys()
    }
}

/// What is chosen, both ends included: a row's index, the piece in it, the byte.
pub(crate) type Span = ((usize, usize, usize), (usize, usize, usize));

/// What one row is drawn on.
pub(crate) struct Paper<'a> {
    pub(super) t: &'a ChromeTheme,
    pub(super) size: f32,
    /// None that is there: whoever shows the text follows its links ([`Texts::link`]).
    pub(super) view: WeakEntity<ChatView>,
    pub(super) texts: Rc<RefCell<Texts>>,
    pub(super) row: (u8, u64),
    pub(super) index: usize,
    pub(super) span: Option<Span>,
    /// The words looked for, lower case, and how they show.
    pub(super) find: Option<(SharedString, FoundLook)>,
    /// The pieces of text so far.
    pub(super) part: Cell<usize>,
    /// Nothing may lie beside what shows: long lines of code wrap.
    pub(super) whole: bool,
    /// The pictures its text names, by how it names them.
    pub(super) pictures: HashMap<String, Tile>,
    /// Its pages, by where they stand among its blocks.
    pub(super) stills: HashMap<usize, super::stills::Still>,
    /// How wide it is.
    pub(super) room: f32,
    /// What an open menu speaks of.
    pub(super) about: Option<super::menus::About>,
    /// It is a file's: its links say where they lead from there.
    pub(super) of_file: bool,
    /// How far a wide table or a long line of code is moved aside, where a search leads to it.
    pub(super) moved: Option<ScrollHandle>,
    /// Its table is a part of a longer one.
    pub(super) stretch: Option<Stretch>,
}

/// How wide the columns of a table want to be, by all that stands in them, and how wide they are at
/// least.
pub(crate) struct Columns {
    wide: Vec<f32>,
    least: Vec<f32>,
}

/// A part of a table whose rows are drawn a few at a time.
pub(crate) struct Stretch {
    /// Of all of it.
    pub(crate) columns: Rc<Columns>,
    pub(crate) first: bool,
    pub(crate) last: bool,
}

impl Columns {
    /// Of the `count` columns of `rows`, written in `size`. `whole`: nothing may lie beside what
    /// shows.
    pub(crate) fn of<'a>(
        count: usize,
        rows: impl Iterator<Item = &'a [Rich]>,
        size: f32,
        whole: bool,
    ) -> Columns {
        // A word that is not long stays whole: a table of many columns is wider than its room then,
        // and moves sideways in it.
        let many = count > 5;
        let most = if many { 12 } else { 24 / count.max(1) };
        let (mut texts, mut words) = (vec![0; count], vec![0; count]);
        for row in rows {
            for (i, cell) in row.iter().take(count).enumerate() {
                texts[i] = cell.text.chars().count().max(texts[i]);
                let longest = cell.text.split_whitespace().map(|word| word.chars().count()).max();
                words[i] = longest.unwrap_or(0).min(most).max(words[i]);
            }
        }
        // As wide as the longest text in it, within reason: a column of numbers stays narrow.
        let wide: Vec<f32> = texts.into_iter().map(|long| long.clamp(4, 40) as f32).collect();
        let least = |(wide, word): (&f32, usize)| match many {
            true if whole => 0.0,
            true => (word as f32 * size * 0.7 + 20.0).max(wide * 5.0),
            false => word as f32 * size * 0.7 + 20.0,
        };
        let least = wide.iter().zip(words).map(least).collect();
        Columns { wide, least }
    }
}

/// How far what stands `depth` deep in a list is moved in.
pub(super) fn inset(depth: u8) -> f32 {
    f32::from(depth) * 20.0
}

/// Where a click on a stretch of text leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum To {
    Url(String),
    File(String, Option<u32>),
}

impl<'a> Paper<'a> {
    /// For block `index` of a file, not of a conversation.
    pub(crate) fn of_file(
        t: &'a ChromeTheme,
        size: f32,
        texts: Rc<RefCell<Texts>>,
        index: usize,
        span: Option<Span>,
        find: Option<(SharedString, FoundLook)>,
        moved: Option<ScrollHandle>,
    ) -> Paper<'a> {
        Paper {
            t,
            size,
            view: WeakEntity::new_invalid(),
            texts,
            row: (0, index as u64),
            index,
            span,
            find,
            part: Cell::new(0),
            whole: false,
            pictures: HashMap::new(),
            stills: HashMap::new(),
            room: 0.0,
            about: None,
            of_file: true,
            moved,
            stretch: None,
        }
    }
}

impl Paper<'_> {
    /// Long lines of code and wide tables stay within its width.
    pub(crate) fn wraps(mut self) -> Self {
        self.whole = true;
        self
    }

    /// Its table is `stretch` of a longer one.
    pub(crate) fn with_stretch(mut self, stretch: Option<Stretch>) -> Self {
        self.stretch = stretch;
        self
    }

    pub(super) fn run(&self, len: usize, colour: gpui::Hsla) -> TextRun {
        TextRun {
            len,
            font: gpui::font(ui_font()),
            color: colour,
            background_color: None,
            underline: None,
            strikethrough: None,
        }
    }

    fn mono(&self, len: usize, colour: gpui::Hsla) -> TextRun {
        TextRun { font: gpui::font(mono_font()), ..self.run(len, colour) }
    }

    /// A piece of text that can be selected, `runs` covering it.
    pub(super) fn text(
        &self,
        text: SharedString,
        runs: Vec<TextRun>,
        links: Vec<(Range<usize>, To, String)>,
    ) -> AnyElement {
        self.piece(text, runs, links, false)
    }

    fn piece(
        &self,
        text: SharedString,
        runs: Vec<TextRun>,
        links: Vec<(Range<usize>, To, String)>,
        code: bool,
    ) -> AnyElement {
        let links: Links = Rc::new(links);
        let part = self.part.get();
        self.part.set(part + 1);
        let at: At = (self.row, part);
        let mut found: Vec<Range<usize>> = Vec::new();
        if let Some((find, _)) = &self.find {
            // Only where lower case keeps the bytes in place.
            let lower = text.to_lowercase();
            if lower.len() == text.len() {
                found.extend(lower.match_indices(find.as_ref()).map(|(i, m)| i..i + m.len()));
            }
        }
        let mut chosen = None;
        if let Some((from, to)) = self.span {
            let here = (self.index, part);
            let start = if (from.0, from.1) < here { Some(0) } else { None };
            let start = start.or(((from.0, from.1) == here).then_some(from.2));
            let end = if (to.0, to.1) > here { Some(text.len()) } else { None };
            let end = end.or(((to.0, to.1) == here).then_some(to.2.min(text.len())));
            if let Some((start, end)) = start.zip(end) {
                self.texts.borrow_mut().passed.insert(at, text.clone());
                chosen = Some(start..end).filter(|part| !part.is_empty());
            }
        }
        let look = self.find.as_ref().map(|(_, look)| *look);
        let runs = found.iter().zip(look.iter().cycle()).fold(runs, |runs, (part, look)| {
            let here = chosen.as_ref() == Some(part);
            paint(runs, part, |run| {
                let (ground, ink) = look.on(here, run.color);
                (run.color, run.background_color) = (ink, Some(ground));
            })
        });
        // The one stepped to is chosen too, and has its own look.
        let chosen = chosen.filter(|part| !found.contains(part));
        let runs = match (chosen, hsla(self.t.selection())) {
            (None, _) => runs,
            (Some(part), ground) => paint(runs, &part, |run| {
                let under = run.background_color;
                run.background_color = Some(under.map_or(ground, |under| layered(under, ground)));
            }),
        };
        let styled = StyledText::new(text).with_runs(runs);
        let layout = styled.layout().clone();
        let (texts, here) = (self.texts.clone(), links.clone());
        let place = canvas(
            move |bounds, _, _| {
                let (layout, links) = (layout.clone(), here.clone());
                texts.borrow_mut().drawn.push(Drawn { at, layout, bounds, links, code });
            },
            |_, _, _, _| {},
        );
        let styled = if links.is_empty() {
            styled.into_any_element()
        } else {
            let tip = |to: &To| match to {
                To::Url(url) => LinkTip::Text(url.trim().to_owned().into()),
                To::File(path, _) if self.of_file => LinkTip::Text(path.clone().into()),
                To::File(path, _) => super::look::tip_of(path, &self.view),
            };
            let ranges = links.iter().map(|(range, to, _)| (range.clone(), tip(to))).collect();
            let view = self.view.clone();
            trunkr_ui::link_text_with(("text", part), styled, ranges, move |i, window, cx| {
                if let Some((_, to, label)) = links.get(i) {
                    let _ = view.update(cx, |v, cx| v.follow(to, label, window, cx));
                }
            })
            .into_any_element()
        };
        div().relative().child(styled).child(place.absolute().inset_0()).into_any_element()
    }

    /// Text in one style.
    pub(super) fn plain(
        &self,
        text: impl Into<SharedString>,
        colour: trunkr_core::chrome::Rgba,
    ) -> AnyElement {
        let text = text.into();
        let run = self.run(text.len(), hsla(colour));
        self.text(text, vec![run], Vec::new())
    }

    pub(super) fn code(
        &self,
        text: impl Into<SharedString>,
        colour: trunkr_core::chrome::Rgba,
    ) -> AnyElement {
        let text = text.into();
        let run = self.mono(text.len(), hsla(colour));
        self.text(text, vec![run], Vec::new())
    }

    pub(crate) fn rich(
        &self,
        r: &Rich,
        bold: bool,
        colour: trunkr_core::chrome::Rgba,
    ) -> AnyElement {
        let t = self.t;
        let mut links: Vec<(Range<usize>, To, String)> = Vec::new();
        let runs = r.runs.iter().map(|run| {
            let words = &r.text[run.range.clone()];
            let to = match &run.link {
                Some(Link::Url(url)) if self.of_file => match lead("", url) {
                    Lead::Web => Some(To::Url(url.clone())),
                    Lead::Nowhere if !url.starts_with("..") => None,
                    _ => Some(To::File(url.clone(), None)),
                },
                Some(Link::Url(url)) if url.contains("://") => Some(To::Url(url.clone())),
                // A file of the project, `[name](src/a.rs)`.
                Some(Link::Url(url)) => parse_terminal_path(url).map(|p| To::File(p.path, p.line)),
                Some(Link::Note(_)) => None,
                None if run.code && !self.of_file => {
                    parse_terminal_path(words).map(|p| To::File(p.path, p.line))
                }
                None => None,
            };
            let mut out = match run.code {
                true => self.mono(run.range.len(), hsla(colour)),
                false => self.run(run.range.len(), hsla(colour)),
            };
            if run.bold || bold {
                out.font.weight = FontWeight::SEMIBOLD;
            }
            if run.italic {
                out.font.style = gpui::FontStyle::Italic;
            }
            if run.code {
                out.background_color = Some(hsla(t.bg_active));
            }
            if let Some(to) = to {
                let web = matches!(to, To::Url(_));
                // A file's links are its writer's words, not paths one knows as such.
                out.underline = (web || self.of_file).then(|| gpui::UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(hsla(t.link().1)),
                    wavy: false,
                });
                if !web {
                    out.color = hsla(t.link().0);
                }
                links.push((run.range.clone(), to, words.to_owned()));
            }
            out
        });
        let runs = runs.collect();
        self.text(r.text.clone().into(), runs, links)
    }

    /// `blocks` one under the other.
    pub(crate) fn blocks(&self, blocks: &[Block], cx: &App) -> Div {
        let t = self.t;
        let inset = |depth: u8| px(inset(depth));
        div().w_full().flex().flex_col().children(blocks.iter().enumerate().map(|(i, b)| {
            let tight =
                i > 0 && matches!((&blocks[i - 1], b), (Block::Item { .. }, Block::Item { .. }));
            let gap = match (i, b) {
                (0, _) => 0.0,
                (_, Block::Heading { .. }) => tokens::SPACE_LG,
                _ if tight => tokens::SPACE_XS,
                _ => 10.0,
            };
            let el = match b {
                Block::Heading { level, text } => {
                    let size = self.size + [5.0, 3.0, 1.0][usize::from(*level).clamp(1, 3) - 1];
                    div().text_size(px(size)).child(self.rich(text, true, t.text))
                }
                Block::Para { depth, text } => {
                    div().pl(inset(*depth)).child(self.rich(text, false, t.text))
                }
                Block::Item { depth, mark, text } => {
                    let sign = match mark {
                        Mark::Bullet => "\u{2022}".to_owned(),
                        Mark::Number(n) => n.clone(),
                        Mark::Task(true) => "\u{2611}".to_owned(),
                        Mark::Task(false) => "\u{2610}".to_owned(),
                    };
                    div()
                        .pl(inset(*depth))
                        .flex()
                        .gap(px(tokens::SPACE_SM))
                        .child(
                            div()
                                .flex_none()
                                .min_w(px(14.0))
                                .text_right()
                                .text_color(hsla(t.text_dim))
                                .child(sign),
                        )
                        .child(div().flex_1().min_w(px(0.0)).child(self.rich(text, false, t.text)))
                }
                Block::Quote(text) => div()
                    .border_l_2()
                    .border_color(hsla(t.field_line()))
                    .pl(px(tokens::SPACE_MD))
                    .child(self.rich(text, false, t.text_dim)),
                Block::Rule => div().my(px(tokens::SPACE_XS)).h(px(1.0)).bg(hsla(t.border)),
                Block::Code { depth, lang, text, .. } => {
                    div().pl(inset(*depth)).child(self.code_block(lang, text, cx))
                }
                Block::Pictures { depth, all } => {
                    let tiles = all.iter().filter_map(|p| self.pictures.get(&p.target).cloned());
                    let tiles = tiles.collect::<Vec<_>>();
                    div().pl(inset(*depth)).child(gallery(("named", i), tiles, 130.0, self, false))
                }
                Block::Page { depth, title, what, .. } => {
                    let room = self.room - f32::from(inset(*depth));
                    let quiet = |words: String| div().text_color(hsla(t.text_dim)).child(words);
                    let page = match (self.stills.get(&i), what) {
                        (Some(still), _) => super::page_foot::sheet(i, title, still, room, self),
                        // Only named, as in a tile of the overview.
                        (None, Source::Html(html)) if html.is_empty() => div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                icons::icon(icons::PAGES, self.size).text_color(hsla(t.text_faint)),
                            )
                            .child(quiet(title.clone()).min_w(px(0.0)))
                            .into_any_element(),
                        // Where it is not drawn it is what it is made of: a yes to a plan is one to
                        // all that stands there.
                        (None, Source::Html(html)) => div()
                            .child(quiet(title.clone()).mb(px(tokens::SPACE_XS)))
                            .child(self.code_block("html", html, cx))
                            .into_any_element(),
                        (None, Source::File(file)) => {
                            quiet(format!("{title}: {file}")).into_any_element()
                        }
                    };
                    div().pl(inset(*depth)).child(page)
                }
                Block::Table { align, head, rows } => self.table(align, head, rows),
            };
            el.when(gap > 0.0, |d| d.mt(px(gap)))
        }))
    }

    fn table(&self, align: &[Align], head: &[Rich], rows: &[Vec<Rich>]) -> Div {
        let t = self.t;
        let own = || {
            let all = std::iter::once(head).chain(rows.iter().map(Vec::as_slice));
            let columns = Columns::of(align.len().max(1), all, self.size, self.whole);
            (Rc::new(columns), true, true)
        };
        let of_long = |part: &Stretch| (part.columns.clone(), part.first, part.last);
        let (columns, first, last) = self.stretch.as_ref().map_or_else(own, of_long);
        let Columns { wide, least } = &*columns;
        let moves = ("table", self.part.get());
        let line = |cells: &[Rich], bold: bool, last: bool| {
            div()
                .flex()
                .when(!last, |d| d.border_b_1().border_color(hsla(t.border)))
                .when(bold, |d| d.bg(hsla(t.bg_elev)))
                .children(cells.iter().take(wide.len()).enumerate().map(|(i, cell)| {
                    let cell = div()
                        .flex_grow(wide[i])
                        .flex_shrink(1.0)
                        .flex_basis(px(wide[i] * 4.0))
                        .min_w(px(least[i]))
                        .px(px(10.0))
                        .py(px(5.0))
                        .child(self.rich(cell, bold, t.text));
                    match align.get(i) {
                        Some(Align::Center) => cell.text_center(),
                        Some(Align::Right) => cell.text_right(),
                        _ => cell,
                    }
                }))
        };
        let corner = trunkr_ui::rpx(tokens::RADIUS_XS);
        let head = (!head.is_empty()).then(|| line(head, true, last && rows.is_empty()));
        let ends = |i: usize| last && i + 1 == rows.len();
        let rows = rows.iter().enumerate().map(|(i, row)| line(row, false, ends(i)));
        div()
            .w_full()
            .border_l_1()
            .border_r_1()
            .when(first, |d| d.border_t_1().rounded_t(corner))
            .when(last, |d| d.border_b_1().rounded_b(corner))
            .border_color(hsla(t.border))
            .overflow_hidden()
            .child(
                div()
                    .id(moves)
                    .when(!self.whole, |d| d.overflow_x_scroll().restrict_scroll_to_axis())
                    .when_some(self.moved.as_ref(), |d, moved| d.track_scroll(moved))
                    .child(
                        div().w_full().min_w(px(least.iter().sum())).children(head).children(rows),
                    ),
            )
    }

    fn code_block(&self, lang: &str, text: &str, cx: &App) -> Div {
        let t = self.t;
        let part = self.part.get();
        let about = self.about == Some(super::menus::About::Code((self.row, part)));
        let copy = text.to_owned();
        let button = IconButton::svg(("copy-code", part), IconKind::Nav, icons::COPY).on_press(
            move |_: &Pressed, window: &mut Window, cx: &mut App| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone()));
                trunkr_ui::flash(window, cx, "Copied");
            },
        );
        let group = SharedString::from(format!("code-{part}"));
        div()
            .group(group.clone())
            .relative()
            .w_full()
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(t.border))
            .when(about, |d| d.child(super::entry::about_line(t).left(px(-12.0))))
            .child(
                div()
                    .id(("code", part))
                    .when(!self.whole, |d| {
                        d.overflow_x_scroll().restrict_scroll_to_axis().whitespace_nowrap()
                    })
                    .when_some(self.moved.as_ref(), |d, moved| d.track_scroll(moved))
                    .px(px(tokens::SPACE_MD))
                    .py(px(10.0))
                    .text_size(px(self.size - 1.0))
                    .line_height(relative(1.5))
                    .child(self.highlighted(text, lang_of(lang), true, cx)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(4.0))
                    .right(px(4.0))
                    .flex()
                    .items_center()
                    .gap(px(tokens::SPACE_XS))
                    .invisible()
                    .group_hover(group, |s| s.visible())
                    .bg(hsla(t.bg_elev))
                    .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                    .when(!lang.is_empty(), |d| {
                        d.pl(px(tokens::SPACE_SM)).child(
                            div()
                                .text_size(px(tokens::UI_FONT_XS))
                                .text_color(hsla(t.text_faint))
                                .child(lang.to_owned()),
                        )
                    })
                    .child(Tip::new(("copy-code-tip", part), "Copy", button)),
            )
    }

    /// `block`: the whole of a block of code.
    pub(super) fn highlighted(&self, text: &str, lang: Lang, block: bool, cx: &App) -> AnyElement {
        let t = self.t;
        let mut runs = Vec::new();
        let mut from = 0;
        for (range, style) in crate::files_panel::doc::highlights(text, lang, cx) {
            if range.start < from || range.end > text.len() {
                continue;
            }
            if from < range.start {
                runs.push(self.mono(range.start - from, hsla(t.text)));
            }
            let mut run = self.mono(range.len(), style.color.unwrap_or(hsla(t.text)));
            run.font.style = style.font_style.unwrap_or_default();
            run.font.weight = style.font_weight.unwrap_or_default();
            from = range.end;
            runs.push(run);
        }
        if from < text.len() {
            runs.push(self.mono(text.len() - from, hsla(t.text)));
        }
        self.piece(text.to_owned().into(), runs, Vec::new(), block)
    }

    /// The first `most` lines of a change, each on its colour with its number.
    pub(super) fn diff(&self, change: &FileChange, most: usize, cx: &App) -> Div {
        let t = self.t;
        // A long one is drawn with each frame: colours would cost too much there.
        let lang = match most.min(change.lines.len()) > 400 {
            true => lang_of(""),
            false => Lang::for_path(&change.path),
        };
        let numbers = change.lines.iter().any(|l| l.old_line.or(l.new_line).is_some());
        let hunks = change.lines.iter().filter(|l| l.kind == DiffKind::Hunk).count();
        let lines = change.lines.iter();
        // The one header of a change without numbers says nothing.
        let lines = lines.filter(|l| l.kind != DiffKind::Hunk || (numbers && hunks > 1));
        let row = |l: &trunkr_core::diff_lines::DiffLine| {
            let (ground, sign) = match l.kind {
                DiffKind::Add => (Some(t.added.with_alpha(0.13)), "+"),
                DiffKind::Del => (Some(t.danger.with_alpha(0.13)), "\u{2212}"),
                _ => (None, ""),
            };
            if l.kind == DiffKind::Hunk {
                return div().px(px(10.0)).text_color(hsla(t.text_faint)).child("\u{22ef}");
            }
            let body = trunkr_chat::claude::visible(l.text.get(1..).unwrap_or(""));
            let number = l.new_line.or(l.old_line).map(|n| n.to_string()).unwrap_or_default();
            let gutter = |width: f32, text: String| {
                div()
                    .flex_none()
                    .w(px(width))
                    .text_right()
                    .text_color(hsla(t.text_faint))
                    .child(text)
            };
            div()
                .flex()
                .when_some(ground, |d, c| d.bg(hsla(c)))
                .px(px(6.0))
                .when(numbers, |d| d.child(gutter(36.0, number)))
                .child(gutter(14.0, sign.to_owned()))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .pl(px(tokens::SPACE_SM))
                        .child(self.highlighted(&body, lang, false, cx)),
                )
        };
        div()
            .py(px(tokens::SPACE_XS))
            .text_size(px(self.size - 1.0))
            .line_height(relative(1.5))
            .font_family(mono_font())
            .children(lines.take(most).map(row))
    }
}

/// `runs` with what is in `range` drawn as `look` makes it.
fn paint(runs: Vec<TextRun>, range: &Range<usize>, look: impl Fn(&mut TextRun)) -> Vec<TextRun> {
    let mut out = Vec::with_capacity(runs.len() + 2);
    let mut at = 0;
    for run in runs {
        let (from, to) = (at, at + run.len);
        at = to;
        let (a, b) = (range.start.clamp(from, to), range.end.clamp(from, to));
        for (len, looks) in [(a - from, false), (b - a, true), (to - b, false)] {
            if len > 0 {
                let mut run = TextRun { len, ..run.clone() };
                if looks {
                    look(&mut run);
                }
                out.push(run);
            }
        }
    }
    out
}

/// The language a fence names.
fn lang_of(name: &str) -> Lang {
    let ext = match name.to_ascii_lowercase().as_str() {
        "javascript" | "node" => "js".to_owned(),
        "typescript" => "ts".to_owned(),
        "python" => "py".to_owned(),
        "shell" | "console" | "powershell" | "terminal" => "sh".to_owned(),
        "rust" => "rs".to_owned(),
        "csharp" | "c#" => "cs".to_owned(),
        "c++" => "cpp".to_owned(),
        "golang" => "go".to_owned(),
        "ruby" => "rb".to_owned(),
        "kotlin" => "kt".to_owned(),
        other => other.to_owned(),
    };
    Lang::for_path(&format!("a.{ext}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selection_tints_only_its_bytes() {
        let run = |len| TextRun {
            len,
            font: gpui::font("x"),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let red = |run: &mut TextRun| run.background_color = Some(gpui::red());
        let out = paint(vec![run(4), run(4)], &(2..6), red);
        let got: Vec<_> = out.iter().map(|r| (r.len, r.background_color.is_some())).collect();
        assert_eq!(got, [(2, false), (2, true), (2, true), (2, false)]);
    }

    #[test]
    fn a_fence_names_its_language() {
        assert_eq!(lang_of("TypeScript"), Lang::Ts);
        assert_eq!(lang_of("rust"), Lang::Generic);
        assert_eq!(lang_of("nonsense"), Lang::Plain);
    }
}
