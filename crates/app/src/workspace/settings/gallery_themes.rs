//! The gallery's themes on Appearance (#942, flag `GALLERY`): the ones installed here,
//! then the gallery's list, each with a picture drawn from its colours, under a search, where
//! the list is from and Refresh. Try shows a theme in this window and saves nothing; Back,
//! another page, or Settings closing ends it. The list, the install and the Try are
//! `crate::theme_gallery`'s.

use gpui::{
    AnyElement, App, Context, Div, Entity, SharedString, Subscription, WeakEntity, Window, div,
    prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::gallery::{Entry, InstalledTheme, Preview};
use trunkr_core::library_items::github_page;
use trunkr_ui::{
    Button, ButtonVariant, Choice, ChoiceKind, DialogOptions, Size, TextField, TextFieldEvent,
    TextFieldOptions, Tip, chrome, confirm, cut_text, flash, flash_refused, hsla, info_tip,
    mono_font, open_dialog,
};

use super::{card, heading, section};
use crate::icons;
use crate::theme_gallery::{self as gallery, Shelf};
use crate::workspace::Workspace;
use crate::workspace::library::size_of;

/// How many entries of the list are drawn at most: a search narrows them.
const SHOWN: usize = 40;

/// The section of the page: made when Appearance first shows in a build with the gallery, which is
/// also the first look at its list.
pub(super) struct GalleryThemes {
    search: Entity<TextField>,
    /// The window's workspace, which shows a theme tried from the gallery.
    workspace: WeakEntity<Workspace>,
    _subscriptions: Vec<Subscription>,
}

impl GalleryThemes {
    pub(super) fn new(workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        gallery::open(cx);
        let search = cx.new(|cx| {
            let placeholder = "Search themes".into();
            let opts = TextFieldOptions { size: Size::Compact, placeholder, ..Default::default() };
            TextField::new(opts, cx)
        });
        let subscriptions = vec![
            cx.subscribe(&search, |_, _, e: &TextFieldEvent, cx| {
                if matches!(e, TextFieldEvent::Changed) {
                    cx.notify();
                }
            }),
            // The list arrived, or an install began or ended.
            cx.observe_global::<Shelf>(|_, cx| cx.notify()),
            cx.observe_global::<crate::config::AppConfig>(|_, cx| cx.notify()),
        ];
        GalleryThemes { search, workspace, _subscriptions: subscriptions }
    }

    #[cfg(test)]
    pub(super) fn search(&self) -> Entity<TextField> {
        self.search.clone()
    }
}

impl Render for GalleryThemes {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        part(&self.search, self.workspace.clone(), &t, cx)
    }
}

/// Where Appearance's list of them begins, as Settings scrolls to it.
pub(super) const SECTION: &str = "sec-gallery";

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
        block(x, y, w, h, colour).rounded(trunkr_ui::rpx(u))
    };
    let states = p.states.into_iter().enumerate().flat_map(|(i, colour)| {
        let y = 13.0 + i as f32 * 7.0;
        [dot(5.0, y, colour), bar(11.0, y + 1.0, 6.0, 2.0, faint)]
    });
    let ansi = [red, green, yellow, blue].into_iter().enumerate();
    let ansi = ansi.map(|(i, colour)| dot(29.0 + i as f32 * 6.0, 45.0, colour));
    let card = block(25.0, 12.0, 66.0, 18.0, elev).rounded(trunkr_ui::rpx(2.0 * u));
    div()
        .relative()
        .flex_none()
        .w(px(96.0 * u))
        .h(px(60.0 * u))
        .overflow_hidden()
        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
        .border_1()
        .border_color(hsla(border))
        .bg(hsla(ground))
        .child(block(0.0, 0.0, 96.0, 7.0, bg))
        .child(block(0.0, 7.0, 20.0, 53.0, bg))
        .children(states)
        .child(card.border_1().border_color(hsla(border)))
        .child(bar(29.0, 16.0, 30.0, 3.0, text))
        .child(bar(29.0, 22.0, 22.0, 2.0, faint))
        .child(block(72.0, 17.0, 14.0, 6.0, accent).rounded(trunkr_ui::rpx(1.5 * u)))
        .child(block(25.0, 34.0, 66.0, 22.0, back).rounded(trunkr_ui::rpx(2.0 * u)))
        .child(bar(29.0, 38.0, 34.0, 2.0, fore))
        .children(ansi)
}

fn dim(text: impl Into<SharedString>, t: &ChromeTheme) -> Div {
    div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_dim)).child(text.into())
}

/// A row whose words are not the index's: a dot before the name for what agents get (faint:
/// switched off), the line under it (cut, never wrapped), where it is from (a link to its page),
/// a note in its colour (a warning, a test's result), and its controls on the right.
#[derive(Default)]
struct Row {
    selector: String,
    name: String,
    dot: Option<Rgba>,
    line: String,
    /// Where it is from, and the page that link opens.
    from: Option<(String, Option<String>)>,
    note: Option<(String, Rgba)>,
    /// What stands before the name: a gallery theme's picture (#942).
    lead: Option<AnyElement>,
}

impl Row {
    fn draw(self, ctrl: impl IntoElement, t: &ChromeTheme) -> AnyElement {
        let Row { selector, name, dot, line, from, note, lead } = self;
        let title = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(tokens::UI_FONT_MD))
            .text_color(hsla(t.text))
            .child(name);
        // Cut with "…", and whole on hover.
        let line = (!line.is_empty()).then(|| {
            cut_text(SharedString::from(format!("{selector}-line")), line)
                .mt(px(2.0))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_dim))
        });
        let from = from.map(|(text, page)| from_line(format!("{selector}-from"), text, page, t));
        let note_name = format!("{selector}-note");
        let note = note.map(|(text, colour)| {
            div()
                .debug_selector(move || note_name.clone())
                .mt(px(2.0))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(colour))
                .child(text)
        });
        // The dot stands beside the name; the lines under it start where the name does.
        let dot = dot.map(|colour| {
            div().flex_none().mt(px(8.0)).size(px(7.0)).rounded_full().bg(hsla(colour))
        });
        let text = div().min_w(px(0.0)).flex_1().flex().flex_col().child(title);
        let text = text.children(line).children(from).children(note);
        div()
            .debug_selector(move || selector.clone())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(24.0))
            .px(px(16.0))
            .py(px(12.0))
            .child(
                div()
                    .min_w(px(0.0))
                    .flex_1()
                    .flex()
                    .items_start()
                    .gap(px(8.0))
                    .children(dot)
                    .children(lead)
                    .child(text),
            )
            .child(div().flex_none().flex().items_center().gap(px(8.0)).child(ctrl))
            .into_any_element()
    }
}

/// Where an entry is from, under its line: a link that opens its page in the browser, the whole
/// address on hover. Only an https page is a link (the lists' rules allow nothing else).
fn from_line(tag: String, text: String, page: Option<String>, t: &ChromeTheme) -> AnyElement {
    let line = div()
        .mt(px(2.0))
        .flex()
        .min_w(px(0.0))
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text_faint));
    let Some(page) = page.filter(|p| p.starts_with("https://")) else {
        let cut = cut_text(SharedString::from(format!("{tag}-text")), text);
        return line.debug_selector(move || tag.clone()).child(cut).into_any_element();
    };
    let (opened, lit) = (page.clone(), hsla(t.text));
    let tip = SharedString::from(format!("{tag}-tip"));
    let link = div()
        .id(SharedString::from(tag.clone()))
        .debug_selector(move || tag.clone())
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .cursor_pointer()
        .hover(move |s| s.text_color(lit))
        .on_click(move |_, _, cx| cx.open_url(&opened))
        .child(format!("{text} \u{2197}"));
    line.child(Tip::new(tip, page, link).min_w(px(0.0))).into_any_element()
}

/// The line under a part's search: how many there are or how many it found, which list that is,
/// the list's ⓘ, and Refresh.
fn found_line(
    tag: String,
    found: String,
    list: String,
    tip: (SharedString, &'static str),
    refresh: impl IntoElement,
    t: &ChromeTheme,
) -> Div {
    let about = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text_dim))
        .child(div().text_color(hsla(t.text)).child(found))
        .child("\u{b7}")
        .child(list)
        .child(info_tip(tip.0, tip.1).of_row(tag.clone()));
    trunkr_ui::explained_row(div(), tag.clone())
        .debug_selector(move || tag.clone())
        .mt(px(8.0))
        .mx(px(2.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(about)
        .child(refresh)
}

/// `el` under a name a test finds it by.
fn tagged(name: impl Into<String>, el: impl IntoElement) -> Div {
    let name = name.into();
    div().flex_none().debug_selector(move || name.clone()).child(el)
}

fn field_label(text: impl Into<SharedString>, t: &ChromeTheme) -> Div {
    div()
        .mb(px(8.0))
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text_dim))
        .child(text.into())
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

/// A word with a check mark before it.
fn ticked(word: &'static str, t: &ChromeTheme) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_XS))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_dim))
        .child(icons::icon(icons::CHECK, 14.0).text_color(hsla(t.text_dim)))
        .child(word)
}

/// An entry of the list: its picture, what it is and who made it, and Try (Back while it is
/// tried) and Install, or how its install goes.
fn entry_row(
    entry: &Entry,
    installed: bool,
    state: Option<&Option<String>>,
    tried: Tried,
    workspace: &WeakEntity<Workspace>,
    t: &ChromeTheme,
) -> AnyElement {
    let id = entry.item.id.as_str();
    let action = match state {
        Some(None) => dim("Installing\u{2026}", t).into_any_element(),
        _ if installed => ticked("Installed", t).into_any_element(),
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
            both.child(tagged(try_tag, try_it)).child(tagged(tag, install)).into_any_element()
        }
    };
    // Why its last install or Try failed: the website, the file, the disk.
    let note = state.cloned().flatten().map(|why| (why, t.warning));
    let tag = name("entry-picture", id);
    let picture = picture(&entry.preview, 96.0).debug_selector(move || tag.clone());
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
            let mark = ticked("In use", t).debug_selector({
                let tag = name("in-use", id);
                move || tag.clone()
            });
            mark.into_any_element()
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
        dot: Some(t.text),
        line: listed.map(|e| e.item.description.clone()).unwrap_or_default(),
        from: listed.map(from_of),
        // Why its last update failed, here where it was clicked.
        note: state.cloned().flatten().map(|why| (why, t.warning)),
        lead: listed.map(|e| picture(&e.preview, 96.0).into_any_element()),
    };
    row.draw(ctrl.children(remove), t)
}

/// Shows the installed theme file `file` and puts it in use, as Settings' theme list does.
fn use_file(file: &str, workspace: &WeakEntity<Workspace>, window: &mut Window, cx: &mut App) {
    let files = cx.try_global::<crate::theme_files::ThemeFiles>();
    let Some(palette) = files.and_then(|f| Some(f.look.good.get(file)?.palette)) else {
        flash_refused(window, cx, format!("{file}.json has problems: see PROBLEMS.txt"));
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

fn ask_remove(id: String, title: String, window: &mut Window, cx: &mut App) {
    let title = format!("Remove {title}?");
    let body = "Its file in themes is deleted, unless you changed it.";
    confirm(window, cx, title, body, "Remove", "Cancel", move |remove, window, cx| {
        if !remove {
            return;
        }
        if let Some(said) = gallery::remove(cx, &id) {
            flash(window, cx, said);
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
        .mt(px(12.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .pl(px(16.0))
        .pr(px(8.0))
        .py(px(8.0))
        .bg(hsla(t.bg_active))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
        .child(said)
        .child(ctrl.child(tagged("lib-theme-trial-back", back)).children(install))
}

/// What the gallery's list is, in its ⓘ.
const THEME_LIST: &str = "Themes from the Trunkr gallery on GitHub, each at the commit the \
                          list names. The list is signed, and every file is checked against it.";

/// What is installed, then the gallery's list under its search.
fn part(
    search: &Entity<TextField>,
    workspace: WeakEntity<Workspace>,
    t: &ChromeTheme,
    cx: &App,
) -> Div {
    let Some(shelf) = cx.try_global::<Shelf>() else { return div() };
    let installed = gallery::installed(cx);
    let in_use = crate::theme_files::in_use(cx);
    let mine: Vec<AnyElement> = installed
        .iter()
        .map(|theme| {
            let using = in_use.as_deref() == Some(theme.file.as_str());
            let state = shelf.install_of(&theme.id);
            installed_row(theme, shelf.entry(&theme.id), using, state, &workspace, t)
        })
        .collect();
    // Nothing installed, nothing to list.
    let mine = (!mine.is_empty()).then(|| {
        let title = heading(format!("Gallery themes \u{b7} {}", mine.len()), false, t);
        div().debug_selector(|| "lib-themes-installed".into()).child(title).child(card(mine, t))
    });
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
            let has = installed.iter().any(|i| i.id == *id);
            let state = shelf.install_of(id).filter(|_| !has);
            entry_row(entry, has, state, tried_of(id.as_str()), &workspace, t)
        })
        .collect();
    let faint = |tag: &'static str, text: String| {
        div()
            .debug_selector(move || tag.into())
            .mt(px(16.0))
            .mx(px(2.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_faint))
            .child(text)
    };
    let nothing = if query.trim().is_empty() { "No themes yet" } else { "No theme matches" };
    let none = matching.is_empty().then(|| faint("lib-themes-none", nothing.into()));
    let cut = format!("{SHOWN} of {} shown \u{b7} search for more", matching.len());
    let more = (matching.len() > SHOWN).then(|| faint("lib-themes-more", cut));
    let rows = (!rows.is_empty()).then(|| div().mt(px(16.0)).child(card(rows, t)));
    div()
        .children(trial)
        .children(mine)
        .child(section(SECTION, "From the gallery", false, t))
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
            .px(px(12.0))
            .py(px(8.0))
            .bg(hsla(t.bg))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .font_family(mono_font())
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text))
            .child(div().child(format!("github.com/{}/{}", item.repo, item.path)))
            .child(div().child(format!("commit {}", item.sha)));
        let checked = format!("{}, checked before it is put in place.", size_of(item));
        let picture = picture(&self.entry.preview, 320.0);
        let picture = picture.debug_selector(|| "lib-theme-picture".into());
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .mb(px(12.0))
            .child(picture)
            .child(dim(item.description.clone(), &t))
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
    opts.width = 480.0;
    open_dialog(window, cx, opts, move |install, _, cx| {
        if !install {
            return;
        }
        // What the card showed, whatever a look brought meanwhile.
        let data = crate::config::data_dir(cx);
        gallery::install_in(cx, &shown, data, move |palette, file, cx| {
            let _ = ws.update(cx, |ws, cx| {
                ws.end_trial(cx);
                ws.apply_theme(palette, Some(file), cx);
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::Entity;
    use trunkr_core::library_items::Kind;

    use super::super::{Cat, SettingsPanel};
    use super::*;
    use crate::config::AppConfig;

    type Cx<'a> = &'a mut gpui::VisualTestContext;

    /// A window with Settings on Appearance, whose last section is the gallery.
    fn appearance(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<Workspace>, Entity<SettingsPanel>, Cx<'_>) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings_on(Cat::Appearance, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        draw(cx);
        (view, panel, cx)
    }

    fn gallery_of(panel: &Entity<SettingsPanel>, cx: Cx) -> Entity<GalleryThemes> {
        cx.update(|_, cx| panel.read(cx).gallery.clone().expect("the gallery"))
    }

    fn draw(cx: Cx) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    fn drawn(cx: Cx, name: &'static str) -> bool {
        draw(cx);
        cx.debug_bounds(name).is_some()
    }

    /// A click on something of the page, scrolled into view first as a user would.
    fn click(panel: &Entity<SettingsPanel>, cx: Cx, name: &'static str) {
        let at = |cx: Cx| {
            draw(cx);
            cx.debug_bounds(name).unwrap_or_else(|| panic!("{name} is not drawn"))
        };
        let bounds = at(cx);
        cx.update(|_, cx| {
            let scroll = &panel.read(cx).scroll;
            let (view, offset) = (scroll.bounds(), scroll.offset());
            if bounds.top() < view.top() || bounds.bottom() > view.bottom() {
                let y = offset.y - (bounds.top() - view.top()) + px(24.0);
                scroll.set_offset(gpui::point(offset.x, y.min(px(0.0))));
            }
        });
        let bounds = at(cx);
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    }

    fn dialogs(view: &Entity<Workspace>, cx: Cx) -> usize {
        cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count())
    }

    /// The gallery's Nord Night in its list, its file served as `text` by a web of the test's own.
    fn shelve(text: &str, cx: Cx) -> Entry {
        use crate::theme_gallery::{Shelf, tests};
        let entry = tests::nord(text);
        let web = std::sync::Arc::new(tests::serve(&entry, text));
        cx.update(|_, cx| {
            let shelf = cx.global_mut::<Shelf>();
            shelf.gallery.entries = vec![entry.clone()];
            (shelf.fetch, shelf.site) = (web, crate::library_items::tests::SITE.into());
        });
        draw(cx);
        entry
    }

    /// #942: a theme's row shows its picture, its name, who made it and when it last changed,
    /// with Try and Install.
    #[gpui::test]
    fn a_theme_row_shows_its_picture_name_author_and_date(cx: &mut gpui::TestAppContext) {
        let (_view, _panel, cx) = appearance(cx);
        let entry = shelve(crate::theme_gallery::tests::NORD, cx);
        for name in [
            "lib-entry-theme-nord-night",
            "lib-entry-picture-theme-nord-night",
            "lib-entry-theme-nord-night-from",
            "lib-try-theme-nord-night",
            "lib-install-theme-nord-night",
            "lib-themes-list",
        ] {
            assert!(drawn(cx, name), "{name} is not drawn");
        }
        assert!(!drawn(cx, "lib-themes-installed"), "a list of no installed theme");
        assert_eq!(from_of(&entry).0, "by Lukas \u{b7} 2026-12-08");
    }

    /// #942: Install… opens a card with the theme's picture and where its file comes from; its
    /// Install puts the file in themes, in use, and on screen.
    #[gpui::test]
    fn install_opens_the_card_and_its_install_installs(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        let (view, panel, cx) = appearance(cx);
        cx.executor().allow_parking();
        cx.update(|_, cx| cx.set_global(AppConfig(crate::config::load_isolated(data.path()))));
        let text = crate::theme_gallery::tests::NORD;
        shelve(text, cx);
        click(&panel, cx, "lib-install-theme-nord-night");
        assert_eq!(dialogs(&view, cx), 1, "the click installed without asking");
        assert!(drawn(cx, "lib-theme-picture") && drawn(cx, "lib-theme-source"));
        // A look meanwhile brings another version: what the card showed is what lands.
        let newer = crate::theme_gallery::tests::nord(&text.replace("Nord Night", "Nord Day"));
        cx.update(|_, cx| {
            cx.global_mut::<crate::theme_gallery::Shelf>().gallery.entries = vec![newer];
        });
        cx.simulate_keystrokes("enter");
        for _ in 0..500 {
            cx.run_until_parked();
            if !cx.update(|_, cx| crate::theme_gallery::installed(cx)).is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let file = data.path().join("themes").join("nord-night.json");
        assert_eq!(std::fs::read_to_string(file).ok().as_deref(), Some(text), "not installed");
        let palette = trunkr_core::theme_file::parse("nord-night", text).theme.unwrap().palette;
        cx.update(|_, cx| {
            assert_eq!(crate::theme_files::in_use(cx).as_deref(), Some("nord-night"));
            assert_eq!(crate::theme::palette(cx), palette, "the theme is not on screen");
        });
        assert!(drawn(cx, "lib-installed-theme-nord-night"));
        assert!(drawn(cx, "lib-in-use-theme-nord-night"));
    }

    /// An install record of Nord Night at `sha`, its file unchanged.
    fn installed_at(sha: &str, cx: Cx) {
        use trunkr_core::gallery::{InstalledTheme, themes_setting};
        let record = InstalledTheme {
            id: "nord-night".into(),
            name: "Nord Night".into(),
            sha: sha.into(),
            file: "nord-night".into(),
            file_sha256: "ab".repeat(32),
        };
        let key = Kind::Theme.key();
        cx.update(|_, cx| crate::config::set_setting(cx, key, themes_setting(&[record])));
        draw(cx);
    }

    /// #942: an installed theme whose entry the list has at a newer commit offers Update; at the
    /// same commit it offers none. Its entry in the list says it is installed.
    #[gpui::test]
    fn an_installed_theme_with_a_newer_sha_says_update(cx: &mut gpui::TestAppContext) {
        let (_view, _panel, cx) = appearance(cx);
        let entry = shelve(crate::theme_gallery::tests::NORD, cx);
        installed_at(&"0".repeat(40), cx);
        assert!(drawn(cx, "lib-installed-theme-nord-night"));
        assert!(drawn(cx, "lib-update-theme-nord-night"), "no Update for a newer commit");
        assert!(drawn(cx, "lib-use-theme-nord-night") && drawn(cx, "lib-remove-theme-nord-night"));
        assert!(!drawn(cx, "lib-install-theme-nord-night"), "Install beside an installed one");
        installed_at(&entry.item.sha, cx);
        assert!(!drawn(cx, "lib-update-theme-nord-night"), "Update at the same commit");
    }

    /// #942: a search narrows the gallery's themes; one that matches none says so.
    #[gpui::test]
    fn the_search_narrows_the_themes(cx: &mut gpui::TestAppContext) {
        let (_view, panel, cx) = appearance(cx);
        shelve(crate::theme_gallery::tests::NORD, cx);
        let search = |query: &str, cx: Cx| {
            let field = gallery_of(&panel, cx);
            cx.update(|_, cx| {
                let field = field.read(cx).search();
                field.update(cx, |f, cx| f.set_text(query, cx));
            });
            draw(cx);
        };
        search("nord", cx);
        assert!(drawn(cx, "lib-entry-theme-nord-night") && !drawn(cx, "lib-themes-none"));
        search("no such theme anywhere", cx);
        assert!(!drawn(cx, "lib-entry-theme-nord-night") && drawn(cx, "lib-themes-none"));
    }

    /// #942: a trial shows its bar with Back; Back, another Settings page and Settings closing each
    /// end it, the theme in use back on screen.
    #[gpui::test]
    fn closing_settings_ends_a_trial(cx: &mut gpui::TestAppContext) {
        let (view, panel, cx) = appearance(cx);
        shelve(crate::theme_gallery::tests::NORD, cx);
        let before = cx.update(|_, cx| crate::theme::palette(cx));
        let nord = trunkr_core::palette::ThemeId::Nord;
        let nord = trunkr_core::theme_file::Palette::builtin(nord);
        let start = |cx: &mut gpui::VisualTestContext| {
            let (id, name) = ("nord-night".to_owned(), "Nord Night".to_owned());
            cx.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    ws.want_trial(&id, cx);
                    ws.start_trial(id, name, nord, cx);
                })
            });
            draw(cx);
            assert_eq!(cx.update(|_, cx| crate::theme::palette(cx)), nord, "not tried");
        };
        let ended = |cx: &mut gpui::VisualTestContext, how: &str| {
            draw(cx);
            cx.update(|_, cx| {
                assert_eq!(view.read(cx).trial(), None, "{how} left the trial");
                assert_eq!(crate::theme::palette(cx), before, "{how}: not the theme in use");
            });
        };
        start(cx);
        assert!(drawn(cx, "lib-theme-trial") && drawn(cx, "lib-trial-install-theme-nord-night"));
        click(&panel, cx, "lib-theme-trial-back");
        ended(cx, "Back");
        start(cx);
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Keys, cx)));
        ended(cx, "another page");
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Appearance, cx)));
        start(cx);
        cx.update(|_, cx| panel.update(cx, |p, cx| p.close(cx)));
        ended(cx, "closing Settings");
    }

    /// Waits, bounded, until `done` holds: a Try's fetch answers on a thread of its own.
    fn until(cx: Cx, what: &str, done: impl Fn(&gpui::App) -> bool) {
        for _ in 0..500 {
            draw(cx);
            if cx.update(|_, cx| done(cx)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("{what} never happened");
    }

    /// The gallery on a config in a folder of the test's own, with Nord Night served.
    fn themes_on_disk(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<Workspace>, Entity<SettingsPanel>, tempfile::TempDir, Cx<'_>) {
        let data = tempfile::tempdir().unwrap();
        let (view, panel, cx) = appearance(cx);
        cx.executor().allow_parking();
        cx.update(|_, cx| cx.set_global(AppConfig(crate::config::load_isolated(data.path()))));
        shelve(crate::theme_gallery::tests::NORD, cx);
        (view, panel, data, cx)
    }

    /// #942: Try fetches the theme and shows it, nothing saved; its row says Back, which ends it.
    #[gpui::test]
    fn try_shows_the_theme_and_its_row_says_back(cx: &mut gpui::TestAppContext) {
        let (view, panel, data, cx) = themes_on_disk(cx);
        let before = cx.update(|_, cx| crate::theme::palette(cx));
        click(&panel, cx, "lib-try-theme-nord-night");
        until(cx, "the Try", |cx| view.read(cx).trial().is_some());
        let text = crate::theme_gallery::tests::NORD;
        let nord = trunkr_core::theme_file::parse("nord-night", text).theme.unwrap().palette;
        assert_eq!(cx.update(|_, cx| crate::theme::palette(cx)), nord, "not on screen");
        assert!(!drawn(cx, "lib-try-theme-nord-night"), "Try beside the theme tried");
        click(&panel, cx, "lib-try-back-theme-nord-night");
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).trial(), None, "Back left the trial");
            assert_eq!(crate::theme::palette(cx), before);
        });
        assert!(!data.path().join("themes").join("nord-night.json").exists(), "a Try wrote");
    }

    /// #942: a Try the website cannot answer says why under its row and tries nothing.
    #[gpui::test]
    fn a_try_that_fails_says_why_under_its_row(cx: &mut gpui::TestAppContext) {
        use crate::theme_gallery::Shelf;
        let (view, panel, _data, cx) = themes_on_disk(cx);
        let nothing = std::sync::Arc::new(crate::library_items::tests::Web::default());
        cx.update(|_, cx| cx.global_mut::<Shelf>().fetch = nothing);
        click(&panel, cx, "lib-try-theme-nord-night");
        until(cx, "the failed Try", |cx| {
            cx.global::<Shelf>().install_of("nord-night").is_some_and(Option::is_some)
        });
        assert!(drawn(cx, "lib-entry-theme-nord-night-note"), "no line says why");
        assert!(drawn(cx, "lib-try-theme-nord-night"), "no Try again");
        cx.update(|_, cx| assert_eq!(view.read(cx).trial(), None));
    }

    /// #942: a Try still fetching when Settings closes, or that a later Try passed, shows nothing
    /// once its theme arrives.
    #[gpui::test]
    fn a_try_left_before_its_answer_shows_nothing(cx: &mut gpui::TestAppContext) {
        let (view, panel, cx) = appearance(cx);
        let before = cx.update(|_, cx| crate::theme::palette(cx));
        let nord = trunkr_core::palette::ThemeId::Nord;
        let nord = trunkr_core::theme_file::Palette::builtin(nord);
        let answer = |id: &str, cx: &mut gpui::VisualTestContext| {
            let (id, name) = (id.to_owned(), "Nord Night".to_owned());
            cx.update(|_, cx| view.update(cx, |ws, cx| ws.start_trial(id, name, nord, cx)));
            draw(cx);
            cx.update(|_, cx| {
                assert_eq!(view.read(cx).trial(), None, "a Try left behind started");
                assert_eq!(crate::theme::palette(cx), before);
            });
        };
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.want_trial("nord-night", cx)));
        cx.update(|_, cx| panel.update(cx, |p, cx| p.close(cx)));
        draw(cx);
        answer("nord-night", cx);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.want_trial("first", cx);
                ws.want_trial("second", cx);
            })
        });
        answer("first", cx);
        // The way back (Ctrl+Shift+R) leaves a Try still fetching too.
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.want_trial("nord-night", cx)));
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.way_back(cx)));
        let (id, name) = ("nord-night".to_owned(), "Nord Night".to_owned());
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.start_trial(id, name, nord, cx)));
        cx.update(|_, cx| assert_eq!(view.read(cx).trial(), None, "started after the way back"));
    }
}
