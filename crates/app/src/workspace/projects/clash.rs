//! Two checkouts of a project that change the same lines: a small mark in the row of each, long before
//! anybody merges them. Its card shows both changes side by side, and "Tell both agents" says to each
//! who else is there. The texts of the files are only ever shown; an agent gets their names and lines.

use std::collections::HashSet;

use gpui::{
    AnyElement, Context, Div, FocusHandle, ScrollHandle, SharedString, WeakEntity, Window, div,
    prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::folder_move::Moves;
use trunkr_core::home::same_path;
use trunkr_core::projects::{Checkout, listing_key};
use trunkr_core::sftp::visible_name;
use trunkr_git::clash::{Change, Clash, Met};
use trunkr_ui::{
    Button, ButtonVariant, CardHandle, CardOptions, ScrollArea, Size, chrome, cut_text,
    flash_refused, hsla, open_card, rpx,
};

use super::{WINDOWS, shown_folder};
use crate::icons::{self, icon};
use crate::workspace::send::Put;
use crate::workspace::{Message, Workspace};

const WIDTH: f32 = 780.0;
/// The changes show so high; more of them scroll.
const LIST_H: f32 = 420.0;
const LINE: f32 = 18.0;
/// How many files and places of each the card shows, how many lines of a change, and how many
/// characters of a line.
const FILES: usize = 20;
const PLACES: usize = 6;
const LINES: usize = 8;
const CHARS: usize = 200;
/// How many files a tooltip names, and how many an agent is told.
const NAMED: usize = 4;
const TOLD: usize = 12;

/// Another checkout that changes the same lines as this one.
pub(in crate::workspace) struct Against<'a> {
    pub(in crate::workspace) with: (usize, usize),
    clash: &'a Clash,
    /// This one is the first of the two.
    first: bool,
}

/// How many lines more there are.
fn more_lines(more: usize) -> String {
    match more {
        1 => "1 more line".to_owned(),
        n => format!("{n} more lines"),
    }
}

fn more_files(more: usize) -> String {
    match more {
        1 => "1 more file".to_owned(),
        n => format!("{n} more files"),
    }
}

/// `src/cart.rs, line 12`; of a file both have whole just its name.
fn place_line(met: &Met, first: bool) -> String {
    let name = visible_name(&met.path);
    let own = met.places.first().map(|(a, b)| if first { a } else { b });
    match (own, met.places.len()) {
        (Some(own), 1) => format!("{name}, {}", own.says()),
        (Some(_), n) => format!("{name}, {n} places"),
        (None, _) => name,
    }
}

/// What the agent of one side is told of the other one.
fn told_text(with: &str, folder: &str, files: &[Met], first: bool) -> String {
    let mut text = format!(
        "Another agent works on this repository in the worktree \"{with}\" ({}) and changes the same \
         lines as you:\n",
        visible_name(folder)
    );
    for met in files.iter().take(TOLD) {
        let places = met.places.iter().take(PLACES).map(|(a, b)| {
            let (own, theirs) = if first { (a, b) } else { (b, a) };
            format!("your {}, its {}", own.says(), theirs.says())
        });
        let places = places.collect::<Vec<_>>().join("; ");
        let places = if places.is_empty() { "both have their own version".into() } else { places };
        text += &format!("- {}: {places}\n", visible_name(&met.path));
    }
    if files.len() > TOLD {
        text += &format!("- and {}\n", more_files(files.len() - TOLD));
    }
    text + "The two would conflict in a merge. Go on, but keep your change there small and in line with \
            its: you can read its version in that folder. Change nothing there."
}

struct ClashCard {
    workspace: WeakEntity<Workspace>,
    /// The checkout whose mark was pressed, on the left.
    folder: String,
    focus: FocusHandle,
    scroll: ScrollHandle,
    card: Option<CardHandle>,
}

/// A side of the card: a change, and the file as it stands on it.
fn change(id: String, change: &Change, t: &ChromeTheme) -> Div {
    let line = |at: usize, sign: char, text: &str, colour: Rgba| {
        let text: String = text.replace('\t', "    ").chars().take(CHARS).collect();
        let id = SharedString::from(format!("{id}-{sign}{at}"));
        let sign = div().flex_none().w(px(12.0)).child(SharedString::from(sign.to_string()));
        div()
            .flex()
            .h(px(LINE))
            .text_color(hsla(colour))
            .child(sign)
            .child(cut_text(id, visible_name(&text)).flex_1())
    };
    let side = |sign: char, lines: &[String], colour: Rgba| {
        let shown = lines.iter().take(LINES).enumerate();
        let mut all: Vec<Div> = shown.map(|(at, text)| line(at, sign, text, colour)).collect();
        if lines.len() > LINES {
            let more = more_lines(lines.len() - LINES);
            all.push(div().h(px(LINE)).pl(px(12.0)).text_color(hsla(t.text_faint)).child(more));
        }
        all
    };
    let gone = (change.new.is_empty() && change.old.is_empty()).then(|| line(0, ' ', "", t.text));
    boxed(t)
        .child(caption(change.says(), t))
        .children(side('\u{2212}', &change.old, t.danger))
        .children(side('+', &change.new, t.added))
        .children(gone)
}

fn boxed(t: &ChromeTheme) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .px(px(tokens::SPACE_SM))
        .py(px(6.0))
        .bg(hsla(t.bg))
        .border_1()
        .border_color(hsla(t.border_soft()))
        .rounded(rpx(tokens::CTL_RADIUS))
        .font_family(trunkr_ui::term_font())
        .text_size(px(tokens::UI_FONT_XS))
        .line_height(px(LINE))
}

fn caption(text: String, t: &ChromeTheme) -> Div {
    div().h(px(LINE)).text_color(hsla(t.text_faint)).child(SharedString::from(text))
}

fn pair() -> Div {
    div().flex().gap(px(tokens::SPACE_SM))
}

impl ClashCard {
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(card) = self.card.take() {
            card.close(window, cx);
        }
    }

    fn file(&self, n: usize, met: &Met, first: bool, t: &ChromeTheme) -> Div {
        let id = format!("clash-{n}");
        let path = cut_text(SharedString::from(format!("{id}-path")), visible_name(&met.path));
        let path = div().flex().child(path.text_color(hsla(t.text)));
        let places = met.places.iter().take(PLACES).enumerate().map(|(at, (a, b))| {
            let (own, theirs) = if first { (a, b) } else { (b, a) };
            let own = change(format!("{id}-{at}-a"), own, t);
            pair().child(own).child(change(format!("{id}-{at}-b"), theirs, t))
        });
        let whole = met.places.is_empty().then(|| {
            div().text_color(hsla(t.text_faint)).child("Both have their own version of this file")
        });
        let more = met.places.len().saturating_sub(PLACES);
        let more = (more > 0).then(|| {
            let text =
                if more == 1 { "1 more place".into() } else { format!("{more} more places") };
            div().text_color(hsla(t.text_faint)).child(text)
        });
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .text_size(px(tokens::UI_FONT_SM))
            .child(path)
            .children(whole)
            .children(places)
            .children(more)
    }
}

impl Render for ClashCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let Some(workspace) = self.workspace.upgrade() else { return div().into_any_element() };
        let ws = workspace.read(cx);
        let spot = ws.spot_in(&self.folder);
        let own = ws.row_name(&self.folder).unwrap_or_default();
        let all = spot.map(|spot| ws.clashes_of(spot)).unwrap_or_default();
        let agents = ws.agents_of_clash(&self.folder, cx).len();
        let name = |id: String, name: String| {
            let branch = icon(icons::BRANCH, tokens::ICON).text_color(hsla(t.text_faint));
            let name = cut_text(SharedString::from(id), name).text_color(hsla(t.text));
            let row = div().flex().flex_1().min_w(px(0.0)).items_center().gap(px(6.0));
            row.child(branch.flex_none()).child(name)
        };
        let mut n = 0;
        let mut groups: Vec<AnyElement> = Vec::new();
        for (at, against) in all.iter().enumerate() {
            let theirs = ws.name_at(against.with);
            let head = pair()
                .text_size(px(tokens::UI_FONT_MD))
                .child(name(format!("clash-own-{at}"), own.clone()))
                .child(name(format!("clash-with-{at}"), theirs));
            let files = against.clash.files.iter().take(FILES).map(|met| {
                n += 1;
                self.file(n, met, against.first, &t)
            });
            let files: Vec<Div> = files.collect();
            let more = against.clash.files.len().saturating_sub(FILES);
            let more = (more > 0).then(|| {
                let faint = div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_faint));
                faint.child(SharedString::from(more_files(more)))
            });
            let group = div().flex().flex_col().gap(px(tokens::SPACE_MD)).child(head);
            groups.push(group.children(files).children(more).into_any_element());
        }
        let none = groups.is_empty();
        let list = match none {
            // The agents may have resolved it while the card was open.
            true => div()
                .text_size(px(tokens::UI_FONT_MD))
                .text_color(hsla(t.text_dim))
                .child("They do not clash any more")
                .into_any_element(),
            false => {
                let list = div().flex().flex_col().gap(px(tokens::SPACE_LG)).pr(px(8.0));
                let list = list.children(groups);
                let list = ScrollArea::new("clash-list", &self.scroll).bar_in_margin().child(list);
                // The bar is in the card's own margin: the changes end where its buttons do.
                let list = div().max_h(px(LIST_H)).flex().flex_col().child(list);
                list.mr(px(-8.0)).into_any_element()
            }
        };
        let label = match agents {
            1 => "Tell the agent".to_owned(),
            2 => "Tell both agents".to_owned(),
            n => format!("Tell all {n} agents"),
        };
        let tell = (agents > 0 && !none).then(|| {
            Button::new("clash-tell", label)
                .variant(ButtonVariant::Primary)
                .size(Size::Regular)
                .on_press(cx.listener(|this, _, window, cx| {
                    let folder = this.folder.clone();
                    this.close(window, cx);
                    let _ =
                        this.workspace.update(cx, |ws, cx| ws.tell_of_clash(&folder, window, cx));
                }))
        });
        let close = Button::new("clash-close", "Close")
            .size(Size::Regular)
            .on_press(cx.listener(|this, _, window, cx| this.close(window, cx)));
        let buttons = div().flex().justify_end().gap(px(tokens::SPACE_SM)).mt(px(tokens::SPACE_LG));
        div()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .child(list)
            .child(buttons.child(close).children(tell))
            .into_any_element()
    }
}

impl Workspace {
    pub(super) fn name_at(&self, spot: (usize, usize)) -> String {
        let folder = &self.projects.built[spot.0].checkouts[spot.1].folder;
        self.row_name(folder).unwrap_or_else(|| shown_folder(folder))
    }

    /// The checkouts that change the same lines as the one at `spot`.
    pub(in crate::workspace) fn clashes_of(&self, spot: (usize, usize)) -> Vec<Against<'_>> {
        let project = &self.projects.built[spot.0];
        let folder = &project.checkouts[spot.1].folder;
        let key = listing_key(&project.folder, WINDOWS);
        let all = self.projects.works.clashes(&key).iter();
        let of = all.filter_map(|clash| {
            let Clash { sides: (a, b), .. } = clash;
            let first = same_path(a, folder, WINDOWS);
            if !first && !same_path(b, folder, WINDOWS) {
                return None;
            }
            let other = if first { b } else { a };
            let on = |row: &Checkout| same_path(&row.folder, other, WINDOWS);
            let with = project.checkouts.iter().position(on)?;
            let listed = !self.is_removing(other);
            listed.then_some(Against { with: (spot.0, with), clash, first })
        });
        of.collect()
    }

    /// Whom the checkout at `spot` clashes with, a line each, and in which files.
    pub(in crate::workspace) fn clash_words(&self, spot: (usize, usize)) -> Vec<String> {
        let mut lines = Vec::new();
        for against in self.clashes_of(spot) {
            lines.push(format!("Clashes with \u{201c}{}\u{201d}", self.name_at(against.with)));
            let files = &against.clash.files;
            lines.extend(files.iter().take(NAMED).map(|met| place_line(met, against.first)));
            if files.len() > NAMED {
                lines.push(more_files(files.len() - NAMED));
            }
        }
        lines
    }

    /// Whether somebody looked at what the checkout at `spot` clashes with, as it is now.
    pub(in crate::workspace) fn clash_was_seen(&self, spot: (usize, usize)) -> bool {
        let seen = &self.projects.clash_seen;
        self.clashes_of(spot).iter().all(|against| seen.contains(&seen_as(against.clash)))
    }

    /// The folders of the checkouts in this clash that have an agent.
    fn agents_of_clash(&self, folder: &str, cx: &gpui::App) -> Vec<String> {
        let Some(spot) = self.spot_in(folder) else { return Vec::new() };
        let with = self.clashes_of(spot).into_iter().map(|against| against.with);
        let all = std::iter::once(spot).chain(with);
        let folders = all.map(|(at, row)| self.projects.built[at].checkouts[row].folder.clone());
        folders.filter(|folder| self.agent_for(folder, cx).is_some()).collect()
    }

    /// The card of the clashes of the checkout at `spot`.
    pub(in crate::workspace) fn show_clash(
        &mut self,
        spot: (usize, usize),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = self.projects.built[spot.0].checkouts[spot.1].folder.clone();
        let seen: Vec<String> =
            self.clashes_of(spot).iter().map(|against| seen_as(against.clash)).collect();
        if seen.is_empty() {
            return flash_refused(window, cx, "They do not clash any more");
        }
        self.projects.clash_seen.extend(seen);
        let workspace = cx.weak_entity();
        let card = cx.new(|cx| ClashCard {
            workspace,
            folder,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            card: None,
        });
        let opts = CardOptions {
            title: "Both change the same lines".into(),
            content: card.clone().into(),
            focus: card.read(cx).focus.clone(),
            width: WIDTH,
            form: false,
            can_dismiss: None,
            close_button: true,
        };
        let handle = open_card(window, cx, opts, |_, _| {});
        card.update(cx, |card, _| card.card = handle);
        cx.notify();
    }

    /// Each agent of this clash hears who changes the same lines, and where.
    fn tell_of_clash(&mut self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(spot) = self.spot_in(folder) else { return };
        let own = self.name_at(spot);
        let own_folder = self.projects.built[spot.0].checkouts[spot.1].folder.clone();
        let mut texts: Vec<(String, String)> = Vec::new();
        for against in self.clashes_of(spot) {
            let (at, row) = against.with;
            let theirs = &self.projects.built[at].checkouts[row].folder;
            let files = &against.clash.files;
            let name = self.name_at(against.with);
            texts.push((own_folder.clone(), told_text(&name, theirs, files, against.first)));
            texts.push((theirs.clone(), told_text(&own, &own_folder, files, !against.first)));
        }
        let mut told = HashSet::new();
        let mut stays = Vec::new();
        for (folder, text) in texts {
            let Some(pane) = self.agent_for(&folder, cx) else { continue };
            match self.deliver(pane, &text, Put::Send, window, cx) {
                Ok(_) => drop(told.insert(pane)),
                Err(why) => {
                    stays.push(format!("{}: {why}", self.row_name(&folder).unwrap_or_default()))
                }
            }
        }
        let said = match (told.len(), stays.as_slice()) {
            (_, [why, ..]) => Message::failed("Not every agent was told", why.clone()),
            (1, _) => Message::news("The agent was told", own).brief(),
            (2, _) => Message::news("Both agents were told", own).brief(),
            (n, _) => Message::news(format!("{n} agents were told"), own).brief(),
        };
        self.say(said, cx);
    }
}

/// What tells one clash from another: who, and in which files.
/// What was [`seen_as`] this is known by that once its folders have the names `moves` gives them.
pub(super) fn seen_by_now(seen: &str, moves: &Moves) -> String {
    let lines: Vec<String> = seen.lines().map(|line| moves.now(line)).collect();
    lines.join("\n")
}

fn seen_as(clash: &Clash) -> String {
    let files: Vec<&str> = clash.files.iter().map(|met| met.path.as_str()).collect();
    format!("{}\n{}\n{}", clash.sides.0, clash.sides.1, files.join("\n"))
}
