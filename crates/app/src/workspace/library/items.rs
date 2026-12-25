//! The Library's dialogs for a skill or a Claude Code plugin. The rules are
//! `trunkr_core::library_items`', the lists and the install `crate::library_items`'.
//!
//! An install is the click on a dialog that shows where the files come from (the repository and
//! the commit), how many there are, what a plugin brings, and that it runs code here.

use std::rc::Rc;

use gpui::{App, Context, Entity, SharedString, Window, div, prelude::*, px};
use trunkr_core::chrome::tokens;
use trunkr_core::library_items::{Item, Kind};
use trunkr_core::library_scope::Scope;
use trunkr_ui::{Choice, ChoiceKind, DialogOptions, chrome, confirm, hsla, mono_font, open_dialog};

use super::scope::{Place, ScopePick};
use super::{dim, error_line, field_label};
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
    let body = "Claude Code started from now on no longer has it. Its files are deleted.";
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
        let brings = item.brings();
        let brings = (!brings.is_empty()).then(|| {
            let lines = brings.into_iter().map(|line| {
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(div().flex_none().text_color(hsla(t.text_dim)).child("\u{2022}"))
                    .child(div().min_w(px(0.0)).child(line))
            });
            div()
                .debug_selector(|| "lib-brings".into())
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text))
                .child(field_label("Brings", &t))
                .children(lines)
        });
        // A skill too: Claude runs its scripts, and the tools it allows without asking.
        let runs = div()
            .debug_selector(|| "lib-runs-code".into())
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.warning))
            .child("It runs code on this computer, with your rights.");
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .mb(px(12.0))
            .child(dim(item.description.clone(), &t))
            .child(div().child(field_label("From GitHub, at this commit", &t)).child(source))
            .child(files)
            .children(brings)
            .child(self.scope.clone())
            .child(runs)
            .children(error_line(self.error.clone(), &t))
    }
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
    let scope = ScopePick::new(scope, Some(item.kind), places, false, cx);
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
