//! The Library's dialogs for a skill or a Claude Code plugin. The rules are
//! `trunkr_core::library_items`', the lists and the install `crate::library_items`'.
//!
//! An install is the click on a dialog that shows where the files come from (the repository and
//! the commit), how many there are, what a plugin brings, and that it runs code here. An update is
//! the same click on what was installed beside what would be, each at its commit.

use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, Div, Entity, FontWeight, SharedString, Window, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::library_items::{Installed, Item, Kind, github_page};
use trunkr_core::library_scope::Scope;
use trunkr_ui::{Choice, ChoiceKind, DialogOptions, chrome, confirm, hsla, mono_font, open_dialog};

use super::scope::{Place, ScopePick};
use super::{dim, error_line, faint, field_label, page_link};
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

/// What an install shows before the user agrees: where the files come from, how many, and for a
/// plugin what it brings and that it runs code on this computer.
struct InstallItem {
    item: Item,
    /// Who gets it.
    scope: Entity<ScopePick>,
    error: Option<SharedString>,
}

impl Render for InstallItem {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let item = &self.item;
        let folder = match item.path.as_str() {
            "" => item.repo.clone(),
            path => format!("{}/{path}", item.repo),
        };
        // The repository and its folder, and the whole commit: what each file is checked against.
        let source = div()
            .debug_selector(|| "lib-source".into())
            .px(px(10.0))
            .py(px(8.0))
            .bg(hsla(t.bg))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .font_family(mono_font())
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text))
            .child(div().child(format!("github.com/{folder}")))
            .child(div().child(format!("commit {}", item.sha)));
        let checked = format!("{}, each checked before it is put in place.", size_of(item));
        let files = dim(checked, &t).debug_selector(|| "lib-files".into());
        let brings = item.brings().into_iter().map(|line| bullet(None, line, &t)).collect();
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .mb(px(12.0))
            .child(dim(item.description.clone(), &t))
            .child(div().child(field_label("From GitHub, at this commit", &t)).child(source))
            .child(files)
            .children(brought("Brings", brings, &t))
            .child(self.scope.clone())
            .child(runs_code(&t))
            .children(error_line(self.error.clone(), &t))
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

/// One thing an entry brings; `mark`: what is up with it in an update.
fn bullet(mark: Option<&'static str>, line: String, t: &ChromeTheme) -> Div {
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
        let mut lines: Vec<Div> = Vec::new();
        for (line, new) in changed.brings {
            lines.push(bullet(new.then_some("New"), line, &t));
        }
        for line in changed.gone {
            lines.push(bullet(Some("No longer"), line, &t));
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
    let form = cx.new(|_| InstallItem { item, scope, error: None });
    let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
    let mut install = Choice::new("Install", ChoiceKind::Primary, true);
    let check = form.clone();
    install.validate = Some(Rc::new(move |_: &mut Window, cx: &mut App| {
        let why = check.read(cx).scope.read(cx).problem(cx);
        check.update(cx, |form, cx| {
            form.error = why.map(SharedString::from);
            cx.notify();
        });
        why.is_none()
    }));
    let mut opts = DialogOptions::new(title, vec![cancel, install]);
    opts.content = Some(form.clone().into());
    opts.close_button = true;
    opts.focus = 1;
    opts.width = 480.0;
    open_dialog(window, cx, opts, move |install, _, cx| {
        if install {
            let scope = form.read(cx).scope.read(cx).scope.clone();
            lib::install(cx, &job, scope);
        }
    });
}
