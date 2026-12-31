//! What a click on a link or a file asks, and the menu of a right-click: each speaks of the one
//! thing under the pointer. Where something opens is the user's choice alone, and the agent's words
//! are only shown.

use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext as _, Bounds, ClipboardItem, Context, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, MouseDownEvent, ParentElement, Pixels,
    StatefulInteractiveElement, Styled, Window, deferred, div, px,
};
use serde_json::json;
use trunkr_chat::model::Kind;
use trunkr_chat::rows::{self, Row};
use trunkr_chat::text::Block;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::layout::Dir;
use trunkr_core::link_ways::{self, Goes, LinksOpen};
use trunkr_core::markdown::{Rich, link_misleads};
use trunkr_ui::{
    Checkbox, MarkChoice, MenuFamily, MenuItem, Place, Popup, flash_refused, hsla, mono_font,
    open_menu,
};

use super::pictures::Which;
use super::rich::{At, To};
use super::{Card, ChatEvent, ChatView};
use crate::config::{set_setting, setting_value};
use crate::icons;
use crate::pane::{ChatAsks, FileWay, WebWay};
use crate::way_card;
use crate::workspace::chat_ways::{self, CONTINUE};

/// `settings.chatLinks`: what a click does without asking, for files and for pages apart; this
/// device's.
pub(crate) const CHAT_LINKS: &str = link_ways::KEY;
/// A larger file shows none of its lines.
const PEEK: u64 = 1_000_000;

/// What an open menu speaks of, marked while it is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum About {
    Entry(u64),
    Code(At),
    Picture(Which),
    Page(super::stills::Key),
}

/// Where a file or a page goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Go {
    Here,
    System,
    Folder,
    Copy,
}

impl Go {
    const ALL: [(Go, &'static str); 4] =
        [(Go::Here, "here"), (Go::System, "system"), (Go::Folder, "folder"), (Go::Copy, "copy")];

    fn word(self) -> &'static str {
        Go::ALL.iter().find(|(go, _)| *go == self).map_or("here", |(_, word)| word)
    }

    fn read(word: &str) -> Option<Go> {
        Go::ALL.iter().find(|(_, w)| *w == word).map(|(go, _)| *go)
    }
}

/// What a click on a link asks.
pub(super) struct Way {
    to: To,
    word: Bounds<Pixels>,
    /// The way under the keys.
    at: usize,
    /// The file has gone; `None`: nobody knows yet.
    gone: Option<bool>,
    /// The named line with its neighbours, and its number.
    lines: Vec<(u32, String)>,
    keep: bool,
}

/// Whether `url` is a page a browser may open.
fn is_page(url: &str) -> bool {
    super::pictures::on_the_web(url.trim())
}

/// The ways a file or a page can go, each with its letter.
fn ways(to: &To, gone: bool) -> Vec<(Go, &'static str, &'static str)> {
    let here = way_card::OTHER_CLICK;
    match to {
        To::Url(url) if !is_page(url) => vec![(Go::Copy, "Copy", "C")],
        To::Url(_) => vec![
            (Go::Here, "Trunkr browser", here),
            (Go::System, "Your browser", "B"),
            (Go::Copy, "Copy", "C"),
        ],
        To::File(..) if gone => vec![(Go::Copy, "Copy", "C")],
        To::File(path, _) => {
            let mut all = vec![(Go::Here, "Open here", here)];
            if chat_ways::opens(path) {
                all.push((Go::System, "Default app", "D"));
            }
            all.extend([(Go::Folder, "Folder", "F"), (Go::Copy, "Copy", "C")]);
            all
        }
    }
}

/// The line `line` of `file` with one before and one after it. Reads the disk.
fn peek(file: &Path, line: u32) -> Vec<(u32, String)> {
    let small = std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.len() <= PEEK);
    let text = small.then(|| std::fs::read(file).ok()).flatten();
    let Some(text) = text.and_then(|bytes| String::from_utf8(bytes).ok()) else {
        return Vec::new();
    };
    let from = line.saturating_sub(2) as usize;
    let lines = text.lines().enumerate().skip(from).take(line as usize + 1 - from);
    let shown = |text: &str| {
        let text = text.replace('\t', "    ");
        trunkr_core::sftp::visible_name(trunkr_chat::model::prefix(&text, 400))
    };
    lines.map(|(i, text)| (i as u32 + 1, shown(text))).collect()
}

const AS_PAGE: &str = "Show as a page";

/// Whether an answer says enough that a page could say it better: more than a few lines of a chat,
/// not counting code, and there is none in it yet.
fn worth_a_page(answer: &[Block]) -> bool {
    /// About as many letters as go into a line.
    const LINE: usize = 90;
    let lines = |text: &Rich| 1 + text.text.chars().count() / LINE;
    let all = answer.iter().map(|block| match block {
        Block::Heading { text, .. } | Block::Para { text, .. } => lines(text),
        Block::Item { text, .. } | Block::Quote(text) => lines(text),
        Block::Table { rows, .. } => rows.len() + 1,
        Block::Pictures { .. } | Block::Rule | Block::Code { .. } | Block::Page { .. } => 0,
    });
    all.sum::<usize>() > 5 && !answer.iter().any(|block| matches!(block, Block::Page { .. }))
}

impl ChatView {
    fn to_by_now(&self, to: &To) -> To {
        match to {
            To::File(path, line) => To::File(self.by_now(path), *line),
            url => url.clone(),
        }
    }

    /// A click on a link: the way the user chose for all of its kind, else it asks.
    pub(super) fn follow(
        &mut self,
        to: &To,
        label: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let to = &self.to_by_now(to);
        let (kept, other) = (setting_value(cx, CHAT_LINKS), window.modifiers().secondary());
        let go = match to {
            To::Url(url) => {
                let misleads = link_misleads(label, url) || !is_page(url);
                match link_ways::goes(LinksOpen::of(kept), url, misleads, other) {
                    Goes::Ask => None,
                    Goes::Trunkr => Some(Go::Here),
                    Goes::Browser => Some(Go::System),
                }
            }
            To::File(..) if other => Some(Go::Here),
            To::File(..) => kept.and_then(|v| v.get("file")?.as_str()).and_then(Go::read),
        };
        if let Some(go) = go {
            return self.go_way(to, go, window, cx);
        }
        let at = window.mouse_position();
        let word = self.texts.borrow().word(at).unwrap_or(Bounds::new(at, Default::default()));
        let way = Way { to: to.clone(), word, at: 0, gone: None, lines: Vec::new(), keep: false };
        self.open_card(Card::Way(way), window, cx);
        let To::File(path, line) = to.clone() else { return };
        let (folder, asked) = (self.folder.clone(), to.clone());
        let look = cx.background_spawn(async move {
            let file: Option<PathBuf> = chat_ways::on_disk(&path, &folder, &folder);
            let lines = file.as_deref().zip(line).map(|(file, line)| peek(file, line));
            (file.is_none(), lines.unwrap_or_default())
        });
        cx.spawn(async move |this, cx| {
            let (gone, lines) = look.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(Card::Way(way)) = &mut this.card
                    && way.to == asked
                {
                    (way.gone, way.lines) = (Some(gone), lines);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn go_way(&mut self, to: &To, go: Go, window: &mut Window, cx: &mut Context<Self>) {
        let asks = match (to, go) {
            (To::Url(url), Go::Copy) => return self.copy_text(url.clone(), cx),
            (To::File(path, line), Go::Copy) => {
                let line = line.map(|l| format!(":{l}")).unwrap_or_default();
                return self.copy_text(format!("{path}{line}"), cx);
            }
            (To::Url(url), _) if !is_page(url) => {
                return flash_refused(window, cx, "Only web pages open from here");
            }
            (To::Url(url), Go::Here) => ChatAsks::Web(url.clone(), WebWay::Here),
            (To::Url(url), _) => ChatAsks::Web(url.clone(), WebWay::System),
            (To::File(path, line), Go::Here) => ChatAsks::Open { path: path.clone(), line: *line },
            (To::File(path, _), Go::System) => ChatAsks::File(path.clone(), FileWay::System),
            (To::File(path, _), Go::Folder) => ChatAsks::File(path.clone(), FileWay::Show),
        };
        cx.emit(ChatEvent::Asks(asks));
    }

    pub(super) fn copy_text(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        cx.emit(ChatEvent::Copied);
    }

    fn take_way(&mut self, go: Go, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Card::Way(way)) = &self.card else { return };
        let (to, keep) = (way.to.clone(), way.keep);
        // Where links open is one of two browsers.
        if keep && !(go == Go::Copy && matches!(to, To::Url(_))) {
            let mut all = setting_value(cx, CHAT_LINKS).cloned().unwrap_or_else(|| json!({}));
            let kind = if matches!(to, To::Url(_)) { "web" } else { "file" };
            if !all.is_object() {
                all = json!({});
            }
            all[kind] = go.word().into();
            set_setting(cx, CHAT_LINKS, all);
        }
        self.close_card(window, cx);
        self.go_way(&to, go, window, cx);
    }

    pub(super) fn way_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Card::Way(way)) = &mut self.card else { return };
        let all = ways(&way.to, way.gone == Some(true));
        let key = e.keystroke.key.as_str();
        match key {
            "left" | "right" | "tab" => {
                let step = if key == "left" { all.len() - 1 } else { 1 };
                way.at = (way.at + step) % all.len();
            }
            "enter" => {
                let go = all.get(way.at).map_or(Go::Copy, |(go, ..)| *go);
                return self.take_way(go, window, cx);
            }
            _ if e.keystroke.modifiers.modified() => {}
            _ => {
                let letter = |(_, _, k): &&(Go, &str, &str)| k.eq_ignore_ascii_case(key);
                if let Some((go, ..)) = all.iter().find(letter) {
                    return self.take_way(*go, window, cx);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn render_way(
        &self,
        way: &Way,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let gone = way.gone == Some(true);
        let all = ways(&way.to, gone);
        let room = self.list.viewport_bounds().size.width - px(36.0);
        // Where it leads reads bright, the way there does not.
        let leads = match &way.to {
            To::Url(url) => way_card::parts(url),
            To::File(path, line) => {
                let short = self.short(path);
                let at = short.rfind(['/', '\\']).map_or(0, |i| i + 1);
                let line = line.map(|l| format!(":{l}")).unwrap_or_default();
                (short[..at].to_owned(), short[at..].to_owned(), line)
            }
        };
        let named = match &way.to {
            To::File(_, Some(line)) => *line,
            _ => 0,
        };
        let lines = div()
            .mx(px(6.0))
            .mb(px(2.0))
            .py(px(tokens::SPACE_XS))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .bg(hsla(t.bg))
            .font_family(mono_font())
            .text_size(px(tokens::UI_FONT_XS))
            .line_height(px(19.0))
            .overflow_hidden()
            .children(way.lines.iter().map(|(n, text)| {
                let here = *n == named;
                div()
                    .relative()
                    .flex()
                    .when(here, |d| {
                        d.bg(hsla(t.bg_active)).child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .bottom_0()
                                .w(px(2.0))
                                .bg(hsla(t.text)),
                        )
                    })
                    .text_color(hsla(if here { t.text } else { t.text_dim }))
                    .child(
                        div()
                            .flex_none()
                            .w(px(40.0))
                            .pr(px(tokens::SPACE_SM))
                            .text_right()
                            .text_color(hsla(t.text_faint))
                            .child(n.to_string()),
                    )
                    .child(div().whitespace_nowrap().child(text.clone()))
            }));
        let choice = |(i, (go, name, key)): (usize, (Go, &'static str, &'static str))| {
            way_card::choice(("way", i), name, key, i == way.at, t)
                .debug_selector(move || format!("chat-way-{}", go.word()))
                .on_click(cx.listener(move |this, _, window, cx| this.take_way(go, window, cx)))
        };
        let card = popover(t)
            .id("chat-way")
            .debug_selector(|| "chat-way".into())
            .track_focus(&self.over)
            .on_key_down(cx.listener(Self::card_key))
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_card(window, cx)))
            .w(px(way_card::WIDE).min(room))
            .child(way_card::address(leads, t))
            .when(!way.lines.is_empty(), |d| d.child(lines))
            .when(gone, |d| {
                d.child(
                    div()
                        .px(px(tokens::SPACE_MD))
                        .pb(px(6.0))
                        .text_size(px(tokens::UI_FONT_SM))
                        .text_color(hsla(t.text_dim))
                        .child("Not there any more"),
                )
            })
            .child(way_card::choices(all.into_iter().enumerate().map(choice)))
            .when(!gone, |d| {
                let keep = Checkbox::new("way-keep", way.keep)
                    .title("Don\u{2019}t ask again")
                    .on_toggle(cx.listener(|this, on: &bool, _, cx| {
                        if let Some(Card::Way(way)) = &mut this.card {
                            way.keep = *on;
                            cx.notify();
                        }
                    }));
                d.child(way_card::foot(keep, t))
            });
        deferred(Popup::new(Place::Beside(way.word, 6.0)).child(card)).into_any_element()
    }

    // ---- the right-click -----------------------------------------------------------------------

    /// The row under `at`.
    fn row_at(&self, at: gpui::Point<Pixels>) -> Option<Row> {
        let on = |i: &usize| self.list.bounds_for_item(*i).is_some_and(|b| b.contains(&at));
        (0..self.shown.len()).find(on).map(|i| self.shown[i].0.clone())
    }

    pub(super) fn right_press(
        &mut self,
        e: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.card = None;
        let at = e.position;
        let place = self.shelf.places.iter().find(|(b, _)| b.contains(&at)).cloned();
        let page = self.stills.places.iter().find(|(b, _)| b.contains(&at)).cloned();
        let page = page.filter(|(_, key)| self.has_page(key));
        let link = self.texts.borrow().link(at);
        let code = self.texts.borrow().code(at);
        let picked = self.picked().filter(|_| self.in_pick(at));
        let row = self.row_at(at);
        self.about = None;
        let items = if let Some((_, which)) = place {
            self.about = Some(About::Picture(which.clone()));
            self.picture_menu(which, cx)
        } else if let Some((_, key)) = page {
            self.about = Some(About::Page(key.clone()));
            self.page_menu(&key, cx)
        } else if let Some((to, label)) = link {
            self.link_menu(to, label, cx)
        } else if let Some(text) = picked {
            self.pick_menu(text, cx)
        } else if let Some((at, text)) = code {
            self.about = Some(About::Code(at));
            self.code_menu(text, cx)
        } else {
            match row {
                Some(Row::User(id)) => {
                    self.about = Some(About::Entry(id));
                    self.own_menu(id, cx)
                }
                Some(Row::Text(id)) => {
                    self.about = Some(About::Entry(id));
                    self.answer_menu(id, cx)
                }
                Some(Row::End { turn, .. }) if self.answer_of(turn).is_some() => {
                    let id = self.answer_of(turn).map_or(0, |(id, _)| id);
                    self.about = Some(About::Entry(id));
                    self.answer_menu(id, cx)
                }
                _ => self.ground_menu(cx),
            }
        };
        open_menu(window, cx, MenuFamily::Context, at, items);
        cx.notify();
    }

    /// A row of a menu that does `act` here.
    pub(super) fn entry(
        &self,
        label: &'static str,
        icon: &'static [u8],
        cx: &Context<Self>,
        act: impl Fn(&mut ChatView, &mut Window, &mut Context<ChatView>) + 'static,
    ) -> MenuItem {
        MenuItem::item(label, self.does(cx, act)).icon(icon)
    }

    fn does(
        &self,
        cx: &Context<Self>,
        act: impl Fn(&mut ChatView, &mut Window, &mut Context<ChatView>) + 'static,
    ) -> impl Fn(&mut Window, &mut gpui::App) + 'static {
        let this = cx.weak_entity();
        move |window, cx| {
            let _ = this.update(cx, |this, cx| act(this, window, cx));
        }
    }

    fn copies(&self, text: String, cx: &Context<Self>) -> MenuItem {
        self.entry("Copy", icons::COPY, cx, move |this, _, cx| this.copy_text(text.clone(), cx))
    }

    fn replies(&self, text: String, cx: &Context<Self>) -> MenuItem {
        self.entry("Reply", icons::REPLY, cx, move |this, window, cx| this.quote(&text, window, cx))
    }

    fn pins(&self, id: u64, cx: &Context<Self>) -> MenuItem {
        let label = if self.pins.has(self.chat(), id) { "Unpin" } else { "Pin" };
        self.entry(label, icons::PIN, cx, move |this, _, cx| this.toggle_pin(id, cx))
    }

    /// The other agents here as small marks; one is only looked at, nothing starts by itself.
    fn hands(&self, cx: &Context<Self>) -> Option<Vec<MenuItem>> {
        let others: Vec<&'static trunkr_core::agents::AgentDef> = self.others(cx).collect();
        let mark = |def: &'static trunkr_core::agents::AgentDef| {
            let art =
                |t: &ChromeTheme| icons::agent_mark(def.id, 15.0, icons::agent_colour(def.id, t));
            MarkChoice::new(
                def.name,
                art,
                self.does(cx, move |this, window, cx| this.open_picker(Some(def), window, cx)),
            )
        };
        let mut marks: Vec<MarkChoice> = others.iter().take(4).map(|def| mark(def)).collect();
        if others.len() > 4 {
            marks.push(MarkChoice::new(
                "Others",
                |t| icons::icon(icons::MORE, 15.0).text_color(hsla(t.text_dim)).into_any_element(),
                self.does(cx, |this, window, cx| this.open_picker(None, window, cx)),
            ));
        }
        let marks =
            (!marks.is_empty()).then(|| MenuItem::marks(CONTINUE, marks).icon(icons::HAND_OVER));
        let rows: Vec<MenuItem> = self.switch_account().into_iter().chain(marks).collect();
        (!rows.is_empty() && self.place.is_none())
            .then(|| std::iter::once(MenuItem::Separator).chain(rows).collect())
    }

    /// The agent's other accounts: the whole conversation goes on under the one picked.
    fn switch_account(&self) -> Option<MenuItem> {
        let accounts = self.accounts.clone()?;
        let row = MenuItem::submenu_lazy("Switch account", move |list, window, cx| {
            let rows = (accounts.list)(cx);
            list.ready(rows, window, cx);
            (accounts.again)(
                Box::new(move |rows, window, cx| list.ready(rows, window, cx)),
                window,
                cx,
            );
        });
        Some(row.icon(icons::PERSON))
    }

    fn pick_menu(&self, text: String, cx: &Context<Self>) -> Vec<MenuItem> {
        let find = text.lines().next().unwrap_or_default().trim().to_owned();
        let mut items = vec![self.copies(text.clone(), cx), self.replies(text, cx)];
        if !find.is_empty() && self.place.is_none() {
            let find = trunkr_chat::model::prefix(&find, 80).to_owned();
            items.push(
                self.entry("Find", icons::SEARCH, cx, move |this, window, cx| {
                    this.open_rail(Some(&find), window, cx)
                })
                .right(FIND_KEY),
            );
        }
        items.extend(self.hands(cx).into_iter().flatten());
        items
    }

    fn own_menu(&self, id: u64, cx: &Context<Self>) -> Vec<MenuItem> {
        let thread = self.chat().thread_of(self.place.as_deref());
        let Some(Kind::User { text, .. }) = thread.and_then(|t| t.entry(id)).map(|e| &e.kind)
        else {
            return self.ground_menu(cx);
        };
        let free = self.has_no_draft(cx);
        let again = self.entry("Use again", icons::AGAIN, cx, move |this, window, cx| {
            this.use_again(id, window, cx)
        });
        let mut items = vec![
            self.copies(text.clone(), cx),
            // A draft is never written over.
            if free { again } else { again.disabled() },
            self.saves_prompt(text.clone(), cx),
        ];
        if self.place.is_none() {
            items.push(self.pins(id, cx));
        }
        items
    }

    fn answer_menu(&self, id: u64, cx: &Context<Self>) -> Vec<MenuItem> {
        let thread = self.chat().thread_of(self.place.as_deref());
        let entry = thread.and_then(|t| t.entry(id));
        let Some((Kind::Text { text, .. }, turn)) = entry.map(|e| (&e.kind, e.turn)) else {
            return self.ground_menu(cx);
        };
        let (md, plain) = (text.clone(), trunkr_chat::text::words(text));
        let mut items = vec![
            self.copies(plain, cx)
                .or("Markdown", self.does(cx, move |this, _, cx| this.copy_text(md.clone(), cx))),
            self.replies(text.clone(), cx),
        ];
        if self.place.is_none() {
            if !self.stills.off && worth_a_page(&self.page(id, text)) {
                let text = text.clone();
                let row = self.entry(AS_PAGE, icons::PAGES, cx, move |this, window, cx| {
                    this.quote_and(&text, "Show this as a page.", window, cx);
                });
                items.push(row.tip("Puts the question into your message"));
            }
            items.push(self.pins(id, cx));
            let did = self.did(turn);
            if !did.files.is_empty() {
                let sum = did.sum();
                let show =
                    self.entry("Show changes", icons::GIT_DIFF, cx, move |this, window, cx| {
                        this.open_changes(turn, None, window, cx)
                    });
                items.push(show.right(format!("+{} \u{2212}{}", sum.0, sum.1)));
            }
        }
        items.extend(self.hands(cx).into_iter().flatten());
        items
    }

    fn code_menu(&self, text: String, cx: &Context<Self>) -> Vec<MenuItem> {
        let (typed, quoted) = (text.clone(), text.clone());
        vec![
            self.copies(text, cx),
            self.entry("Put in a terminal", icons::SHELL, cx, move |_, _, cx| {
                cx.emit(ChatEvent::Asks(ChatAsks::Terminal(Some(typed.clone()))));
            })
            .tip("It is typed there, not run"),
            self.replies(quoted, cx),
        ]
    }

    fn link_menu(&self, to: To, label: String, cx: &Context<Self>) -> Vec<MenuItem> {
        let to = self.to_by_now(&to);
        let goes = |go: Go| {
            let to = to.clone();
            self.does(cx, move |this, window, cx| this.go_way(&to, go, window, cx))
        };
        let copy = |label: &'static str| MenuItem::item(label, goes(Go::Copy)).icon(icons::COPY);
        match &to {
            To::Url(url) if !is_page(url) => vec![copy("Copy link")],
            // Its words name another page: the card says where it leads first.
            To::Url(url) if link_misleads(&label, url) => {
                let to = to.clone();
                let asks =
                    self.does(cx, move |this, window, cx| this.follow(&to, &label, window, cx));
                vec![
                    MenuItem::item("Open\u{2026}", asks).icon(icons::GLOBE),
                    MenuItem::Separator,
                    copy("Copy link"),
                ]
            }
            To::Url(_) => vec![
                MenuItem::item("Open", goes(Go::Here))
                    .icon(icons::GLOBE)
                    .or("Your browser", goes(Go::System)),
                MenuItem::Separator,
                copy("Copy link"),
            ],
            To::File(path, _) => {
                let open = MenuItem::item("Open", goes(Go::Here)).icon(icons::FILE);
                let open = match chat_ways::opens(path) {
                    true => open.or("Default app", goes(Go::System)),
                    false => open,
                };
                let show = MenuItem::item("Show in folder", goes(Go::Folder)).icon(icons::FOLDER);
                vec![open, show, MenuItem::Separator, copy("Copy path")]
            }
        }
    }

    fn picture_menu(&self, which: Which, cx: &Context<Self>) -> Vec<MenuItem> {
        let act =
            |label, icon, does: fn(&mut ChatView, &Which, &mut Window, &mut Context<ChatView>)| {
                let which = which.clone();
                self.entry(label, icon, cx, move |this, window, cx| does(this, &which, window, cx))
            };
        let save = act("Save as\u{2026}", icons::DOWN, |this, which, window, cx| {
            this.save_picture(which, window, cx)
        });
        let save = match self.file_of_picture(&which) {
            Some(path) => save.or(
                "Folder",
                self.does(cx, move |_, _, cx| {
                    cx.emit(ChatEvent::Asks(ChatAsks::File(path.clone(), FileWay::Show)));
                }),
            ),
            None => save,
        };
        vec![
            act("Open", icons::IMAGE, |this, which, window, cx| {
                this.open_viewer(which, window, cx)
            }),
            act("Copy", icons::COPY, |this, which, window, cx| {
                this.copy_picture(which, window, cx)
            }),
            save,
            act("Add to message", icons::PLUS, |this, which, window, cx| {
                this.take_picture(which, window, cx)
            }),
        ]
    }

    fn ground_menu(&self, cx: &Context<Self>) -> Vec<MenuItem> {
        let asks =
            |ask: ChatAsks| self.does(cx, move |_, _, cx| cx.emit(ChatEvent::Asks(ask.clone())));
        let mut items = Vec::new();
        if self.place.is_none() && !self.shown.is_empty() {
            items.push(
                self.entry("Find", icons::SEARCH, cx, |this, window, cx| {
                    this.open_rail(None, window, cx)
                })
                .right(FIND_KEY),
            );
            items.push(self.entry("Copy chat", icons::COPY, cx, |this, _, cx| {
                let text = rows::tail(this.chat(), usize::MAX);
                this.copy_text(text, cx);
            }));
            items.push(MenuItem::Separator);
        }
        items.push(
            MenuItem::item("Split right", asks(ChatAsks::Split(Dir::Row)))
                .icon(icons::SPLIT)
                .or("Down", asks(ChatAsks::Split(Dir::Column))),
        );
        items.push(
            MenuItem::item("Show as terminal", asks(ChatAsks::AsTerminal)).icon(icons::SHELL),
        );
        items.extend(self.hands(cx).into_iter().flatten());
        items
    }
}

pub(super) const FIND_KEY: &str = if cfg!(target_os = "macos") { "\u{2318}F" } else { "Ctrl+F" };

/// The box a card over the chat is drawn in.
pub(crate) fn popover(t: &ChromeTheme) -> gpui::Div {
    div()
        .occlude()
        .bg(hsla(t.bg_elev))
        .border(trunkr_ui::line())
        .border_color(hsla(t.border))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
        .shadow(vec![trunkr_ui::shadow(tokens::SHADOW_POPOVER)])
        .font_family(trunkr_ui::ui_font())
        .font_weight(FontWeight::NORMAL)
        .line_height(gpui::relative(tokens::LINE_HEIGHT))
        .text_color(hsla(t.text))
        .overflow_hidden()
        .cursor_default()
}

impl ChatView {
    /// The keys go to `card`, which stands over the chat, until it closes.
    pub(super) fn open_card(&mut self, card: Card, window: &mut Window, cx: &mut Context<Self>) {
        self.card = Some(card);
        self.popup = None;
        window.focus(&self.over, cx);
        cx.notify();
    }

    pub(super) fn close_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(card) = self.card.take() {
            // It is still seen on its way back into the field.
            match card {
                Card::Picker(picker) => self.chip.leaves = Some(picker.closes()),
                Card::Pasted(sheet) => self.sheet_closed(sheet.id, cx),
                Card::Notes(sheet) => self.sheet_closed(sheet.id, cx),
                Card::Way(_) | Card::Context => {}
            }
            window.focus(&self.composer.focus_handle(cx), cx);
            cx.notify();
        }
    }

    pub(super) fn card_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Its letters go on to its finder.
        if matches!(self.card, Some(Card::Picker(_))) {
            return self.picker_key(e, window, cx);
        }
        // The letters of a pasted text and of a note go on to it.
        if matches!(self.card, Some(Card::Pasted(_) | Card::Notes(_)))
            && e.keystroke.key != "escape"
        {
            return;
        }
        cx.stop_propagation();
        match &self.card {
            _ if e.keystroke.key == "escape" => self.close_card(window, cx),
            Some(Card::Way(_)) => self.way_key(e, window, cx),
            Some(Card::Context) => self.context_key(e, window, cx),
            Some(Card::Picker(_) | Card::Pasted(_) | Card::Notes(_)) | None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use trunkr_core::markdown::around_host;

    use super::*;
    use trunkr_chat::picture::Data;

    /// A file the conversation named before its folder got another name reads as before, and opens where
    /// it is now; what is asked now names what is there now.
    #[gpui::test]
    fn a_file_named_before_a_rename_is_found(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let at = |path: &str| dir.path().join(path).to_string_lossy().into_owned();
        let claude = trunkr_core::agents::AGENTS.iter().find(|a| a.id == "claude").unwrap();
        cx.update(|cx| crate::folder_move::note_for_test(&dir.path().join("shop"), "store", cx));
        let store = dir.path().join("store");
        let (old, now) = (at("shop/a.ts").replace('\\', "/"), format!("{}/a.ts", at("store")));
        let view = cx.new(|cx| ChatView::new(claude, store, None, 13.0, cx));
        view.update(cx, |view, cx| {
            assert_eq!((view.short_now(&old), view.short(&old)), ("a.ts".into(), old.clone()));
            assert_eq!(view.short_now("a.ts"), "a.ts");
            let to = view.to_by_now(&To::File(old.clone(), Some(3)));
            assert_eq!(to, To::File(now.clone(), Some(3)));
            assert!(view.data_by_now(&Data::File(old.clone())) == Data::File(now.clone()));
            assert!(view.data_by_now(&Data::Gone) == Data::Gone);
            // The way back: it is where it was.
            view.starts(dir.path().join("shop"), None, cx);
            assert_eq!(view.short(&old), "a.ts");
        });
        let opened = std::rc::Rc::new(std::cell::RefCell::new(None));
        let to = opened.clone();
        cx.update(|cx| {
            let heard = move |_, event: &ChatEvent, _: &mut gpui::App| {
                if let ChatEvent::Asks(ChatAsks::Open { path, line }) = event {
                    *to.borrow_mut() = Some((path.clone(), *line));
                }
            };
            cx.subscribe(&view, heard).detach();
            view.update(cx, |view, cx| {
                view.starts(dir.path().join("store"), None, cx);
                view.open_file(old, Some(3), cx);
            });
        });
        assert_eq!(opened.take(), Some((now, Some(3))));
    }

    /// WHEN an answer says more than a few lines THEN its menu asks for it as a page: the question
    /// waits in the message field, behind what is quoted, for the user to send it. One that is
    /// short, is code or has a page has no such row, nor has any while pages are off.
    #[cfg(page)]
    #[gpui::test]
    fn a_long_answer_can_be_asked_for_as_a_page(cx: &mut gpui::TestAppContext) {
        use super::super::stills::tests::{chat, settle, temp};
        let (_dir, data) = temp();
        let long =
            "Three ways in:\n\n- The door\n- The gate\n- The roof\n- The cellar\n\nAll of them.";
        let (view, _, cx) = chat(long, false, 100.0, &data, cx);
        let row = |view: &gpui::Entity<ChatView>, cx: &mut gpui::VisualTestContext| {
            let items = view.update(cx, |view, cx| {
                let id = view.answer_of(1).expect("it said something").0;
                view.answer_menu(id, cx)
            });
            items.into_iter().find_map(|item| match item {
                MenuItem::Item { label, on_select, .. } if label == AS_PAGE => Some(on_select),
                _ => None,
            })
        };
        let asks = row(&view, cx).expect("no such row");
        cx.update(|window, cx| asks(window, cx));
        settle(cx);
        let field = cx.update(|_, cx| view.read(cx).unsent(cx).draft.text);
        assert!(field.starts_with("> Three ways in:\n> \n> - The door"), "{field}");
        assert!(field.ends_with("\n> All of them.\n\nShow this as a page."), "{field}");
        cx.update(|_, cx| {
            let of = |md: &str| worth_a_page(&trunkr_chat::text::parse(md));
            assert!(of(long) && of(&"So many words. ".repeat(60)));
            assert!(!of("Done.\n\n- One\n- Two"));
            assert!(!of(&format!("Here:\n\n```rust\n{}```", "let a = 1;\n".repeat(40))));
            assert!(!of(&format!("{long}\n\n```html page Ways in\n<p>One\n```")));
            crate::config::set_setting(cx, crate::page_store::SWITCH, false.into());
            cx.refresh_windows();
        });
        settle(cx);
        assert!(row(&view, cx).is_none());
    }

    /// WHEN a link opens a card THEN the host that shows is the one a browser goes to.
    #[test]
    fn the_host_that_shows_is_the_one_it_leads_to() {
        let host = |url| around_host(url).unwrap().1;
        assert_eq!(host("https://bank.example@evil.example/"), "evil.example");
        assert_eq!(host("https://evil.example\\@bank.example/"), "evil.example");
        assert!(link_misleads("See https://bank.example now", "https://evil.example"));
        assert!(around_host("vscode://x").is_none());
    }

    #[test]
    fn only_pages_open_and_a_script_has_no_app() {
        let names = |to: To| ways(&to, false).iter().map(|(go, ..)| *go).collect::<Vec<_>>();
        assert_eq!(names(To::Url("vscode://x".into())), [Go::Copy]);
        assert_eq!(names(To::Url("https://x.org".into())), [Go::Here, Go::System, Go::Copy]);
        assert_eq!(names(To::File("run.bat".into(), None)), [Go::Here, Go::Folder, Go::Copy]);
        assert_eq!(names(To::File("a.rs".into(), None)).len(), 4);
        assert_eq!(ways(&To::File("a.rs".into(), None), true).len(), 1);
        assert_eq!(Go::read(Go::System.word()), Some(Go::System));
    }

    #[test]
    fn a_peek_shows_the_line_and_its_neighbours() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "one\ntwo\nthree\nfour\n").unwrap();
        let lines = |n| peek(&file, n).iter().map(|(n, _)| *n).collect::<Vec<_>>();
        assert_eq!(lines(2), [1, 2, 3]);
        assert_eq!(lines(1), [1, 2]);
        assert_eq!(lines(4), [3, 4]);
        assert!(peek(&file, 90).is_empty() && peek(&dir.path().join("b"), 1).is_empty());
    }
}
