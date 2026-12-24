//! The library's skills and Claude Code plugins on its page (#637): the ones installed here, with
//! Remove, and the list to install from, with its search, where it is from and Refresh. The rules
//! are `manifold_core::library_items`', the lists and the install `crate::library_items`'.
//!
//! An install is the click on a dialog that shows where the files come from (the repository and
//! the commit), how many there are, and for a plugin what it brings and that it runs code here.

use gpui::{
    AnyElement, App, Context, Div, Entity, FontWeight, SharedString, Window, div, prelude::*, px,
};
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::library_items::{Installed, Item, Kind, github_page};
use manifold_ui::{
    Button, ButtonVariant, Choice, ChoiceKind, DialogOptions, Size, TextField, chrome, confirm,
    hsla, info_tip, mono_font, open_dialog,
};

use super::{Row, active_mark, card, dim, eyebrow, field_label, found_line, tagged};
use crate::library_items::{self as lib, Lists};

/// How many entries of a list are drawn at most (the skills are some 380): a search narrows them.
pub(super) const SHOWN: usize = 40;

/// What a test finds a row or a control of entry `id` by: `lib-entry-skill-anthropics-pdf`.
fn name(what: &str, kind: Kind, id: &str) -> String {
    format!("lib-{what}-{}-{id}", kind.word())
}

/// A line under a list: that it is cut, or that nothing matches.
fn faint(tag: String, text: String, t: &ChromeTheme) -> Div {
    div()
        .debug_selector(move || tag.clone())
        .mt(px(14.0))
        .mx(px(2.0))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_faint))
        .child(text)
}

/// Where an entry is from, under its line: its repository, a link to the folder at the commit
/// the list names, which is what an install puts in place.
pub(super) fn from_of(item: &Item) -> (String, Option<String>) {
    (item.repo.clone(), github_page(&item.repo, &item.sha, &item.path))
}

/// "3 files, 12 KB".
pub(super) fn size_of(item: &Item) -> String {
    let files = match item.files {
        1 => "1 file".to_owned(),
        n => format!("{n} files"),
    };
    match item.bytes.div_ceil(1024).max(1) {
        kb if kb >= 1024 => format!("{files}, {:.1} MB", item.bytes as f64 / (1024.0 * 1024.0)),
        kb => format!("{files}, {kb} KB"),
    }
}

/// An installed skill or plugin: what it is (the list's words, while the list has it), where it
/// is from with a link to the commit that was installed, and Remove.
fn installed_row(item: &Installed, listed: Option<&Item>, t: &ChromeTheme) -> AnyElement {
    let (kind, id, title) = (item.kind, item.id.clone(), item.name.clone());
    let remove = Button::new(SharedString::from(name("remove", kind, &id)), "Remove")
        .variant(ButtonVariant::Text)
        .on_press(move |_, window, cx| ask_remove(kind, id.clone(), title.clone(), window, cx));
    let remove = tagged(name("remove", kind, &item.id), remove);
    let path = listed.map_or("", |l| l.path.as_str());
    let row = Row {
        selector: name("installed", kind, &item.id),
        name: item.name.clone(),
        dot: Some(t.accent),
        line: listed.map(|l| l.description.clone()).unwrap_or_default(),
        from: Some((item.source(), github_page(&item.repo, &item.sha, path))),
        ..Row::default()
    };
    row.draw(remove, t)
}

fn ask_remove(kind: Kind, id: String, title: String, window: &mut Window, cx: &mut App) {
    let title = format!("Remove {title}?");
    let body = "Claude Code started from now on no longer has it. Its files are deleted.";
    confirm(window, cx, title, body, "Remove", "Cancel", move |remove, _, cx| {
        if remove {
            lib::remove(cx, kind, &id);
        }
    });
}

/// An entry of the list: what it is and where it is from, and Install, or how its install goes.
fn item_row(
    item: &Item,
    installed: bool,
    install: Option<&Option<String>>,
    t: &ChromeTheme,
) -> AnyElement {
    let (kind, id) = (item.kind, item.id.as_str());
    let about = format!("From {} \u{b7} {}", item.source(), size_of(item));
    let tip = info_tip(SharedString::from(name("tip", kind, id)), about);
    let action = match install {
        Some(None) => dim("Installing\u{2026}", t).into_any_element(),
        _ if installed => active_mark(t),
        _ => {
            let (asked, tag) = (item.clone(), name("install", kind, id));
            let button = Button::new(SharedString::from(tag.clone()), "Install\u{2026}")
                .size(Size::Compact)
                .on_press(move |_, window, cx| ask_install(asked.clone(), window, cx));
            tagged(tag, button).into_any_element()
        }
    };
    // Why its last install failed: the website, a file, the disk.
    let note = install.cloned().flatten().map(|why| (why, t.warning));
    let ctrl = div().flex().items_center().gap(px(8.0)).child(tip).child(action);
    let row = Row {
        selector: name("entry", kind, id),
        name: item.name.clone(),
        line: item.description.clone(),
        from: Some(from_of(item)),
        note,
        ..Row::default()
    };
    row.draw(ctrl, t)
}

/// The entries of one caption of the list.
fn group(caption: &str, rows: Vec<AnyElement>, t: &ChromeTheme) -> Div {
    let caption = div()
        .mt(px(14.0))
        .mb(px(6.0))
        .mx(px(2.0))
        .text_size(px(tokens::UI_FONT_XS))
        .font_weight(FontWeight::MEDIUM)
        .text_color(hsla(t.text_dim))
        .child(capitalized(caption));
    div().child(caption).child(card(rows, t))
}

/// A list's category as a caption: the marketplace writes its own in lowercase ("security").
fn capitalized(caption: &str) -> String {
    let mut chars = caption.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// What the skills' list is, in its ⓘ.
const SKILL_LIST: &str = "Skills from their publishers' repositories on GitHub, each at the \
                          commit the list names. The list ships with Manifold, and every file is \
                          checked against it.";

/// What the plugins' list is, in its ⓘ.
const PLUGIN_LIST: &str = "The plugins of the official Claude Code marketplace, each at the \
                           commit the list names. The list ships with Manifold, and every file is \
                           checked against it.";

/// The part of `kind`: what agents get, then the list to add from under its search.
pub(super) fn part(kind: Kind, search: &Entity<TextField>, t: &ChromeTheme, cx: &App) -> Div {
    let Some(lists) = cx.try_global::<Lists>() else { return div() };
    let (plural, installed) = (kind.plural(), lib::installed(cx, kind));
    let listed = |id: &str| lists.of(kind).items.iter().find(|i| i.id == id);
    let mut mine: Vec<AnyElement> =
        installed.iter().map(|i| installed_row(i, listed(&i.id), t)).collect();
    if mine.is_empty() {
        let tag = format!("lib-{plural}-none-installed");
        let row = div().debug_selector(move || tag.clone()).px(px(14.0)).py(px(12.0));
        mine.push(row.child(dim(format!("No {plural} installed"), t)).into_any_element());
    }
    let refresh = manifold_core::mcp_library::FETCH_LISTS.then(|| {
        Button::new(SharedString::from(format!("lib-{plural}-refresh")), "Refresh")
            .size(Size::Compact)
            .variant(ButtonVariant::Ghost)
            .disabled(lists.looking)
            .on_press(|_, _, cx| lib::refresh(cx))
    });
    let refresh = div().children(refresh);
    // The list under its captions, in its order, without what the search hides.
    let query = search.read(cx).text(cx).to_string();
    let matching: Vec<&Item> = lists.of(kind).items.iter().filter(|i| i.matches(&query)).collect();
    let found = match query.trim() {
        "" => format!("{} {plural}", lists.of(kind).items.len()),
        _ => format!("{} found", matching.len()),
    };
    let about = match kind {
        Kind::Skill => SKILL_LIST,
        Kind::Plugin => PLUGIN_LIST,
        // The gallery's themes have a part of their own (`mcp::gallery`).
        Kind::Theme | Kind::Package => "",
    };
    let tip = (SharedString::from(format!("lib-{plural}-list-tip")), about);
    let list = found_line(format!("lib-{plural}-list"), found, lists.line(kind), tip, refresh, t);
    let mut groups: Vec<(&str, Vec<AnyElement>)> = Vec::new();
    for item in matching.iter().take(SHOWN) {
        let has = installed.iter().any(|i| i.id == item.id);
        let row = item_row(item, has, lists.install_of(kind, &item.id), t);
        match groups.iter_mut().find(|(caption, _)| *caption == item.category) {
            Some((_, rows)) => rows.push(row),
            None => groups.push((&item.category, vec![row])),
        }
    }
    let groups = groups.into_iter().map(|(caption, rows)| group(caption, rows, t));
    let nothing = format!("No {} matches", kind.word());
    let none = matching.is_empty().then(|| faint(format!("lib-{plural}-none"), nothing, t));
    let cut = format!("{SHOWN} of {} shown \u{b7} search for more", matching.len());
    let more = (matching.len() > SHOWN).then(|| faint(format!("lib-{plural}-more"), cut, t));
    div()
        .child(eyebrow(&format!("Active \u{b7} {}", installed.len()), false, t))
        .child(card(mine, t))
        .child(eyebrow("Add", false, t))
        .child(search.clone())
        .child(list)
        .children(groups)
        .children(none)
        .children(more)
}

/// What an install shows before the user agrees: where the files come from, how many, and for a
/// plugin what it brings and that it runs code on this computer.
struct InstallItem {
    item: Item,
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
            .border_1()
            .border_color(hsla(t.border))
            .rounded(manifold_ui::rpx(tokens::RADIUS_SM))
            .font_family(mono_font())
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text))
            .child(div().child(format!("github.com/{folder}")))
            .child(div().child(format!("commit {}", item.sha)));
        let checked = format!("{}, each checked before it is put in place.", size_of(item));
        let files = dim(checked, &t).debug_selector(|| "lib-files".into());
        let plugin = item.kind == Kind::Plugin;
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
        let said = match plugin {
            true => "Every Claude Code started in Manifold from now on loads it.",
            false => "Every Claude Code started in Manifold from now on has it.",
        };
        let note = div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint));
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .mb(px(12.0))
            .child(dim(item.description.clone(), &t))
            .child(div().child(field_label("From GitHub, at this commit", &t)).child(source))
            .child(files)
            .children(brings)
            .child(runs)
            .child(note.child(said))
    }
}

/// The dialog that installs `item`: nothing is fetched before its Install.
pub(in crate::workspace::settings) fn ask_install(item: Item, window: &mut Window, cx: &mut App) {
    let title = format!("Install {}", item.name);
    let job = item.clone();
    let content = cx.new(|_| InstallItem { item });
    let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
    let install = Choice::new("Install", ChoiceKind::Primary, true);
    let mut opts = DialogOptions::new(title, vec![cancel, install]);
    opts.content = Some(content.into());
    opts.close_button = true;
    opts.focus = 1;
    opts.width = 440.0;
    open_dialog(window, cx, opts, move |install, _, cx| {
        if install {
            lib::install(cx, &job);
        }
    });
}

/// The install dialog of the list's entry `id` of `kind`, for a script; nothing for an id it
/// lacks.
pub(in crate::workspace::settings) fn ask_install_by_id(
    kind: Kind,
    id: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let lists = cx.try_global::<Lists>();
    let item = lists.and_then(|l| l.of(kind).items.iter().find(|i| i.id == id)).cloned();
    if let Some(item) = item {
        ask_install(item, window, cx);
    }
}
