//! The Library's dialogs for a skill or a Claude Code plugin. The rules are
//! `trunkr_core::library_items`', the lists and the install `crate::library_items`'.
//!
//! An install is the click on a dialog that shows where the files come from, how many there are,
//! what a plugin brings and what it may do, and that it runs code here; the commit, the exact list
//! of what it allows and all of its own description are under Details. An update is the same click
//! on what was installed beside what would be, each at its commit.

use std::rc::Rc;

use gpui::{AnyElement, App, Context, Div, Entity, FontWeight, Window, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::library_items::{Installed, Item, Kind, github_page, plainly};
use trunkr_core::library_scope::Scope;
use trunkr_ui::{
    Button, ButtonVariant, Choice, ChoiceKind, DialogOptions, Tip, chrome, confirm, hsla,
    open_dialog,
};

use super::scope::{Place, ScopePick};
use super::{code_box, dim, faint, field_label, page_link, tagged};
use crate::library_items as lib;

/// "3 files, 12 KB".
pub(in crate::workspace) fn size_of(item: &Item) -> String {
    let files = match item.files {
        1 => "1 file".to_owned(),
        n => format!("{n} files"),
    };
    match item.bytes.div_ceil(1024).max(1) {
        kb if kb >= 1024 => format!("{files}, {:.1} MB", item.bytes as f64 / (1024.0 * 1024.0)),
        kb => format!("{files}, {kb} KB"),
    }
}

pub(super) fn ask_remove(kind: Kind, id: String, title: String, window: &mut Window, cx: &mut App) {
    let title = format!("Remove {title}?");
    let copied = super::installed_of(kind, &id, cx).is_some_and(|item| item.shared.is_some());
    let body = match copied {
        true => {
            "Agents started from now on no longer have it. Its files are deleted, the copy in ~/.agents/skills too."
        }
        false => "Claude Code started from now on no longer has it. Its files are deleted.",
    };
    confirm(window, cx, title, body, "Remove", "Cancel", move |remove, _, cx| {
        if remove {
            lib::remove(cx, kind, &id);
        }
    });
}

/// What an install shows before the user agrees: where the files come from, how many, what it
/// brings and may do, and that it runs code on this computer.
struct InstallItem {
    item: Item,
    /// Who gets it.
    scope: Entity<ScopePick>,
    /// "Details" was opened.
    open: bool,
}

impl InstallItem {
    /// The whole commit, against which each file is checked, and in their own words what the entry
    /// says of itself and what it allows.
    fn details(&self, t: &ChromeTheme) -> Div {
        let item = &self.item;
        let named = |label: &'static str, what: Div| div().child(field_label(label, t)).child(what);
        let exact = item.brings().into_iter().filter(|line| plainly(line) != *line);
        let exact: Vec<Div> = exact.map(|line| div().child(line)).collect();
        div()
            .debug_selector(|| "lib-details".into())
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(named("Commit", code_box(t).child(item.sha.clone())))
            .children((!exact.is_empty()).then(|| named("Exactly", code_box(t).children(exact))))
            .children(
                (item.about() != item.description)
                    .then(|| named("In its own words", dim(item.description.clone(), t))),
            )
    }
}

impl Render for InstallItem {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let item = &self.item;
        let folder = match item.path.as_str() {
            "" => item.repo.clone(),
            path => format!("{}/{path}", item.repo),
        };
        let source = code_box(&t)
            .debug_selector(|| "lib-source".into())
            .child(format!("github.com/{folder}"));
        let page = github_page(&item.repo, &item.sha, &item.path);
        let open = page.map(|page| {
            let link = page_link("lib-source-open".into(), "Open on GitHub".into(), Some(page), &t);
            let line = div().flex().pt(px(6.0)).text_size(px(tokens::UI_FONT_SM));
            line.text_color(hsla(t.text_dim)).child(link)
        });
        let checked = format!("{}, each checked before it is put in place.", size_of(item));
        let files = dim(checked, &t).debug_selector(|| "lib-files".into());
        let brings = item.brings().into_iter().enumerate();
        let brings = brings.map(|(at, line)| bullet(None, said(at, line, false), &t)).collect();
        let more = Button::new("lib-details-open", "Details").variant(ButtonVariant::Text);
        let more =
            more.fold(self.open).on_press(cx.listener(|form, _: &trunkr_ui::Pressed, _, cx| {
                form.open = !form.open;
                cx.notify();
            }));
        // The button stays where it is: gone, the keyboard would go with it.
        let more = div().flex().ml(px(-8.0)).child(tagged("lib-details-open", more));
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .mb(px(12.0))
            .child(dim(item.about(), &t))
            .child(div().child(field_label("From GitHub", &t)).child(source).children(open))
            .child(files)
            .children(brought("Brings", brings, &t))
            .child(self.scope.clone())
            .child(runs_code(&t))
            .child(more)
            .children(self.open.then(|| self.details(&t)))
    }
}

/// What the files of an entry run here. A skill's too: Claude runs its scripts, and the tools it
/// allows without asking.
fn runs_code(t: &ChromeTheme) -> Div {
    div()
        .debug_selector(|| "lib-runs-code".into())
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.warning))
        .child(concat!("It runs code on ", trunkr_core::here!(), ", with your rights."))
}

/// `line` of what an entry brings in everyday words, the line itself on hover where that is another;
/// `exact`: the line itself.
pub(super) fn said(at: usize, line: String, exact: bool) -> AnyElement {
    let plain = plainly(&line);
    if exact || plain == line {
        return div().child(line).into_any_element();
    }
    Tip::new(("lib-brings-exact", at), line, div().child(plain)).into_any_element()
}

/// One thing an entry brings; `mark`: what is up with it in an update.
fn bullet(mark: Option<&'static str>, line: AnyElement, t: &ChromeTheme) -> Div {
    let mark = mark.map(|mark| {
        div().flex_none().font_weight(FontWeight::SEMIBOLD).text_color(hsla(t.warning)).child(mark)
    });
    div()
        .flex()
        .gap(px(8.0))
        .child(div().flex_none().text_color(hsla(t.text_dim)).child("\u{2022}"))
        .children(mark)
        .child(div().min_w(px(0.0)).child(line))
}

fn brought(caption: &'static str, lines: Vec<Div>, t: &ChromeTheme) -> Option<Div> {
    let list = div()
        .debug_selector(|| "lib-brings".into())
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text))
        .child(field_label(caption, t));
    (!lines.is_empty()).then(|| list.children(lines))
}

/// What an update shows before the user agrees: the commit that is installed and the new one, each
/// with its page, and what the new one brings besides, or no longer.
struct UpdateItem {
    had: Installed,
    item: Item,
}

impl Render for UpdateItem {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let (had, item) = (&self.had, &self.item);
        // The folder may have moved since: the old one's repository, at its commit.
        let old = page_link(
            "lib-update-old".into(),
            had.source(),
            github_page(&had.repo, &had.sha, ""),
            &t,
        );
        let new = page_link(
            "lib-update-new".into(),
            item.source(),
            github_page(&item.repo, &item.sha, &item.path),
            &t,
        );
        let side = |name: &'static str, link: AnyElement| {
            let name = div().flex_none().w(px(36.0)).text_color(hsla(t.text_faint)).child(name);
            div().flex().child(name).child(div().flex().min_w(px(0.0)).child(link))
        };
        let sides = div()
            .debug_selector(|| "lib-source".into())
            .flex()
            .flex_col()
            .gap(px(4.0))
            .px(px(10.0))
            .py(px(8.0))
            .bg(hsla(t.bg))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text))
            .child(side("Now", old))
            .child(side("New", new));
        let files = dim(format!("{}, each checked before it is put in place.", size_of(item)), &t);
        let changed = had.changed(item);
        // What it allows now and what it allowed may read the same in everyday words: then both
        // are said exactly.
        let news = changed.brings.iter().filter(|(_, new)| *new).map(|(line, _)| plainly(line));
        let news: Vec<String> = news.collect();
        let same: Vec<String> =
            changed.gone.iter().map(|l| plainly(l)).filter(|l| news.contains(l)).collect();
        let exact = |line: &str| same.contains(&plainly(line));
        let mut lines: Vec<Div> = Vec::new();
        for (line, new) in changed.brings {
            let said = said(lines.len(), line.clone(), new && exact(&line));
            lines.push(bullet(new.then_some("New"), said, &t));
        }
        for line in changed.gone {
            let said = said(lines.len(), line.clone(), exact(&line));
            lines.push(bullet(Some("No longer"), said, &t));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .mb(px(12.0))
            .child(div().child(field_label("From GitHub, at these commits", &t)).child(sides))
            .child(files.debug_selector(|| "lib-files".into()))
            .children(brought("Brings", lines, &t))
            .child(runs_code(&t))
            .child(faint("Who gets it stays as it is.", &t).text_size(px(tokens::UI_FONT_XS)))
    }
}

/// "Update hookify?": nothing is fetched before its Update, and what is installed stays until all
/// of the new one is here and checked.
pub(super) fn ask_update(item: Item, had: Installed, window: &mut Window, cx: &mut App) {
    let title = format!("Update {}?", had.name);
    let (job, scope) = (item.clone(), had.scope.clone());
    let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
    let update = Choice::new("Update", ChoiceKind::Primary, true);
    let mut opts = DialogOptions::new(title, vec![cancel, update]);
    opts.content = Some(cx.new(|_| UpdateItem { had, item }).into());
    opts.close_button = true;
    opts.focus = 1;
    opts.width = 480.0;
    open_dialog(window, cx, opts, move |update, _, cx| {
        if update {
            lib::install(cx, &job, scope.clone());
        }
    });
}

/// The dialog that installs `item`, for who `scope` says until the user changes it: nothing is
/// fetched before its Install.
pub(super) fn ask_install(
    item: Item,
    scope: Scope,
    places: Vec<Place>,
    window: &mut Window,
    cx: &mut App,
) {
    let title = format!("Install {}", item.name);
    let job = item.clone();
    let scope = ScopePick::new(scope, Some(item.kind), places, cx);
    let form = cx.new(|_| InstallItem { item, scope: scope.clone(), open: false });
    let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
    let mut install = Choice::new("Install", ChoiceKind::Primary, true);
    let pick = scope.clone();
    install.validate = Some(Rc::new(move |_: &mut Window, cx: &mut App| {
        pick.update(cx, |pick, cx| pick.chosen(cx)).is_some()
    }));
    let mut opts = DialogOptions::new(title, vec![cancel, install]);
    opts.content = Some(form.into());
    opts.close_button = true;
    // It is read before it is installed: a second Enter closes it.
    opts.focus = 0;
    opts.width = 480.0;
    open_dialog(window, cx, opts, move |install, _, cx| {
        if install {
            let scope = scope.read(cx).scope.clone();
            lib::install(cx, &job, scope);
        }
    });
}
