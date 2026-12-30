//! The terminal's right-click menu: the ways of the link under the pointer first, then what is done
//! with the text. A quote for an agent goes into its prompt and is never sent.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{App, AppContext as _, Context, Pixels, Point, Window};
use trunkr_core::keybindings::Action;
use trunkr_core::layout::PaneId;
use trunkr_core::markdown::link_misleads;
use trunkr_core::page_files::there_without_links;
use trunkr_core::shell::{Clear, clear_by};
use trunkr_term::link::Target;
use trunkr_ui::{MenuFamily, MenuItem, open_menu};

use super::{Find, PaneEvent, Paste, PasteTarget, TerminalView, WebWay};
use crate::browser_pane::PickAgent;
use crate::icons;
use crate::workspace::chat_ways::opens;

/// The setting for a right-click that pastes at once, as consoles do it.
pub(crate) const RIGHT_CLICK_PASTES: &str = "rightClickPaste";

/// Asked when the menu opens over a selection.
pub type AgentSource = Rc<dyn Fn(&App) -> Agents>;

/// Who can take a quote from a pane.
#[derive(Default)]
pub struct Agents {
    /// The pane itself, where an agent runs in it.
    pub own: Option<PaneId>,
    /// The other agents of its checkout, and the one to offer first.
    pub others: Vec<PickAgent>,
    pub first: Option<PaneId>,
}

type Does = fn(&mut TerminalView, &mut Window, &mut Context<TerminalView>);

/// The chord of `action`, as the user has it.
fn chord(action: Action, cx: &App) -> Option<String> {
    let config = cx.try_global::<crate::config::AppConfig>().map(|c| &c.0.config);
    crate::resolved_bindings(config).chord(action).map(str::to_owned)
}

/// Copy and Paste have the keys they have everywhere besides their chords, unless the user gave
/// those to something else.
fn plain_chord(action: Action, cx: &App) -> Option<&'static str> {
    let mac = cfg!(target_os = "macos");
    let plain = match action {
        Action::Copy if mac => "Cmd+C",
        Action::Copy => "Ctrl+C",
        Action::Paste if mac => "Cmd+V",
        Action::Paste => "Ctrl+V",
        _ => return None,
    };
    let config = cx.try_global::<crate::config::AppConfig>().map(|c| &c.0.config);
    crate::resolved_bindings(config).action(plain).is_none().then_some(plain)
}

fn keyed(item: MenuItem, action: Action, cx: &App) -> MenuItem {
    match plain_chord(action, cx).map(str::to_owned).or_else(|| chord(action, cx)) {
        Some(chord) => item.right(chord),
        None => item,
    }
}

impl TerminalView {
    pub(crate) fn set_agent_source(&mut self, source: AgentSource) {
        self.agents = Some(source);
    }

    /// Whether the program in here runs on another computer: it reaches neither this one's
    /// clipboard nor its files, and its `localhost` is another.
    pub(super) fn is_remote(&self) -> bool {
        self.paste_target() == Ok(PasteTarget::Remote)
    }

    /// The menu at `at`. What it offers is asked for after this turn: the workspace reads every
    /// pane for its agents, this one too.
    pub(super) fn open_menu(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = self.terminal.selection_text().filter(|text| !text.trim().is_empty());
        let source = self.agents.clone().filter(|_| picked.is_some());
        let this = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let agents = source.map(|source| source(cx)).unwrap_or_default();
            let _ = this.update(cx, |this, cx| this.menu_of(at, picked, agents, window, cx));
        });
    }

    /// The menu key over marked text: its menu, where the text ends. `false`: none is marked.
    pub(crate) fn open_menu_of_marked(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let marked = self.terminal.selection_text().is_some_and(|text| !text.trim().is_empty());
        let Some((col, row)) = self.terminal.selection_end().filter(|_| marked) else {
            return false;
        };
        let below = gpui::point(self.cell.width * col as f32, self.cell.height * (row + 1) as f32);
        self.open_menu(self.placement.get().origin + below, window, cx);
        true
    }

    fn menu_of(
        &mut self,
        at: Point<Pixels>,
        picked: Option<String>,
        agents: Agents,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let link = self.link_under(at, cx);
        let mut items = match &link {
            Some(link) => self.link_items(&link.target, link.label.as_deref(), at, cx),
            None => Vec::new(),
        };
        if !items.is_empty() {
            items.push(MenuItem::Separator);
        }
        items.extend(self.text_items(picked, agents, cx));
        open_menu(window, cx, MenuFamily::Context, at, items);
        // The hint of the link under it goes.
        cx.notify();
    }

    fn does(
        cx: &Context<Self>,
        act: impl Fn(&mut TerminalView, &mut Window, &mut Context<TerminalView>) + 'static,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let this = cx.weak_entity();
        move |window, cx| {
            let _ = this.update(cx, |this, cx| act(this, window, cx));
        }
    }

    /// The ways of a link, in the words the chat's menu has.
    fn link_items(
        &self,
        target: &Target,
        label: Option<&str>,
        at: Point<Pixels>,
        cx: &Context<Self>,
    ) -> Vec<MenuItem> {
        match target {
            Target::Url(url) => self.page_items(url, label, at, cx),
            Target::File { rel, line, col } => {
                let Some(context) = self.paths.as_ref().and_then(|source| source(cx)) else {
                    return Vec::new();
                };
                let file = context.root.join(rel);
                let (rel, line, col, workspace) =
                    (rel.clone(), *line, *col, context.workspace.clone());
                let open = Self::does(cx, move |_, _, cx| {
                    let (rel, workspace) = (rel.clone(), workspace.clone());
                    cx.emit(PaneEvent::OpenPath { workspace, rel, line, col });
                });
                let mut items = vec![MenuItem::item("Open", open).icon(icons::FILE)];
                self.on_disk_items(&file, &mut items, cx);
                items
            }
            Target::Outside(file) => {
                let mut items = Vec::new();
                self.on_disk_items(file, &mut items, cx);
                items
            }
        }
    }

    fn page_items(
        &self,
        url: &str,
        label: Option<&str>,
        at: Point<Pixels>,
        cx: &Context<Self>,
    ) -> Vec<MenuItem> {
        let goes = |way: WebWay| {
            let url = url.to_owned();
            Self::does(cx, move |this, _, cx| this.open_web(&url, way, cx))
        };
        let open = if label.is_some_and(|label| link_misleads(label, url)) {
            // Its words name another page: the card says where it leads first.
            let (url, label) = (url.to_owned(), label.map(str::to_owned));
            let asks = Self::does(cx, move |this, window, cx| {
                let word = gpui::Bounds::new(at, Default::default());
                this.follow_link(&url, label.as_deref(), false, word, window, cx);
            });
            MenuItem::item("Open\u{2026}", asks)
        } else if self.is_servers_own(url) {
            MenuItem::item("Open", goes(WebWay::Here)).tip("Through the server's login")
        } else {
            MenuItem::item("Open", goes(WebWay::Here)).or("Your browser", goes(WebWay::System))
        };
        let copied = url.to_owned();
        let copy = Self::does(cx, move |this, _, cx| this.copy_words(copied.clone(), cx));
        vec![open.icon(icons::GLOBE), MenuItem::item("Copy link", copy).icon(icons::COPY)]
    }

    /// What can be done with `file` outside of this app.
    fn on_disk_items(&self, file: &Path, items: &mut Vec<MenuItem>, cx: &Context<Self>) {
        let with = |act: fn(&mut TerminalView, &Path, &mut Context<TerminalView>)| {
            let file = file.to_path_buf();
            Self::does(cx, move |this, _, cx| act(this, &file, cx))
        };
        let system = with(|this, file, cx| this.open_with_system(file.to_path_buf(), cx));
        if opens(&file.to_string_lossy()) {
            match items.pop() {
                Some(open) => items.push(open.or("Default app", system)),
                None => items.push(MenuItem::item("Default app", system).icon(icons::OUTSIDE)),
            }
        }
        let show = with(|this, file, cx| this.show_outside(file, cx));
        items.push(MenuItem::item("Show in folder", show).icon(icons::FOLDER));
        let copy = with(|this, file, cx| {
            let file = crate::show_in_folder::as_the_system_writes(file);
            this.copy_words(file.to_string_lossy().into_owned(), cx);
        });
        items.push(MenuItem::item("Copy path", copy).icon(icons::COPY));
    }

    /// The file `path` in the app the system has for it, if it is still there and no link.
    fn open_with_system(&self, path: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            let look = path.clone();
            let there = cx.background_spawn(async move { there_without_links(&look) }).await;
            let _ = view.update(cx, |_, cx| match there {
                true => cx.open_with_system(&path),
                false => cx.emit(PaneEvent::Hint { text: "It is not there".into(), refused: true }),
            });
        })
        .detach();
    }

    fn text_items(
        &self,
        picked: Option<String>,
        agents: Agents,
        cx: &Context<Self>,
    ) -> Vec<MenuItem> {
        let entry = |label: &'static str, icon: &'static [u8], act: Does| {
            MenuItem::item(label, Self::does(cx, act)).icon(icon)
        };
        let copy = entry("Copy", icons::COPY, |this, _, cx| {
            this.copy_selection(cx);
        });
        let copy = keyed(copy, Action::Copy, cx);
        let paste = entry("Paste", icons::PASTE, |this, window, cx| this.paste(&Paste, window, cx));
        let paste = keyed(paste, Action::Paste, cx);
        let ended = self.exit_code().is_some();
        let mut items = vec![
            if picked.is_some() { copy } else { copy.disabled() },
            if ended { paste.disabled() } else { paste },
        ];
        if let Some(text) = picked {
            items.extend(Self::quote_items(text, agents, cx));
        }
        items.push(MenuItem::Separator);
        let find = entry("Find", icons::SEARCH, |this, window, cx| {
            this.open_find(&Find, window, cx);
        });
        items.push(keyed(find, Action::Find, cx));
        items.push(entry("Select all", icons::SELECT_ALL, |this, _, cx| this.select_all(cx)));
        let clear = entry("Clear", icons::CLEAR, |this, _, cx| this.clear(cx));
        items.push(match self.clear_now() {
            Some(_) => clear.tip("The text stays above, out of sight"),
            None => clear.disabled(),
        });
        items
    }

    /// The selection into an agent's prompt, where the user goes on writing: "Reply" for the one
    /// that runs in here, "To agent" for another of this checkout. With several of those the row
    /// takes the usual one, and its list has them all.
    fn quote_items(text: String, agents: Agents, cx: &Context<Self>) -> Vec<MenuItem> {
        let text: Rc<str> = text.into();
        let to = |id: PaneId| {
            let text = text.clone();
            Self::does(cx, move |_, _, cx| {
                cx.emit(PaneEvent::Quote { to: id, text: text.to_string() });
            })
        };
        let reply = |own| MenuItem::item("Reply", to(own)).icon(icons::REPLY);
        let mut items: Vec<_> = agents.own.map(reply).into_iter().collect();
        let Some(first) = agents.first else { return items };
        items.push(match agents.others.as_slice() {
            [(id, name, mark)] => {
                mark.lead(MenuItem::item("To agent", to(*id)).right(name.clone()), cx)
            }
            others => {
                let rows = others.iter().map(|(id, name, mark)| {
                    mark.lead(MenuItem::item(name.clone(), to(*id)), cx).current(*id == first)
                });
                let list = MenuItem::submenu("To agent", rows.collect()).chooses(to(first));
                list.icon(icons::AGENT)
            }
        });
        items
    }

    /// All of the text is marked.
    pub(crate) fn select_all(&mut self, cx: &mut Context<Self>) {
        self.terminal.select_all();
        cx.notify();
    }

    /// How the screen is cleared now, `None` where it is not: an agent draws its own.
    fn clear_now(&self) -> Option<Clear> {
        let at = self.terminal.cursor_at().filter(|_| self.agent().is_none())?;
        let (program, rows) = (self.program.as_deref(), self.terminal.clears_rows());
        clear_by(cfg!(windows), program, self.is_remote(), rows, at)
    }

    /// Whether the screen can be cleared now.
    pub(crate) fn clears(&self) -> bool {
        self.clear_now().is_some()
    }

    /// The screen is empty but for the prompt; what stood there is in the scrollback.
    pub(crate) fn clear(&mut self, cx: &mut Context<Self>) {
        let Some(how) = self.clear_now() else { return };
        self.terminal.clear_screen(how);
        self.drop_link(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, MouseButton, TestAppContext, VisualTestContext};
    use serde_json::json;
    use trunkr_core::motion::Mode;
    use trunkr_ui::OverlayHost;

    use super::super::window_tests::{draw, pane_window};
    use super::*;
    use crate::config::set_setting;

    fn setup(cx: &mut TestAppContext) -> (Entity<TerminalView>, &mut VisualTestContext) {
        let dir = tempfile::tempdir().unwrap();
        let config = crate::config::load_isolated(dir.path());
        cx.update(|cx| cx.set_global(crate::config::AppConfig(config)));
        let (pane, cx) = pane_window(Mode::Off, cx);
        cx.update(|window, cx| {
            let focus = pane.read(cx).focus.clone();
            window.focus(&focus, cx);
            pane.read(cx).terminal.feed_output(b"\x1b[Hone two\r\nthree");
        });
        draw(cx);
        (pane, cx)
    }

    /// A right-click in the first line; whether a menu is open then, which it closes.
    fn right_click(
        pane: &Entity<TerminalView>,
        keys: gpui::Modifiers,
        cx: &mut VisualTestContext,
    ) -> bool {
        let at = cx.update(|_, cx| {
            let p = pane.read(cx);
            p.placement.get().origin + gpui::point(p.cell.width * 2.5, p.cell.height / 2.0)
        });
        cx.simulate_mouse_down(at, MouseButton::Right, keys);
        cx.simulate_mouse_up(at, MouseButton::Right, keys);
        cx.run_until_parked();
        cx.update(|window, cx| {
            let host = OverlayHost::for_window(window, cx).unwrap();
            let open = host.read(cx).menu_open();
            host.update(cx, |host, cx| host.close_menu(cx));
            open
        })
    }

    #[gpui::test]
    fn a_right_click_opens_the_menu_or_pastes_where_that_is_set(cx: &mut TestAppContext) {
        let (pane, cx) = setup(cx);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("ls".into()));
        let plain = gpui::Modifiers::none();
        let sent = |cx: &mut VisualTestContext| cx.update(|_, cx| pane.read(cx).take_sent());
        sent(cx);
        assert!(right_click(&pane, plain, cx));
        assert_eq!(sent(cx), "");
        cx.update(|_, cx| set_setting(cx, RIGHT_CLICK_PASTES, json!(true)));
        assert!(!right_click(&pane, plain, cx));
        assert_eq!(sent(cx), "ls");
        assert!(right_click(&pane, gpui::Modifiers { shift: true, ..plain }, cx), "Shift's menu");
        assert_eq!(sent(cx), "");
    }

    /// Over marked text the menu asks who could take it, which reads every pane, its own too.
    #[gpui::test]
    fn marked_text_asks_for_the_agents(cx: &mut TestAppContext) {
        let (pane, cx) = setup(cx);
        let (asked, own) = (Rc::new(std::cell::Cell::new(0)), pane.clone());
        let count = asked.clone();
        let source: AgentSource = Rc::new(move |cx| {
            count.set(count.get() + 1);
            assert!(own.read(cx).agent().is_none());
            let mark = icons::PaneMark::Icon(icons::AGENT);
            Agents { own: None, others: vec![(7, "Shop".into(), mark)], first: Some(7) }
        });
        pane.update(cx, |pane, _| pane.set_agent_source(source));
        assert!(right_click(&pane, gpui::Modifiers::none(), cx));
        assert_eq!(asked.get(), 0, "nothing is marked");
        let by_key = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| pane.update(cx, |pane, cx| pane.open_menu_of_marked(window, cx)))
        };
        assert!(!by_key(cx), "the menu key is the pane's");
        cx.update(|_, cx| pane.read(cx).terminal.select_all());
        assert!(right_click(&pane, gpui::Modifiers::none(), cx));
        assert_eq!(asked.get(), 1);
        assert!(by_key(cx));
        cx.run_until_parked();
        assert_eq!(asked.get(), 2, "the menu key is the marked text's");
    }

    /// Ctrl+C copies what is marked and marks it no more; without that it is the program's.
    #[cfg(not(target_os = "macos"))]
    #[gpui::test]
    fn ctrl_c_copies_once_and_then_stops_the_program(cx: &mut TestAppContext) {
        let (pane, cx) = setup(cx);
        cx.update(|_, cx| pane.read(cx).terminal.select_all());
        cx.update(|_, cx| pane.read(cx).take_sent());
        cx.simulate_keystrokes("ctrl-c");
        let copied = cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
        assert_eq!(copied.trim_end(), "one two\nthree");
        assert_eq!(cx.update(|_, cx| pane.read(cx).take_sent()), "");
        assert_eq!(cx.update(|_, cx| pane.read(cx).terminal.selection_text()), None);
        cx.simulate_keystrokes("ctrl-c");
        assert_eq!(cx.update(|_, cx| pane.read(cx).take_sent()), "\x03");
        // Who types on is done with what was marked: Ctrl+C stops the program again.
        for typed in ["enter", "a"] {
            cx.update(|_, cx| pane.read(cx).terminal.select_all());
            cx.simulate_keystrokes(typed);
            cx.update(|_, cx| pane.read(cx).take_sent());
            cx.simulate_keystrokes("ctrl-c");
            assert_eq!(cx.update(|_, cx| pane.read(cx).take_sent()), "\x03", "after {typed}");
        }
    }
}
