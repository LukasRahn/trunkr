//! The gallery's themes on the library's page (#942, flag `GALLERY`): the ones installed here,
//! then the gallery's list, each with a picture drawn from its colours, under a search, where
//! the list is from and Refresh. Try shows a theme in this window and saves nothing; Back,
//! another part or page, or Settings closing ends it. The list, the install and the Try are
//! `crate::theme_gallery`'s.

use gpui::{
    AnyElement, App, Context, Div, Entity, SharedString, WeakEntity, Window, div, prelude::*, px,
};
use manifold_core::chrome::{ChromeTheme, Rgba, tokens};
use manifold_core::gallery::{Entry, InstalledPackage, InstalledTheme, Preview};
use manifold_core::library_items::Kind;
use manifold_core::library_items::github_page;
use manifold_ui::{
    Button, ButtonVariant, Choice, ChoiceKind, DialogOptions, Size, TextField, chrome, confirm,
    hsla, mono_font, open_dialog, toast, toast_refused,
};

use super::items::{SHOWN, size_of};
use super::{Row, card, dim, eyebrow, field_label, found_line, tagged};
use crate::theme_gallery::{self as gallery, Shelf};
use crate::workspace::Workspace;

/// What a test finds a row or a control of entry `id` by: `lib-entry-theme-nord-night`.
fn name(what: &str, id: &str) -> String {
    format!("lib-{what}-theme-{id}")
}

/// A theme's picture, drawn from the list's colours (nothing is fetched for it): a window with
/// its title bar and sidebar, the agents' three states there, a card with two lines of text and
/// a button, and a terminal with a line and four of its colours. `width` wide, 5:8.
pub(super) fn picture(p: &Preview, width: f32) -> Div {
    let u = width / 96.0;
    let [bg, ground, elev, border, text, faint, accent] = p.chrome;
    let [back, fore, red, green, yellow, blue] = p.terminal;
    let block = move |x: f32, y: f32, w: f32, h: f32, colour: Rgba| {
        let at = div().absolute().left(px(x * u)).top(px(y * u));
        at.w(px(w * u)).h(px(h * u)).bg(hsla(colour))
    };
    let dot = move |x: f32, y: f32, colour: Rgba| block(x, y, 4.0, 4.0, colour).rounded_full();
    let bar = move |x: f32, y: f32, w: f32, h: f32, colour: Rgba| {
        block(x, y, w, h, colour).rounded(manifold_ui::rpx(u))
    };
    let states = p.states.into_iter().enumerate().flat_map(|(i, colour)| {
        let y = 13.0 + i as f32 * 7.0;
        [dot(5.0, y, colour), bar(11.0, y + 1.0, 6.0, 2.0, faint)]
    });
    let ansi = [red, green, yellow, blue].into_iter().enumerate();
    let ansi = ansi.map(|(i, colour)| dot(29.0 + i as f32 * 6.0, 45.0, colour));
    let card = block(25.0, 12.0, 66.0, 18.0, elev).rounded(manifold_ui::rpx(2.0 * u));
    div()
        .relative()
        .flex_none()
        .w(px(96.0 * u))
        .h(px(60.0 * u))
        .overflow_hidden()
        .rounded(manifold_ui::rpx(tokens::RADIUS_SM))
        .border_1()
        .border_color(hsla(border))
        .bg(hsla(ground))
        .child(block(0.0, 0.0, 96.0, 7.0, bg))
        .child(block(0.0, 7.0, 20.0, 53.0, bg))
        .children(states)
        .child(card.border_1().border_color(hsla(border)))
        .child(bar(29.0, 16.0, 30.0, 3.0, text))
        .child(bar(29.0, 22.0, 22.0, 2.0, faint))
        .child(block(72.0, 17.0, 14.0, 6.0, accent).rounded(manifold_ui::rpx(1.5 * u)))
        .child(block(25.0, 34.0, 66.0, 22.0, back).rounded(manifold_ui::rpx(2.0 * u)))
        .child(bar(29.0, 38.0, 34.0, 2.0, fore))
        .children(ansi)
}

/// An entry's picture: its colours when the list has them, else a plain frame naming what it
/// holds (a package without a theme).
pub(super) fn lead_of(entry: &Entry, width: f32, t: &ChromeTheme) -> Div {
    if let Some(preview) = &entry.preview {
        return picture(preview, width);
    }
    let what = entry.item.contains.as_ref().map(|c| c.line()).unwrap_or_default();
    let tag = name("holds", &entry.item.id);
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(width))
        .h(px(width * 0.625))
        .overflow_hidden()
        .rounded(manifold_ui::rpx(tokens::RADIUS_SM))
        .border_1()
        .border_color(hsla(t.border))
        .bg(hsla(t.bg_elev))
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text_dim))
        .px(px(6.0))
        .child(
            div()
                .min_w(px(0.0))
                .debug_selector({
                    let tag = tag.clone();
                    move || tag.clone()
                })
                .child(manifold_ui::cut_text(SharedString::from(tag), what)),
        )
}

/// Who made it and when it last changed, a link to its folder at the list's commit.
pub(super) fn from_of(entry: &Entry) -> (String, Option<String>) {
    let item = &entry.item;
    let by = item.author.as_deref().unwrap_or(&item.repo);
    let page = github_page(&item.repo, &item.sha, &item.path);
    (format!("by {by} \u{b7} {}", entry.changed), page)
}

fn button(what: &str, id: &str, label: &'static str) -> (String, Button) {
    let tag = name(what, id);
    (tag.clone(), Button::new(SharedString::from(tag), label).size(Size::Compact))
}

/// Where a row's Try stands.
#[derive(Clone, Copy, PartialEq)]
enum Tried {
    No,
    /// Clicked, its theme still fetching.
    Fetching,
    /// On screen now.
    Shown,
}

/// An entry of the list: its picture, what it is and who made it, and Try (Back while it is
/// tried) and Install, or how its install goes.
fn entry_row(
    entry: &Entry,
    installed: bool,
    state: Option<&Option<String>>,
    tried: Tried,
    recipe: bool,
    workspace: &WeakEntity<Workspace>,
    t: &ChromeTheme,
) -> AnyElement {
    let id = entry.item.id.as_str();
    // Its files came but do not read here: the Customise agent builds it from its recipe.
    let build = recipe.then(|| {
        let (wanted, ws) = (id.to_owned(), workspace.clone());
        let (tag, build) = button("recipe", id, "Build from recipe");
        let build = build.variant(ButtonVariant::Ghost);
        tagged(
            tag,
            build.on_press(move |_, window, cx| build_from_recipe(&wanted, &ws, window, cx)),
        )
    });
    let action = match state {
        Some(None) => dim("Installing\u{2026}", t).into_any_element(),
        _ if installed => {
            let mark = div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.accent));
            mark.child("\u{2713} Installed").into_any_element()
        }
        _ => {
            let ws = workspace.clone();
            let (try_tag, try_it) = match tried {
                Tried::Fetching => {
                    (name("trying", id), dim("Trying\u{2026}", t).into_any_element())
                }
                Tried::Shown => {
                    let (tag, back) = button("try-back", id, "Back");
                    let back = back.variant(ButtonVariant::Ghost).on_press(move |_, _, cx| {
                        let _ = ws.update(cx, |ws, cx| ws.end_trial(cx));
                    });
                    (tag, back.into_any_element())
                }
                Tried::No => {
                    let wanted = entry.clone();
                    let (tag, try_it) = button("try", id, "Try");
                    let try_it = try_it
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |_, _, cx| try_entry(&wanted, ws.clone(), cx));
                    (tag, try_it.into_any_element())
                }
            };
            let (asked, ws) = (entry.clone(), workspace.clone());
            let (tag, install) = button("install", id, "Install\u{2026}");
            let install =
                install.on_press(move |_, window, cx| ask_install(&asked, &ws, window, cx));
            let both = div().flex().items_center().gap(px(8.0));
            // A package's theme is tried once it is installed: its layout and mods come with it.
            let try_it = (entry.item.kind == Kind::Theme).then(|| tagged(try_tag, try_it));
            both.children(build).children(try_it).child(tagged(tag, install)).into_any_element()
        }
    };
    // Why its last install or Try failed: the website, the file, the disk.
    let note = state.cloned().flatten().map(|why| (why, t.warning));
    let tag = name("entry-picture", id);
    let picture = lead_of(entry, 96.0, t).debug_selector(move || tag.clone());
    let row = Row {
        selector: name("entry", id),
        name: entry.item.name.clone(),
        line: entry.item.description.clone(),
        from: Some(from_of(entry)),
        note,
        lead: Some(picture.into_any_element()),
        ..Row::default()
    };
    row.draw(action, t)
}

/// An installed theme: Update when the list has a newer one, "In use" or Use, and Remove.
fn installed_row(
    theme: &InstalledTheme,
    listed: Option<&Entry>,
    in_use: bool,
    state: Option<&Option<String>>,
    workspace: &WeakEntity<Workspace>,
    t: &ChromeTheme,
) -> AnyElement {
    let id = theme.id.as_str();
    let newer = listed.filter(|e| e.item.sha != theme.sha).map(|entry| {
        if state == Some(&None) {
            return tagged(name("updating", id), dim("Updating\u{2026}", t));
        }
        let (asked, ws) = (entry.clone(), workspace.clone());
        let (tag, update) = button("update", id, "Update\u{2026}");
        tagged(tag, update.on_press(move |_, window, cx| ask_install(&asked, &ws, window, cx)))
    });
    let using = match in_use {
        true => {
            let mark = div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.accent));
            let mark = mark.debug_selector({
                let tag = name("in-use", id);
                move || tag.clone()
            });
            mark.child("\u{2713} In use").into_any_element()
        }
        false => {
            let (file, ws) = (theme.file.clone(), workspace.clone());
            let (tag, use_it) = button("use", id, "Use");
            let use_it = use_it.variant(ButtonVariant::Ghost);
            let use_it = use_it.on_press(move |_, window, cx| use_file(&file, &ws, window, cx));
            tagged(tag, use_it).into_any_element()
        }
    };
    // Not while an update runs: it would write the file back once fetched.
    let remove = (state != Some(&None)).then(|| {
        let (gone, title) = (theme.id.clone(), theme.name.clone());
        let (tag, remove) = button("remove", id, "Remove");
        let remove = remove
            .variant(ButtonVariant::Text)
            .on_press(move |_, window, cx| ask_remove(gone.clone(), title.clone(), window, cx));
        tagged(tag, remove)
    });
    let ctrl = div().flex().items_center().gap(px(8.0)).children(newer).child(using);
    let row = Row {
        selector: name("installed", id),
        name: theme.name.clone(),
        dot: Some(t.accent),
        line: listed.map(|e| e.item.description.clone()).unwrap_or_default(),
        from: listed.map(from_of),
        // Why its last update failed, here where it was clicked.
        note: state.cloned().flatten().map(|why| (why, t.warning)),
        lead: listed.map(|e| lead_of(e, 96.0, t).into_any_element()),
        ..Row::default()
    };
    row.draw(ctrl.children(remove), t)
}

/// Shows the installed theme file `file` and puts it in use, as Settings' theme list does.
fn use_file(file: &str, workspace: &WeakEntity<Workspace>, window: &mut Window, cx: &mut App) {
    let files = cx.try_global::<crate::theme_files::ThemeFiles>();
    let Some(palette) = files.and_then(|f| Some(f.look.good.get(file)?.palette)) else {
        toast_refused(window, cx, format!("{file}.json has problems: see PROBLEMS.txt"));
        return;
    };
    crate::theme_files::set_in_use(cx, Some(file));
    let file = file.to_owned();
    let _ = workspace.update(cx, |ws, cx| {
        ws.end_trial(cx);
        ws.apply_theme(palette, Some(file), cx);
    });
}

/// Fetches entry `entry`'s theme and shows it in `workspace`, nothing saved; a failure goes
/// under its row.
fn try_entry(entry: &Entry, workspace: WeakEntity<Workspace>, cx: &mut App) {
    let (id, title) = (entry.item.id.clone(), entry.item.name.clone());
    if workspace.update(cx, |ws, cx| ws.want_trial(&id, cx)).is_err() {
        return;
    }
    gallery::try_theme(cx, &entry.item.id, move |read, cx| {
        let why = match read {
            Ok(theme) => {
                let (id, palette) = (id.clone(), theme.palette);
                let shown = workspace.update(cx, |ws, cx| ws.start_trial(id, title, palette, cx));
                shown.err().map(|_| "The window is gone.".to_owned())
            }
            Err(why) => {
                let _ = workspace.update(cx, |ws, cx| ws.forget_try(&id, cx));
                Some(why)
            }
        };
        if cx.has_global::<Shelf>() {
            cx.global_mut::<Shelf>().note(&id, why);
        }
    });
}

/// A package's Build from recipe (#1026): its kept recipe into the Customise agent's folder, and
/// the agent asked to build it.
fn build_from_recipe(
    id: &str,
    workspace: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let asked = crate::config::data_dir(cx)
        .and_then(|data| crate::gallery_package::stage_recipe(cx, id, &data));
    let Some(text) = asked else {
        toast_refused(window, cx, "The recipe could not be kept");
        return;
    };
    let _ = workspace.update(cx, |ws, cx| {
        ws.end_trial(cx);
        ws.ask_manifold(&crate::workspace::AskManifold { text }, window, cx);
    });
}

/// An installed package: what it holds, and Remove.
fn package_row(
    package: &InstalledPackage,
    listed: Option<&Entry>,
    state: Option<&Option<String>>,
    recipe: bool,
    workspace: &WeakEntity<Workspace>,
    t: &ChromeTheme,
) -> AnyElement {
    let id = package.id.as_str();
    // Its update came but does not read here: built from the newer recipe instead.
    let build = (recipe && state != Some(&None)).then(|| {
        let (wanted, ws) = (id.to_owned(), workspace.clone());
        let (tag, build) = button("recipe", id, "Build from recipe");
        let build = build.variant(ButtonVariant::Ghost);
        tagged(
            tag,
            build.on_press(move |_, window, cx| build_from_recipe(&wanted, &ws, window, cx)),
        )
    });
    let newer = listed.filter(|e| e.item.sha != package.sha).map(|entry| {
        if state == Some(&None) {
            return tagged(name("updating", id), dim("Updating\u{2026}", t));
        }
        let (asked, ws) = (entry.clone(), workspace.clone());
        let (tag, update) = button("update", id, "Update\u{2026}");
        tagged(tag, update.on_press(move |_, window, cx| ask_install(&asked, &ws, window, cx)))
    });
    let remove = (state != Some(&None)).then(|| {
        let (gone, title, ws) = (package.id.clone(), package.name.clone(), workspace.clone());
        let (tag, remove) = button("remove", id, "Remove");
        let remove = remove.variant(ButtonVariant::Text).on_press(move |_, window, cx| {
            ask_remove_package(gone.clone(), title.clone(), ws.clone(), window, cx)
        });
        tagged(tag, remove)
    });
    let line = listed.and_then(|e| e.item.contains.as_ref()).map(|c| c.line());
    let row = Row {
        selector: name("installed", id),
        name: package.name.clone(),
        dot: Some(t.accent),
        line: line.unwrap_or_default(),
        from: listed.map(from_of),
        note: state.cloned().flatten().map(|why| (why, t.warning)),
        lead: listed.map(|e| lead_of(e, 96.0, t).into_any_element()),
        ..Row::default()
    };
    let ctrl = div().flex().items_center().gap(px(8.0)).children(build).children(newer);
    row.draw(ctrl.children(remove), t)
}

fn ask_remove_package(
    id: String,
    title: String,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let title = format!("Remove {title}?");
    let body = "What it brought is deleted, unless you changed it.";
    confirm(window, cx, title, body, "Remove", "Cancel", move |remove, window, cx| {
        if !remove {
            return;
        }
        let removed = crate::gallery_package::remove(cx, &id);
        let _ = workspace.update(cx, |ws, cx| {
            if removed.theme_back {
                ws.show_theme_in_use(cx);
            }
            if removed.layout_back {
                ws.pick_layout(crate::layout_files::in_use(cx), cx);
            }
        });
        if let Some(said) = removed.said {
            toast(window, cx, said);
        }
    });
}

fn ask_remove(id: String, title: String, window: &mut Window, cx: &mut App) {
    let title = format!("Remove {title}?");
    let body = "Its file in themes is deleted, unless you changed it.";
    confirm(window, cx, title, body, "Remove", "Cancel", move |remove, window, cx| {
        if !remove {
            return;
        }
        if let Some(said) = gallery::remove(cx, &id) {
            toast(window, cx, said);
        }
    });
}

/// The line over the list while a theme is tried: its name, Back, and Install.
fn trial_bar(
    id: &str,
    title: &str,
    listed: Option<&Entry>,
    workspace: &WeakEntity<Workspace>,
    t: &ChromeTheme,
) -> Div {
    let ws = workspace.clone();
    let back = Button::new("lib-theme-trial-back", "Back")
        .size(Size::Compact)
        .variant(ButtonVariant::Ghost)
        .on_press(move |_, _, cx| {
            let _ = ws.update(cx, |ws, cx| ws.end_trial(cx));
        });
    let install = listed.map(|entry| {
        let (asked, ws) = (entry.clone(), workspace.clone());
        let (tag, install) = button("trial-install", id, "Install\u{2026}");
        tagged(tag, install.on_press(move |_, window, cx| ask_install(&asked, &ws, window, cx)))
    });
    let said = div()
        .min_w(px(0.0))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text))
        .child(format!("Trying {title}"));
    let ctrl = div().flex().items_center().gap(px(8.0));
    div()
        .debug_selector(|| "lib-theme-trial".into())
        .mt(px(10.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .pl(px(14.0))
        .pr(px(8.0))
        .py(px(8.0))
        .bg(hsla(t.accent.with_alpha(0.08)))
        .border_1()
        .border_color(hsla(t.accent.with_alpha(0.45)))
        .rounded(manifold_ui::rpx(tokens::RADIUS_MD))
        .child(said)
        .child(ctrl.child(tagged("lib-theme-trial-back", back)).children(install))
}

/// What the gallery's list is, in its ⓘ.
const THEME_LIST: &str = "Themes from the Manifold gallery on GitHub, each at the commit the \
                          list names. The list is signed, and every file is checked against it.";

/// The Themes part: what is installed, then the gallery's list under its search.
pub(super) fn part(
    search: &Entity<TextField>,
    workspace: WeakEntity<Workspace>,
    t: &ChromeTheme,
    cx: &App,
) -> Div {
    let Some(shelf) = cx.try_global::<Shelf>() else { return div() };
    let installed = gallery::installed(cx);
    let packages = crate::gallery_package::installed(cx);
    let in_use = crate::theme_files::in_use(cx);
    let mut mine: Vec<AnyElement> = installed
        .iter()
        .map(|theme| {
            let using = in_use.as_deref() == Some(theme.file.as_str());
            let state = shelf.install_of(&theme.id);
            installed_row(theme, shelf.entry(&theme.id), using, state, &workspace, t)
        })
        .collect();
    mine.extend(packages.iter().map(|package| {
        let state = shelf.install_of(&package.id);
        let recipe = shelf.recipes.contains_key(&package.id);
        package_row(package, shelf.entry(&package.id), state, recipe, &workspace, t)
    }));
    if mine.is_empty() {
        let row = div().debug_selector(|| "lib-themes-none-installed".into());
        let row = row.px(px(14.0)).py(px(12.0)).child(dim("No themes installed", t));
        mine.push(row.into_any_element());
    }
    let ws = workspace.upgrade();
    let ws = ws.as_ref().map(|ws| ws.read(cx));
    let (tried, trying) = (ws.and_then(|ws| ws.trial()), ws.and_then(|ws| ws.trying()));
    let tried_of = |id: &str| match (tried, trying) {
        (Some((shown, _)), _) if shown == id => Tried::Shown,
        (_, Some(wanted)) if wanted == id => Tried::Fetching,
        _ => Tried::No,
    };
    let trial = tried.map(|(id, title)| trial_bar(id, title, shelf.entry(id), &workspace, t));
    let refresh = Button::new("lib-themes-refresh", "Refresh")
        .size(Size::Compact)
        .variant(ButtonVariant::Ghost)
        .disabled(shelf.looking)
        .on_press(|_, _, cx| gallery::refresh(cx));
    let query = search.read(cx).text(cx).to_string();
    let entries = &shelf.gallery.entries;
    let matching: Vec<&Entry> = entries.iter().filter(|e| e.item.matches(&query)).collect();
    let found = match (query.trim(), entries.len()) {
        ("", 1) => "1 theme".to_owned(),
        ("", n) => format!("{n} themes"),
        _ => format!("{} found", matching.len()),
    };
    let tip = (SharedString::from("lib-themes-list-tip"), THEME_LIST);
    let list = found_line("lib-themes-list".into(), found, shelf.line(), tip, refresh, t);
    let rows: Vec<AnyElement> = matching
        .iter()
        .take(SHOWN)
        .map(|entry| {
            let id = &entry.item.id;
            let has = installed.iter().any(|i| i.id == *id) || packages.iter().any(|p| p.id == *id);
            let state = shelf.install_of(id).filter(|_| !has);
            let recipe = shelf.recipes.contains_key(id);
            entry_row(entry, has, state, tried_of(id.as_str()), recipe, &workspace, t)
        })
        .collect();
    let faint = |tag: &'static str, text: String| {
        div()
            .debug_selector(move || tag.into())
            .mt(px(14.0))
            .mx(px(2.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_faint))
            .child(text)
    };
    let nothing = if query.trim().is_empty() { "No themes yet" } else { "No theme matches" };
    let none = matching.is_empty().then(|| faint("lib-themes-none", nothing.into()));
    let cut = format!("{SHOWN} of {} shown \u{b7} search for more", matching.len());
    let more = (matching.len() > SHOWN).then(|| faint("lib-themes-more", cut));
    let rows = (!rows.is_empty()).then(|| div().mt(px(14.0)).child(card(rows, t)));
    div()
        .children(trial)
        .child(eyebrow(&format!("Installed \u{b7} {}", installed.len() + packages.len()), false, t))
        .child(card(mine, t))
        .child(eyebrow("Add", false, t))
        .child(search.clone())
        .child(list)
        .children(rows)
        .children(none)
        .children(more)
}

/// What an install shows before the user agrees: the theme's picture, where its file comes from
/// and that it is checked.
struct InstallTheme {
    entry: Entry,
}

impl Render for InstallTheme {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let item = &self.entry.item;
        let source = div()
            .debug_selector(|| "lib-theme-source".into())
            .px(px(10.0))
            .py(px(8.0))
            .bg(hsla(t.bg))
            .border_1()
            .border_color(hsla(t.border))
            .rounded(manifold_ui::rpx(tokens::RADIUS_SM))
            .font_family(mono_font())
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text))
            .child(div().child(format!("github.com/{}/{}", item.repo, item.path)))
            .child(div().child(format!("commit {}", item.sha)));
        let checked = format!("{}, checked before it is put in place.", size_of(item));
        let picture = lead_of(&self.entry, 320.0, &t);
        let picture = picture.debug_selector(|| "lib-theme-picture".into());
        // A package says what arrives together.
        let holds = item.contains.as_ref().map(|c| {
            let line = format!("Installs together: {}.", c.line().to_lowercase());
            dim(line, &t).debug_selector(|| "lib-package-holds".into())
        });
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .mb(px(12.0))
            .child(picture)
            .child(dim(item.description.clone(), &t))
            .children(holds)
            .child(div().child(field_label("From GitHub, at this commit", &t)).child(source))
            .child(dim(checked, &t))
    }
}

/// The dialog that installs (or updates) `entry`: nothing is fetched before its Install. A first
/// install shows the theme in `workspace` and puts it in use.
fn ask_install(
    entry: &Entry,
    workspace: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let title = format!("Install {}", entry.item.name);
    let (shown, ws) = (entry.clone(), workspace.clone());
    let content = cx.new(|_| InstallTheme { entry: entry.clone() });
    let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
    let install = Choice::new("Install", ChoiceKind::Primary, true);
    let mut opts = DialogOptions::new(title, vec![cancel, install]);
    opts.content = Some(content.into());
    opts.close_button = true;
    opts.focus = 1;
    opts.width = 440.0;
    open_dialog(window, cx, opts, move |install, _, cx| {
        if !install {
            return;
        }
        // What the card showed, whatever a look brought meanwhile.
        let data = crate::config::data_dir(cx);
        if shown.item.kind == Kind::Package {
            crate::gallery_package::install_in(cx, &shown, data, move |shown, cx| {
                let _ = ws.update(cx, |ws, cx| {
                    ws.end_trial(cx);
                    if let Some((palette, file)) = shown.theme {
                        ws.apply_theme(palette, Some(file), cx);
                    }
                    if let Some(layout) = shown.layout {
                        ws.pick_layout(Some(layout), cx);
                    }
                    if shown.theme_back {
                        ws.show_theme_in_use(cx);
                    }
                    if shown.layout_back {
                        ws.pick_layout(crate::layout_files::in_use(cx), cx);
                    }
                });
            });
            return;
        }
        gallery::install_in(cx, &shown, data, move |palette, file, cx| {
            let _ = ws.update(cx, |ws, cx| {
                ws.end_trial(cx);
                ws.apply_theme(palette, Some(file), cx);
            });
        });
    });
}
