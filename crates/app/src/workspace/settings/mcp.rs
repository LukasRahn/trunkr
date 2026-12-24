//! Settings' MCP library (#629, flag `MCP_LIBRARY`): the servers installed on this device, with
//! Manifold's own tools first, and the catalog to install from. The rules are
//! `manifold_core::mcp_library`'s, the catalog and the config `crate::mcp_library`'s; this draws
//! them and asks.
//!
//! Every install is the user's click on a dialog that shows the command or the address first.
//!
//! The second round (#631) is here too: a server's Test and Edit, the import from other apps,
//! Codex's row, and the dialog in which a workspace chooses its servers.
//!
//! The third (#637) makes the page three parts: Servers, and the skills and Claude Code plugins
//! of [`items`].

pub(super) mod items;
pub(super) mod themes;

use std::rc::Rc;

use std::time::Duration;

use gpui::{
    AnyElement, App, Context, Div, Entity, Focusable, FontWeight, SharedString, Subscription, Task,
    WeakEntity, Window, div, prelude::*, px,
};
use manifold_core::chrome::{ChromeTheme, Rgba, tokens};
use manifold_core::library_items::Kind;
use manifold_core::mcp_import::Found;
use manifold_core::mcp_library::{self as library, Entry, EntryRun, Server, WITHOUT_MANIFOLD};
use manifold_core::mcp_probe::Verdict;
use manifold_core::mcp_registry;
use manifold_core::settings_index::row_of;
use manifold_ui::{
    AreaLook, Button, ButtonVariant, Checkbox, Choice, ChoiceKind, DialogOptions, IconButton,
    IconKind, Size, Switch, TextArea, TextField, TextFieldEvent, TextFieldOptions, Tip, chrome,
    confirm, cut_text, hsla, info_tip, mono_font, open_dialog, toast_refused,
};
use serde_json::json;

use super::{Workspace, card, eyebrow, irow, seg, set_setting, setting, spot};
use crate::config::AppConfig;
use crate::mcp_library::{self as app, McpCatalog, McpTests, OtherApp};

/// Which of the library's parts the page shows (#637).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Part {
    #[default]
    Servers,
    Skills,
    Plugins,
    /// The gallery's themes (#942, flag `GALLERY`).
    Themes,
}

/// The parts the page offers: the gallery's themes only where the flag is on (#942).
fn parts(gallery: bool) -> Vec<(&'static str, Part)> {
    let mut parts =
        vec![("Servers", Part::Servers), ("Skills", Part::Skills), ("Plugins", Part::Plugins)];
    if gallery {
        parts.push(("Themes", Part::Themes));
    }
    parts
}

/// The page: made when it first shows, which is also the first look at the website's lists.
pub(super) struct LibraryPage {
    part: Part,
    search: Entity<TextField>,
    /// The searches of the skills and the plugins (#637).
    skills: Entity<TextField>,
    plugins: Entity<TextField>,
    /// The search of the gallery's themes (#942).
    themes: Entity<TextField>,
    /// The window's workspace, which shows a theme tried from the gallery (#942).
    workspace: WeakEntity<Workspace>,
    /// Codex's config has what a click on Update would write (#631): read when the page is
    /// made, when the config changes, and after that click.
    codex: bool,
    /// What agents loaded when the page showed, or when its restart notice was put away.
    baseline: Loaded,
    /// What the MCP Registry answered the search (#637), and what asks it.
    registry: Registry,
    ask: Ask,
    /// The question on its way: a newer search drops it.
    _asking: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// The MCP Registry's answer to the search field, as the page shows it.
#[derive(Default)]
struct Registry {
    /// What the answer below is to.
    asked: String,
    found: Vec<Entry>,
    /// A question is on its way.
    asking: bool,
    /// The last question got no answer.
    failed: bool,
}

/// A search waits this long for the next key before it asks the registry.
const ASK_AFTER: Duration = Duration::from_millis(450);

/// What asks the registry: the address in, its answer's text out (nothing: no answer).
type Ask = fn(String) -> async_channel::Receiver<Option<String>>;

/// Whether Codex's config is as a click on its Update would leave it: Manifold's own tools while
/// they are on, and the library's servers.
fn codex_current(cx: &App) -> bool {
    let tools = !setting(cx, "agentTools", true) || crate::agent_tools::codex_has_tools();
    tools && crate::agent_tools::codex_has_library(&app::servers(cx))
}

impl LibraryPage {
    pub(super) fn new(workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        app::open(cx);
        crate::library_items::open(cx);
        let field = |placeholder: &'static str, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let placeholder = placeholder.into();
                TextField::new(
                    TextFieldOptions { size: Size::Compact, placeholder, ..Default::default() },
                    cx,
                )
            })
        };
        let search = field("Search servers", cx);
        let skills = field("Search skills", cx);
        let plugins = field("Search plugins", cx);
        let themes = field("Search themes", cx);
        let redraw = |_: &mut Self, _, e: &TextFieldEvent, cx: &mut Context<Self>| {
            if matches!(e, TextFieldEvent::Changed) {
                cx.notify();
            }
        };
        let subscriptions = vec![
            cx.subscribe(&skills, redraw),
            cx.subscribe(&plugins, redraw),
            cx.subscribe(&themes, redraw),
            // The gallery's list arrived, or an install began or ended (#942).
            cx.observe_global::<crate::theme_gallery::Shelf>(|_, cx| cx.notify()),
            // The lists of skills and plugins arrived, or an install began or ended (#637).
            cx.observe_global::<crate::library_items::Lists>(|_, cx| cx.notify()),
            cx.subscribe(&search, |page, _, e: &TextFieldEvent, cx| {
                if matches!(e, TextFieldEvent::Changed) {
                    page.ask_registry(cx);
                    cx.notify();
                }
            }),
            // The list arrived, or a look began or ended.
            cx.observe_global::<McpCatalog>(|_, cx| cx.notify()),
            // An install, a removal, a switch; here or in another window.
            cx.observe_global::<AppConfig>(|page, cx| {
                page.codex = codex_current(cx);
                cx.notify();
            }),
            // A test began or ended.
            cx.observe_global::<McpTests>(|_, cx| cx.notify()),
        ];
        let codex = codex_current(cx);
        LibraryPage {
            part: Part::Servers,
            search,
            skills,
            plugins,
            themes,
            workspace,
            codex,
            baseline: loaded(codex, cx),
            registry: Registry::default(),
            ask: app::ask_registry,
            _asking: None,
            _subscriptions: subscriptions,
        }
    }

    /// The search changed (#637): the MCP Registry is asked for it, once nothing more is typed
    /// for a moment. A search too short to ask shows nothing of the registry; an
    /// answer to a search that is no longer the field's is dropped.
    fn ask_registry(&mut self, cx: &mut Context<Self>) {
        let ask = self.ask;
        let query = self.search.read(cx).text(cx).trim().to_owned();
        self._asking = None;
        let Some(url) = mcp_registry::search_url(&query) else {
            self.registry = Registry::default();
            return;
        };
        if query == self.registry.asked && !self.registry.failed {
            // Back to what was answered: the question for what was typed between is dropped.
            self.registry.asking = false;
            return;
        }
        self.registry.asking = true;
        self._asking = Some(cx.spawn(async move |page, cx| {
            cx.background_executor().timer(ASK_AFTER).await;
            let answer = ask(url).recv().await.ok().flatten();
            let _ = page.update(cx, |page, cx| {
                let found = answer.as_deref().map(|a| mcp_registry::entries(a, &query));
                page.registry = Registry {
                    asked: query,
                    failed: found.is_none(),
                    found: found.unwrap_or_default(),
                    asking: false,
                };
                cx.notify();
            });
        }));
    }

    /// Shows `part` (#637); each part's search keeps what was typed.
    pub(super) fn show(&mut self, part: Part, cx: &mut Context<Self>) {
        self.part = part;
        match part {
            // The gallery's list, and a look at the website when the last is old (#942).
            Part::Themes => crate::theme_gallery::open(cx),
            // A theme tried there shows only there.
            _ => super::end_trial_soon(&self.workspace, cx),
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn search(&self) -> Entity<TextField> {
        self.search.clone()
    }

    #[cfg(test)]
    pub(super) fn search_of(&self, part: Part) -> Entity<TextField> {
        match part {
            Part::Servers => self.search.clone(),
            Part::Skills => self.skills.clone(),
            Part::Plugins => self.plugins.clone(),
            Part::Themes => self.themes.clone(),
        }
    }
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
    /// The ⓘ beside the name: its id and its text.
    tip: Option<(&'static str, &'static str)>,
    line: String,
    /// Where it is from, and the page that link opens.
    from: Option<(String, Option<String>)>,
    note: Option<(String, Rgba)>,
    /// What stands before the name: a gallery theme's picture (#942).
    lead: Option<AnyElement>,
}

impl Row {
    fn draw(self, ctrl: impl IntoElement, t: &ChromeTheme) -> AnyElement {
        let Row { selector, name, dot, tip, line, from, note, lead } = self;
        let title = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(px(tokens::UI_FONT_MD))
            .text_color(hsla(t.text))
            .child(name)
            .children(tip.map(|(id, text)| info_tip(id, text)));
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
            div().flex_none().mt(px(6.0)).size(px(7.0)).rounded_full().bg(hsla(colour))
        });
        let text = div().min_w(px(0.0)).flex_1().flex().flex_col().child(title);
        let text = text.children(line).children(from).children(note);
        div()
            .debug_selector(move || selector.clone())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(24.0))
            .px(px(14.0))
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
    let (opened, accent) = (page.clone(), hsla(t.accent));
    let tip = SharedString::from(format!("{tag}-tip"));
    let link = div()
        .id(SharedString::from(tag.clone()))
        .debug_selector(move || tag.clone())
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .cursor_pointer()
        .hover(move |s| s.text_color(accent))
        .on_click(move |_, _, cx| cx.open_url(&opened))
        .child(format!("{text} \u{2197}"));
    line.child(Tip::new(tip, page, link).min_w(px(0.0))).into_any_element()
}

/// A page as a row shows it: without its scheme and a slash at the end.
fn shown_page(page: &str) -> String {
    let page = page.trim_start_matches("https://").trim_start_matches("www.");
    page.trim_end_matches('/').to_owned()
}

/// What an entry of a list says once agents get it.
fn active_mark(t: &ChromeTheme) -> AnyElement {
    let mark = div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.accent));
    mark.child("\u{2713} Active").into_any_element()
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
        .gap(px(6.0))
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text_dim))
        .child(div().text_color(hsla(t.text)).child(found))
        .child("\u{b7}")
        .child(list)
        .child(info_tip(tip.0, tip.1));
    div()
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

/// What agents load from the library: the servers, the skills, the plugins and Manifold's own
/// tools, and whether Codex's config is current. Changed since the page showed, the agents that
/// run already need a restart for it.
type Loaded = (Vec<Option<serde_json::Value>>, bool);

fn loaded(codex: bool, cx: &App) -> Loaded {
    let settings = crate::config::settings(cx);
    let keys = [library::KEY, Kind::Skill.key(), Kind::Plugin.key(), "agentTools"];
    (keys.iter().map(|key| settings.and_then(|s| s.get(*key)).cloned()).collect(), codex)
}

const RESTART_TIP: &str = "Claude Code, Codex and OpenCode load their MCP servers, skills and \
                           plugins when they start: a new pane has the change at once, an agent \
                           that runs already after a restart. Codex takes a server only after \
                           its Update.";

/// Asks to restart the agents that run, once something they load changed; ✕ puts it away.
fn restart_notice(page: WeakEntity<LibraryPage>, t: &ChromeTheme) -> Div {
    let close = IconButton::new("lib-restart-close", IconKind::Nav, "\u{2715}");
    let close = close.on_press(move |_, _, cx| {
        let _ = page.update(cx, |page, cx| {
            page.baseline = loaded(page.codex, cx);
            cx.notify();
        });
    });
    let said = div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text))
        .child("Restart running agents to load the change")
        .child(info_tip("lib-restart-tip", RESTART_TIP));
    div()
        .debug_selector(|| "lib-restart".into())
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
        .child(tagged("lib-restart-close", close))
}

/// "Needs Node.js" where this computer has none.
fn lacking(needs: Option<&'static str>, missing: &[&'static str]) -> Option<String> {
    let needs = needs.filter(|n| missing.contains(n))?;
    Some(format!("Needs {needs}, not found here"))
}

fn id_of(kind: &str, id: &str) -> SharedString {
    SharedString::from(format!("{kind}-{id}"))
}

/// `el` under a name a test finds it by.
fn tagged(name: impl Into<String>, el: impl IntoElement) -> Div {
    let name = name.into();
    div().flex_none().debug_selector(move || name.clone()).child(el)
}

impl LibraryPage {
    /// Manifold's own tools: installed from the start, removed only through the warning.
    fn manifold_row(&self, t: &ChromeTheme, cx: &App) -> AnyElement {
        let on = setting(cx, "agentTools", true);
        let ctrl = if on {
            let remove = Button::new("set-mcp-manifold-remove", "Remove\u{2026}")
                .size(Size::Compact)
                .variant(ButtonVariant::Ghost)
                .on_press(|_, window, cx| ask_remove_manifold(window, cx));
            let remove = tagged("set-mcp-manifold-remove", remove);
            div().flex().items_center().gap(px(8.0)).child(dim("Built in", t)).child(remove)
        } else {
            let back = Button::new("set-mcp-manifold-add", "Add back")
                .size(Size::Compact)
                .variant(ButtonVariant::Primary)
                .on_press(|_, _, cx| set_setting(cx, "agentTools", json!(true)));
            let back = tagged("set-mcp-manifold-add", back);
            div().flex().items_center().gap(px(8.0)).child(dim("Removed", t)).child(back)
        };
        let words = row_of("set-mcp-manifold");
        let row = Row {
            selector: "mcp-manifold".into(),
            name: words.label.into(),
            dot: Some(if on { t.accent } else { t.text_faint }),
            tip: words.tip.map(|tip| ("set-mcp-manifold", tip)),
            line: words.desc.unwrap_or_default().into(),
            ..Row::default()
        };
        spot("set-mcp-manifold", row.draw(ctrl, t))
    }

    /// An installed server: its switch, and Test, Edit and Remove. Under its line its page, then
    /// the result of its last test, or what it needs and this computer lacks.
    fn server_row(
        server: &Server,
        page: Option<String>,
        missing: &[&'static str],
        test: Option<&Option<Verdict>>,
        t: &ChromeTheme,
    ) -> AnyElement {
        let (id, name) = (server.id.clone(), server.name.clone());
        let switch_id = id.clone();
        let switch = Switch::new(id_of("mcp-on", &id), server.on)
            .on_toggle(move |on, _, cx| app::switch(cx, &switch_id, *on));
        let text = |kind: &str, label: &'static str| {
            Button::new(id_of(kind, &server.id), label).variant(ButtonVariant::Text)
        };
        let tested = server.clone();
        let testing = test == Some(&None);
        let test_button = text("mcp-test", "Test")
            .disabled(testing)
            .on_press(move |_, _, cx| app::test(cx, &tested));
        let edited = server.clone();
        let edit = text("mcp-edit", "Edit")
            .on_press(move |_, window, cx| ask_edit(edited.clone(), window, cx));
        let remove = text("mcp-remove", "Remove")
            .on_press(move |_, window, cx| ask_remove(id.clone(), name.clone(), window, cx));
        let ctrl = div()
            .flex()
            .items_center()
            .gap(px(2.0))
            .child(div().mr(px(6.0)).child(tagged(format!("mcp-on-{}", server.id), switch)))
            .child(tagged(format!("mcp-test-{}", server.id), test_button))
            .child(tagged(format!("mcp-edit-{}", server.id), edit))
            .child(tagged(format!("mcp-remove-{}", server.id), remove));
        let note = match test {
            Some(None) => Some(("Testing\u{2026}".to_owned(), t.text_dim)),
            Some(Some(verdict)) if verdict.ok() => Some((verdict.line(), t.accent)),
            Some(Some(verdict)) => Some((verdict.line(), t.warning)),
            None => lacking(server.needs(), missing).map(|w| (w, t.warning)),
        };
        let row = Row {
            selector: format!("mcp-server-{}", server.id),
            name: server.name.clone(),
            dot: Some(if server.on { t.accent } else { t.text_faint }),
            line: server.line(),
            from: page.map(|page| (shown_page(&page), Some(page))),
            note,
            ..Row::default()
        };
        row.draw(ctrl, t)
    }

    /// An entry of the list or the registry: what it is, where it is from, and Install; once
    /// installed, whether agents get it. `on`: installed, and switched on or not.
    fn entry_row(
        entry: &Entry,
        on: Option<bool>,
        missing: &[&'static str],
        t: &ChromeTheme,
    ) -> AnyElement {
        let what = match entry.needs() {
            Some(needs) => format!("Runs {} \u{b7} needs {needs}", entry.line()),
            None => format!("At {}", entry.line()),
        };
        let tip = info_tip(id_of("mcp-tip", &entry.id), what);
        let action = match on {
            Some(true) => active_mark(t),
            Some(false) => dim("Installed, off", t).into_any_element(),
            None => {
                let entry_for = entry.clone();
                let install = Button::new(id_of("mcp-install", &entry.id), "Install\u{2026}")
                    .size(Size::Compact)
                    .on_press(move |_, window, cx| {
                        ask_install(entry_for.clone(), window, cx);
                    });
                tagged(format!("mcp-install-{}", entry.id), install).into_any_element()
            }
        };
        let ctrl = div().flex().items_center().gap(px(8.0)).child(tip).child(action);
        let warning = lacking(entry.needs(), missing).filter(|_| on.is_none());
        // The registry's entries are their publishers': the line says so before any install.
        let registry = entry.category == mcp_registry::CATEGORY;
        let (page, theirs) = (entry.homepage.clone(), mcp_registry::from_line(entry));
        let from = match (page.as_deref().map(shown_page), registry) {
            (Some(shown), true) => Some(format!("{theirs} \u{b7} {shown}")),
            (None, true) => Some(theirs),
            (shown, false) => shown,
        };
        let row = Row {
            selector: format!("mcp-entry-{}", entry.id),
            name: entry.name.clone(),
            line: entry.description.clone(),
            from: from.map(|text| (text, page)),
            note: warning.map(|w| (w, t.warning)),
            ..Row::default()
        };
        row.draw(ctrl, t)
    }
}

impl Render for LibraryPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let parts = parts(manifold_core::flags::Flags::this_build().gallery);
        // Each part says how many of its own agents get (themes: are installed): none, and it
        // says nothing.
        let counts = [
            active_servers(cx),
            crate::library_items::installed(cx, Kind::Skill).len(),
            crate::library_items::installed(cx, Kind::Plugin).len(),
            crate::theme_gallery::installed(cx).len(),
        ];
        let shown = self.part;
        let options: Vec<(String, bool)> = parts
            .iter()
            .zip(counts)
            .map(|((label, part), n)| match n {
                0 => (label.to_string(), *part == shown),
                n => (format!("{label} {n}"), *part == shown),
            })
            .collect();
        let page = cx.weak_entity();
        let pick = manifold_ui::segmented("set-mcp-part", &options, &t, move |i, _, cx| {
            let _ = page.update(cx, |page, cx| page.show(parts[i].1, cx));
        });
        let changed = loaded(self.codex, cx) != self.baseline;
        let restart = changed.then(|| restart_notice(cx.weak_entity(), &t));
        let body = match shown {
            Part::Servers => self.servers(cx),
            Part::Skills => items::part(Kind::Skill, &self.skills, &t, cx),
            Part::Plugins => items::part(Kind::Plugin, &self.plugins, &t, cx),
            Part::Themes => themes::part(&self.themes, self.workspace.clone(), &t, cx),
        };
        div().child(card(vec![irow("set-mcp-part", pick, &t)], &t)).children(restart).child(body)
    }
}

/// How many servers agents get: the ones switched on, and Manifold's own while they are there.
fn active_servers(cx: &App) -> usize {
    let on = app::servers(cx).iter().filter(|s| s.on).count();
    on + usize::from(setting(cx, "agentTools", true))
}

impl LibraryPage {
    /// The servers' part: what agents get (Manifold's own tools first) with a server of your own
    /// and the import beside it, which agents get them, and the list to add from with its search.
    fn servers(&mut self, cx: &mut Context<Self>) -> Div {
        let t = *chrome(cx);
        let servers = app::servers(cx);
        let Some(state) = cx.try_global::<McpCatalog>() else { return div() };
        let missing = state.missing.clone();
        let tests = cx.try_global::<McpTests>();
        // An installed server's page: its list entry's.
        let page_of = |server: &Server| {
            let listed =
                state.catalog.entries.iter().find(|e| server.catalog.as_ref() == Some(&e.id));
            listed.and_then(|e| e.homepage.clone())
        };
        let mut installed = vec![self.manifold_row(&t, cx)];
        installed.extend(servers.iter().map(|s| {
            let test = tests.and_then(|tests| tests.of(&s.id));
            Self::server_row(s, page_of(s), &missing, test, &t)
        }));
        let custom = Button::new("set-mcp-custom-add", "Add custom\u{2026}")
            .size(Size::Compact)
            .on_press(|_, window, cx| {
                ask_custom(window, cx);
            });
        let custom = tagged("set-mcp-custom-add", custom);
        let import = Button::new("set-mcp-import-open", "Import\u{2026}")
            .size(Size::Compact)
            .on_press(|_, window, cx| ask_import(window, cx));
        let import = tagged("set-mcp-import-open", import);
        // Codex's servers live in its own file: written on a click, and only where it differs.
        let page = cx.weak_entity();
        let codex = match self.codex {
            true => dim("Up to date", &t).into_any_element(),
            false => {
                let update = Button::new("set-mcp-codex-update", "Update")
                    .size(Size::Compact)
                    .on_press(move |_, window, cx| {
                        crate::workspace::agent_asks::add_to_codex(window, cx);
                        let _ = page.update(cx, |page, cx| {
                            page.codex = codex_current(cx);
                            cx.notify();
                        });
                    });
                tagged("set-mcp-codex-update", update).into_any_element()
            }
        };
        // The index's rows of this part, each where the search finds it, with its ⓘ.
        let note = |id: &'static str, text: &'static str, ctrl: Option<AnyElement>| {
            let tip = row_of(id).tip.map(|tip| info_tip(id, tip));
            let line = div().flex().items_center().gap(px(6.0)).child(dim(text, &t));
            spot(id, line.children(tip).children(ctrl))
        };
        let mine = div()
            .mb(px(6.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(spot("set-mcp-custom", custom))
            .child(spot("set-mcp-import", import));
        let active = format!("Active \u{b7} {}", active_servers(cx));
        let head = div()
            .flex()
            .items_end()
            .justify_between()
            .child(eyebrow(&active, false, &t))
            .child(mine);
        let agents = div()
            .mt(px(8.0))
            .mx(px(2.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(note("set-mcp-agents", "Claude Code, OpenCode and agent panes get them", None))
            .child(note("set-mcp-codex", "Codex", Some(codex)));
        let refresh = library::FETCH_LISTS.then(|| {
            Button::new("set-mcp-refresh", "Refresh")
                .size(Size::Compact)
                .variant(ButtonVariant::Ghost)
                .disabled(state.looking)
                .on_press(|_, _, cx| app::refresh(cx))
        });
        let refresh = div().children(refresh);
        // The catalog under its categories, in the list's order, without what the search hides.
        let query = self.search.read(cx).text(cx).to_string();
        let has = |entry: &Entry| {
            servers.iter().find(|s| s.catalog.as_deref() == Some(&entry.id)).map(|s| s.on)
        };
        let matching: Vec<&Entry> =
            state.catalog.entries.iter().filter(|e| e.matches(&query)).collect();
        let mut categories: Vec<(&str, Vec<AnyElement>)> = Vec::new();
        for &entry in &matching {
            let row = Self::entry_row(entry, has(entry), &missing, &t);
            match categories.iter_mut().find(|(name, _)| *name == entry.category) {
                Some((_, rows)) => rows.push(row),
                None => categories.push((&entry.category, vec![row])),
            }
        }
        let faint = |name: &'static str, text: &'static str| {
            div()
                .debug_selector(move || name.into())
                .mt(px(14.0))
                .mx(px(2.0))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
                .child(text)
        };
        let none = categories.is_empty().then(|| faint("mcp-none", "No server matches"));
        // What the MCP Registry has for the search (#637), under the list's own. Its entries are
        // their publishers': the caption says so, each row, and the install dialog again.
        let asked = mcp_registry::search_url(&query).is_some();
        let theirs: Vec<&Entry> = self
            .registry
            .found
            .iter()
            // One the list has already shows there.
            .filter(|e| !state.catalog.entries.iter().any(|listed| listed.id == e.id))
            .collect();
        let registry = asked.then(|| {
            let rows: Vec<AnyElement> =
                theirs.iter().map(|&e| Self::entry_row(e, has(e), &missing, &t)).collect();
            let caption = div()
                .debug_selector(|| "mcp-registry".into())
                .mt(px(20.0))
                .mb(px(6.0))
                .mx(px(2.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(px(tokens::UI_FONT_XS))
                .font_weight(FontWeight::MEDIUM)
                .text_color(hsla(t.text_dim))
                .child(mcp_registry::CATEGORY)
                .child(info_tip(
                    "mcp-registry-tip",
                    "The official list of MCP servers, which anyone publishes to: far more than \
                     Manifold's own list, and not reviewed by Manifold. A search asks \
                     registry.modelcontextprotocol.io with what you typed.",
                ));
            let state = match (self.registry.asking, self.registry.failed, rows.is_empty()) {
                (true, ..) => Some(faint("mcp-registry-asking", "Searching the registry\u{2026}")),
                (false, true, _) => {
                    Some(faint("mcp-registry-failed", "The registry did not answer"))
                }
                (false, false, true) => Some(faint("mcp-registry-none", "Nothing in the registry")),
                (false, false, false) => None,
            };
            let list = (!rows.is_empty() && !self.registry.asking).then(|| card(rows, &t));
            div().child(caption).children(list).children(state.map(|s| s.mt(px(6.0))))
        });
        let available = categories.into_iter().map(|(name, rows)| {
            let caption = div()
                .mt(px(14.0))
                .mb(px(6.0))
                .mx(px(2.0))
                .text_size(px(tokens::UI_FONT_XS))
                .font_weight(FontWeight::MEDIUM)
                .text_color(hsla(t.text_dim))
                .child(name.to_owned());
            div().child(caption).child(card(rows, &t))
        });
        // How many the list has, or how many the search found in it and in the registry.
        let in_registry = match asked && !self.registry.asking && !self.registry.failed {
            true => format!(" \u{b7} {} in the MCP Registry", theirs.len()),
            false => String::new(),
        };
        let found = match query.trim() {
            "" => format!("{} servers", state.catalog.entries.len()),
            _ => format!("{} found{in_registry}", matching.len()),
        };
        let tip = (SharedString::from("set-mcp-list"), row_of("set-mcp-list").tip.unwrap_or(""));
        let list = found_line("mcp-found".into(), found, state.line(), tip, refresh, &t);
        div()
            .child(head)
            .child(card(installed, &t))
            .child(agents)
            .child(eyebrow("Add", false, &t))
            .child(self.search.clone())
            .child(spot("set-mcp-list", list))
            .children(available)
            .children(none)
            .children(registry)
    }
}

/// The warnings before Manifold's own tools go: each thing that stops working, a line of its own.
struct ManifoldWarning;

impl Render for ManifoldWarning {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let lines = WITHOUT_MANIFOLD.iter().map(|line| {
            div()
                .flex()
                .gap(px(8.0))
                .child(div().flex_none().text_color(hsla(t.warning)).child("\u{2022}"))
                .child(div().min_w(px(0.0)).child(*line))
        });
        div()
            .debug_selector(|| "mcp-manifold-warning".into())
            .mb(px(12.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text))
            .child(
                div()
                    .text_color(hsla(t.text_dim))
                    .child("They are what makes an agent part of Manifold. Without them:"),
            )
            .children(lines)
            .child(
                div()
                    .mt(px(4.0))
                    .text_color(hsla(t.text_dim))
                    .child("Nothing else is deleted, and you can add them back here."),
            )
    }
}

/// Removing Manifold's own tools: only "Remove anyway" does it, Keep is the default and what Esc
/// chooses.
pub(super) fn ask_remove_manifold(window: &mut Window, cx: &mut App) {
    let keep = Choice::new("Keep", ChoiceKind::Primary, false);
    let remove = Choice::new("Remove anyway", ChoiceKind::Danger, true);
    let mut opts = DialogOptions::new("Remove Manifold's own tools?", vec![keep, remove]);
    opts.content = Some(cx.new(|_| ManifoldWarning).into());
    opts.width = 420.0;
    open_dialog(window, cx, opts, |remove, _, cx| {
        if remove {
            set_setting(cx, "agentTools", json!(false));
        }
    });
}

fn ask_remove(id: String, name: String, window: &mut Window, cx: &mut App) {
    let title = format!("Remove {name}?");
    let body = "Agents started from now on no longer have it. A key stored for it is deleted.";
    confirm(window, cx, title, body, "Remove", "Cancel", move |remove, _, cx| {
        if remove {
            app::remove(cx, &id);
        }
    });
}

fn field_label(text: impl Into<SharedString>, t: &ChromeTheme) -> Div {
    div()
        .mb(px(6.0))
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text_dim))
        .child(text.into())
}

fn error_line(error: Option<SharedString>, t: &ChromeTheme) -> Option<Div> {
    error.map(|e| div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.danger)).child(e))
}

/// What runs, shown before the user agrees: the command or the address, whole, wrapped.
fn shown_command(caption: &'static str, line: String, t: &ChromeTheme) -> Div {
    div().child(field_label(caption, t)).child(
        div()
            .debug_selector(|| "mcp-command".into())
            .px(px(10.0))
            .py(px(8.0))
            .bg(hsla(t.bg))
            .border_1()
            .border_color(hsla(t.border))
            .rounded(manifold_ui::rpx(tokens::RADIUS_SM))
            .font_family(mono_font())
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text))
            .child(line),
    )
}

/// The install dialog of a catalog entry: what it runs, and a field for each thing it asks for.
pub(super) struct InstallForm {
    entry: Entry,
    /// The installed server this dialog edits (#631); `None`: it installs the entry.
    editing: Option<Server>,
    fields: Vec<Entity<TextField>>,
    lacking: Option<String>,
    error: Option<SharedString>,
}

impl InstallForm {
    /// `editing`: the installed server to change; its fields start with what was entered apart
    /// from keys, and a key's field says that one is stored.
    fn new(entry: Entry, editing: Option<Server>, cx: &mut Context<Self>) -> Self {
        let typed = editing.as_ref().map(|s| library::typed_values(&entry, s)).unwrap_or_default();
        let stored = editing.as_ref().map(library::stored_variables).unwrap_or_default();
        let fields: Vec<Entity<TextField>> = entry
            .inputs
            .iter()
            .map(|input| {
                let was = typed.iter().find(|(k, _)| *k == input.key).map(|(_, v)| v.clone());
                let kept = input.secret && stored.contains(&input.key);
                let hint = match kept {
                    true => "Stored \u{b7} leave empty to keep it".to_owned(),
                    false => input.hint.clone().unwrap_or_default(),
                };
                let opts = TextFieldOptions {
                    placeholder: hint.into(),
                    // An edit shows what is there, not the catalog's default over it.
                    initial: match (&editing, was) {
                        (_, Some(was)) => was.into(),
                        (Some(_), None) => "".into(),
                        (None, None) => input.default.clone().into(),
                    },
                    masked: input.secret,
                    ..Default::default()
                };
                cx.new(|cx| TextField::new(opts, cx))
            })
            .collect();
        let missing = cx.try_global::<McpCatalog>().map(|s| s.missing.clone()).unwrap_or_default();
        let lacking = lacking(entry.needs(), &missing);
        // The command shown follows what is typed.
        for field in &fields {
            cx.observe(field, |_, _, cx| cx.notify()).detach();
        }
        InstallForm { entry, editing, fields, lacking, error: None }
    }

    #[cfg(test)]
    pub(super) fn field(&self, at: usize) -> Entity<TextField> {
        self.fields[at].clone()
    }

    /// What is typed in each field, by its input's key.
    fn values(&self, cx: &App) -> Vec<(String, String)> {
        let typed = self.fields.iter().map(|f| f.read(cx).text(cx).to_string());
        self.entry.inputs.iter().map(|i| i.key.clone()).zip(typed).collect()
    }

    /// Installs the entry with what was typed; the reason when it is refused.
    fn install(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let values = self.values(cx);
        if let Some(server) = &self.editing {
            let next = library::edited(&self.entry, &values, server, |key| app::seal(cx, key))?;
            app::replace(cx, next);
            return Ok(());
        }
        let planned = library::plan(&self.entry, &values)?;
        let id = library::unique_id(&self.entry.id, &app::servers(cx));
        let catalog = Some(self.entry.id.clone());
        let server =
            planned.server(id, self.entry.name.clone(), catalog, |key| app::seal(cx, key))?;
        app::add(cx, server);
        Ok(())
    }
}

impl Render for InstallForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let address = matches!(self.entry.run, EntryRun::Url(_));
        let caption = if address { "Connects to" } else { "Runs on this computer" };
        let note = match (address, self.entry.inputs.iter().any(|i| i.secret)) {
            (true, _) => "Your agent asks you to sign in when it first uses it.",
            (false, true) => "Keys are stored encrypted, on this device only.",
            (false, false) if self.editing.is_some() => {
                "Agents started from now on get the change."
            }
            (false, false) => "Every agent started in Manifold from now on has it.",
        };
        let fields = self.entry.inputs.iter().zip(&self.fields).map(|(input, field)| {
            div().child(field_label(input_label(input), &t)).child(field.clone())
        });
        let small = |text: String, color| {
            div().text_size(px(tokens::UI_FONT_XS)).text_color(color).child(text)
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .mb(px(12.0))
            .child(dim(self.entry.description.clone(), &t))
            .child(shown_command(caption, library::preview(&self.entry, &self.values(cx)), &t))
            .children((self.entry.category == mcp_registry::CATEGORY).then(|| {
                div()
                    .debug_selector(|| "mcp-unreviewed".into())
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.warning))
                    .child(mcp_registry::whose(&self.entry))
            }))
            .children(self.lacking.clone().map(|w| small(w, hsla(t.warning))))
            .children(fields)
            .child(small(note.into(), hsla(t.text_faint)))
            .children(error_line(self.error.clone(), &t))
    }
}

/// A field's caption in the install dialog: a variable says its name, so what the server is
/// given is never hidden behind a label (a default filled in included).
fn input_label(input: &library::Input) -> String {
    // A registry's input is labelled with its name already.
    let named = match input.arg || input.label == input.key {
        true => input.label.clone(),
        false => format!("{} \u{b7} {}", input.label, input.key),
    };
    match input.required {
        true => named,
        false => format!("{named} \u{b7} optional"),
    }
}

/// The dialog that installs `entry`: nothing is stored before its "Install".
pub(super) fn ask_install(entry: Entry, window: &mut Window, cx: &mut App) -> Entity<InstallForm> {
    install_dialog(entry, None, window, cx)
}

/// The install dialog, or with `editing` the same dialog as an installed server's edit.
fn install_dialog(
    entry: Entry,
    editing: Option<Server>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<InstallForm> {
    let (title, done) = match &editing {
        Some(server) => (format!("Edit {}", server.name), "Save"),
        None => (format!("Install {}", entry.name), "Install"),
    };
    let form = cx.new(|cx| InstallForm::new(entry, editing, cx));
    let check = form.clone();
    let mut install = Choice::new(done, ChoiceKind::Primary, true);
    install.validate = Some(Rc::new(move |_: &mut Window, cx: &mut App| {
        let Err(why) = check.update(cx, |form, cx| form.install(cx)) else { return true };
        check.update(cx, |form, cx| {
            form.error = Some(why.into());
            cx.notify();
        });
        false
    }));
    let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
    let mut opts = DialogOptions::new(title, vec![cancel, install]);
    opts.content = Some(form.clone().into());
    opts.close_button = true;
    opts.focus = 1;
    opts.focus_view = form.read(cx).fields.first().map(|f| f.focus_handle(cx));
    opts.width = 440.0;
    open_dialog(window, cx, opts, |_, _, _| {});
    form
}

/// The install dialog of the catalog's entry `id`, for a script; nothing for an id it lacks.
pub(super) fn ask_install_by_id(id: &str, window: &mut Window, cx: &mut App) {
    let catalog = cx.try_global::<McpCatalog>().map(|state| &state.catalog);
    let entry = catalog.and_then(|c| c.entries.iter().find(|e| e.id == id)).cloned();
    if let Some(entry) = entry {
        ask_install(entry, window, cx);
    }
}

/// "Add custom…": a name, a command line or an address, and the variables it needs.
pub(super) struct CustomForm {
    /// The installed server this dialog edits (#631); `None`: it adds one.
    editing: Option<Server>,
    name: Entity<TextField>,
    target: Entity<TextField>,
    env: Entity<TextArea>,
    error: Option<SharedString>,
}

impl CustomForm {
    /// `editing`: the installed server to change, its name and what it runs filled in. Its
    /// variables are never shown: the field names them and keeps them while it stays empty.
    fn new(editing: Option<Server>, cx: &mut Context<Self>) -> Self {
        let field = |placeholder: &'static str, initial: String, cx: &mut Context<Self>| {
            let opts = TextFieldOptions {
                placeholder: placeholder.into(),
                initial: initial.into(),
                ..Default::default()
            };
            cx.new(|cx| TextField::new(opts, cx))
        };
        let stored = editing.as_ref().map(library::stored_variables).unwrap_or_default();
        let env = cx.new(|cx| {
            let mut area = TextArea::new(3, "", cx).look(AreaLook::Settings);
            let hint = match stored.is_empty() {
                true => "API_KEY=\u{2026}".to_owned(),
                false => format!("Stored: {}. Leave empty to keep them.", stored.join(", ")),
            };
            area.set_placeholder(hint.into(), cx);
            area
        });
        let name = editing.as_ref().map(|s| s.name.clone()).unwrap_or_default();
        let target = editing.as_ref().map(library::edit_target).unwrap_or_default();
        CustomForm {
            name: field("My server", name, cx),
            target: field("npx -y my-mcp-server   or   https://\u{2026}", target, cx),
            env,
            editing,
            error: None,
        }
    }

    #[cfg(test)]
    pub(super) fn fill(form: &Entity<Self>, name: &str, target: &str, cx: &mut App) {
        let (name_field, target_field) = (form.read(cx).name.clone(), form.read(cx).target.clone());
        name_field.update(cx, |f, cx| f.set_text(name, cx));
        target_field.update(cx, |f, cx| f.set_text(target, cx));
    }

    fn add(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let name = self.name.read(cx).text(cx).to_string();
        let target = self.target.read(cx).text(cx).to_string();
        let env = self.env.read(cx).text(cx).to_string();
        if let Some(server) = &self.editing {
            let seal = |key: &str| app::seal(cx, key);
            let next = library::custom_edited(server, &name, &target, &env, seal)?;
            app::replace(cx, next);
            return Ok(());
        }
        let (name, planned) = library::custom(&name, &target, &env)?;
        let id = library::unique_id(&library::slug(&name), &app::servers(cx));
        let server = planned.server(id, name, None, |key| app::seal(cx, key))?;
        app::add(cx, server);
        Ok(())
    }
}

impl Render for CustomForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .mb(px(12.0))
            .child(div().child(field_label("Name", &t)).child(self.name.clone()))
            .child(div().child(field_label("Command or address", &t)).child(self.target.clone()))
            .child(
                div()
                    .child(field_label("Variables \u{b7} optional, one NAME=value per line", &t))
                    .child(self.env.clone()),
            )
            .child(
                div()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint))
                    .child("Variables are stored encrypted, on this device only."),
            )
            .children(error_line(self.error.clone(), &t))
    }
}

pub(super) fn ask_custom(window: &mut Window, cx: &mut App) -> Entity<CustomForm> {
    custom_dialog(None, window, cx)
}

/// The custom dialog, or with `editing` the same dialog as an installed server's edit.
fn custom_dialog(editing: Option<Server>, window: &mut Window, cx: &mut App) -> Entity<CustomForm> {
    let (title, done) = match &editing {
        Some(server) => (format!("Edit {}", server.name), "Save"),
        None => ("Add a custom server".to_owned(), "Add server"),
    };
    let form = cx.new(|cx| CustomForm::new(editing, cx));
    let check = form.clone();
    let mut add = Choice::new(done, ChoiceKind::Primary, true);
    add.validate = Some(Rc::new(move |_: &mut Window, cx: &mut App| {
        let Err(why) = check.update(cx, |form, cx| form.add(cx)) else { return true };
        check.update(cx, |form, cx| {
            form.error = Some(why.into());
            cx.notify();
        });
        false
    }));
    let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
    let mut opts = DialogOptions::new(title, vec![cancel, add]);
    opts.content = Some(form.clone().into());
    opts.close_button = true;
    opts.focus = 1;
    opts.focus_view = Some(form.read(cx).name.focus_handle(cx));
    opts.width = 440.0;
    open_dialog(window, cx, opts, |_, _, _| {});
    form
}

/// An installed server's Edit (#631): the dialog it was installed with, when the catalog still
/// has its entry and that entry asks for something; else the custom dialog.
pub(super) fn ask_edit(server: Server, window: &mut Window, cx: &mut App) {
    // The catalog's dialog only while the list still makes what is stored (#630).
    let catalog = cx.try_global::<McpCatalog>().map(|state| &state.catalog);
    let entry = catalog.and_then(|c| library::edit_entry(c, &server)).cloned();
    match entry {
        Some(entry) => {
            install_dialog(entry, Some(server), window, cx);
        }
        None => {
            custom_dialog(Some(server), window, cx);
        }
    }
}

/// Server `id`'s Edit, for a script; nothing for an id that is not installed.
pub(super) fn ask_edit_by_id(id: &str, window: &mut Window, cx: &mut App) {
    if let Some(server) = app::servers(cx).into_iter().find(|s| s.id == id) {
        ask_edit(server, window, cx);
    }
}

/// A list of things to tick in a dialog: each a checkbox with its name and a line under it.
fn tick_list(
    name: &'static str,
    rows: impl Iterator<Item = (String, String, bool)>,
    toggle: impl Fn(usize, bool, &mut App) + Clone + 'static,
) -> Div {
    let rows = rows.enumerate().map(|(at, (title, line, ticked))| {
        let toggle = toggle.clone();
        let id = SharedString::from(format!("{name}-{at}"));
        let selector = format!("{name}-{at}");
        let boxed = Checkbox::new(id, ticked)
            .title(title)
            .subline(line)
            .dense()
            .on_toggle(move |on, _, cx| toggle(at, *on, cx));
        div().debug_selector(move || selector.clone()).child(boxed)
    });
    div().flex().flex_col().gap(px(8.0)).children(rows)
}

/// The import dialog (#631): the servers other apps have on this computer, app by app, each
/// with what it runs. Only what is ticked is installed.
pub(super) struct ImportForm {
    apps: Vec<OtherApp>,
    /// Per app, per server found: whether it is ticked.
    ticked: Vec<Vec<bool>>,
    error: Option<SharedString>,
}

impl ImportForm {
    /// Everything is ticked but a server whose name one installed here has already.
    fn new(apps: Vec<OtherApp>, cx: &mut Context<Self>) -> Self {
        let installed = app::servers(cx);
        let new = |found: &Found| !installed.iter().any(|s| s.id == library::slug(&found.name));
        let ticked = apps.iter().map(|a| a.import.found.iter().map(new).collect()).collect();
        ImportForm { apps, ticked, error: None }
    }

    /// Installs what is ticked; the reason when nothing is, or when one cannot be stored.
    fn import(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let chosen: Vec<Found> = self
            .apps
            .iter()
            .zip(&self.ticked)
            .flat_map(|(app, ticked)| app.import.found.iter().zip(ticked))
            .filter(|(_, ticked)| **ticked)
            .map(|(found, _)| found.clone())
            .collect();
        if chosen.is_empty() {
            return Err("Tick at least one server.".into());
        }
        app::import(cx, &chosen).map(|_| ())
    }
}

impl Render for ImportForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let this = cx.weak_entity();
        let apps = self.apps.iter().zip(&self.ticked).enumerate().map(|(at, (app, ticked))| {
            let this = this.clone();
            let rows = app.import.found.iter().zip(ticked);
            let rows =
                rows.map(|(found, ticked)| (found.name.clone(), found.planned.line(), *ticked));
            let list =
                tick_list(IMPORT_ROWS[at.min(IMPORT_ROWS.len() - 1)], rows, move |row, on, cx| {
                    let _ = this.update(cx, |form, cx| {
                        form.ticked[at][row] = on;
                        form.error = None;
                        cx.notify();
                    });
                });
            let left_out = (app.import.left_out > 0).then(|| {
                let text = match app.import.left_out {
                    1 => "1 more cannot be taken over: it needs a header or a token there.".into(),
                    n => format!(
                        "{n} more cannot be taken over: they need a header or a token there."
                    ),
                };
                div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint)).child(text)
            });
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(field_label(app.app, &t).mb(px(0.0)))
                .child(list)
                .children(left_out)
        });
        div()
            .debug_selector(|| "mcp-import".into())
            .flex()
            .flex_col()
            .gap(px(14.0))
            .mb(px(12.0))
            .children(apps)
            .child(
                div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint)).child(
                    "Their variables are stored encrypted here. The other apps keep theirs.",
                ),
            )
            .children(error_line(self.error.clone(), &t))
    }
}

/// The names the import dialog's lists go by, one per app shown.
const IMPORT_ROWS: [&str; 4] = ["mcp-import-0", "mcp-import-1", "mcp-import-2", "mcp-import-3"];

/// "Import…": what the other apps on this computer have, or a word that they have nothing.
pub(super) fn ask_import(window: &mut Window, cx: &mut App) {
    let apps = app::found_elsewhere();
    if apps.is_empty() {
        return toast_refused(
            window,
            cx,
            "No servers found in Claude Code, Claude Desktop, Cursor or Codex",
        );
    }
    ask_import_of(apps, window, cx);
}

/// The import dialog for what `apps` have.
pub(super) fn ask_import_of(
    apps: Vec<OtherApp>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ImportForm> {
    let form = cx.new(|cx| ImportForm::new(apps, cx));
    let check = form.clone();
    let mut import = Choice::new("Import", ChoiceKind::Primary, true);
    import.validate = Some(Rc::new(move |_: &mut Window, cx: &mut App| {
        let Err(why) = check.update(cx, |form, cx| form.import(cx)) else { return true };
        check.update(cx, |form, cx| {
            form.error = Some(why.into());
            cx.notify();
        });
        false
    }));
    let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
    let mut opts = DialogOptions::new("Import servers", vec![cancel, import]);
    opts.content = Some(form.clone().into());
    opts.close_button = true;
    opts.focus = 1;
    opts.width = 460.0;
    open_dialog(window, cx, opts, |_, _, _| {});
    form
}

/// A workspace's choice of servers (#631): all of them, or the ones ticked.
pub(in crate::workspace) struct ChoiceForm {
    workspace: String,
    servers: Vec<Server>,
    all: bool,
    ticked: Vec<bool>,
}

impl ChoiceForm {
    fn new(workspace: String, cx: &mut Context<Self>) -> Self {
        let servers = app::servers(cx);
        let choice = app::workspace_choice(cx, &workspace);
        let ticked = servers
            .iter()
            .map(|s| choice.as_ref().is_none_or(|choice| choice.contains(&s.id)))
            .collect();
        ChoiceForm { workspace, servers, all: choice.is_none(), ticked }
    }

    fn save(&self, cx: &mut App) {
        let ticked = self.servers.iter().zip(&self.ticked).filter(|(_, on)| **on);
        let ids: Vec<String> = ticked.map(|(s, _)| s.id.clone()).collect();
        app::set_workspace_choice(cx, &self.workspace, (!self.all).then_some(&ids[..]));
    }
}

impl Render for ChoiceForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let this = cx.weak_entity();
        let all = self.all;
        let pick = this.clone();
        let which =
            seg("mcp-choice-all", &[("All servers", all), ("Chosen", !all)], &t, move |i, cx| {
                let _ = pick.update(cx, |form, cx| {
                    form.all = i == 0;
                    cx.notify();
                });
            });
        let rows = self.servers.iter().zip(&self.ticked).map(|(server, ticked)| {
            let line = match server.on {
                true => server.line(),
                false => format!("Switched off \u{b7} {}", server.line()),
            };
            (server.name.clone(), line, *ticked)
        });
        let list = tick_list("mcp-choice", rows, move |row, on, cx| {
            let _ = this.update(cx, |form, cx| {
                form.ticked[row] = on;
                cx.notify();
            });
        });
        let small = |text: &'static str| {
            div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint)).child(text)
        };
        let none = self.servers.is_empty();
        div()
            .debug_selector(|| "mcp-choice".into())
            .flex()
            .flex_col()
            .gap(px(12.0))
            .mb(px(12.0))
            .child(div().flex().child(which))
            .when(!all && !none, |d| d.child(list))
            .when(none, |d| d.child(small("No servers installed yet: Settings, MCP library.")))
            .child(small(
                "For agents started in this workspace from now on. Manifold's own tools stay.",
            ))
    }
}

/// "MCP servers…" in a workspace's menu: which of the installed servers its agents get.
pub(in crate::workspace) fn ask_workspace_servers(
    workspace: String,
    name: &str,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ChoiceForm> {
    let form = cx.new(|cx| ChoiceForm::new(workspace, cx));
    let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
    let save = Choice::new("Save", ChoiceKind::Primary, true);
    let mut opts = DialogOptions::new(format!("MCP servers for {name}"), vec![cancel, save]);
    opts.content = Some(form.clone().into());
    opts.close_button = true;
    opts.focus = 1;
    opts.width = 440.0;
    let saved = form.clone();
    open_dialog(window, cx, opts, move |save, _, cx| {
        if save {
            saved.update(cx, |form, cx| form.save(cx));
        }
    });
    form
}

#[cfg(test)]
mod tests {
    use super::super::{Cat, OpenSettings, SettingsPanel, Spots};
    use super::*;
    use crate::mcp_library::OtherApp;
    use crate::workspace::Workspace;
    use manifold_core::mcp_library::{Run, SCHEMA};

    type Cx<'a> = &'a mut gpui::VisualTestContext;

    /// A window with Settings on the library's page.
    fn library(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<Workspace>, Entity<SettingsPanel>, Cx<'_>) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Library, cx)));
        draw(cx);
        (view, panel, cx)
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

    fn click(cx: Cx, name: &'static str) {
        draw(cx);
        let at = cx.debug_bounds(name).unwrap_or_else(|| panic!("{name} is not drawn"));
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    }

    /// A click on something of the page that may be under the fold (a catalog row, and how far
    /// down it is depends on what this computer lacks): scrolled into view first, as a user would.
    fn click_in(panel: &Entity<SettingsPanel>, cx: Cx, name: &'static str) {
        draw(cx);
        let at = cx.debug_bounds(name).unwrap_or_else(|| panic!("{name} is not drawn"));
        cx.update(|_, cx| {
            let scroll = &panel.read(cx).scroll;
            let (view, offset) = (scroll.bounds(), scroll.offset());
            if at.top() < view.top() || at.bottom() > view.bottom() {
                let y = offset.y - (at.top() - view.top()) + px(24.0);
                scroll.set_offset(gpui::point(offset.x, y.min(px(0.0))));
            }
        });
        click(cx, name);
        // Back to the top: what the test looks at next is there.
        cx.update(|_, cx| panel.read(cx).scroll.set_offset(gpui::Point::default()));
    }

    fn installed(cx: Cx) -> Vec<Server> {
        cx.update(|_, cx| app::servers(cx))
    }

    fn entry(cx: Cx, id: &str) -> Entry {
        cx.update(|_, cx| {
            let catalog = &cx.global::<McpCatalog>().catalog;
            catalog.entries.iter().find(|e| e.id == id).cloned().expect("in the bundled list")
        })
    }

    fn dialogs(view: &Entity<Workspace>, cx: Cx) -> usize {
        cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count())
    }

    /// #629: the page shows Manifold's own tools as installed and the catalog's servers as
    /// available, before any look at the website (a test's window asks no network).
    #[gpui::test]
    fn manifold_shows_installed_and_the_catalog_available(cx: &mut gpui::TestAppContext) {
        let (_view, _panel, cx) = library(cx);
        cx.update(|_, cx| {
            let state = cx.global::<McpCatalog>();
            assert_eq!(state.source, app::Source::Bundled);
            assert!(!state.looking, "a test's window looked at the network");
            let spots = cx.global::<Spots>().at.borrow();
            assert!(spots.contains_key("set-mcp-manifold"), "Manifold's own row is not drawn");
        });
        assert!(drawn(cx, "set-mcp-manifold-remove"), "installed: it can only be removed");
        assert!(!drawn(cx, "set-mcp-manifold-add"));
        for name in ["mcp-entry-obsidian", "mcp-entry-postman", "mcp-install-obsidian"] {
            assert!(drawn(cx, name), "{name} is not drawn");
        }
        assert!(installed(cx).is_empty());
    }

    /// #629: a server whose runner this computer lacks says which; one that has it says nothing.
    #[test]
    fn a_missing_runner_is_named() {
        let missing = ["Node.js", "Docker"];
        assert_eq!(
            lacking(Some("Node.js"), &missing).as_deref(),
            Some("Needs Node.js, not found here")
        );
        assert_eq!(lacking(Some("uv"), &missing), None);
        assert_eq!(lacking(None, &missing), None, "an address needs nothing here");
        assert_eq!(library::needs("npx"), Some("Node.js"));
    }

    /// #629: an install is the click on a dialog that shows the command; then the server is in
    /// the config, listed as installed, and the catalog's row offers no second install.
    #[gpui::test]
    fn an_install_shows_its_command_and_lists_the_server(cx: &mut gpui::TestAppContext) {
        let (view, panel, cx) = library(cx);
        click_in(&panel, cx, "mcp-install-time");
        assert_eq!(dialogs(&view, cx), 1, "the click installed without asking");
        assert!(drawn(cx, "mcp-command"), "the dialog does not show what runs");
        assert!(installed(cx).is_empty(), "stored before the user agreed");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(dialogs(&view, cx), 0);
        let servers = installed(cx);
        assert_eq!(servers.len(), 1);
        let time = &servers[0];
        assert_eq!(
            (time.id.as_str(), time.on, time.catalog.as_deref()),
            ("time", true, Some("time"))
        );
        assert_eq!(time.line(), "uvx mcp-server-time==2026.11.11");
        assert!(drawn(cx, "mcp-server-time"), "not listed as installed");
        assert!(!drawn(cx, "mcp-install-time"), "offered again");
        // Esc installs nothing.
        click_in(&panel, cx, "mcp-install-git");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(installed(cx).len(), 1);
    }

    /// #629: a key the server needs is asked for at the install; left empty, the dialog stays
    /// with the reason and nothing is stored.
    #[gpui::test]
    fn an_install_without_its_key_stays_open_and_says_why(cx: &mut gpui::TestAppContext) {
        let (view, _panel, cx) = library(cx);
        let obsidian = entry(cx, "obsidian");
        let form = cx.update(|window, cx| ask_install(obsidian, window, cx));
        draw(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(dialogs(&view, cx), 1, "the dialog closed");
        cx.update(|_, cx| {
            assert_eq!(form.read(cx).error.as_deref(), Some("API key is needed."));
        });
        assert!(installed(cx).is_empty());
        // Typed, the key is sealed or the install is refused: never stored in the clear. (This
        // window has no data folder, so no keystore.)
        cx.update(|_, cx| {
            let key = form.read(cx).field(0);
            key.update(cx, |f, cx| f.set_text("sk-secret", cx));
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let stored = cx.update(|_, cx| library::to_setting(&app::servers(cx)).to_string());
        assert!(!stored.contains("sk-secret"), "the key is in the config in the clear");
        cx.update(|_, cx| {
            let error = form.read(cx).error.clone().unwrap_or_default();
            assert!(error.contains("keystore"), "{error}");
        });
    }

    /// #629: switched off, a server stays listed and is no longer handed out; on again, it is.
    #[gpui::test]
    fn a_server_switched_off_stays_listed(cx: &mut gpui::TestAppContext) {
        let (_view, _panel, cx) = library(cx);
        let time = entry(cx, "time");
        cx.update(|window, cx| ask_install(time, window, cx));
        draw(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let live = |cx: Cx| -> Vec<bool> { installed(cx).iter().map(|s| s.on).collect() };
        assert_eq!(live(cx), [true]);
        click(cx, "mcp-on-time");
        assert_eq!(live(cx), [false]);
        assert!(drawn(cx, "mcp-server-time"), "switched off, it left the list");
        // No agent gets it: neither Claude Code's plugin nor OpenCode's config names it.
        let servers = installed(cx);
        assert!(!library::mcp_json(true, &servers).contains("time"));
        click(cx, "mcp-on-time");
        assert_eq!(live(cx), [true]);
        assert!(library::mcp_json(true, &installed(cx)).contains("\"time\""));
    }

    /// #629: a removal asks first; Cancel keeps the server, Remove takes it off the list.
    #[gpui::test]
    fn a_removed_server_is_gone(cx: &mut gpui::TestAppContext) {
        let (view, _panel, cx) = library(cx);
        let time = entry(cx, "time");
        cx.update(|window, cx| ask_install(time, window, cx));
        draw(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        click(cx, "mcp-remove-time");
        assert_eq!(dialogs(&view, cx), 1, "removed without asking");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(installed(cx).len(), 1, "Enter is Cancel");
        click(cx, "mcp-remove-time");
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        assert!(installed(cx).is_empty());
        assert!(!drawn(cx, "mcp-server-time"));
        assert!(drawn(cx, "mcp-install-time"), "it can be installed again");
    }

    /// #629: Manifold's own tools go only through the warning's "Remove anyway"; Enter and Esc
    /// keep them. Removed, the row offers "Add back", which brings them back.
    #[gpui::test]
    fn manifolds_own_tools_go_only_through_the_warning(cx: &mut gpui::TestAppContext) {
        let (view, _panel, cx) = library(cx);
        let on = |cx: Cx| cx.update(|_, cx| setting(cx, "agentTools", true));
        for keep in ["enter", "escape"] {
            click(cx, "set-mcp-manifold-remove");
            assert_eq!(dialogs(&view, cx), 1, "removed without a warning");
            assert!(
                drawn(cx, "mcp-manifold-warning"),
                "the dialog names nothing that stops working"
            );
            assert!(on(cx), "removed before the answer");
            cx.simulate_keystrokes(keep);
            cx.run_until_parked();
            assert!(on(cx), "{keep} removed them");
            assert_eq!(dialogs(&view, cx), 0);
        }
        click(cx, "set-mcp-manifold-remove");
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        assert!(!on(cx), "Remove anyway did not remove them");
        assert!(!drawn(cx, "set-mcp-manifold-remove"));
        click(cx, "set-mcp-manifold-add");
        assert!(on(cx), "Add back did not bring them back");
        assert!(drawn(cx, "set-mcp-manifold-remove"));
    }

    /// #629: a custom server, by command line or by address, is installed as one of the catalog's.
    #[gpui::test]
    fn a_custom_server_is_added_by_command_or_address(cx: &mut gpui::TestAppContext) {
        let (view, _panel, cx) = library(cx);
        click(cx, "set-mcp-custom-add");
        assert_eq!(dialogs(&view, cx), 1);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        let add = |name: &str, target: &str, cx: Cx| -> Option<String> {
            let form = cx.update(ask_custom);
            draw(cx);
            cx.update(|_, cx| CustomForm::fill(&form, name, target, cx));
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            let error = cx.update(|_, cx| form.read(cx).error.as_ref().map(|e| e.to_string()));
            if error.is_some() {
                cx.simulate_keystrokes("escape");
                cx.run_until_parked();
            }
            error
        };
        assert_eq!(add("My Tools", "npx -y my-tools --flag", cx), None);
        assert_eq!(add("Team", "https://mcp.example.com/mcp", cx), None);
        // Refused: nothing is stored, the dialog says why.
        assert!(add("Plain", "http://example.com/mcp", cx).is_some());
        assert!(add("", "npx x", cx).is_some());
        // The same name again gets an id of its own.
        assert_eq!(add("Team", "https://other.example.com/mcp", cx), None);
        let servers = installed(cx);
        let ids: Vec<&str> = servers.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["my-tools", "team", "team-2"]);
        let Run::Program { command, args, .. } = &servers[0].run else { panic!("a program") };
        assert_eq!((command.as_str(), args.len()), ("npx", 3));
        assert_eq!(servers[1].run, Run::Url("https://mcp.example.com/mcp".into()));
        for name in ["mcp-server-my-tools", "mcp-server-team", "mcp-server-team-2"] {
            assert!(drawn(cx, name), "{name} is not listed");
        }
        // Handed out like one of the catalog's.
        let plugin = library::mcp_json(true, &servers);
        assert!(plugin.contains("\"my-tools\"") && plugin.contains("https://mcp.example.com/mcp"));
    }

    /// A custom server added through its dialog.
    fn add_custom(name: &str, target: &str, cx: Cx) {
        let form = cx.update(ask_custom);
        draw(cx);
        cx.update(|_, cx| CustomForm::fill(&form, name, target, cx));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
    }

    /// The look's and the test's threads answer on their own time: wait, but not for ever.
    fn wait_for(cx: Cx, what: &str, done: impl Fn(&App) -> bool) {
        for _ in 0..1500 {
            cx.run_until_parked();
            if cx.update(|_, cx| done(cx)) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("{what} never happened");
    }

    /// #631: Test on a server's row runs its test and the row says what came of it: here a
    /// program that is not on this computer, which says so; and a result that works is shown too.
    #[gpui::test]
    fn a_test_shows_on_the_servers_row(cx: &mut gpui::TestAppContext) {
        let (_view, _panel, cx) = library(cx);
        cx.executor().allow_parking();
        add_custom("Mine", "no-such-mcp-runner-here --stdio", cx);
        assert!(!drawn(cx, "mcp-server-mine-note"), "a row never tested says nothing");
        click(cx, "mcp-test-mine");
        let tested = |cx: &App| matches!(cx.global::<McpTests>().of("mine"), Some(Some(_)));
        wait_for(cx, "the test's end", tested);
        cx.update(|_, cx| {
            let verdict = cx.global::<McpTests>().of("mine").cloned().flatten().unwrap();
            assert_eq!(verdict.line(), "no-such-mcp-runner-here was not found");
        });
        assert!(drawn(cx, "mcp-server-mine-note"), "the row does not say why");
        // One that works: its tools counted on the row.
        cx.update(|_, cx| app::test_with(cx, "mine", || Verdict::Works { tools: 12, more: false }));
        cx.update(|_, cx| {
            assert_eq!(cx.global::<McpTests>().of("mine"), Some(&None), "it runs");
        });
        wait_for(cx, "the test's end", tested);
        cx.update(|_, cx| {
            let verdict = cx.global::<McpTests>().of("mine").cloned().flatten().unwrap();
            assert_eq!(verdict.line(), "Works \u{b7} 12 tools");
        });
        assert!(drawn(cx, "mcp-server-mine-note"));
    }

    /// #631: Edit opens the dialog a server was installed with, what was entered filled in; saved,
    /// the server runs with the change and keeps its place and its switch.
    #[gpui::test]
    fn an_edit_shows_what_was_entered_and_changes_it_in_place(cx: &mut gpui::TestAppContext) {
        let (view, _panel, cx) = library(cx);
        let filesystem = entry(cx, "filesystem");
        let form = cx.update(|window, cx| ask_install(filesystem, window, cx));
        draw(cx);
        cx.update(|_, cx| {
            let folder = form.read(cx).field(0);
            folder.update(cx, |f, cx| f.set_text("/first", cx));
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        add_custom("Mine", "npx -y mine", cx);
        cx.update(|_, cx| app::switch(cx, "filesystem", false));
        let line = |cx: Cx, at: usize| installed(cx)[at].line();
        assert_eq!(line(cx, 0), "npx -y @modelcontextprotocol/server-filesystem@2.3.0 /first");
        // The catalog's dialog again, with the folder that was entered.
        click(cx, "mcp-edit-filesystem");
        assert_eq!(dialogs(&view, cx), 1);
        assert!(drawn(cx, "mcp-command"), "an edit shows what runs too");
        let editing = cx.update(|_, cx| {
            let servers = app::servers(cx);
            let entry =
                cx.global::<McpCatalog>().catalog.entries.iter().find(|e| e.id == "filesystem");
            library::typed_values(entry.unwrap(), &servers[0])
        });
        assert_eq!(editing, [("folder".to_owned(), "/first".to_owned())]);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        let server = installed(cx).remove(0);
        let form = cx.update(|window, cx| {
            let entry =
                cx.global::<McpCatalog>().catalog.entries.iter().find(|e| e.id == "filesystem");
            install_dialog(entry.unwrap().clone(), Some(server), window, cx)
        });
        draw(cx);
        cx.update(|_, cx| {
            let folder = form.read(cx).field(0);
            assert_eq!(
                folder.read(cx).text(cx).as_ref(),
                "/first",
                "what was entered is not shown"
            );
            folder.update(cx, |f, cx| f.set_text("/second", cx));
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(dialogs(&view, cx), 0);
        let servers = installed(cx);
        assert_eq!(servers.len(), 2, "an edit installed a second one");
        assert_eq!(line(cx, 0), "npx -y @modelcontextprotocol/server-filesystem@2.3.0 /second");
        assert!(!servers[0].on, "the switch moved");
        assert_eq!(servers[0].catalog.as_deref(), Some("filesystem"));
        // The list names another package since (#630): the edit is the custom dialog's, with
        // what is stored, never the list's command with the stored keys.
        cx.update(|_, cx| {
            let state = cx.global_mut::<McpCatalog>();
            let entry = state.catalog.entries.iter_mut().find(|e| e.id == "filesystem").unwrap();
            if let EntryRun::Program { args, .. } = &mut entry.run {
                args[1] = "server-filesystem-other@1.0.0".into();
            }
        });
        click(cx, "mcp-edit-filesystem");
        assert_eq!(dialogs(&view, cx), 1);
        assert!(!drawn(cx, "mcp-command"), "the list's dialog for a list that changed");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        // A custom server's edit: its own dialog, its name and command filled in.
        click(cx, "mcp-edit-mine");
        assert_eq!(dialogs(&view, cx), 1);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        let mine = installed(cx).remove(1);
        let form = cx.update(|window, cx| custom_dialog(Some(mine), window, cx));
        draw(cx);
        cx.update(|_, cx| {
            let (name, target) = (form.read(cx).name.clone(), form.read(cx).target.clone());
            assert_eq!(name.read(cx).text(cx).as_ref(), "Mine");
            assert_eq!(target.read(cx).text(cx).as_ref(), "npx -y mine");
            name.update(cx, |f, cx| f.set_text("Mine too", cx));
            target.update(cx, |f, cx| f.set_text("uvx mine --fast", cx));
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let servers = installed(cx);
        let read: Vec<(&str, &str, String)> =
            servers.iter().map(|s| (s.id.as_str(), s.name.as_str(), s.line())).collect();
        assert_eq!(read[1], ("mine", "Mine too", "uvx mine --fast".to_owned()));
        assert_eq!(read.len(), 2);
    }

    fn other_app(app: &'static str, config: serde_json::Value) -> OtherApp {
        OtherApp { app, import: manifold_core::mcp_import::from_json(&config.to_string()) }
    }

    /// #631: the import dialog lists what other apps have with what each runs; only what is
    /// ticked is installed, and a server whose name is installed here starts unticked.
    #[gpui::test]
    fn an_import_installs_only_what_is_ticked(cx: &mut gpui::TestAppContext) {
        let (view, _panel, cx) = library(cx);
        add_custom("Docs", "npx -y docs-old", cx);
        let apps = vec![
            other_app(
                "Claude Code",
                json!({"mcpServers": {
                    "docs": {"command": "npx", "args": ["-y", "docs-mcp"]},
                    "notes": {"command": "uvx", "args": ["notes-mcp"]},
                    "private": {"url": "https://api.example.com/mcp", "headers": {"X-Key": "k"}}
                }}),
            ),
            other_app(
                "Cursor",
                json!({"mcpServers": {
                    "linear": {"url": "https://mcp.linear.app/mcp"},
                    "keyed": {"command": "npx", "args": ["-y", "keyed"], "env": {"API_KEY": "sk-9"}}
                }}),
            ),
        ];
        let form = cx.update(|window, cx| ask_import_of(apps, window, cx));
        draw(cx);
        assert!(
            drawn(cx, "mcp-import") && drawn(cx, "mcp-import-0-1") && drawn(cx, "mcp-import-1-0")
        );
        cx.update(|_, cx| {
            let form = form.read(cx);
            assert_eq!(
                form.ticked,
                [vec![false, true], vec![true, true]],
                "docs is installed here"
            );
            assert_eq!(form.apps[0].import.left_out, 1, "an address with a header is counted");
        });
        // Unticked by a click on its row; then nothing ticked at all is refused.
        click(cx, "mcp-import-1-1");
        cx.update(|_, cx| assert_eq!(form.read(cx).ticked[1], [true, false]));
        cx.update(|_, cx| {
            form.update(cx, |form, _| form.ticked = vec![vec![false, false], vec![false, false]])
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(dialogs(&view, cx), 1, "an import of nothing closed the dialog");
        cx.update(|_, cx| assert!(form.read(cx).error.is_some()));
        assert_eq!(installed(cx).len(), 1);
        // Two ticked: those two, and no other.
        cx.update(|_, cx| {
            form.update(cx, |form, _| form.ticked = vec![vec![false, true], vec![true, false]])
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(dialogs(&view, cx), 0);
        let servers = installed(cx);
        let read: Vec<(&str, String)> = servers.iter().map(|s| (s.id.as_str(), s.line())).collect();
        assert_eq!(
            read,
            [
                ("docs", "npx -y docs-old".to_owned()),
                ("notes", "uvx notes-mcp".to_owned()),
                ("linear", "https://mcp.linear.app/mcp".to_owned())
            ]
        );
        // One with a variable is sealed or refused, never stored in the clear (no keystore here).
        let keyed = other_app(
            "Cursor",
            json!({"mcpServers": {
                "keyed": {"command": "npx", "args": ["-y", "keyed"], "env": {"API_KEY": "sk-9"}}
            }}),
        );
        let form = cx.update(|window, cx| ask_import_of(vec![keyed], window, cx));
        draw(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let stored = cx.update(|_, cx| library::to_setting(&app::servers(cx)).to_string());
        assert!(!stored.contains("sk-9"), "the variable is in the config in the clear");
        cx.update(|_, cx| {
            let error = form.read(cx).error.clone().unwrap_or_default();
            assert!(error.contains("keystore"), "{error}");
        });
    }

    /// #631: a workspace chooses its servers in a dialog: all of them until it chooses, the
    /// ticked ones after Save, all again when it says so; Esc changes nothing.
    #[gpui::test]
    fn a_workspace_chooses_its_servers_in_a_dialog(cx: &mut gpui::TestAppContext) {
        let (view, _panel, cx) = library(cx);
        add_custom("Git", "uvx mcp-server-git", cx);
        add_custom("Notes", "uvx notes-mcp", cx);
        let choice = |cx: Cx| cx.update(|_, cx| app::workspace_choice(cx, "w1"));
        let ask = |cx: Cx| {
            let form =
                cx.update(|window, cx| ask_workspace_servers("w1".into(), "Net", window, cx));
            draw(cx);
            form
        };
        assert_eq!(choice(cx), None);
        let form = ask(cx);
        assert_eq!(dialogs(&view, cx), 1);
        assert!(drawn(cx, "mcp-choice"));
        assert!(!drawn(cx, "mcp-choice-0"), "with all servers there is nothing to tick");
        cx.update(|_, cx| {
            assert!(form.read(cx).all, "no choice yet: all");
            form.update(cx, |form, cx| {
                form.all = false;
                cx.notify();
            })
        });
        // Chosen: every server ticked to start with; one unticked by a click on it.
        assert!(drawn(cx, "mcp-choice-0") && drawn(cx, "mcp-choice-1"));
        click(cx, "mcp-choice-1");
        cx.update(|_, cx| assert_eq!(form.read(cx).ticked, [true, false]));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(choice(cx), None, "Esc saved");
        let form = ask(cx);
        cx.update(|_, cx| {
            form.update(cx, |form, _| (form.all, form.ticked) = (false, vec![true, false]))
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(choice(cx), Some(vec!["git".to_owned()]));
        // Its agents get that one, agents elsewhere both.
        let servers = installed(cx);
        let chosen = library::chosen(&servers, choice(cx).as_deref());
        assert!(library::mcp_json(true, &chosen).contains("\"git\""));
        assert!(!library::mcp_json(true, &chosen).contains("\"notes\""));
        assert!(library::mcp_json(true, &servers).contains("\"notes\""));
        // Opened again it shows the choice; back to all, the choice is gone.
        let form = ask(cx);
        cx.update(|_, cx| {
            assert_eq!(
                (form.read(cx).all, form.read(cx).ticked.clone()),
                (false, vec![true, false])
            );
            form.update(cx, |form, _| form.all = true)
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(choice(cx), None);
    }

    /// A registry answer with two servers: one this build offers, one it does not.
    fn registry_answer() -> String {
        json!({"servers": [
            {"server": {"name": "io.github.acme/weather", "title": "Acme Weather",
                "description": "Forecasts.", "version": "2.1.0", "packages": [
                    {"registryType": "npm", "identifier": "@acme/weather-mcp", "version": "2.1.0",
                     "transport": {"type": "stdio"}}]}},
            {"server": {"name": "io.github.acme/shell", "description": "Runs a shell.",
                "packages": [{"registryType": "cargo", "identifier": "acme-shell"}]}}
        ]})
        .to_string()
    }

    /// #637: a search also shows what the MCP Registry has, under the list's own and marked as
    /// the registry's; what the list's rules refuse is not offered; a search too short asks
    /// nothing; and its install says that it is not reviewed, and installs as any server.
    #[gpui::test]
    fn a_search_shows_the_registrys_servers_under_the_lists_own(cx: &mut gpui::TestAppContext) {
        let (view, panel, cx) = library(cx);
        let page = cx.update(|_, cx| panel.read(cx).library.clone().expect("the page"));
        let asked: fn(String) -> async_channel::Receiver<Option<String>> = |url| {
            assert!(url.contains("search=weather"), "{url}");
            let (tx, rx) = async_channel::bounded(1);
            tx.try_send(Some(registry_answer())).unwrap();
            rx
        };
        cx.update(|_, cx| page.update(cx, |page, _| page.ask = asked));
        let type_in = |query: &str, cx: Cx| {
            cx.update(|_, cx| {
                let field = page.read(cx).search();
                field.update(cx, |f, cx| f.set_text(query, cx));
            });
            draw(cx);
        };
        type_in("we", cx);
        assert!(!drawn(cx, "mcp-registry"), "a search of two letters asked the registry");
        type_in("weather", cx);
        assert!(drawn(cx, "mcp-registry") && drawn(cx, "mcp-registry-asking"));
        assert!(!drawn(cx, "mcp-entry-io-github-acme-weather"), "shown before the answer");
        cx.executor().advance_clock(ASK_AFTER * 2);
        cx.run_until_parked();
        assert!(
            drawn(cx, "mcp-entry-io-github-acme-weather"),
            "the registry's server does not show"
        );
        assert!(
            !drawn(cx, "mcp-entry-io-github-acme-shell"),
            "a runner the rules refuse is offered"
        );
        assert!(!drawn(cx, "mcp-registry-asking"));
        // A letter typed and taken back before the registry answers: the results stay.
        type_in("weatherx", cx);
        type_in("weather", cx);
        assert!(!drawn(cx, "mcp-registry-asking"), "the search still says it asks");
        assert!(drawn(cx, "mcp-entry-io-github-acme-weather"));
        // Its install: what it runs, and whose it is; then it is a server like any other.
        click_in(&panel, cx, "mcp-install-io-github-acme-weather");
        assert_eq!(dialogs(&view, cx), 1);
        assert!(drawn(cx, "mcp-command") && drawn(cx, "mcp-unreviewed"));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let servers = installed(cx);
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].line(), "npx -y @acme/weather-mcp@2.1.0");
        assert!(library::mcp_json(true, &servers).contains("io-github-acme-weather"));
        // The search emptied: nothing of the registry stays.
        type_in("", cx);
        assert!(!drawn(cx, "mcp-registry") && !drawn(cx, "mcp-entry-io-github-acme-weather"));
        // One of the list's own is not marked as the registry's.
        click_in(&panel, cx, "mcp-install-time");
        assert!(drawn(cx, "mcp-command") && !drawn(cx, "mcp-unreviewed"));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
    }

    /// #637: a registry that does not answer says so, and the list's own servers still show.
    #[gpui::test]
    fn a_registry_that_does_not_answer_says_so(cx: &mut gpui::TestAppContext) {
        let (_view, panel, cx) = library(cx);
        let page = cx.update(|_, cx| panel.read(cx).library.clone().expect("the page"));
        let silent: fn(String) -> async_channel::Receiver<Option<String>> = |_| {
            let (tx, rx) = async_channel::bounded(1);
            tx.try_send(None).unwrap();
            rx
        };
        cx.update(|_, cx| {
            page.update(cx, |page, _| page.ask = silent);
            let field = page.read(cx).search();
            field.update(cx, |f, cx| f.set_text("obsidian", cx));
        });
        cx.run_until_parked();
        cx.executor().advance_clock(ASK_AFTER * 2);
        cx.run_until_parked();
        assert!(drawn(cx, "mcp-registry-failed"));
        assert!(drawn(cx, "mcp-entry-obsidian"), "the list's own server is gone");
    }

    /// #629: the search narrows the catalog, and says when nothing matches.
    #[gpui::test]
    fn the_search_narrows_the_catalog(cx: &mut gpui::TestAppContext) {
        let (_view, panel, cx) = library(cx);
        let search = |query: &str, cx: Cx| {
            cx.update(|_, cx| {
                let page = panel.read(cx).library.clone().expect("the page");
                let field = page.read(cx).search();
                field.update(cx, |f, cx| f.set_text(query, cx));
            });
            draw(cx);
        };
        search("obsidian", cx);
        assert!(drawn(cx, "mcp-entry-obsidian"));
        assert!(!drawn(cx, "mcp-entry-postman") && !drawn(cx, "mcp-none"));
        search("no such server anywhere", cx);
        assert!(drawn(cx, "mcp-none"));
        assert!(!drawn(cx, "mcp-entry-obsidian"));
        search("", cx);
        assert!(drawn(cx, "mcp-entry-postman"));
    }

    /// #629: a server the website lists and the app's own list lacks shows after a look, without
    /// an app update, and is kept for the next start; a look that brings nothing (offline, a
    /// broken answer) leaves the list as it was; a start without a kept list shows the bundled one.
    #[gpui::test]
    fn the_websites_list_shows_and_a_failed_look_keeps_what_was_there(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_view, _panel, cx) = library(cx);
        cx.executor().allow_parking();
        // The look's thread answers on its own time: wait for it, but not for ever.
        let look = |answer: Option<String>, cx: Cx| {
            cx.update(|_, cx| app::look(cx, move || answer));
            for _ in 0..500 {
                cx.run_until_parked();
                if !cx.update(|_, cx| cx.global::<McpCatalog>().looking) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("the look never ended");
        };
        let bundled = library::bundled();
        assert!(!drawn(cx, "mcp-entry-brand-new"));
        let new = json!({"schema": SCHEMA, "updated": "2027-01-02", "servers": [
            {"id": "brand-new", "name": "Brand New", "description": "Only on the website.",
             "category": "Developer", "url": "https://mcp.example.com/mcp"},
            {"id": "untrusted", "name": "Untrusted", "description": "Runs a shell.",
             "category": "Developer", "command": "bash", "args": ["-c", "true"]}
        ]});
        look(Some(new.to_string()), cx);
        cx.update(|_, cx| {
            let state = cx.global::<McpCatalog>();
            assert_eq!((state.source, state.failed), (app::Source::Fetched, false));
            assert_eq!(state.line(), "List of 2027-01-02");
        });
        assert!(drawn(cx, "mcp-entry-brand-new"), "the website's server does not show");
        assert!(!drawn(cx, "mcp-entry-untrusted"), "an entry the build does not trust is offered");
        assert!(!drawn(cx, "mcp-entry-obsidian"), "the website's list is the list");
        for broken in [None, Some("<html>502</html>".to_owned())] {
            look(broken, cx);
            cx.update(|_, cx| {
                let state = cx.global::<McpCatalog>();
                assert!(state.failed && state.line().ends_with("offline"), "{}", state.line());
                assert_eq!(state.catalog.entries.len(), 1, "a failed look changed the list");
            });
        }
        assert!(drawn(cx, "mcp-entry-brand-new"));
        assert!(bundled.entries.len() > 1);
    }

    /// A name made at run time, for the helpers that take a test's names.
    fn leak(name: String) -> &'static str {
        Box::leak(name.into_boxed_str())
    }

    /// The library's page on `part` (#637).
    fn on_part(panel: &Entity<SettingsPanel>, part: Part, cx: Cx) -> Entity<LibraryPage> {
        let page = cx.update(|_, cx| panel.read(cx).library.clone().expect("the page"));
        cx.update(|_, cx| page.update(cx, |page, cx| page.show(part, cx)));
        draw(cx);
        page
    }

    fn search_in(page: &Entity<LibraryPage>, part: Part, query: &str, cx: Cx) {
        cx.update(|_, cx| {
            let field = page.read(cx).search_of(part);
            field.update(cx, |f, cx| f.set_text(query, cx));
        });
        draw(cx);
    }

    /// #637: Skills shows the list's skills, each with where it is from, and a search narrows
    /// them; the library's page opens on its servers again.
    #[gpui::test]
    fn the_skills_show_with_where_each_is_from_and_a_search_narrows_them(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_view, panel, cx) = library(cx);
        let page = on_part(&panel, Part::Skills, cx);
        let skills = manifold_core::library_items::bundled(Kind::Skill).items;
        let first = &skills[0];
        assert!(drawn(cx, leak(format!("lib-entry-skill-{}", first.id))), "{}", first.id);
        assert!(drawn(cx, leak(format!("lib-entry-skill-{}-from", first.id))), "where it is from");
        assert_eq!(items::from_of(first).0, first.repo);
        assert!(drawn(cx, "lib-skills-more"), "some 380 rows drawn at once");
        assert!(drawn(cx, "lib-skills-none-installed") && drawn(cx, "lib-skills-list"));
        assert!(drawn(cx, "row-set-mcp-part") && !drawn(cx, "row-set-mcp-manifold"));
        search_in(&page, Part::Skills, "pdf", cx);
        assert!(drawn(cx, "lib-entry-skill-anthropics-pdf"));
        let other = skills.iter().find(|s| !s.matches("pdf")).expect("a skill without pdf");
        assert!(!drawn(cx, leak(format!("lib-entry-skill-{}", other.id))));
        search_in(&page, Part::Skills, "no such skill anywhere", cx);
        assert!(drawn(cx, "lib-skills-none"));
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Library, cx)));
        assert!(drawn(cx, "row-set-mcp-manifold") && !drawn(cx, "lib-skills-list"));
    }

    /// #637: Plugins shows the official marketplace's plugins, and a search narrows them.
    #[gpui::test]
    fn the_plugins_of_the_marketplace_show_and_a_search_narrows_them(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_view, panel, cx) = library(cx);
        let page = on_part(&panel, Part::Plugins, cx);
        let plugins = manifold_core::library_items::bundled(Kind::Plugin).items;
        assert!(drawn(cx, leak(format!("lib-entry-plugin-{}", plugins[0].id))));
        assert!(drawn(cx, "lib-plugins-more") && drawn(cx, "lib-plugins-list"));
        assert!(!drawn(cx, "lib-skills-list"), "the skills are not on this part");
        let last = plugins.last().expect("plugins");
        let row = leak(format!("lib-entry-plugin-{}", last.id));
        assert!(!drawn(cx, row), "a row past the ones drawn at once");
        search_in(&page, Part::Plugins, &last.id, cx);
        assert!(drawn(cx, row));
        let other = plugins.iter().find(|p| !p.matches(&last.id)).expect("another plugin");
        assert!(!drawn(cx, leak(format!("lib-entry-plugin-{}", other.id))));
    }

    /// #637: a plugin's install, from its row, says where its files come from, how many, what it
    /// brings and that it runs code on this computer; Esc installs nothing. A skill's says where
    /// its files come from and that it runs code too (its scripts, #630), and the tools it
    /// allows without asking when it has some.
    #[gpui::test]
    fn a_plugins_install_says_what_it_brings_and_that_it_runs_code(cx: &mut gpui::TestAppContext) {
        let (view, panel, cx) = library(cx);
        let page = on_part(&panel, Part::Plugins, cx);
        let plugins = manifold_core::library_items::bundled(Kind::Plugin).items;
        let hooked = plugins.iter().find(|p| p.has.hooks).expect("a plugin with hooks");
        search_in(&page, Part::Plugins, &hooked.id, cx);
        click_in(&panel, cx, leak(format!("lib-install-plugin-{}", hooked.id)));
        assert_eq!(dialogs(&view, cx), 1, "the click installed without asking");
        for name in ["lib-source", "lib-files", "lib-brings", "lib-runs-code"] {
            assert!(drawn(cx, name), "{name} is not in the dialog");
        }
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(dialogs(&view, cx), 0);
        let listed = cx.update(|_, cx| crate::library_items::installed(cx, Kind::Plugin));
        assert!(listed.is_empty(), "installed without a click on Install");
        let skill = manifold_core::library_items::bundled(Kind::Skill).items.remove(0);
        cx.update(|window, cx| items::ask_install(skill, window, cx));
        cx.run_until_parked();
        assert!(drawn(cx, "lib-source") && drawn(cx, "lib-files") && drawn(cx, "lib-runs-code"));
        assert!(!drawn(cx, "lib-brings"), "it allows no tool, so it brings nothing to name");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        let skills = manifold_core::library_items::bundled(Kind::Skill).items;
        let allows = skills.into_iter().find(|s| !s.allowed_tools.is_empty()).expect("one allows");
        cx.update(|window, cx| items::ask_install(allows, window, cx));
        cx.run_until_parked();
        assert!(drawn(cx, "lib-brings") && drawn(cx, "lib-runs-code"));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
    }

    /// #637: once something agents load changes (a server installed or switched, a skill, a
    /// plugin), the page asks to restart the agents that run; ✕ puts it away until the next.
    #[gpui::test]
    fn a_change_asks_to_restart_the_running_agents(cx: &mut gpui::TestAppContext) {
        let (_view, _panel, cx) = library(cx);
        assert!(!drawn(cx, "lib-restart"), "nothing changed yet");
        let time = entry(cx, "time");
        cx.update(|window, cx| ask_install(time, window, cx));
        draw(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(drawn(cx, "lib-restart"), "an install does not ask for a restart");
        click(cx, "lib-restart-close");
        assert!(!drawn(cx, "lib-restart"));
        click(cx, "mcp-on-time");
        assert!(drawn(cx, "lib-restart"), "a switch does not ask for a restart");
        click(cx, "lib-restart-close");
        for kind in [Kind::Skill, Kind::Plugin] {
            cx.update(|_, cx| crate::config::set_setting(cx, kind.key(), json!([])));
            assert!(drawn(cx, "lib-restart"), "a change of the {} asks nothing", kind.plural());
            click(cx, "lib-restart-close");
        }
    }

    /// #637: where an entry is from is a link: a skill's opens its folder on GitHub at the
    /// list's commit, a server's its page.
    #[gpui::test]
    fn a_rows_link_opens_where_it_is_from(cx: &mut gpui::TestAppContext) {
        let (_view, panel, cx) = library(cx);
        click_in(&panel, cx, "mcp-entry-filesystem-from");
        let filesystem = entry(cx, "filesystem").homepage;
        assert!(filesystem.is_some());
        assert_eq!(cx.opened_url(), filesystem);
        let page = on_part(&panel, Part::Skills, cx);
        search_in(&page, Part::Skills, "anthropics pdf", cx);
        click_in(&panel, cx, "lib-entry-skill-anthropics-pdf-from");
        let skills = manifold_core::library_items::bundled(Kind::Skill).items;
        let pdf = skills.iter().find(|s| s.id == "anthropics-pdf").expect("pdf in the list");
        let at = format!("https://github.com/anthropics/skills/tree/{}/skills/pdf", pdf.sha);
        assert_eq!(cx.opened_url(), Some(at));
    }

    /// #629: a variable's field in the install dialog names the variable, its default filled in
    /// or not; an argument's says what it is.
    #[test]
    fn a_variables_field_says_its_name() {
        let host = library::Input {
            key: "OBSIDIAN_HOST".into(),
            label: "Host".into(),
            hint: None,
            secret: false,
            required: false,
            arg: false,
            default: "127.0.0.1".into(),
        };
        assert_eq!(input_label(&host), "Host \u{b7} OBSIDIAN_HOST \u{b7} optional");
        let named = library::Input { label: "OBSIDIAN_HOST".into(), ..host.clone() };
        assert_eq!(input_label(&named), "OBSIDIAN_HOST \u{b7} optional", "the name twice");
        let folder = library::Input {
            key: "folder".into(),
            label: "Folder".into(),
            required: true,
            arg: true,
            ..host
        };
        assert_eq!(input_label(&folder), "Folder");
    }

    #[test]
    fn an_entrys_size_reads_in_files_and_kilobytes() {
        let mut item = manifold_core::library_items::bundled(Kind::Skill).items.remove(0);
        (item.files, item.bytes) = (1, 10);
        assert_eq!(items::size_of(&item), "1 file, 1 KB");
        (item.files, item.bytes) = (3, 5000);
        assert_eq!(items::size_of(&item), "3 files, 5 KB");
        (item.files, item.bytes) = (12, 3 * 1024 * 1024 + 1);
        assert_eq!(items::size_of(&item), "12 files, 3.0 MB");
    }

    /// #942: the Themes part is offered only where the gallery's flag is on.
    #[test]
    fn themes_show_only_with_the_flag() {
        let names = |on| parts(on).into_iter().map(|(name, _)| name).collect::<Vec<_>>();
        assert_eq!(names(false), ["Servers", "Skills", "Plugins"]);
        assert_eq!(names(true), ["Servers", "Skills", "Plugins", "Themes"]);
    }

    /// The gallery's Nord Night on the Themes part, its file served as `text` by a web of the
    /// test's own.
    fn shelve(page: &Entity<LibraryPage>, text: &str, cx: Cx) -> manifold_core::gallery::Entry {
        use crate::theme_gallery::{Shelf, tests};
        let entry = tests::nord(text);
        let web = std::sync::Arc::new(tests::serve(&entry, text));
        cx.update(|_, cx| {
            page.update(cx, |page, cx| page.show(Part::Themes, cx));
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
        let (_view, panel, cx) = library(cx);
        let page = on_part(&panel, Part::Themes, cx);
        let entry = shelve(&page, crate::theme_gallery::tests::NORD, cx);
        for name in [
            "lib-entry-theme-nord-night",
            "lib-entry-picture-theme-nord-night",
            "lib-entry-theme-nord-night-from",
            "lib-try-theme-nord-night",
            "lib-install-theme-nord-night",
            "lib-themes-none-installed",
            "lib-themes-list",
        ] {
            assert!(drawn(cx, name), "{name} is not drawn");
        }
        assert_eq!(themes::from_of(&entry).0, "by Lukas \u{b7} 2026-12-08");
        assert!(!drawn(cx, "lib-skills-list"), "the skills are not on this part");
    }

    /// #1026: a package's row draws what it holds and has no Try; its card says what arrives
    /// together; a package whose files do not read here offers Build from recipe.
    #[gpui::test]
    fn a_package_row_says_what_it_holds_and_offers_its_recipe(cx: &mut gpui::TestAppContext) {
        use crate::gallery_package::tests::{RECIPE_MD, christmas, files};
        let (view, panel, cx) = library(cx);
        let page = on_part(&panel, Part::Themes, cx);
        let entry = christmas(&files("{}"));
        cx.update(|_, cx| {
            page.update(cx, |page, cx| page.show(Part::Themes, cx));
            cx.global_mut::<crate::theme_gallery::Shelf>().gallery.entries = vec![entry];
        });
        draw(cx);
        for name in [
            "lib-entry-theme-christmas",
            "lib-holds-theme-christmas",
            "lib-install-theme-christmas",
        ] {
            assert!(drawn(cx, name), "{name} is not drawn");
        }
        assert!(!drawn(cx, "lib-try-theme-christmas"), "a package has no Try");
        assert!(!drawn(cx, "lib-recipe-theme-christmas"));
        click(cx, "lib-install-theme-christmas");
        assert_eq!(dialogs(&view, cx), 1);
        assert!(drawn(cx, "lib-package-holds"), "the card says what arrives together");
        cx.simulate_keystrokes("escape");
        cx.update(|_, cx| {
            let shelf = cx.global_mut::<crate::theme_gallery::Shelf>();
            shelf.recipes.insert("christmas".into(), RECIPE_MD.into());
        });
        draw(cx);
        assert!(drawn(cx, "lib-recipe-theme-christmas"), "Build from recipe is offered");
    }

    /// #942: Install… opens a card with the theme's picture and where its file comes from; its
    /// Install puts the file in themes, in use, and on screen.
    #[gpui::test]
    fn install_opens_the_card_and_its_install_installs(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        let (view, panel, cx) = library(cx);
        cx.executor().allow_parking();
        cx.update(|_, cx| cx.set_global(AppConfig(crate::config::load_isolated(data.path()))));
        let page = on_part(&panel, Part::Themes, cx);
        let text = crate::theme_gallery::tests::NORD;
        shelve(&page, text, cx);
        click(cx, "lib-install-theme-nord-night");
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
        let palette = manifold_core::theme_file::parse("nord-night", text).theme.unwrap().palette;
        cx.update(|_, cx| {
            assert_eq!(crate::theme_files::in_use(cx).as_deref(), Some("nord-night"));
            assert_eq!(crate::theme::palette(cx), palette, "the theme is not on screen");
        });
        assert!(drawn(cx, "lib-installed-theme-nord-night"));
        assert!(drawn(cx, "lib-in-use-theme-nord-night"));
    }

    /// An install record of Nord Night at `sha`, its file unchanged.
    fn installed_at(sha: &str, cx: Cx) {
        use manifold_core::gallery::{InstalledTheme, themes_setting};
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
        let (_view, panel, cx) = library(cx);
        let page = on_part(&panel, Part::Themes, cx);
        let entry = shelve(&page, crate::theme_gallery::tests::NORD, cx);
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
        let (_view, panel, cx) = library(cx);
        let page = on_part(&panel, Part::Themes, cx);
        shelve(&page, crate::theme_gallery::tests::NORD, cx);
        search_in(&page, Part::Themes, "nord", cx);
        assert!(drawn(cx, "lib-entry-theme-nord-night") && !drawn(cx, "lib-themes-none"));
        search_in(&page, Part::Themes, "no such theme anywhere", cx);
        assert!(!drawn(cx, "lib-entry-theme-nord-night") && drawn(cx, "lib-themes-none"));
    }

    /// #942: a trial shows its bar with Back; Back, another part, another Settings page and
    /// Settings closing each end it, the theme in use back on screen.
    #[gpui::test]
    fn closing_settings_ends_a_trial(cx: &mut gpui::TestAppContext) {
        let (view, panel, cx) = library(cx);
        let page = on_part(&panel, Part::Themes, cx);
        shelve(&page, crate::theme_gallery::tests::NORD, cx);
        let before = cx.update(|_, cx| crate::theme::palette(cx));
        let nord = manifold_core::palette::ThemeId::Nord;
        let nord = manifold_core::theme_file::Palette::builtin(nord);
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
        click(cx, "lib-theme-trial-back");
        ended(cx, "Back");
        start(cx);
        cx.update(|_, cx| page.update(cx, |page, cx| page.show(Part::Skills, cx)));
        ended(cx, "another part");
        cx.update(|_, cx| page.update(cx, |page, cx| page.show(Part::Themes, cx)));
        start(cx);
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Keys, cx)));
        ended(cx, "another page");
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Library, cx)));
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

    /// The Themes part on a config in a folder of the test's own, with Nord Night served.
    fn themes_on_disk(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<Workspace>, tempfile::TempDir, Cx<'_>) {
        let data = tempfile::tempdir().unwrap();
        let (view, panel, cx) = library(cx);
        cx.executor().allow_parking();
        cx.update(|_, cx| cx.set_global(AppConfig(crate::config::load_isolated(data.path()))));
        let page = on_part(&panel, Part::Themes, cx);
        shelve(&page, crate::theme_gallery::tests::NORD, cx);
        (view, data, cx)
    }

    /// #942: Try fetches the theme and shows it, nothing saved; its row says Back, which ends it.
    #[gpui::test]
    fn try_shows_the_theme_and_its_row_says_back(cx: &mut gpui::TestAppContext) {
        let (view, data, cx) = themes_on_disk(cx);
        let before = cx.update(|_, cx| crate::theme::palette(cx));
        click(cx, "lib-try-theme-nord-night");
        until(cx, "the Try", |cx| view.read(cx).trial().is_some());
        let text = crate::theme_gallery::tests::NORD;
        let nord = manifold_core::theme_file::parse("nord-night", text).theme.unwrap().palette;
        assert_eq!(cx.update(|_, cx| crate::theme::palette(cx)), nord, "not on screen");
        assert!(!drawn(cx, "lib-try-theme-nord-night"), "Try beside the theme tried");
        click(cx, "lib-try-back-theme-nord-night");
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
        let (view, _data, cx) = themes_on_disk(cx);
        let nothing = std::sync::Arc::new(crate::library_items::tests::Web::default());
        cx.update(|_, cx| cx.global_mut::<Shelf>().fetch = nothing);
        click(cx, "lib-try-theme-nord-night");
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
        let (view, panel, cx) = library(cx);
        let before = cx.update(|_, cx| crate::theme::palette(cx));
        let nord = manifold_core::palette::ThemeId::Nord;
        let nord = manifold_core::theme_file::Palette::builtin(nord);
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
