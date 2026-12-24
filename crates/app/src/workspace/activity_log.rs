//! Activity (#624): the side panel's Activity tab (#760), which More… in the title bar's list
//! (#687) opens, has every agent of the window as it is now under its state's section, over the
//! log of what the agents did. A click on either goes to its pane. The rules are
//! `manifold_pulse::activity_log`'s; here is what feeds the log (a pane's change of state, and
//! what its agent asks of Manifold through the tools) and the panel.
//!
//! The log is the window's and lives in memory: nothing of it is saved, synced or shown to an
//! agent. Not to be mixed up with [`super::activity`], the dot of a pane that printed.

use chrono::TimeZone;
use gpui::{AnyElement, App, ClickEvent, Context, Window, actions, div, prelude::*, px};
use manifold_core::chrome::{ChromeTheme, Rgba, tokens};
use manifold_core::clock::epoch_now_ms;
use manifold_core::layout::{self, PaneId};
use manifold_core::sftp::visible_name;
use manifold_pulse::PulseInfo;
use manifold_pulse::activity_log::{AgentRow, Entry, Group, agents as agent_rows, sections, step};
use manifold_pulse::display::age;
use manifold_pulse::inbox::{InboxPane, label};
use manifold_ui::{Button, ButtonVariant, Pressed, ScrollArea, cut_text, hsla, toast_refused};

use super::Workspace;
use super::side_panel::SideTab;
use crate::agent_tools::ToolRequest;
use crate::pulse::PulseSettings;

actions!(workspace, [OpenActivity]);

/// How many of the log's entries the panel draws, the newest: it keeps 500, and the panel is
/// drawn again with the workspace.
pub(super) const LOG_SHOWN: usize = 100;
/// As the picker says it of a pane closed since it listed it.
const PANE_CLOSED: &str = "Pane closed";

impl Workspace {
    /// An entry about pane `id`, now, under the names the pane and its tab have now.
    fn log_activity(
        &mut self,
        id: PaneId,
        text: String,
        color: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        let leaf_id = layout::leaf_id(id);
        let name = self.pane_label(id).to_string();
        // Its tab as the sidebar names it (#976).
        let tab = self.tab_index_of_pane(id).map(|i| self.shown_tab_title(i, cx));
        let pane = InboxPane {
            leaf_id: &leaf_id,
            pane_name: Some(name.as_str()).filter(|n| !n.is_empty()),
            tab_title: tab.as_deref().unwrap_or_default(),
            pulse: None,
        };
        let label = label(&pane);
        self.activity_log.add(Entry { at: epoch_now_ms(), leaf_id, label, text, color });
        // The open panel draws the log again with the workspace.
        cx.notify();
    }

    /// Pane `id`'s agent reported `info`: an entry when that changed its state.
    pub(super) fn log_status(&mut self, id: PaneId, info: &PulseInfo, cx: &mut Context<Self>) {
        let Some(pane) = self.panes.get_mut(&id) else { return };
        if let Some((text, color)) = step(info, &mut pane.pulse.logged) {
            self.log_activity(id, text, Some(color), cx);
        }
    }

    /// What an agent asks of Manifold through the tools, as the listener hands it over: said
    /// whatever comes of it. The calls that only read add nothing: an agent polls them.
    pub(super) fn log_tool_call(&mut self, request: &ToolRequest, cx: &mut Context<Self>) {
        let asked = match request {
            ToolRequest::GetContext { .. }
            | ToolRequest::PreviewLayout { .. }
            | ToolRequest::CheckMod { .. }
            | ToolRequest::ReadOutput { .. }
            | ToolRequest::WaitForPane { .. }
            | ToolRequest::ListSshProfiles { .. }
            | ToolRequest::AboutStart { .. } => return,
            ToolRequest::UpdateAbout { .. } => "update the workspace's About".to_owned(),
            ToolRequest::SendToPane { target, .. } => format!("send pane {target} a message"),
            ToolRequest::WindowPicture { .. } => "see a picture of the window".to_owned(),
            ToolRequest::Duplicate { what, .. } => match what {
                manifold_core::agent_tools::Duplicate::Layout(id) => format!("copy layout {id}"),
                manifold_core::agent_tools::Duplicate::Mod(id) => format!("copy mod {id}"),
            },
            ToolRequest::OpenFolder { path, .. } => format!("open {}", path.display()),
            ToolRequest::SwitchFolder { path, .. } => {
                format!("move the workspace to {}", path.display())
            }
            ToolRequest::RunInPane { command, .. } => format!("run {command}"),
            ToolRequest::ReplacePane { command, target, .. } => {
                format!("run {command} in pane {target}")
            }
            ToolRequest::RunOnServer { command, profile, .. }
            | ToolRequest::SshRun { command, profile, .. } => format!("run {command} on {profile}"),
            ToolRequest::SshTest { profile, .. } => format!("test the login to {profile}"),
            ToolRequest::AddSsh { ask, .. } => {
                let (host, _) = manifold_core::agent_tools::ssh_host_user(&ask.host, &ask.user);
                format!("add SSH profile for {host}: {}", ask.name)
            }
            ToolRequest::OpenUrl { url, .. } => format!("open {url}"),
            ToolRequest::NamePane { name, .. } => format!("name its pane {name}"),
            ToolRequest::OpenFile { path, .. } => format!("show {}", path.display()),
            ToolRequest::PortForward { name, .. } => format!("start port forward {name}"),
            ToolRequest::StopForward { name, .. } => format!("stop port forward {name}"),
            ToolRequest::SetTheme { theme, .. } if theme.is_empty() => "set theme built-in".into(),
            ToolRequest::SetTheme { theme, .. } => format!("set theme {theme}"),
            ToolRequest::SetLayout { layout, workspace, .. } => {
                let layout = if layout.is_empty() { "default" } else { layout.as_str() };
                let whose = if *workspace { " for its workspace" } else { "" };
                format!("set layout {layout}{whose}")
            }
            ToolRequest::AddForward { ask, .. } => {
                format!("add port forward {}", ask.forward.name)
            }
            ToolRequest::HandOff { .. } => "hand off".to_owned(),
            ToolRequest::CreateWorkspace { name, .. } => format!("create workspace {name}"),
            ToolRequest::OpenWorkspace { name, .. } => format!("open workspace {name}"),
            ToolRequest::ClosePane { name, .. } => format!("close pane {name}"),
            ToolRequest::CloseTab { name: Some(name), .. } => format!("close tab {name}"),
            ToolRequest::CloseTab { name: None, .. } => "close its tab".to_owned(),
            ToolRequest::AddSmokeCheck { check, .. } => format!("add smoke test {check}"),
        };
        // An agent wrote it: its control and bidi characters show, as on its card.
        let text = format!("Asked to {}", visible_name(&asked));
        self.log_activity(request.pane(), text, None, cx);
    }

    /// Every pane with an agent, as the panel lists them: each with the status line its pane
    /// header has, so with the telemetry only where the header shows it.
    pub(super) fn activity_agents(&self, cx: &App) -> Vec<AgentRow> {
        let telemetry = cx.try_global::<PulseSettings>().is_some_and(PulseSettings::telemetry);
        let mut rows = self.with_inbox_panes(cx, |panes| agent_rows(panes, telemetry));
        let now = manifold_ui::mono_ms();
        let masked = super::screenshot::on(cx);
        for row in &mut rows {
            let id = layout::pane_of(&row.leaf_id);
            let held = id.and_then(|id| self.state_held(id, now));
            row.held = held.unwrap_or_default();
            row.age = held.map(age).unwrap_or_default();
            // Screenshot mode (#762): the state only, as the header shows it.
            if masked {
                let head =
                    row.state.strip_suffix(&row.detail).and_then(|s| s.strip_suffix(" \u{b7} "));
                row.state = head.unwrap_or(&row.state).to_owned();
                row.detail.clear();
            }
        }
        rows
    }

    /// The newest `count` entries of the log as Activity shows them. In screenshot mode (#762) an
    /// entry names its pane as the sidebar names it now, and what an agent asked of the tools
    /// (files, commands, hosts) is one line for all.
    pub(super) fn shown_log(&self, count: usize, cx: &App) -> Vec<Entry> {
        let mut log = self.activity_log.newest_first();
        log.truncate(count);
        if !super::screenshot::on(cx) {
            return log;
        }
        for entry in &mut log {
            let open = layout::pane_of(&entry.leaf_id).filter(|id| self.panes.contains_key(id));
            entry.label = match open {
                Some(id) => {
                    let name = self.shown_pane_label(id, cx);
                    let tab = self.tab_index_of_pane(id).map(|i| self.shown_tab_title(i, cx));
                    label(&InboxPane {
                        leaf_id: &entry.leaf_id,
                        pane_name: Some(&*name),
                        tab_title: tab.as_deref().unwrap_or_default(),
                        pulse: None,
                    })
                }
                None => PANE_CLOSED.to_owned(),
            };
            if entry.color.is_none() {
                entry.text = "Asked Manifold's tools".to_owned();
            }
        }
        log
    }

    /// More… in the title bar's Activity list (#687) and the picker's Activity: the side panel on
    /// its Activity tab (#760), in a narrow window too. A page (Home) has no panel beside it: the
    /// panes come back first.
    pub(super) fn open_activity(
        &mut self,
        _: &OpenActivity,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page.is_some() {
            self.activate_in_tab(window, cx);
        }
        self.show_tab(SideTab::Activity);
        cx.notify();
    }

    /// To the pane with leaf id `leaf`, from Activity's list or panel. A closed pane's entry says
    /// so.
    pub(super) fn go_to_leaf(&mut self, leaf: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_pane_of(leaf).is_none() {
            return toast_refused(window, cx, PANE_CLOSED);
        }
        self.show_pane_of(leaf, window, cx);
    }

    /// Clear under the log: the log goes, the agents stay. The button that had the keys goes
    /// with it, so they go back to the panes, or to a document in front of them.
    fn clear_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.activity_log.clear();
        match self.side.front() {
            Some(kind) => self.show_doc(kind, window, cx),
            None => self.activate_in_tab(window, cx),
        }
        cx.notify();
    }

    /// The side panel's Activity tab (#760): every agent under its state's section, over the
    /// newest entries of the log. A click on a card or an entry goes to its pane; the panel stays.
    pub(super) fn render_activity_panel(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // A layout's Activity mod in its place (#1064).
        if let Some(part) = self.render_mod_activity(t, cx) {
            return part;
        }
        let rows = self.activity_agents(cx);
        let mut items: Vec<AnyElement> = Vec::new();
        let mut at = 0;
        for (group, of) in sections(&rows) {
            items.push(heading(group, of.len(), t));
            if of.is_empty() {
                items.push(nothing(format!("activity-empty-{}", group.id()), group.empty(), t));
            }
            for row in of {
                items.push(self.agent_card(at, row, t, cx));
                at += 1;
            }
        }
        let log = self.shown_log(LOG_SHOWN, cx);
        let clear = (!log.is_empty()).then(|| {
            let clear = Button::new("activity-clear", "Clear")
                .variant(ButtonVariant::Text)
                .on_press(cx.listener(|ws, _: &Pressed, window, cx| ws.clear_activity(window, cx)));
            div().debug_selector(|| "activity-clear".to_owned()).flex_none().child(clear)
        });
        items.push(
            div()
                .flex()
                .items_center()
                .justify_between()
                .min_h(px(22.0))
                .px(px(12.0))
                .pt(px(12.0))
                .child(caption("Log", t))
                .children(clear)
                .into_any_element(),
        );
        if log.is_empty() {
            items.push(nothing("activity-no-entries".into(), "Nothing yet", t));
        }
        // Every row leaves the same room for its time: more once one of them names its day.
        let today = chrono::Local::now().date_naive();
        let times: Vec<String> = log.iter().map(|e| clock(e.at, today)).collect();
        let time_width = if times.iter().any(|time| time.len() > 5) { 62.0 } else { 36.0 };
        for (at, (entry, time)) in log.iter().zip(times).enumerate() {
            items.push(self.entry_row(at, entry, (time, time_width), t, cx));
        }
        ScrollArea::new("activity-panel", &self.side.activity_scroll)
            .padding(0.0, 8.0)
            .children(items)
            .into_any_element()
    }

    /// Activity as the board (#940, `"form": "board"`): every agent's card in the column of its
    /// state, in the panel's order; no log.
    pub(super) fn render_activity_board(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // A layout's Activity mod in its place (#1064).
        if let Some(part) = self.render_mod_activity(t, cx) {
            return part;
        }
        let rows = self.activity_agents(cx);
        let mut at = 0;
        let mut columns = Vec::new();
        for (group, of) in sections(&rows) {
            let id = format!("activity-board-{}", group.id());
            let mut column = div()
                .debug_selector(move || id)
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .child(heading(group, of.len(), t));
            if of.is_empty() {
                let selector = format!("activity-empty-{}", group.id());
                column = column.child(nothing(selector, group.empty(), t));
            }
            for row in of {
                column = column.child(self.agent_card(at, row, t, cx));
                at += 1;
            }
            columns.push(column);
        }
        ScrollArea::new("activity-board", &self.side.activity_scroll)
            .padding(0.0, 8.0)
            .child(div().flex().items_start().gap(px(8.0)).px(px(4.0)).children(columns))
            .into_any_element()
    }

    /// An agent's card: its mark, its pane's name and how long its state has held; under them
    /// its tab, the badge of a state that waits on the user (#752) and what its pane header
    /// says. A done agent not looked at yet has the unseen dot.
    fn agent_card(
        &self,
        at: usize,
        row: &AgentRow,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (leaf, listed, badged) =
            (row.leaf_id.clone(), row.leaf_id.clone(), row.leaf_id.clone());
        // The hover's tint over the card's own fill: alone it is see-through.
        let hover = t.hover.over(t.bg_elev);
        let unseen = row.group == Group::Done
            && layout::pane_of(&row.leaf_id)
                .is_some_and(|id| self.blink_color_of(id, cx).is_some());
        let name = cut_text(("activity-agent-name", at), row.name.clone())
            .flex_1()
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text));
        let top = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(manifold_ui::mark(
                super::pulse::mark_shape(Some(row.status)),
                t.state(row.color),
                t.bg_elev,
                8.0,
            ))
            .child(name)
            .when(unseen, |d| d.child(dot(t.state(row.color)).size(px(6.0))))
            // How long its state has held (#753).
            .when(!row.age.is_empty(), |d| {
                d.child(div().flex_none().text_color(hsla(t.text_faint)).child(row.age.clone()))
            });
        // Waiting on the user: the badge, then what its header says after it (#752). Done: what
        // follows the word, which its section says already.
        let badge = row.status.badge();
        let after = badge.is_some() || row.group == Group::Done;
        let line = if after { &row.detail } else { &row.state };
        let badge = badge.map(|(words, c)| {
            manifold_ui::badge(t.state(c), t.bg_elev)
                .debug_selector(move || format!("activity-agent-badge-{badged}"))
                .child(words)
        });
        // A tab named as its pane (#976) has no line of its own.
        let tab = (!row.tab.is_empty()).then(|| {
            let tab = cut_text(("activity-agent-tab", at), row.tab.clone())
                .text_color(hsla(t.text_faint));
            div().flex_initial().min_w_0().max_w(px(120.0)).child(tab)
        });
        let has_tab = tab.is_some();
        let under = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            // Under the name, past the mark.
            .pl(px(16.0))
            .text_color(hsla(t.text_dim))
            .children(tab)
            .when(has_tab && (badge.is_some() || !line.is_empty()), |d| {
                d.child(div().flex_none().text_color(hsla(t.text_faint)).child("\u{b7}"))
            })
            .children(badge)
            .when(!line.is_empty(), |d| {
                let line = cut_text(("activity-agent-state", at), line.clone());
                d.child(div().flex_1().min_w_0().child(line))
            });
        div()
            .id(("activity-agent", at))
            .debug_selector(move || format!("activity-agent-{listed}"))
            .mx(px(8.0))
            .mb(px(4.0))
            .px(px(10.0))
            .py(px(6.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .rounded(manifold_ui::rpx(tokens::RADIUS_SM))
            .bg(hsla(t.bg_elev))
            .text_size(px(tokens::UI_FONT_XS))
            .cursor_pointer()
            .hover(move |s| s.bg(hsla(hover)))
            .on_click(
                cx.listener(move |ws, _: &ClickEvent, window, cx| ws.go_to_leaf(&leaf, window, cx)),
            )
            .child(top)
            .child(under)
            .into_any_element()
    }

    /// A log entry: when (`time`, in a column `time_width` wide), its dot (the state's colour;
    /// the accent for what an agent asked through the tools), what happened and the pane. A
    /// click goes to the pane.
    fn entry_row(
        &self,
        at: usize,
        entry: &Entry,
        (time, time_width): (String, f32),
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let leaf = entry.leaf_id.clone();
        let hover = t.hover;
        let time = div()
            .flex_none()
            .w(px(time_width))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .child(time);
        let pane = cut_text(("activity-entry-pane", at), entry.label.clone())
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim));
        let text = cut_text(("activity-entry-text", at), entry.text.clone())
            .flex_1()
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text));
        div()
            .id(("activity-entry", at))
            .debug_selector(move || format!("activity-entry-{at}"))
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(12.0))
            .py(px(4.0))
            .cursor_pointer()
            .hover(move |s| s.bg(hsla(hover)))
            .on_click(
                cx.listener(move |ws, _: &ClickEvent, window, cx| ws.go_to_leaf(&leaf, window, cx)),
            )
            .child(time)
            .child(dot(entry.color.map_or(t.accent, |c| t.state(c))))
            .child(text)
            .child(div().flex_initial().min_w_0().max_w(px(100.0)).child(pane))
            .into_any_element()
    }
}

/// When `at` was (ms since the epoch), on this computer's clock: the time of day, `14:02`, with
/// its weekday in front when that was not `today`, `Fri 14:02`: the app runs for days.
pub(super) fn clock(at: u64, today: chrono::NaiveDate) -> String {
    let Some(at) = chrono::Local.timestamp_millis_opt(at as i64).single() else {
        return String::new();
    };
    let format = if at.date_naive() == today { "%H:%M" } else { "%a %H:%M" };
    at.format(format).to_string()
}

/// A state's dot, as the inbox's rows have it.
fn dot(colour: Rgba) -> gpui::Div {
    div().flex_none().size(px(8.0)).rounded_full().bg(hsla(colour))
}

fn caption(text: &'static str, t: &ChromeTheme) -> gpui::Div {
    div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint)).child(text)
}

/// A section's heading: its state's mark (#752), its title and how many agents are in it.
fn heading(group: Group, count: usize, t: &ChromeTheme) -> AnyElement {
    let status = group.status();
    div()
        .debug_selector(move || format!("activity-section-{}", group.id()))
        .flex()
        .items_center()
        .gap(px(6.0))
        .px(px(12.0))
        .pt(px(10.0))
        .pb(px(4.0))
        .text_size(px(tokens::UI_FONT_XS))
        .child(manifold_ui::mark(
            super::pulse::mark_shape(Some(status)),
            t.state(status.dot_color()),
            // The heading sits on the panel itself; only the cards under it are `bg_elev`.
            t.bg,
            8.0,
        ))
        .child(div().text_color(hsla(t.text_dim)).child(group.title()))
        .when(count > 0, |d| d.child(div().text_color(hsla(t.text_faint)).child(count.to_string())))
        .into_any_element()
}

/// One line where a section or the log has nothing to show.
fn nothing(selector: String, text: &'static str, t: &ChromeTheme) -> AnyElement {
    div()
        .debug_selector(move || selector)
        .px(px(12.0))
        .pb(px(4.0))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_faint))
        .child(text)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::pane::Shell;
    use crate::workspace::ShowSideTab;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use manifold_core::layout::Tabs;
    use manifold_core::palette::ThemeId;
    use manifold_core::shell::PaneLaunch;
    use manifold_pulse::Status;

    /// Panes 1 to `panes` side by side in one tab, their shells never started, the first one
    /// active.
    fn setup(cx: &mut TestAppContext, panes: u64) -> (Entity<Workspace>, &mut VisualTestContext) {
        setup_tabs(cx, panes, false)
    }

    /// The same, and with `other_tab` one more pane in a second tab.
    fn setup_tabs(
        cx: &mut TestAppContext,
        panes: u64,
        other_tab: bool,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        let file = manifold_config::store::ConfigFile::detached(
            manifold_config::repair::Platform::current(),
        );
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            manifold_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        // The pane's pty has threads of its own, which wake its tasks from outside the test's
        // thread: gpui's check for that stands down.
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut ids: Vec<(PaneId, PaneLaunch)> =
                (1..=panes).map(|id| (id, PaneLaunch::default())).collect();
            let mut tabs = Tabs::new(&ids, 1);
            if other_tab {
                tabs.open_tab(panes + 1, &PaneLaunch::default());
                ids.push((panes + 1, PaneLaunch::default()));
            }
            let shells = ids
                .into_iter()
                .map(|(id, launch)| {
                    let none = || "none".to_owned();
                    let shell = Shell::start_pane(
                        Err(none()),
                        Some(none()),
                        manifold_core::theme_file::Palette::builtin(ThemeId::default()),
                    )
                    .unwrap();
                    (id, launch, shell)
                })
                .collect();
            let mut ws = Workspace::new(tabs, shells, launcher, false, window, cx);
            ws.boot = super::super::Boot::Gone;
            ws
        });
        cx.update(|window, _| window.activate_window());
        super::super::ssh_exit::wait_until_ended(&view, cx);
        (view, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    /// Whether `selector` is on screen, as the window draws it now.
    fn drawn(selector: &'static str, cx: &mut VisualTestContext) -> bool {
        draw(cx);
        cx.debug_bounds(selector).is_some()
    }

    /// A click on `selector`, as the window draws it now.
    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        draw(cx);
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"));
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    }

    fn set_status(
        view: &Entity<Workspace>,
        id: PaneId,
        info: PulseInfo,
        cx: &mut VisualTestContext,
    ) {
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&id].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(info, cx));
        });
        cx.run_until_parked();
    }

    fn info(status: Status, label: &str) -> PulseInfo {
        PulseInfo { status, label: label.into(), ..PulseInfo::default() }
    }

    /// The log, newest first: each entry's pane and tab, and what it says.
    fn logged(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<(String, String)> {
        cx.update(|_, cx| {
            let log = view.read(cx).activity_log.newest_first();
            log.into_iter().map(|e| (e.label, e.text)).collect()
        })
    }

    fn cards(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count())
    }

    /// The panel on Activity, as the picker and `--actions` open it.
    fn open_panel(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let tab = ShowSideTab { tab: "activity".into() };
                ws.show_side_tab(&tab, window, cx)
            })
        });
        cx.run_until_parked();
    }

    /// Where the window drew `selector` last, if it did.
    fn bounds(selector: String, cx: &mut VisualTestContext) -> Option<gpui::Bounds<gpui::Pixels>> {
        cx.debug_bounds(Box::leak(selector.into_boxed_str()))
    }

    /// The section pane `leaf`'s card is drawn in: the last heading above it.
    fn section_of(leaf: &str, cx: &mut VisualTestContext) -> &'static str {
        draw(cx);
        let card = bounds(format!("activity-agent-{leaf}"), cx)
            .unwrap_or_else(|| panic!("{leaf} has no card"));
        let headings: Vec<_> = Group::ALL
            .into_iter()
            .filter_map(|g| Some((g, bounds(format!("activity-section-{}", g.id()), cx)?)))
            .collect();
        assert_eq!(headings.len(), 4, "a section without its heading");
        headings.into_iter().rev().find(|(_, b)| b.top() <= card.top()).map_or("", |(g, _)| g.id())
    }

    fn shows_activity(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| view.read(cx).side.shows(SideTab::Activity))
    }

    /// #760: WHEN More… in Activity's list is clicked THEN the side panel opens on Activity, and
    /// no card. The button is there with no agent anywhere.
    #[gpui::test]
    fn more_opens_the_panel_on_activity_and_no_card(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        assert!(!shows_activity(&view, cx));
        // The keys in a pane, as in the running app.
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(1, window, cx)));
        click("tool-activity", cx);
        // Its list first (#687): no agent yet, the line, More….
        click("menu-row-2", cx);
        assert_eq!(cards(&view, cx), 0, "a card");
        assert!(shows_activity(&view, cx), "the panel is not on Activity");
        assert!(drawn("activity-empty-needs-you", cx), "no line for the empty section");
        assert!(drawn("activity-no-entries", cx), "no line for the empty log");
        assert!(!drawn("activity-clear", cx), "nothing to clear");
    }

    /// More… in a window too narrow for the panel (#532) still shows it.
    #[gpui::test]
    fn more_shows_the_panel_in_a_narrow_window(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        cx.simulate_resize(gpui::size(px(640.0), px(600.0)));
        draw(cx);
        assert!(!drawn("activity-section-needs-you", cx));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_activity(&OpenActivity, window, cx))
        });
        assert!(drawn("activity-section-needs-you", cx), "the narrow window hid the panel");
    }

    /// More… with Home in front: Home goes, and the panel shows beside the panes.
    #[gpui::test]
    fn more_on_home_shows_the_panel(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
        assert!(cx.update(|_, cx| view.read(cx).page.is_some()), "no Home");
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_activity(&OpenActivity, window, cx))
        });
        assert!(drawn("activity-section-needs-you", cx), "Home hid the panel");
    }

    /// Each change of state is one entry under the pane's name and its tab's; the steps of a
    /// turn add none.
    #[gpui::test]
    fn a_change_of_state_is_one_entry_and_a_turns_steps_add_none(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        let before = epoch_now_ms();
        // A fresh pane has a name from the pool: the entry is under the one it has.
        let (tab, name) = cx.update(|_, cx| {
            let ws = view.read(cx);
            (ws.tabs.title(0).to_owned(), ws.pane_label(2).to_string())
        });
        assert!(!name.is_empty());
        let pane = format!("{name} \u{b7} {tab}");
        set_status(&view, 2, info(Status::Working, "Thinking"), cx);
        set_status(&view, 2, info(Status::Working, "Reading"), cx);
        set_status(&view, 2, info(Status::Working, "Editing"), cx);
        assert_eq!(logged(&view, cx), [(pane.clone(), "Working".to_owned())]);
        let done = PulseInfo { dur: Some("1m4s".into()), ..info(Status::Done, "Done") };
        set_status(&view, 2, done, cx);
        let asks = PulseInfo { needs_approval: true, ..info(Status::Waiting, "Needs input") };
        set_status(&view, 1, asks, cx);
        let said: Vec<String> = logged(&view, cx).into_iter().map(|(_, text)| text).collect();
        assert_eq!(said, ["Needs approval", "Done, took 1m4s", "Working"]);
        // A pane the user named is logged under that name.
        cx.update(|_, cx| view.update(cx, |ws, _| assert!(ws.tabs.rename(2, "Alpha"))));
        set_status(&view, 2, info(Status::Working, "Thinking"), cx);
        assert_eq!(logged(&view, cx)[0], (format!("Alpha \u{b7} {tab}"), "Working".to_owned()));
        // Each with the time it happened at.
        let log = cx.update(|_, cx| view.read(cx).activity_log.newest_first());
        let now = epoch_now_ms();
        assert!(log.iter().all(|e| (before..=now).contains(&e.at)), "an entry without its time");
    }

    /// #976: an entry names a tab of one named pane as the sidebar does, by that pane's name.
    #[gpui::test]
    fn an_entry_names_the_tab_as_the_sidebar_does(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.tabs.rename_tab(0, "Tab 1");
                assert!(ws.tabs.rename_by(1, "Fix login", "agent", None));
            })
        });
        set_status(&view, 1, info(Status::Working, "Thinking"), cx);
        let row = cx.update(|_, cx| view.read(cx).shown_tab_title(0, cx).to_string());
        assert_eq!(row, "Fix login");
        // Named once: the tab is named as its pane.
        assert_eq!(logged(&view, cx), [("Fix login".to_owned(), "Working".to_owned())]);
    }

    /// An entry of today shows its time of day; one of another day names the day too.
    #[test]
    fn an_entry_of_another_day_names_its_day() {
        let now = chrono::Local::now();
        let (at, today) = (now.timestamp_millis() as u64, now.date_naive());
        let same = clock(at, today);
        assert_eq!((same.len(), &same[2..3]), (5, ":"), "{same}");
        let then = clock(at - 3 * 24 * 60 * 60 * 1000, today);
        assert_eq!((then.len(), &then[3..4], &then[6..7]), (9, " ", ":"), "{then}");
    }

    /// The agents' status lines leave out what the pane headers leave out
    /// (`settings.pulse.telemetry`): the turn's duration, here.
    #[gpui::test]
    fn an_agents_line_follows_the_telemetry_setting(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        let done = PulseInfo { dur: Some("1m4s".into()), ..info(Status::Done, "Done") };
        set_status(&view, 1, done, cx);
        let line = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).activity_agents(cx)[0].state.clone())
        };
        assert_eq!(line(cx), "Done");
        cx.update(|_, cx| cx.set_global(PulseSettings(serde_json::json!({"telemetry": true}))));
        assert_eq!(line(cx), "Done \u{b7} 1m4s");
    }

    /// #940: WHEN Activity's form is the board THEN the agents show as cards in
    /// columns by state.
    #[gpui::test]
    fn the_board_shows_the_agents_in_columns_by_state(cx: &mut TestAppContext) {
        let (view, cx) = setup_tabs(cx, 3, true);
        set_status(&view, 1, info(Status::Waiting, "Needs input"), cx);
        set_status(&view, 2, info(Status::Working, "Editing"), cx);
        set_status(&view, 4, info(Status::Done, "Done"), cx); // the other tab
        let text = r#"{"body":{"row":["panes",{"block":"activity","form":"board","size":900}]}}"#;
        crate::workspace::areas::tests::use_file(&view, text, cx);
        let column_of = |leaf: &str, cx: &mut VisualTestContext| {
            let card = bounds(format!("activity-agent-{leaf}"), cx)
                .unwrap_or_else(|| panic!("{leaf} has no card"));
            Group::ALL
                .into_iter()
                .find(|g| {
                    let column = bounds(format!("activity-board-{}", g.id()), cx);
                    column.is_some_and(|c| c.left() <= card.left() && card.right() <= c.right())
                })
                .map_or("", |g| g.id())
        };
        draw(cx);
        assert_eq!(column_of("pane-1", cx), "needs-you");
        assert_eq!(column_of("pane-2", cx), "working");
        assert_eq!(column_of("pane-4", cx), "done");
        assert!(!drawn("activity-agent-pane-3", cx), "a pane without an agent has a card");
        // Side by side: four columns in a row.
        let tops: Vec<_> = Group::ALL
            .iter()
            .map(|g| bounds(format!("activity-board-{}", g.id()), cx).expect("a column").top())
            .collect();
        assert!(tops.windows(2).all(|w| w[0] == w[1]), "not one row of columns: {tops:?}");
        assert!(!drawn("activity-clear", cx) && !drawn("activity-no-entries", cx), "the log");
    }

    /// #760: WHEN the panel is open THEN every agent of every tab sits in the section of its
    /// state; a pane without an agent has no card.
    #[gpui::test]
    fn the_panel_puts_every_agent_of_every_tab_in_its_section(cx: &mut TestAppContext) {
        let (view, cx) = setup_tabs(cx, 3, true);
        set_status(&view, 1, info(Status::Waiting, "Needs input"), cx);
        set_status(&view, 2, info(Status::Working, "Editing"), cx);
        set_status(&view, 4, info(Status::Done, "Done"), cx); // the other tab
        open_panel(&view, cx);
        assert_eq!(section_of("pane-1", cx), "needs-you");
        assert_eq!(section_of("pane-2", cx), "working");
        assert_eq!(section_of("pane-4", cx), "done");
        assert!(!drawn("activity-agent-pane-3", cx), "a pane without an agent has a card");
    }

    /// #760: WHEN an agent changes state THEN its card moves to that section, in the open panel.
    #[gpui::test]
    fn a_card_moves_when_its_agent_changes_state(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        set_status(&view, 1, info(Status::Working, "Editing"), cx);
        open_panel(&view, cx);
        assert_eq!(section_of("pane-1", cx), "working");
        set_status(&view, 1, info(Status::Done, "Done"), cx);
        assert_eq!(section_of("pane-1", cx), "done");
        assert!(drawn("activity-empty-working", cx), "its card stayed under Working too");
    }

    /// #760: WHEN a card is clicked THEN its pane shows beside the panel and has the keys, from
    /// another tab too.
    #[gpui::test]
    fn a_click_on_a_card_shows_its_pane_with_the_keys(cx: &mut TestAppContext) {
        let (view, cx) = setup_tabs(cx, 1, true);
        let shown = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let ws = view.read(cx);
                (ws.tabs.active_index(), ws.active)
            })
        };
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_pane_of("pane-1", window, cx)));
        let other = cx.update(|_, cx| view.read(cx).tabs.tab_of(2).expect("pane 2 has a tab"));
        assert_eq!((shown(cx), other), ((0, 1), 1));
        set_status(&view, 2, info(Status::Working, "Editing"), cx);
        open_panel(&view, cx);
        click("activity-agent-pane-2", cx);
        assert_eq!(shown(cx), (other, 2), "the card did not show its pane");
        let keys = cx.update(|window, cx| {
            view.read(cx).panes[&2].view.read(cx).focus_handle().is_focused(window)
        });
        assert!(keys, "the pane has not the keys");
        assert!(shows_activity(&view, cx), "the panel closed");
    }

    /// #760: WHEN a section has no agent THEN it says so in one short line.
    #[gpui::test]
    fn an_empty_section_says_so_in_one_line(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        set_status(&view, 1, info(Status::Working, "Editing"), cx);
        open_panel(&view, cx);
        for empty in ["activity-empty-needs-you", "activity-empty-done", "activity-empty-idle"] {
            assert!(drawn(empty, cx), "no {empty}");
        }
        assert!(!drawn("activity-empty-working", cx), "Working has an agent");
        // One line: as tall as a line of its text, no more.
        let line = cx.debug_bounds("activity-empty-done").expect("drawn");
        assert!(line.size.height < px(2.0 * tokens::UI_FONT_SM + 8.0), "{line:?}");
    }

    /// #760: WHEN an agent changes state or calls Manifold's tools THEN the log under the agents
    /// says so, in the open panel: a new agent and a new entry show without opening it again.
    /// (What a tool call logs: `agent_asks`' tests.)
    #[gpui::test]
    fn the_panel_follows_the_agents_and_the_log_while_open(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        set_status(&view, 2, info(Status::Working, "Editing"), cx);
        open_panel(&view, cx);
        assert!(drawn("activity-agent-pane-2", cx), "the working pane is not listed");
        assert!(!drawn("activity-agent-pane-1", cx), "a pane without an agent is listed");
        assert!(drawn("activity-entry-0", cx) && !drawn("activity-entry-1", cx));
        set_status(&view, 1, info(Status::Done, "Done"), cx);
        assert!(drawn("activity-agent-pane-1", cx), "the open panel missed a new agent");
        assert!(drawn("activity-entry-1", cx), "the open panel missed a new entry");
        // What an agent asked of the tools, as the listener logs it: no state's colour.
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.log_activity(1, "Asked to open /tmp".into(), None, cx);
            })
        });
        assert!(drawn("activity-entry-2", cx), "the open panel missed a tool call");
        // The log is under the agents.
        let idle = cx.debug_bounds("activity-section-idle").expect("drawn");
        let newest = cx.debug_bounds("activity-entry-0").expect("drawn");
        assert!(newest.top() > idle.bottom(), "the log is not under the agents");
        assert_eq!(cards(&view, cx), 0);
    }

    /// The panel draws the newest hundred entries of the log, newest first, not all it keeps.
    #[gpui::test]
    fn the_panel_shows_the_newest_hundred_entries(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                // Each of a pane of its own: no pane is near its own limit.
                for at in 0..150 {
                    ws.activity_log.add(Entry {
                        at,
                        leaf_id: layout::leaf_id(100 + at),
                        label: "Gone \u{b7} Tab".into(),
                        text: format!("entry {at}"),
                        color: None,
                    });
                }
            })
        });
        open_panel(&view, cx);
        assert!(drawn("activity-entry-99", cx), "fewer than a hundred");
        assert!(!drawn("activity-entry-100", cx), "more than a hundred");
        let (newest, oldest) =
            (cx.debug_bounds("activity-entry-0"), cx.debug_bounds("activity-entry-99"));
        assert!(newest.expect("drawn").top() < oldest.expect("drawn").top());
        let shown = cx.update(|_, cx| view.read(cx).shown_log(1, cx)[0].text.clone());
        assert_eq!(shown, "entry 149", "the first is not the newest");
    }

    /// A click on a log entry goes to its pane, and the panel stays.
    #[gpui::test]
    fn an_entry_goes_to_its_pane_and_the_panel_stays(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        let active = |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).active);
        set_status(&view, 2, info(Status::Working, "Editing"), cx);
        assert_eq!(active(cx), 1);
        open_panel(&view, cx);
        click("activity-entry-0", cx);
        assert_eq!(active(cx), 2, "the entry did not go to the pane");
        assert!(shows_activity(&view, cx), "the panel closed");
    }

    /// An entry outlives its pane: a click on it says the pane is closed, and the panel stays.
    #[gpui::test]
    fn an_entry_of_a_closed_pane_says_so_and_the_panel_stays(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.activity_log.add(Entry {
                    at: 0,
                    leaf_id: layout::leaf_id(99),
                    label: "Gone \u{b7} Tab".into(),
                    text: "Done".into(),
                    color: None,
                })
            })
        });
        open_panel(&view, cx);
        click("activity-entry-0", cx);
        cx.update(|_, cx| assert!(view.read(cx).overlay.read(cx).toast_showing()));
        assert!(shows_activity(&view, cx), "the panel went with nowhere to go");
    }

    /// Clear with a document in front of the panes: it stays in front.
    #[gpui::test]
    fn clear_leaves_a_document_in_front(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        set_status(&view, 1, info(Status::Working, "Editing"), cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(1, window, cx)));
        // From the pane's keys up to the workspace, as the window drew it.
        draw(cx);
        cx.dispatch_action(super::super::side_panel::OpenTestDoc);
        cx.run_until_parked();
        let front =
            |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).side.front().is_some());
        assert!(front(cx), "no document in front");
        open_panel(&view, cx);
        click("activity-clear", cx);
        assert!(logged(&view, cx).is_empty());
        assert!(front(cx), "Clear sent the document back");
    }

    /// Clear empties the log; the agents stay listed, and the keys go back to the panes.
    #[gpui::test]
    fn clear_empties_the_log_and_keeps_the_agents(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        set_status(&view, 1, info(Status::Working, "Editing"), cx);
        open_panel(&view, cx);
        assert!(drawn("activity-entry-0", cx));
        click("activity-clear", cx);
        assert!(logged(&view, cx).is_empty());
        assert!(drawn("activity-no-entries", cx) && !drawn("activity-entry-0", cx));
        assert!(drawn("activity-agent-pane-1", cx), "Clear took the agents too");
        let keys = cx.update(|window, cx| {
            view.read(cx).panes[&1].view.read(cx).focus_handle().is_focused(window)
        });
        assert!(keys, "the keys are not back in the pane");
    }

    /// What the layout's Activity mod shows now, as one text.
    fn mod_shows(cx: &mut VisualTestContext) -> String {
        format!("{:?}", cx.update(|_, cx| crate::mods::slot_view(cx, "activity")))
    }

    /// The first button the layout's Activity mod shows: the first agent's.
    fn first_button(cx: &mut VisualTestContext) -> Option<u32> {
        use manifold_mods::view::Node;
        fn find(node: &Node) -> Option<u32> {
            match node {
                Node::Button { click, .. } => Some(*click),
                Node::Column(parts) | Node::Row(parts) => parts.iter().find_map(find),
                _ => None,
            }
        }
        let view = cx.update(|_, cx| crate::mods::slot_view(cx, "activity"));
        view.and_then(|(_, view)| find(view.as_ref()?))
    }

    /// The layout naming mod `id` (running `main`) as its Activity, the panel open on it.
    fn activity_through(
        view: &Entity<Workspace>,
        data: &std::path::Path,
        id: &str,
        main: &str,
        cx: &mut VisualTestContext,
    ) -> std::sync::mpsc::Receiver<manifold_mods::runner::Out> {
        use crate::workspace::mod_parts::tests::{mods_on, pump};
        let said = mods_on(data, &[(id, main)], cx);
        let layout = format!(
            r#"{{"body": {{"row": ["panes", "activity"]}}, "parts": {{"activity": "mod:{id}"}}}}"#
        );
        crate::workspace::areas::tests::use_file(view, &layout, cx);
        open_panel(view, cx);
        pump(&said, cx, "the mod running", |cx| cx.update(|_, cx| crate::mods::running(cx, id)));
        said
    }

    /// #1064: WHEN the user opens Activity THEN the shipped mod shows every agent under its
    /// state's section over the log; WHEN an agent's state changes THEN it follows.
    #[gpui::test]
    fn the_shipped_activity_mod_lists_the_agents_by_state_and_follows(cx: &mut TestAppContext) {
        use crate::workspace::mod_parts::tests::{pump, shipped_main_of};
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = setup(cx, 2);
        set_status(&view, 1, info(Status::Working, "build"), cx);
        set_status(&view, 2, info(Status::Waiting, "tests"), cx);
        let main = shipped_main_of("manifold-activity");
        let said = activity_through(&view, tmp.path(), "manifold-activity", main, cx);
        pump(&said, cx, "the agents in their sections", |cx| {
            let shows = mod_shows(cx);
            ["Needs you 1", "Working 1", "Done 0", "Nobody needs you"]
                .iter()
                .all(|w| shows.contains(w) != (*w == "Nobody needs you"))
                && shows.contains("Needs your input")
        });
        assert!(drawn("activity-mod", cx), "the mod is not in the panel");
        assert!(!drawn("activity-section-needs-you", cx), "Manifold's own list shows too");
        set_status(&view, 1, info(Status::Done, "build"), cx);
        pump(&said, cx, "the agent moved to Done", |cx| {
            let shows = mod_shows(cx);
            shows.contains("Done 1") && shows.contains("Working 0")
        });
    }

    /// #1064: WHEN the user clicks an agent in the Activity mod THEN its pane shows.
    #[gpui::test]
    fn a_click_on_an_agent_in_the_activity_mod_shows_its_pane(cx: &mut TestAppContext) {
        use crate::workspace::mod_parts::tests::{pump, shipped_main_of};
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = setup(cx, 2);
        set_status(&view, 2, info(Status::Waiting, "tests"), cx);
        let main = shipped_main_of("manifold-activity");
        let said = activity_through(&view, tmp.path(), "manifold-activity", main, cx);
        pump(&said, cx, "the agent's button", |cx| first_button(cx).is_some());
        assert_eq!(cx.update(|_, cx| view.read(cx).active), 1);
        let click = first_button(cx).unwrap();
        let at = crate::mods::CopyAt::Slot("activity".into());
        cx.update(|_, cx| crate::mods::click(cx, "manifold-activity", Some(&at), click));
        pump(&said, cx, "its pane shown", |cx| cx.update(|_, cx| view.read(cx).active == 2));
    }

    /// #1136: WHEN a layout names a mod from the gallery, a link or a sync for Activity THEN it
    /// gets no activity, also once an agent's state changed, and Manifold's own list shows.
    #[gpui::test]
    fn a_mod_from_elsewhere_gets_no_activity_and_manifolds_list_shows(cx: &mut TestAppContext) {
        use crate::workspace::mod_parts::tests::foreign_mod_on;
        let (view, cx) = setup(cx, 1);
        for origin in ["gallery", "link", "sync"] {
            let tmp = tempfile::tempdir().unwrap();
            let main = "manifold.show(JSON.stringify(manifold.activity()));";
            let _said = foreign_mod_on(tmp.path(), ("feed", main), origin, cx);
            let layout = r#"{"body": {"row": ["panes", "activity"]},
                "parts": {"activity": "mod:feed"}}"#;
            crate::workspace::areas::tests::use_file(&view, layout, cx);
            open_panel(&view, cx);
            for status in [Status::Working, Status::Waiting] {
                set_status(&view, 1, info(status, "Editing"), cx);
                assert!(!drawn("activity-mod", cx), "{origin}: it shows in Activity's place");
                assert!(drawn("activity-agent-pane-1", cx), "{origin}: Manifold's list is gone");
                let copy = cx.update(|_, cx| crate::mods::slot_view(cx, "activity"));
                assert!(copy.is_none(), "{origin}: it was told the agents and the log");
            }
        }
    }

    /// #1064: WHEN the user duplicates `manifold-activity` and the layout names the copy THEN
    /// the copy's changes show in its place.
    #[gpui::test]
    fn a_copy_of_the_activity_mod_shows_its_changes(cx: &mut TestAppContext) {
        use crate::workspace::mod_parts::tests::{pump, shipped_main_of};
        let tmp = tempfile::tempdir().unwrap();
        let mods_dir = tmp.path().join("shipped");
        let mut written = std::collections::BTreeMap::new();
        let items = manifold_core::shipped::MODS;
        crate::shipped::install(crate::shipped::Kind::Mods, &mods_dir, items, &mut written);
        let copy =
            crate::shipped::duplicate_mod(&mods_dir, "manifold-activity", &mut |_, _| Ok(()))
                .unwrap();
        assert_eq!(copy, "activity-copy");
        let main = std::fs::read_to_string(mods_dir.join(&copy).join("main.js")).unwrap();
        assert_eq!(main, shipped_main_of("manifold-activity"), "the copy is the shipped code");
        let changed = main.replace("\"Log\"", "\"History\"");
        let (view, cx) = setup(cx, 1);
        let said = activity_through(&view, tmp.path(), &copy, &changed, cx);
        pump(&said, cx, "the copy's change", |cx| mod_shows(cx).contains("History"));
    }
}
