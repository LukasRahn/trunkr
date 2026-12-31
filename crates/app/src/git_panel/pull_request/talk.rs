//! What people wrote at the pull request, in the part "Pull request": its description, then the
//! reviews and comments, the newest first, each a few lines until it is pressed. Everything of it or
//! one alone goes into an agent's prompt, quoted, and only on a press.
//!
//! It is read once GitHub says that something happened there, and while somebody looks.

use std::collections::HashSet;

use gpui::{MouseUpEvent, relative};
use trunkr_chat::text::{self, Block};
use trunkr_chat::{
    document::{self, Part},
    text::Named,
};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::home::age;
use trunkr_core::markdown::{Link, Rich, Run};
use trunkr_git::talk::{Line, Said, Talk, What, Words, told};

use super::draw::{SIGN, row};
use super::*;
use crate::chat_pane::rich::{Paper, To};
use crate::git_panel::next::word_button;
use crate::git_panel::whole::At;
use crate::pane::open_markdown_link;

/// What it says is read again after so long, whatever GitHub says of it: that a comment was settled
/// is no news there.
const AGAIN: u64 = 5 * 60 * 1000;
/// So many lines of a text show while it is folded, of no more than so many characters.
const FOLDED: usize = 3;
const FOLDED_CHARS: usize = 400;
/// An unfolded one shows all of its text, up to so many paragraphs and rows of tables.
const SHOWN: usize = 300;

/// What was read of it.
#[derive(Default)]
pub(super) struct Heard {
    pub(super) talk: Option<Arc<Read>>,
    /// The pull request and its last change, as of which it was read, and when that was.
    of: Option<(u64, String)>,
    at: u64,
    /// Why the last question got no answer.
    trouble: Option<Trouble>,
    asks: bool,
}

/// A talk, ready to be drawn.
pub(super) struct Read {
    pub(super) talk: Talk,
    text: Body,
    /// Of each one its own words, then the answers'.
    said: Vec<Vec<Body>>,
}

/// A text: its first lines as they show while it is folded, and all of it.
struct Body {
    short: SharedString,
    blocks: Vec<Block>,
    /// The folded one is all there is.
    whole: bool,
}

impl Body {
    fn new(md: &str) -> Body {
        let blocks = shown(document::read(md));
        let plain = text::words_of(&blocks, false);
        let lines: Vec<&str> =
            plain.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
        let all = lines[..lines.len().min(FOLDED)].join("\n");
        let mut short: String = all.chars().take(FOLDED_CHARS).collect();
        let whole = lines.len() <= FOLDED && short.len() == all.len();
        if short.len() < all.len() {
            short.truncate(short.trim_end().len());
            short.push('\u{2026}');
        } else if !whole {
            short.push_str(" \u{2026}");
        }
        let simple = |block: &Block| match block {
            Block::Para { text, .. } => text.runs.iter().all(|run| run.link.is_none() && !run.code),
            _ => false,
        };
        Body { short: short.into(), whole: whole && blocks.iter().all(simple), blocks }
    }

    fn is_empty(&self) -> bool {
        self.short.is_empty() && self.blocks.is_empty()
    }
}

/// What an unfolded text shows of `parts`.
fn shown(parts: Vec<Part>) -> Vec<Block> {
    let (mut blocks, mut room) = (Vec::new(), SHOWN);
    for part in parts {
        if room == 0 {
            let text = text::inline("*The rest is on its page*");
            blocks.push(Block::Para { depth: 0, text });
            break;
        }
        let rows = if let Block::Table { rows, .. } = &part.block { rows.len() } else { 0 };
        room = room.saturating_sub(rows.max(1));
        match (blocks.last_mut(), part.block) {
            (Some(Block::Table { rows, .. }), Block::Table { rows: more, .. }) if part.goes_on => {
                rows.extend(more);
            }
            (_, block) => blocks.push(plain_block(block)),
        }
    }
    blocks
}

/// `said` in the words that show here: what an agent is told of it, the user can read too.
fn as_it_shows(said: &Said, bodies: &[Body]) -> Said {
    let mut said = said.clone();
    let words = std::iter::once(&mut said.first).chain(&mut said.answers);
    words.zip(bodies).for_each(|(words, body)| words.text = text::words_of(&body.blocks, true));
    said
}

/// A picture is somewhere on the web, and nothing here asks for it by itself: a link in its place.
fn plain_block(block: Block) -> Block {
    let Block::Pictures { depth, all } = block else { return block };
    let mut text = Rich::default();
    for Named { about, target } in all {
        if !text.text.is_empty() {
            text.text.push(' ');
        }
        let start = text.text.len();
        text.text.push_str(if about.trim().is_empty() { "Picture" } else { about.trim() });
        let link = Some(Link::Url(target));
        let range = start..text.text.len();
        text.runs.push(Run { range, bold: false, italic: false, code: false, link });
    }
    Block::Para { depth, text }
}

impl Read {
    fn new(talk: Talk) -> Read {
        let bodies = |said: &Said| {
            let all = std::iter::once(&said.first).chain(&said.answers);
            all.map(|words| Body::new(&words.text)).collect()
        };
        Read { text: Body::new(&talk.text), said: talk.said.iter().map(bodies).collect(), talk }
    }
}

/// What is unfolded of it, by [`key`].
pub(super) type Unfolded = HashSet<String>;

const TEXT: &str = "text";

fn key(said: &Said) -> String {
    let own = || format!("{} {}", said.first.by, said.first.when);
    said.page.clone().unwrap_or_else(own)
}

fn what(said: &Said) -> &'static str {
    match said.what {
        What::Approved => "approved",
        What::WantsChanges => "asks for changes",
        What::Comment | What::Review | What::Line(_) => "",
    }
}

fn when(words: &Words) -> String {
    match words.when {
        0 => String::new(),
        when => age(when, epoch_now_ms()).unwrap_or_default(),
    }
}

impl PullRequests {
    /// Whether the part itself is on screen, where the talk shows.
    pub(in crate::git_panel) fn listen(&mut self, reads: bool, cx: &mut Context<Self>) {
        self.reads = reads;
        self.hear(cx);
    }

    /// Reads the talk where it may be another one.
    pub(super) fn hear(&mut self, cx: &mut Context<Self>) {
        let (Some(target), true) = (self.target(), self.reads && self.shown) else { return };
        let Some(kept) = self.kept.get_mut(&target.0) else { return };
        let Some(pull) = kept.shown().map(|shown| shown.pull.clone()) else { return };
        let (of, now) = ((pull.number, pull.updated.clone()), mono_ms());
        let heard = &mut kept.heard;
        let known = heard.of.as_ref() == Some(&of) && now.saturating_sub(heard.at) < AGAIN;
        if heard.asks || known {
            return;
        }
        if heard.of.as_ref().is_some_and(|(number, _)| *number != pull.number) {
            (heard.talk, heard.trouble) = (None, None);
        }
        (heard.asks, heard.of, heard.at) = (true, Some(of), now);
        let (gh, watch) = (gh_on(&target.1, cx), self.watch.clone());
        let talk =
            cx.background_executor().spawn(async move { gh.talk(&pull, &watch).map(Read::new) });
        cx.spawn(async move |this, cx| {
            let talk = talk.await;
            let _ = this.update(cx, |this, cx| {
                let Some(kept) = this.kept.get_mut(&target.0) else { return };
                let heard = &mut kept.heard;
                heard.asks = false;
                match talk {
                    Ok(talk) => (heard.talk, heard.trouble) = (Some(Arc::new(talk)), None),
                    // The next look asks anew.
                    Err(Trouble::Cancelled) => heard.of = None,
                    Err(trouble) => heard.trouble = Some(trouble),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The user asked for the newest.
    pub(super) fn hear_again(&mut self) {
        let key = self.key();
        if let Some(kept) = key.and_then(|key| self.kept.get_mut(&key)) {
            kept.heard.of = None;
        }
    }

    fn unfold(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.unfolded.remove(key) {
            self.unfolded.insert(key.to_owned());
        }
        cx.notify();
    }

    /// Everything somebody waits for, or the one with the key `one`, for an agent.
    fn say_to_agent(&mut self, one: Option<&str>, cx: &mut Context<Self>) {
        let Some(kept) = self.now() else { return };
        let (Some(shown), Some(read)) = (kept.shown(), &kept.heard.talk) else { return };
        let wanted = |said: &Said| match one {
            Some(one) => key(said) == one,
            None => said.asks(),
        };
        let all = read.talk.said.iter().zip(&read.said).filter(|(said, _)| wanted(said));
        let said: Vec<Said> = all.map(|(said, bodies)| as_it_shows(said, bodies)).collect();
        if !said.is_empty() {
            let said: Vec<&Said> = said.iter().collect();
            let text = told(shown.pull.number, &shown.pull.branch, &said);
            cx.emit(PullOut::Say(text));
        }
    }

    // ---- drawing -------------------------------------------------------------------------------

    /// The description, a few lines of it until it is pressed.
    pub(super) fn render_text(
        &self,
        kept: &Kept,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let read = kept.heard.talk.as_ref()?;
        if read.text.is_empty() {
            return None;
        }
        let open = self.unfolded.contains(TEXT);
        let words = self.render_body(0, &read.text, open, t, cx);
        let words = block("pull-text", t)
            .py(px(tokens::SPACE_XS))
            .text_color(hsla(if open { t.text } else { t.text_dim }))
            .child(words);
        let text = match read.text.whole {
            true => words.cursor_default().into_any_element(),
            false => {
                let press = cx.listener(|this, _: &Pressed, _, cx| this.unfold(TEXT, cx));
                pressable("pull-text", words, tokens::RADIUS_XS, press).into_any_element()
            }
        };
        Some(div().pb(px(tokens::SPACE_XS)).child(text))
    }

    /// The reviews and comments. `None`: nobody wrote anything.
    pub(super) fn render_talk(
        &self,
        kept: &Kept,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let heard = &kept.heard;
        let trouble = heard.trouble.as_ref().filter(|_| kept.trouble.is_none()).map(|trouble| {
            let line = cut_text("pull-talk-trouble", format!("Comments: {}", trouble.line()));
            let line = line.text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.warning));
            div().flex().px(px(tokens::SPACE_MD)).child(line)
        });
        let empty = |read: &&Arc<Read>| read.talk.said.is_empty() && read.talk.settled == 0;
        let Some(read) = heard.talk.as_ref().filter(|read| !empty(read)) else {
            return trouble.map(|line| line.pt(px(tokens::SPACE_MD)));
        };
        let (count, settled) = (read.talk.said.len(), read.talk.settled);
        let mut beside = Vec::new();
        if count > 0 {
            beside.push(format!("{count}{}", if read.talk.more { "+" } else { "" }));
        }
        if settled > 0 {
            beside.push(format!("{settled} resolved"));
        }
        let asks = read.talk.said.iter().any(Said::asks);
        let tell = asks.then(|| self.panel.upgrade()).flatten().map(|panel| {
            let agents = panel.read(cx).agents(cx);
            let press = cx.listener(|this, _: &Pressed, _, cx| this.say_to_agent(None, cx));
            let button = word_button("pull-say", "Send to agent", t, press);
            let button = button.relative().children(notes::anchor(agents.len()));
            let tip = notes::tip_of(&agents, "All that is not resolved, quoted in its prompt");
            // Its word stands at the edge of the rows.
            Tip::new("pull-say-tip", tip, button).flex_none().mr(px(-6.0))
        });
        let head = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .h(px(tokens::SIDE_ROW_H))
            .px(px(tokens::SPACE_MD))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
            .child(cut_text("pull-talk-head", "Comments"))
            .child(
                div()
                    .flex_1()
                    .whitespace_nowrap()
                    .text_color(hsla(t.text_faint))
                    .child(beside.join(" \u{b7} ")),
            )
            .children(tell);
        let rows = read.talk.said.iter().zip(&read.said).enumerate();
        let rows = rows.map(|(at, (said, bodies))| self.render_said(at, said, bodies, t, cx));
        let rows: Vec<AnyElement> = rows.collect();
        let all = div().flex().flex_col().pt(px(tokens::SPACE_MD));
        let all = all.debug_selector(|| "pull-talk".into());
        Some(all.child(head).children(trouble).children(rows))
    }

    fn render_said(
        &self,
        at: usize,
        said: &Said,
        bodies: &[Body],
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("pull-said-{at}"));
        let key = key(said);
        let open = self.unfolded.contains(&key);
        let (glyph, colour) = match said.what {
            What::Approved => (icons::CHECK, t.added),
            What::WantsChanges => (icons::ALERT, t.warning),
            What::Comment | What::Review => (icons::CHAT, t.text_faint),
            What::Line(_) => (icons::CODE, t.text_faint),
        };
        let tell = {
            let press = SharedString::from(format!("{id}-tell"));
            let (selector, one) = (press.clone(), key.clone());
            let button = row_button(press.clone(), icons::AGENT, t)
                .debug_selector(move || selector.to_string())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.say_to_agent(Some(&one), cx)
                }));
            Tip::new(SharedString::from(format!("{press}-tip")), "Send to agent", button)
        };
        let quiet = |text: String| {
            div()
                .flex_none()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child(text)
        };
        let name = cut_text(SharedString::from(format!("{id}-by")), said.first.by.clone());
        let head = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .h(px(BUTTON))
            .child(name.font_weight(FontWeight::MEDIUM))
            .child(
                div().flex_1().whitespace_nowrap().text_color(hsla(t.text_dim)).child(what(said)),
            )
            .child(swap(BUTTON, quiet(when(&said.first)), tell));
        let line = match &said.what {
            What::Line(line) => Some(self.render_line(&id, line, said.page.clone(), t, cx)),
            _ => None,
        };
        // The number a text goes by among all that show, for its links.
        let number = |n: usize| (at + 1) * 1000 + n;
        let answers = bodies.len().saturating_sub(1);
        let first = bodies.first().filter(|body| !body.is_empty());
        let first = first.map(|body| {
            let colour = if open { t.text } else { t.text_dim };
            let body = self.render_body(number(0), body, open, t, cx);
            div().text_color(hsla(colour)).child(body)
        });
        let rest: Vec<AnyElement> = match open {
            false if answers == 0 => Vec::new(),
            false => {
                let by = said.answers.last().map(|last| last.by.as_str()).unwrap_or_default();
                let line = match answers {
                    1 => format!("{by} answered"),
                    n => format!("{n} answers, the last by {by}"),
                };
                let line = cut_text(SharedString::from(format!("{id}-answers")), line);
                let line = line.max_w_full().text_size(px(tokens::UI_FONT_XS));
                vec![line.text_color(hsla(t.text_faint)).into_any_element()]
            }
            true => said
                .answers
                .iter()
                .zip(&bodies[1..])
                .enumerate()
                .map(|(n, (words, body))| {
                    let head = div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(div().font_weight(FontWeight::MEDIUM).child(words.by.clone()))
                        .child(quiet(when(words)));
                    let body = self.render_body(number(n + 1), body, true, t, cx);
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .pt(px(tokens::SPACE_SM))
                        .child(head)
                        .child(body)
                        .into_any_element()
                })
                .collect(),
        };
        let words = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .child(head)
            .children(line)
            .children(first)
            .children(rest);
        let sign = icon(glyph, SIGN).text_color(hsla(colour));
        let sign = div().flex().flex_none().items_center().h(px(BUTTON)).child(sign);
        let drawn = Rc::default();
        let (menu, by_key) = (said.clone(), said.clone());
        let item = block(id.clone(), t)
            .flex()
            .items_start()
            .gap(px(tokens::SPACE_SM))
            .pt(px(2.0))
            .pb(px(6.0))
            .child(sign)
            .child(words)
            .child(probe(&drawn))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.said_menu(&menu, e.position, window, cx)
                }),
            )
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                if asks_for_menu(e) {
                    this.said_menu(&by_key, off_row(&drawn), window, cx);
                    cx.stop_propagation();
                }
            }));
        // A bare yes has nothing more to show.
        let more = answers > 0 || bodies.iter().any(|body| !body.whole);
        if !more {
            return item.cursor_default().into_any_element();
        }
        let press = cx.listener(move |this, _: &Pressed, _, cx| this.unfold(&key, cx));
        pressable(id, item, tokens::RADIUS_XS, press).into_any_element()
    }

    /// Where a comment stands, which leads there.
    fn render_line(
        &self,
        id: &SharedString,
        line: &Line,
        page: Option<String>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("{id}-line"));
        // The end of a long path says which file it is.
        let shown = line.shown();
        let count = shown.chars().count();
        const MOST: usize = 40;
        let short = match count > MOST {
            true => format!("\u{2026}{}", shown.chars().skip(count - MOST).collect::<String>()),
            false => shown.clone(),
        };
        let tip = match line.outdated {
            true => format!("{shown}\nThe file changed there since"),
            false => shown,
        };
        let own = line.clone();
        let press = cx.listener(move |_, _: &Pressed, _, cx| {
            cx.stop_propagation();
            cx.emit(PullOut::Line(own.clone(), page.clone()))
        });
        let selector = id.clone();
        let word = div()
            .id(id.clone())
            .debug_selector(move || selector.to_string())
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .text_size(px(tokens::UI_FONT_XS))
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis()
            .text_color(hsla(if line.outdated { t.text_faint } else { t.text_dim }))
            .hover(|s| s.text_color(hsla(t.text)).underline())
            .child(short);
        let word = pressable(id.clone(), word, tokens::RADIUS_XS, press);
        let tip = Tip::new(SharedString::from(format!("{id}-tip")), tip, word);
        div().flex().pb(px(2.0)).child(tip.min_w(px(0.0))).into_any_element()
    }

    /// `number`: its own among all texts on screen.
    fn render_body(
        &self,
        number: usize,
        body: &Body,
        open: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !open {
            return div()
                .line_height(relative(1.4))
                .line_clamp(FOLDED)
                .child(body.short.clone())
                .into_any_element();
        }
        let paper =
            Paper::of_file(t, tokens::UI_FONT_MD, self.texts.clone(), number, None, None, None);
        let texts = self.texts.clone();
        div()
            .id(("pull-words", number))
            .w_full()
            .line_height(relative(1.45))
            .child(paper.wraps().blocks(&body.blocks, cx))
            .on_mouse_up(MouseButton::Left, move |e: &MouseUpEvent, window, cx| {
                let link = texts.borrow().link(e.position);
                if let Some((To::Url(url), label)) = link {
                    open_markdown_link(&label, &url, window, cx);
                }
            })
            .into_any_element()
    }

    fn said_menu(
        &mut self,
        said: &Said,
        at: impl Into<trunkr_ui::Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (this, one) = (cx.weak_entity(), key(said));
        let tell = MenuItem::item("Send to agent", move |window, cx| {
            // Which one is asked in a menu of its own, once this one is gone.
            let (this, one) = (this.clone(), one.clone());
            window.defer(cx, move |_, cx| {
                let _ = this.update(cx, |this, cx| this.say_to_agent(Some(&one), cx));
            });
        });
        let mut items = vec![tell.icon(icons::AGENT)];
        if let What::Line(line) = &said.what {
            let (this, line, page) = (cx.weak_entity(), line.clone(), said.page.clone());
            let show = MenuItem::item("Show in the diff", move |_, cx| {
                let _ = this.update(cx, |_, cx| cx.emit(PullOut::Line(line.clone(), page.clone())));
            });
            items.push(show.icon(icons::GIT_DIFF));
        }
        if let Some(page) = said.page.clone() {
            let page = MenuItem::item("Open on GitHub", move |_, cx| open_link(&page, cx));
            items.push(page.icon(icons::OUTSIDE));
        }
        let text = said.first.text.clone();
        if !text.is_empty() {
            let copy = MenuItem::item("Copy text", move |window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                flash(window, cx, "Copied");
            });
            items.push(copy.icon(icons::COPY));
        }
        open_menu(window, cx, MenuFamily::Floating, at, items);
    }
}

/// A row as high as what is in it.
fn block(id: impl Into<SharedString>, t: &ChromeTheme) -> gpui::Stateful<Div> {
    // `row` has the height of one line.
    row(id.into(), t).items_start().h_auto()
}

impl GitPanel {
    /// The place in the branch's changes a comment is about. Where the branch does not change that file
    /// any more, its page.
    pub(super) fn show_said_line(
        &mut self,
        line: &Line,
        page: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let all = self.open().and_then(|open| open.all.as_ref());
        let listed = all.is_some_and(|all| {
            all.files.files.iter().any(|file| {
                file.entry.path == line.path || line.old && file.from() == Some(&line.path)
            })
        });
        match (listed, page) {
            (true, _) => {
                self.open_all_of(cx);
                let at = line.at.filter(|_| !line.outdated);
                let at = at.map(|(from, to)| At { old: line.old, from, to });
                self.doc.update(cx, |doc, cx| doc.show_line(&line.path, at, cx));
            }
            (false, Some(page)) => open_link(page, cx),
            (false, None) => flash_refused(window, cx, "This branch does not change the file"),
        }
    }
}

#[cfg(test)]
impl PullRequests {
    /// What was written, line by line: the description, then each one.
    pub(in crate::git_panel) fn talk_says(&self) -> Vec<String> {
        let Some(read) = self.now().and_then(|kept| kept.heard.talk.as_ref()) else {
            return Vec::new();
        };
        let one = |(said, bodies): (&Said, &Vec<Body>)| {
            let what = match &said.what {
                What::Line(line) => line.shown(),
                _ => what(said).to_owned(),
            };
            format!("{} {what}: {} +{}", said.first.by, bodies[0].short, said.answers.len())
        };
        let said = read.talk.said.iter().zip(&read.said).map(one);
        std::iter::once(read.text.short.to_string()).chain(said).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_shows_its_first_lines_and_asks_for_no_picture() {
        let body = Body::new(
            "# One\n\nTwo **bold**\n\n- three\n- four\n\n![shot](https://example.org/a.png)",
        );
        assert_eq!(&*body.short, "One\nTwo bold\n- three \u{2026}");
        assert!(!body.whole);
        let Some(Block::Para { text, .. }) = body.blocks.last() else { panic!() };
        assert_eq!(text.text, "shot");
        assert_eq!(text.runs[0].link, Some(Link::Url("https://example.org/a.png".into())));
        assert!(Body::new("Fine by me").whole);
        assert!(!Body::new("See https://example.org").whole);
        let long = Body::new(&"long ".repeat(200));
        assert!(!long.whole && long.short.ends_with("long\u{2026}"));
        // A table is one, however long, and a text made to be slow ends somewhere.
        let rows = |body: &Body| match &body.blocks[0] {
            Block::Table { rows, .. } => rows.len(),
            block => panic!("{block:?}"),
        };
        let table = |rows: usize| Body::new(&format!("|a|b|\n|-|-|\n{}", "|1|2|\n".repeat(rows)));
        assert_eq!((rows(&table(80)), table(80).blocks.len()), (80, 1));
        assert!(rows(&table(9000)) < 400 && table(9000).blocks.len() == 2);
        assert_eq!(Body::new(&"- a\n".repeat(9000)).blocks.len(), SHOWN + 1);
        assert!(Body::new("").is_empty());
    }

    #[test]
    fn an_agent_is_told_what_shows() {
        let told = |md: &str| {
            let first = Words { text: md.to_owned(), ..Words::default() };
            let said = Said { what: What::Comment, first, answers: Vec::new(), page: None };
            as_it_shows(&said, &[Body::new(md)]).first.text
        };
        let md = "# One\nTwo **bold** `a::b()`\n\n- three\n- [four](https://example.org)\n\n> five\n\n\
                  ```rust\nlet six = 6;\n```\n\n|a|b|\n|-|-|\n|7|8|";
        let want = "One\n\nTwo bold `a::b()`\n\n- three\n- four\n\n> five\n\n\
                    ```\nlet six = 6;\n```\n\na\tb\n7\t8";
        assert_eq!(told(md), want);
        for md in [
            "Fine\n\n[//]: # (Only in the source)",
            "Fine\n\n<p title=\"Only in the source\"></p>",
            "Fine\n\n[a]: https://example.org \"Only in the source\"",
            "Fine\n\n``` a`b\n<!-- Only in the source -->",
        ] {
            let told = told(md);
            assert!(told.starts_with("Fine") && !told.contains("Only"), "{md:?}: {told:?}");
        }
    }
}
