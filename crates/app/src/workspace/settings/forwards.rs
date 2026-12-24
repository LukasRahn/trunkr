//! Settings › Port forwards (#387, #393): the forward profiles on the left, "New forward" on top
//! and each with its switch; the open one's editor on the right, its kind a heading, its picture
//! a scene of the way (#690, `port_forward::picture`) with the fields under it, and one sentence
//! saying what will happen. And the title bar's quick menu, which switches them.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Div, Entity, Focusable, FontWeight, Pixels,
    Point, Render, Stateful, Subscription, WeakEntity, Window, canvas, div, prelude::*, px,
};
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::flags::Flags;
use manifold_core::port_forward::{self as pf, Field, Kind, PortForward};
use manifold_core::ssh::{SshRef, label as server_label, target_list};
use manifold_core::ssh_form::parse_port;
use manifold_ui::{
    Button, ButtonVariant, MenuFamily, MenuItem, Pressed, ScrollArea, Select, SelectEvent, Size,
    Switch, TextField, TextFieldEvent, TextFieldOptions, Tip, chrome, confirm, cut_text, hsla,
    open_dropdown, toast_refused,
};
use serde_json::{Value, json};

use super::Cat;
use crate::port_forward::picture::{self, Picture, status_colour, status_text};
use crate::port_forward::{
    OpenPortForwards, PortForwards, PortForwardsMenu, Status, forwards, id_of,
};
use crate::workspace::Workspace;
use crate::workspace::screenshot::{self, Kind as ScreenshotKind};

/// The list's width beside the editor.
const LIST_W: f32 = 210.0;
/// The list's height before it scrolls: the editor beside or under it stays in reach.
const LIST_MAX_H: f32 = 360.0;
/// Narrower than this, the editor goes under the list: its padding around the picture with three
/// machines (#690), which the smallest window still shows whole that way.
const EDITOR_MIN_W: f32 = picture::MIN_W + 28.0;

pub(in crate::workspace) struct ForwardsEditor {
    /// The entry being edited; `None` for a new one or nothing open.
    selected: Option<String>,
    draft: Option<Draft>,
    /// Every forward's state when the rows were last drawn: a change draws them again.
    shown: Vec<Status>,
    /// The page's width inside its border when it was last drawn (#675): narrower than the list
    /// and the editor side by side, the list goes over the editor, as wide as it.
    width: Rc<Cell<f32>>,
    _subs: Vec<Subscription>,
}

/// The editor's fields.
struct Draft {
    /// `None`: not saved yet.
    id: Option<String>,
    /// The stored entry it was opened from or last saved as: one that differs now was changed
    /// elsewhere (a sync).
    base: Value,
    kind: Kind,
    name: Entity<TextField>,
    port: Entity<TextField>,
    host: Entity<TextField>,
    host_port: Entity<TextField>,
    /// `None` when there is no SSH server to pick.
    server: Option<Entity<Select>>,
    /// The servers the select offers, as stored (`{"kind": "profile", …}`), and their names.
    servers: Vec<(Value, String)>,
    /// Add was pressed while it could not be added: what is wrong shows from then on.
    tried: bool,
    /// What it was when it opened (#894): one that differs now has edits a switch would drop.
    opened: Value,
    _subs: Vec<Subscription>,
}

/// Every SSH profile, then the `~/.ssh/config` hosts, as the SFTP window offers them.
fn servers(cx: &App) -> Vec<(Value, String)> {
    let profiles = crate::config::list(cx, "sshProfiles");
    let mut out: Vec<(Value, String)> = profiles
        .iter()
        .filter_map(|p| {
            let id = p.get("id")?.as_str()?;
            let text = |k: &str| p.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
            let label = text("name").or_else(|| text("host")).unwrap_or(id);
            Some((json!({"kind": "profile", "id": id}), label.to_owned()))
        })
        .collect();
    let hosts = dirs::home_dir().map(|h| crate::launch::config_hosts(&h)).unwrap_or_default();
    out.extend(hosts.into_iter().map(|h| (json!({"kind": "config-host", "host": h}), h)));
    out
}

fn text_of(f: &Entity<TextField>, cx: &App) -> String {
    f.read(cx).text(cx).trim().to_owned()
}

/// A typed port as stored: the number, or the text as typed, which the check then refuses.
fn port_value(raw: &str) -> Value {
    match parse_port(raw) {
        Ok(Some(port)) => port.into(),
        _ => raw.into(),
    }
}

/// A stored forward as its rows show it: its name, and the forward or why it cannot run.
fn facts(raw: &Value, profiles: &[Value]) -> (String, Result<PortForward, String>) {
    let name = raw.get("name").and_then(Value::as_str).filter(|n| !n.is_empty());
    let name = name.unwrap_or("Broken entry").to_owned();
    let parsed = pf::parse(raw).and_then(|f| {
        let gone = match &f.ssh {
            SshRef::Profile { id } => !profiles.iter().any(|p| id_of(p) == Some(id.as_str())),
            _ => false,
        };
        if gone { Err("SSH profile not found".to_owned()) } else { Ok(f) }
    });
    (name, parsed)
}

/// Every forward's state, in the list's order.
fn states(cx: &App) -> Vec<Status> {
    let Some(p) = cx.try_global::<PortForwards>() else { return Vec::new() };
    forwards(cx).iter().map(|f| p.status(id_of(f).unwrap_or_default())).collect()
}

impl Draft {
    /// The entry as it would be stored (`id` "new" until it is saved).
    fn to_json(&self, cx: &App) -> Value {
        let id = self.id.clone().unwrap_or_else(|| "new".to_owned());
        let mut v = json!({"id": id, "name": text_of(&self.name, cx), "kind": self.kind.as_str(),
            "port": port_value(&text_of(&self.port, cx))});
        if self.kind != Kind::Socks {
            let mut host = text_of(&self.host, cx);
            if host.is_empty() && self.kind == Kind::Remote {
                host = "localhost".into();
            }
            v["host"] = host.into();
            v["hostPort"] = port_value(&text_of(&self.host_port, cx));
        }
        v["ssh"] = self.picked(cx).map_or(Value::Null, |(r, _)| r.clone());
        v
    }

    /// A new forward before a port is typed or Add pressed: nothing is wrong with it yet (#675).
    fn untouched(&self, cx: &App) -> bool {
        self.id.is_none()
            && !self.tried
            && [&self.port, &self.host_port].iter().all(|f| text_of(f, cx).is_empty())
    }

    /// Whether something was changed since it opened or was last saved (#894).
    fn edited(&self, cx: &App) -> bool {
        self.to_json(cx) != self.opened
    }

    fn picked(&self, cx: &App) -> Option<&(Value, String)> {
        let at = self.server.as_ref()?.read(cx).selected();
        self.servers.get(at)
    }
}

impl ForwardsEditor {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let subs = vec![
            cx.observe_global::<PortForwards>(|this, cx| {
                let now = states(cx);
                if now != this.shown {
                    this.shown = now;
                    cx.notify();
                }
            }),
            // The list follows the config: an agent's card may add a forward while the page is
            // open (#690).
            cx.observe_global::<crate::config::AppConfig>(|_, cx| cx.notify()),
        ];
        let mut editor = ForwardsEditor {
            selected: None,
            draft: None,
            shown: states(cx),
            width: Rc::new(Cell::new(f32::MAX)),
            _subs: subs,
        };
        if let Some(id) = forwards(cx).first().and_then(id_of).map(str::to_owned) {
            editor.select(id, cx);
        }
        editor
    }

    fn field(placeholder: &str, initial: &str, cx: &mut Context<Self>) -> Entity<TextField> {
        let opts = TextFieldOptions {
            size: Size::Compact,
            placeholder: placeholder.to_owned().into(),
            initial: initial.to_owned().into(),
            masked: false,
        };
        let field = cx.new(|cx| TextField::new(opts, cx));
        cx.subscribe(&field, |_, _, _: &TextFieldEvent, cx| cx.notify()).detach();
        field
    }

    /// The editor on `raw` (an entry, or a new one's defaults).
    fn open_draft(&mut self, id: Option<String>, raw: &Value, cx: &mut Context<Self>) {
        let text = |k: &str| match raw.get(k) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        };
        let kind = match raw.get("kind").and_then(Value::as_str) {
            Some("remote") => Kind::Remote,
            Some("socks") => Kind::Socks,
            _ => Kind::Local,
        };
        let host_hint = if kind == Kind::Remote { "localhost" } else { "db" };
        let mut draft = Draft {
            id,
            base: raw.clone(),
            kind,
            name: Self::field("Name", &text("name"), cx),
            port: Self::field("8080", &text("port"), cx),
            host: Self::field(host_hint, &text("host"), cx),
            host_port: Self::field("5432", &text("hostPort"), cx),
            server: None,
            servers: Vec::new(),
            tried: false,
            opened: Value::Null,
            _subs: Vec::new(),
        };
        Self::set_servers(&mut draft, raw.get("ssh").filter(|r| !r.is_null()), cx);
        draft.opened = draft.to_json(cx);
        self.draft = Some(draft);
        cx.notify();
    }

    /// `d`'s server picker on `stored` (none: the first server there is).
    fn set_servers(d: &mut Draft, stored: Option<&Value>, cx: &mut Context<Self>) {
        let mut servers = servers(cx);
        let at = match stored {
            None => 0,
            Some(r) => servers.iter().position(|(s, _)| s == r).unwrap_or_else(|| {
                // Gone (a deleted profile, a host this device's ssh_config lacks): shown as such,
                // so a save keeps it instead of quietly pointing the forward elsewhere.
                servers.push((r.clone(), "Missing server".to_owned()));
                servers.len() - 1
            }),
        };
        d._subs.clear();
        d.server = (!servers.is_empty()).then(|| {
            let labels = servers.iter().map(|(_, l)| l.clone().into()).collect();
            let select = cx.new(|cx| Select::new(Size::Compact, labels, at, cx));
            d._subs.push(cx.subscribe(&select, |_, _, _: &SelectEvent, cx| cx.notify()));
            select
        });
        d.servers = servers;
    }

    /// The servers offered again, the one picked kept: a profile may have come or gone since the
    /// editor was made.
    fn refresh_servers(&mut self, cx: &mut Context<Self>) {
        let Some(mut d) = self.draft.take() else { return };
        let picked = d.picked(cx).map(|(r, _)| r.clone());
        // A server picked for one that had none to pick is no edit of the user's (#894).
        let clean = !d.edited(cx);
        Self::set_servers(&mut d, picked.as_ref(), cx);
        if clean {
            d.opened = d.to_json(cx);
        }
        self.draft = Some(d);
        cx.notify();
    }

    /// The page shown again: the servers read anew, and the open forward too if it was changed
    /// or deleted elsewhere since it was opened.
    pub(super) fn shown_again(&mut self, cx: &mut Context<Self>) {
        self.follow_changes(cx);
        self.refresh_servers(cx);
    }

    /// The open forward against the config: changed elsewhere (a sync), it opens again as it is
    /// now; deleted, it closes. Otherwise it stays, edits and all. `true` when it stayed.
    fn follow_changes(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.draft.as_ref().and_then(|d| d.id.clone()) else { return true };
        let now = forwards(cx).into_iter().find(|f| id_of(f) == Some(id.as_str()));
        if now.as_ref() == self.draft.as_ref().map(|d| &d.base) {
            return true;
        }
        match now {
            Some(raw) => self.open_draft(Some(id), &raw, cx),
            None => {
                self.selected = None;
                self.draft = None;
                cx.notify();
            }
        }
        false
    }

    /// The new forward not added yet, if one is open, takes the keys: "New forward" shows it
    /// instead of starting another.
    fn focus_new(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(d) = self.draft.as_ref().filter(|d| d.id.is_none()) else { return false };
        let name = d.name.focus_handle(cx);
        window.focus(&name, cx);
        true
    }

    /// `then` once the open forward's edits may go (#894): at once when it has none, else after
    /// the user's Discard; Cancel keeps them and does nothing.
    fn leave_draft(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if !self.draft.as_ref().is_some_and(|d| d.edited(cx)) {
            return then(self, window, cx);
        }
        let me = cx.weak_entity();
        let body = "The open forward's changes are not saved.";
        confirm(
            window,
            cx,
            "Unsaved changes",
            body,
            "Discard",
            "Cancel",
            move |yes, window, cx| {
                if yes {
                    let _ = me.update(cx, |e, cx| then(e, window, cx));
                }
            },
        );
    }

    /// A click on forward `id`'s row: the one open stays, edits and all; another opens once the
    /// open one's edits may go.
    fn pick(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.draft.is_some() && self.selected.as_deref() == Some(id.as_str()) {
            return;
        }
        self.leave_draft(window, cx, move |e, _, cx| e.select(id, cx));
    }

    /// A new forward of `kind`, once the open one's edits may go.
    fn start_new(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_draft(window, cx, move |e, window, cx| e.new_draft(kind, window, cx));
    }

    fn select(&mut self, id: String, cx: &mut Context<Self>) {
        // The one being edited: what is typed stays.
        if self.draft.is_some() && self.selected.as_deref() == Some(id.as_str()) {
            return;
        }
        let Some(raw) = forwards(cx).into_iter().find(|f| id_of(f) == Some(id.as_str())) else {
            return;
        };
        self.selected = Some(id.clone());
        self.open_draft(Some(id), &raw, cx);
    }

    /// A new forward of `kind`: open, and in the list as "not saved" until it is added.
    fn new_draft(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = None;
        self.open_draft(None, &json!({"name": "New forward", "kind": kind.as_str()}), cx);
        if let Some(d) = &self.draft {
            let name = d.name.focus_handle(cx);
            window.focus(&name, cx);
        }
    }

    fn set_kind(&mut self, kind: Kind, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.draft {
            d.kind = kind;
        }
        cx.notify();
    }

    /// Saves the editor into `settings.portForwards`. A forward that is on starts again with what
    /// was saved: the click is the user's go for the new settings.
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Changed or deleted elsewhere since it was opened: never saved over, nor added back.
        if !self.follow_changes(cx) {
            return toast_refused(window, cx, "Changed on another device");
        }
        let Some(d) = &mut self.draft else { return };
        let Ok(mut f) = pf::parse(&d.to_json(cx)) else {
            d.tried = true;
            return cx.notify();
        };
        let id = d.id.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        f.id = id.clone();
        let on = cx.try_global::<PortForwards>().is_some_and(|p| p.running_as(&id).is_some());
        // A sync filled the list meanwhile: the draft stays unsaved, with what was typed.
        if !crate::port_forward::save(&f, cx) {
            return toast_refused(window, cx, pf::full_text());
        }
        let base = forwards(cx).into_iter().find(|e| id_of(e) == Some(id.as_str()));
        if let Some(d) = &mut self.draft {
            d.id = Some(id.clone());
            d.base = base.unwrap_or_default();
            d.opened = d.to_json(cx);
        }
        self.selected = Some(id.clone());
        if on {
            PortForwards::switch_off(&id, cx);
            PortForwards::switch_on(&id, cx);
        }
        cx.notify();
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.draft.as_ref().and_then(|d| d.id.clone()) else {
            self.draft = None;
            cx.notify();
            return;
        };
        let me = cx.weak_entity();
        let body = "It stops if it is on, and goes from your other devices with the next sync.";
        confirm(window, cx, "Delete this forward?", body, "Delete", "Cancel", move |yes, _, cx| {
            if !yes {
                return;
            }
            PortForwards::switch_off(&id, cx);
            crate::config::update(cx, |c| {
                let mut next = c.clone();
                if let Some(settings) = next.get_mut("settings").and_then(Value::as_object_mut) {
                    let list = pf::deleted(settings, &id);
                    settings.insert("portForwards".into(), list.into());
                }
                next
            });
            let _ = me.update(cx, |w, cx| {
                w.selected = None;
                w.draft = None;
                cx.notify();
            });
        });
    }

    // ---- the list ---------------------------------------------------------------------------

    fn render_list(&self, stacked: bool, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let list = forwards(cx);
        let profiles = crate::config::list(cx, "sshProfiles");
        let full = list.len() >= pf::MAX_FORWARDS;
        let me = cx.weak_entity();
        let add = Button::new("pf-new", "+ New forward")
            .size(Size::Compact)
            .variant(ButtonVariant::Primary)
            .disabled(full)
            .on_press(move |_: &Pressed, window, cx| {
                ask_kind(me.clone(), window.mouse_position(), window, cx)
            });
        let add = if full {
            Tip::new("pf-new-tip", pf::full_text(), add).into_any_element()
        } else {
            add.into_any_element()
        };
        let mut rows = div()
            .id("pf-list")
            .flex()
            .flex_col()
            .gap(px(2.0))
            .max_h(px(LIST_MAX_H))
            .overflow_y_scroll();
        for (i, raw) in list.iter().enumerate() {
            let id = id_of(raw).unwrap_or_default();
            let status = cx.try_global::<PortForwards>().map_or(Status::Off, |p| p.status(id));
            rows = rows.child(self.render_row(i, raw, status, &profiles, t, cx));
        }
        let rows = match self.draft.as_ref().filter(|d| d.id.is_none()) {
            Some(d) => rows.child(unsaved_row(d, t, cx)),
            None if list.is_empty() => rows.child(
                div()
                    .px(px(8.0))
                    .py(px(6.0))
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text_faint))
                    .child("No port forwards yet."),
            ),
            None => rows,
        };
        div()
            .debug_selector(|| "pf-list-box".into())
            .map(|d| if stacked { d.w_full().border_b_1() } else { d.w(px(LIST_W)).border_r_1() })
            .flex_none()
            .flex()
            .flex_col()
            .p(px(8.0))
            .border_color(hsla(t.border))
            .child(
                div().pb(px(6.0)).child(
                    div()
                        .debug_selector(|| "pf-new".into())
                        .relative()
                        .child(add)
                        .child(manifold_ui::menu_anchor(manifold_ui::Align::Left)),
                ),
            )
            .child(rows)
    }

    fn render_row(
        &self,
        i: usize,
        raw: &Value,
        status: Status,
        profiles: &[Value],
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = id_of(raw).unwrap_or_default().to_owned();
        let selected = self.selected.as_deref() == Some(id.as_str());
        forward_row(i, raw, &status, profiles, t)
            .cursor_pointer()
            .when(selected, |d| d.bg(hsla(t.bg_active)))
            .when(!selected, |d| d.hover(|d| d.bg(hsla(t.hover))))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.pick(id.clone(), window, cx);
            }))
            .into_any_element()
    }
}

/// A forward's row as Settings' list and a layout's column show it (#940): its name, what it does
/// or why it cannot run, its state's dot and its switch.
fn forward_row(
    i: usize,
    raw: &Value,
    status: &Status,
    profiles: &[Value],
    t: &ChromeTheme,
) -> Stateful<Div> {
    let id = id_of(raw).unwrap_or_default().to_owned();
    let (name, parsed) = facts(raw, profiles);
    let (line, usable) = match &parsed {
        Err(why) => (why.clone(), false),
        Ok(f) => match server_label(&f.ssh, &target_list(profiles, &[])) {
            server if server.is_empty() => (pf::summary(f), true),
            server => (format!("{} \u{b7} {server}", pf::summary(f)), true),
        },
    };
    let on = matches!(status, Status::On | Status::Connecting { .. });
    let dot = status_colour(status, t).map(|colour| {
        let state = match status {
            Status::On => "on",
            Status::Connecting { .. } => "connecting",
            Status::Failed(_) => "failed",
            Status::Off => "off",
        };
        let dot = div()
            .debug_selector(move || format!("pf-dot-{i}-{state}"))
            .size(px(7.0))
            .flex_none()
            .rounded_full()
            .bg(hsla(colour));
        Tip::new(("pf-dot", i), status_text(status), dot)
    });
    let switch = usable.then(|| {
        let id = id.clone();
        let switch = Switch::new(("pf-on", i), on).on_toggle(move |on, _, cx| {
            if *on {
                PortForwards::switch_on(&id, cx);
            } else {
                PortForwards::switch_off(&id, cx);
            }
        });
        // The switch is not a click on the row: that would open it over unsaved edits.
        div()
            .id(("pf-switch", i))
            .debug_selector(move || format!("pf-switch-{i}"))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(switch)
    });
    div()
        .id(("pf-row", i))
        .flex()
        .items_center()
        .gap(px(8.0))
        .px(px(8.0))
        .py(px(6.0))
        .rounded(manifold_ui::rpx(6.0))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .child(div().text_color(hsla(t.text)).child(cut_text(("pf-name", i), name)))
                .child(
                    div()
                        .text_size(px(tokens::UI_FONT_XS))
                        .text_color(hsla(if usable { t.text_faint } else { t.danger }))
                        .child(cut_text(("pf-line", i), line)),
                ),
        )
        .children(dot)
        .children(switch)
}

impl ForwardsEditor {
    // ---- the editor ---------------------------------------------------------------------------

    fn render_editor(&self, t: &ChromeTheme, window: &Window, cx: &mut Context<Self>) -> Div {
        let pane = div()
            .debug_selector(|| "pf-editor".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(EDITOR_MIN_W))
            .gap(px(12.0))
            .p(px(14.0));
        let Some(d) = &self.draft else {
            let hint = div()
                .m_auto()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
                .child("Pick a forward, or add one.");
            return pane.child(hint);
        };
        let json = d.to_json(cx);
        let server = d.picked(cx).map_or("the server", |(_, l)| l.as_str()).to_owned();
        let (said, bad) = match pf::parse(&json) {
            Ok(f) => (pf::sentence(&f, &server), false),
            Err(_) if d.untouched(cx) => (String::new(), false),
            Err(why) => (why, true),
        };
        // The sentence wraps in the editor's width; the button for its address goes under it.
        let sentence = div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(8.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(if bad { t.danger } else { t.text_dim }))
            .when(bad, |s| s.debug_selector(|| "pf-problem".into()))
            .child(div().w_full().child(said))
            .children(open_button(d, cx));
        let new = d.id.is_none();
        let delete = Button::new("pf-delete", if new { "Discard" } else { "Delete" })
            .size(Size::Compact)
            .variant(ButtonVariant::Ghost)
            .on_press(cx.listener(|this, _: &Pressed, window, cx| this.delete(window, cx)));
        let save = Button::new("pf-save", if new { "Add" } else { "Save" })
            .size(Size::Compact)
            .variant(ButtonVariant::Primary)
            .disabled(bad)
            .on_press(cx.listener(|this, _: &Pressed, window, cx| this.save(window, cx)));
        let name = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .w(px(240.0))
            .child(label("Name", t))
            .child(d.name.clone());
        pane.child(self.render_head(d.kind, t, cx))
            .child(name)
            .child(self.render_picture(d, t, window, cx))
            .child(sentence)
            .child(div().flex().justify_end().gap(px(8.0)).child(delete).child(save))
    }

    /// The kind as a heading with its sentence; changing it is behind ⋯.
    fn render_head(&self, kind: Kind, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let me = cx.weak_entity();
        let more = div()
            .id("pf-more")
            .debug_selector(|| "pf-more".into())
            .relative()
            .child(manifold_ui::menu_anchor(manifold_ui::Align::Right))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(px(22.0))
            .rounded(manifold_ui::rpx(5.0))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_faint))
            .hover(|s| s.bg(hsla(t.hover)).text_color(hsla(t.text)))
            .on_click(move |e: &ClickEvent, window, cx| {
                let me = me.clone();
                let pick = move |kind: Kind, _: &mut Window, cx: &mut App| {
                    let _ = me.update(cx, |e, cx| e.set_kind(kind, cx));
                };
                let mut items = vec![MenuItem::Caption("Change kind".into())];
                items.extend(kind_items(pick, Some(kind)));
                open_dropdown(window, cx, MenuFamily::Wide, e.position(), items);
            })
            .child("\u{22ef}");
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .debug_selector(|| "pf-kind-head".into())
                    .flex_none()
                    .text_size(px(tokens::UI_FONT_MD))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{} forward", kind.label())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_dim))
                    .child(cut_text("pf-kind-about", kind.about())),
            )
            .child(Tip::new("pf-more-tip", "Change kind", more))
    }

    /// The picture (#690): the scene, lit where a field is typed in, and the fields under it in
    /// the order of the way, from this PC to where it leads.
    fn render_picture(&self, d: &Draft, t: &ChromeTheme, window: &Window, cx: &App) -> Div {
        let typing = |f: &Entity<TextField>| f.read(cx).focus_handle(cx).is_focused(window);
        let picking =
            d.server.as_ref().is_some_and(|s| s.read(cx).focus_handle(cx).is_focused(window));
        let fields = [
            (typing(&d.port), Field::Port),
            (picking, Field::Server),
            (typing(&d.host), Field::Host),
            (typing(&d.host_port), Field::HostPort),
        ];
        let typed = fields.into_iter().find_map(|(on, field)| on.then_some(field));
        let host = text_of(&d.host, cx);
        let hot = typed.and_then(|field| pf::part_of(d.kind, field, &host));
        let scene = pf::scene(d.kind, &text_of(&d.port, cx), &host, &text_of(&d.host_port, cx));
        let picked = d.picked(cx);
        let server = picked.map_or("SSH server", |(_, name)| name.as_str());
        let hole = picked.map_or_else(|| ":22".to_owned(), |(r, _)| hole_of(r, cx));
        let running = cx.try_global::<PortForwards>();
        let status = d.id.as_deref().and_then(|id| running.map(|p| p.status(id)));
        let shown = Picture { scene: &scene, server, hole: &hole, status: status.as_ref(), hot };
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(picture::picture(shown, t, cx))
            .child(fields_row(d, t))
    }
}

/// While a saved Local forward is on (#690): a button that opens its address in the browser, as
/// it was saved, not as it is typed.
fn open_button(d: &Draft, cx: &App) -> Option<Div> {
    let id = d.id.as_deref()?;
    let on = cx.try_global::<PortForwards>().is_some_and(|p| p.status(id) == Status::On);
    let f = pf::parse(&d.base).ok().filter(|f| on && f.kind == Kind::Local)?;
    let url = format!("http://localhost:{}", f.port);
    let button = Button::new("pf-open", format!("Open localhost:{}", f.port))
        .size(Size::Compact)
        .variant(ButtonVariant::Ghost)
        .on_press(move |_, _, cx| cx.open_url(&url));
    Some(div().debug_selector(|| "pf-open".into()).child(button))
}

/// The fields under the picture, in three columns in the way's order.
fn fields_row(d: &Draft, t: &ChromeTheme) -> Div {
    let small = |f: &Entity<TextField>, w: f32| div().w(px(w)).flex_none().child(f.clone());
    let server = match &d.server {
        Some(select) => div().child(select.clone()),
        None => div()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.danger))
            .child("Add an SSH profile first"),
    };
    let target = div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .child(div().flex_1().min_w(px(40.0)).child(d.host.clone()))
        .child(div().text_color(hsla(t.text_dim)).child(":"))
        .child(small(&d.host_port, 56.0));
    let port = small(&d.port, 60.0);
    let col = |title: &'static str, body: Div| {
        div().flex().flex_col().gap(px(4.0)).child(label(title, t)).child(body)
    };
    // A port and the server are as wide as their fields (the select is 150 px at least); where
    // it leads takes the rest, and the last column goes under the others in a narrow editor.
    let narrow = |c: Div| c.flex_none().w(px(76.0));
    let wide = |c: Div| c.flex_1().min_w(px(124.0));
    let server = col("SSH server", server).flex_none().w(px(150.0));
    let (first, last) = match d.kind {
        Kind::Local => (narrow(col("Local port", port)), wide(col("Target", target))),
        Kind::Remote => (wide(col("Target on this PC", target)), narrow(col("Server port", port))),
        Kind::Socks => {
            let anywhere = div()
                .h(px(tokens::CTL_H_SM))
                .flex()
                .items_center()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
                .child("Any address");
            (narrow(col("SOCKS port", port)), wide(col("Goes to", anywhere)))
        }
    };
    div().flex().flex_wrap().gap(px(10.0)).child(first).child(server).child(last)
}

/// The wall's hole for server `r` (#690): its SSH port, or `ssh` for a `~/.ssh/config` host,
/// whose port is the config's.
fn hole_of(r: &Value, cx: &App) -> String {
    let Some(SshRef::Profile { id }) = SshRef::from_json(r) else { return "ssh".into() };
    let profiles = crate::config::list(cx, "sshProfiles");
    let profile = profiles.iter().find(|p| id_of(p) == Some(id.as_str()));
    match profile.and_then(|p| p.get("port")) {
        Some(Value::Number(n)) => format!(":{n}"),
        Some(Value::String(s)) if !s.trim().is_empty() => format!(":{}", s.trim()),
        _ => ":22".into(),
    }
}

/// The new forward's row, open and marked until it is added.
fn unsaved_row(d: &Draft, t: &ChromeTheme, cx: &App) -> AnyElement {
    let name = Some(text_of(&d.name, cx)).filter(|n| !n.is_empty());
    let line = pf::parse(&d.to_json(cx)).map(|f| pf::summary(&f)).unwrap_or_default();
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .px(px(8.0))
        .py(px(6.0))
        .rounded(manifold_ui::rpx(6.0))
        .bg(hsla(t.bg_active))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .child(cut_text("pf-new-name", name.unwrap_or_else(|| "New forward".into())))
                .child(
                    div()
                        .text_size(px(tokens::UI_FONT_XS))
                        .text_color(hsla(t.text_faint))
                        .child(cut_text("pf-new-line", line)),
                ),
        )
        .child(
            div()
                .debug_selector(|| "pf-unsaved".into())
                .flex_none()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.warning))
                .child("not saved"),
        )
        .into_any_element()
}

/// The three kinds, a sentence each; `current` gets its ✓ (the open forward's ⋯).
fn kind_items(
    pick: impl Fn(Kind, &mut Window, &mut App) + Clone + 'static,
    current: Option<Kind>,
) -> Vec<MenuItem> {
    let item = |k: Kind| {
        let pick = pick.clone();
        let item =
            MenuItem::item(k.label(), move |window, cx| pick(k, window, cx)).about(k.about());
        match current {
            Some(c) => item.current(c == k),
            None => item,
        }
    };
    Kind::ALL.into_iter().map(item).collect()
}

/// "New forward": its kind first, a sentence each, under the button pressed at `at`; the pick
/// opens the new forward, its row in the list at once. One not added yet is shown instead.
fn ask_kind(
    editor: WeakEntity<ForwardsEditor>,
    at: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    if editor.update(cx, |e, cx| e.focus_new(window, cx)).unwrap_or(false) {
        return;
    }
    let pick = move |kind: Kind, window: &mut Window, cx: &mut App| {
        let _ = editor.update(cx, |e, cx| e.start_new(kind, window, cx));
    };
    let mut items = vec![MenuItem::Caption("New forward".into())];
    items.extend(kind_items(pick, None));
    open_dropdown(window, cx, MenuFamily::Wide, at, items);
}

fn label(text: &'static str, t: &ChromeTheme) -> Div {
    div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_dim)).child(text)
}

impl Render for ForwardsEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let side_by_side = LIST_W + EDITOR_MIN_W;
        let stacked = self.width.get() < side_by_side;
        let width = self.width.clone();
        // Its bounds are this frame's: a width on the other side of the line draws it again.
        let probe = canvas(
            move |bounds, window, _| {
                let was = width.replace(f32::from(bounds.size.width));
                if (was < side_by_side) != (width.get() < side_by_side) {
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        div()
            .relative()
            .flex()
            .flex_wrap()
            .bg(hsla(t.bg))
            .border_1()
            .border_color(hsla(t.border))
            .rounded(manifold_ui::rpx(tokens::RADIUS_MD))
            .overflow_hidden()
            .child(self.render_list(stacked, &t, cx))
            .child(self.render_editor(&t, window, cx))
            .child(probe)
    }
}

/// The quick menu (#393): every forward, ✓ while it is on, and a click switches it; on the right
/// where it goes, or its state with a dot while it is neither on nor off. Then a new one and the
/// editor, both in Settings.
fn quick_menu(ws: WeakEntity<Workspace>, cx: &App) -> Vec<MenuItem> {
    let t = *chrome(cx);
    let profiles = crate::config::list(cx, "sshProfiles");
    let list = forwards(cx);
    let mut items = vec![MenuItem::Caption("Port forwards".into())];
    // Screenshot mode (#961): no host, nor ssh's own words, which can name a host, a user or a
    // key's folder.
    let hosts = !screenshot::hides(cx, ScreenshotKind::Hosts);
    let words = !screenshot::hides_any(cx);
    for (n, raw) in list.iter().enumerate() {
        let id = id_of(raw).unwrap_or_default().to_owned();
        let status = cx.try_global::<PortForwards>().map_or(Status::Off, |p| p.status(&id));
        let (name, parsed) = facts(raw, &profiles);
        // A name with `@` in it names a user, as an SSH profile's does.
        let name =
            if screenshot::shows_target(&name, cx) { name } else { format!("Forward {}", n + 1) };
        let on = matches!(status, Status::On | Status::Connecting { .. });
        let item = MenuItem::item(name, move |_, cx| {
            if on {
                PortForwards::switch_off(&id, cx);
            } else {
                PortForwards::switch_on(&id, cx);
            }
        })
        .current(on);
        // As in the list: a forward that cannot run has no switch, unless it runs.
        let item = if parsed.is_err() && !on { item.disabled() } else { item };
        items.push(match (&status, &parsed) {
            // The kind of failure; ssh's own words after it in the tip.
            (Status::Failed(why), _) if words => {
                let kind = why.split(": ").next().unwrap_or(why.as_str()).to_owned();
                item.right(kind).dot(t.danger).tip(why.clone())
            }
            (Status::Failed(_), _) => item.right("Failed").dot(t.danger),
            (Status::Connecting { .. }, _) => item.right(status_text(&status)).dot(t.warning),
            (_, Ok(f)) if hosts => item.right(pf::summary(f)),
            (_, Ok(f)) => item.right(port_only(f)),
            (_, Err(why)) => item.right(why.clone()),
        });
    }
    items.push(MenuItem::Separator);
    // The kinds beside the row (#674), what each does on hover: the pick opens the new forward
    // in Settings.
    let to = ws.clone();
    let pick = move |kind: Kind, window: &mut Window, cx: &mut App| {
        let _ = to.update(cx, |ws, cx| ws.new_forward(kind, window, cx));
    };
    let kinds = Kind::ALL.into_iter().map(|k| {
        let pick = pick.clone();
        MenuItem::item(k.label(), move |window, cx| pick(k, window, cx)).tip(k.about())
    });
    let full = list.len() >= pf::MAX_FORWARDS;
    items.push(if full {
        MenuItem::item("New forward", |_, _| {}).disabled().tip(pf::full_text())
    } else {
        MenuItem::submenu("New forward", kinds.collect())
    });
    items.push(MenuItem::item("Edit forwards\u{2026}", move |window, cx| {
        let _ = ws.update(cx, |ws, cx| ws.open_settings_on(Cat::Forwards, window, cx));
    }));
    items
}

/// Forward `f`'s summary without where it goes: its port, by its kind.
fn port_only(f: &PortForward) -> String {
    match f.kind {
        Kind::Local => format!("Port {}", f.port),
        Kind::Remote => format!("Server {}", f.port),
        Kind::Socks => format!("SOCKS {}", f.port),
    }
}

/// The forwards as `manifold.forwards()` gives them (#1073), in the list's order: each one's
/// `id`, `name`, `line` (what it forwards, or why it cannot run), `state` (`on`, `connecting`,
/// `failed`, `off`), `why` (a failure's words) and whether it can be switched (`usable`). Screenshot
/// mode hides as the title bar's menu does.
pub(crate) fn forwards_for_mods(cx: &App) -> Value {
    let profiles = crate::config::list(cx, "sshProfiles");
    let targets = target_list(&profiles, &[]);
    let hosts = !screenshot::hides(cx, ScreenshotKind::Hosts);
    let words = !screenshot::hides_any(cx);
    let one = |(n, raw): (usize, &Value)| {
        let id = id_of(raw).unwrap_or_default().to_owned();
        let status = cx.try_global::<PortForwards>().map_or(Status::Off, |p| p.status(&id));
        let (name, parsed) = facts(raw, &profiles);
        let name =
            if screenshot::shows_target(&name, cx) { name } else { format!("Forward {}", n + 1) };
        let line = match &parsed {
            Err(why) => why.clone(),
            Ok(f) if !hosts => port_only(f),
            Ok(f) => match server_label(&f.ssh, &targets) {
                // A server named with a user (`ann@db`) hides as the forward's name does.
                server if server.is_empty() || !screenshot::shows_target(&server, cx) => {
                    pf::summary(f)
                }
                server => format!("{} \u{b7} {server}", pf::summary(f)),
            },
        };
        let on = matches!(status, Status::On | Status::Connecting { .. });
        let state = match &status {
            Status::On => "on",
            Status::Connecting { .. } => "connecting",
            Status::Failed(_) => "failed",
            Status::Off => "off",
        };
        let why = matches!(status, Status::Failed(_))
            .then(|| if words { status_text(&status) } else { "Failed".to_owned() });
        json!({ "id": id, "name": name, "line": line, "state": state, "why": why,
            "usable": parsed.is_ok() || on })
    };
    Value::Array(forwards(cx).iter().enumerate().map(one).collect())
}

impl Workspace {
    /// `manifold.forwards.switch(id, on)` and `.edit()` of a mod's click (#1073): as the list's
    /// switch, and its "Edit forwards…".
    pub(crate) fn forwards_act(
        &mut self,
        act: &str,
        args: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !Flags::this_build().port_forwards {
            return;
        }
        match (act, args["id"].as_str(), args["on"].as_bool()) {
            ("forwards.switch", Some(id), Some(true)) => PortForwards::switch_on(id, cx),
            ("forwards.switch", Some(id), Some(false)) => PortForwards::switch_off(id, cx),
            ("forwards.edit", ..) => self.open_settings_on(Cat::Forwards, window, cx),
            _ => {}
        }
    }

    /// Each forward's state as the forwards column draws it, while it is drawn (#940); else none.
    pub(crate) fn forwards_drawn(&self, cx: &App) -> Vec<Status> {
        // A mod reads them too (#1073): each change reaches it as the window draws.
        let drawn = self.side.drawn.contains(&crate::workspace::side_panel::SideTab::Forwards)
            || crate::mods::any_running(cx);
        if drawn { states(cx) } else { Vec::new() }
    }

    /// The port forwards where a layout places `forwards` (#940): Settings' rows with their
    /// switches, and its editor at the foot; with none yet, a way to make one.
    pub(crate) fn render_forwards_column(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let list = forwards(cx);
        let edit = |id: &'static str, label: &'static str, cx: &mut Context<Self>| {
            Button::new(id, label).variant(ButtonVariant::Text).on_press(cx.listener(
                |ws, _: &Pressed, window, cx| ws.open_settings_on(Cat::Forwards, window, cx),
            ))
        };
        let column =
            div().debug_selector(|| "forwards-column".into()).size_full().flex().flex_col();
        if list.is_empty() {
            let note = div()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
                .child("No port forwards");
            let new = edit("forwards-new", "New forward", cx);
            return column
                .p(px(12.0))
                .gap(px(6.0))
                .child(note)
                .child(div().child(new))
                .into_any_element();
        }
        let profiles = crate::config::list(cx, "sshProfiles");
        let rows = list.iter().enumerate().map(|(i, raw)| {
            let id = id_of(raw).unwrap_or_default();
            let status = cx.try_global::<PortForwards>().map_or(Status::Off, |p| p.status(id));
            forward_row(i, raw, &status, &profiles, t)
        });
        let rows = ScrollArea::new("forwards-column-list", &self.forwards_scroll).children(rows);
        column
            .child(div().flex_1().min_h(px(0.0)).p(px(4.0)).flex().flex_col().child(rows))
            .child(div().px(px(8.0)).py(px(6.0)).child(edit(
                "forwards-edit",
                "Edit forwards\u{2026}",
                cx,
            )))
            .into_any_element()
    }

    /// Settings › Port forwards (flag `PORT_FORWARDS`): the Ctrl+K picker's entry.
    pub(crate) fn open_port_forwards(
        &mut self,
        _: &OpenPortForwards,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if Flags::this_build().port_forwards {
            self.open_settings_on(Cat::Forwards, window, cx);
        }
    }

    /// "New forward" of the title bar's menu: the editor in Settings with a new forward of
    /// `kind`. One not added yet is shown instead of a second one, and becomes that kind.
    fn new_forward(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_on(Cat::Forwards, window, cx);
        if let Some(editor) = self.forwards_editor(cx) {
            editor.update(cx, |e, cx| {
                if e.focus_new(window, cx) {
                    // The kind asked for is no edit: one not typed into stays so (#894).
                    let clean = e.draft.as_ref().is_some_and(|d| !d.edited(cx));
                    e.set_kind(kind, cx);
                    if let Some(d) = e.draft.as_mut().filter(|_| clean) {
                        d.opened = d.to_json(cx);
                    }
                } else {
                    e.start_new(kind, window, cx);
                }
            });
        }
    }

    /// The title bar's port forwards button: the quick menu under it (at the pointer from a key),
    /// or the editor at once while there is no forward.
    pub(crate) fn port_forwards_menu(
        &mut self,
        _: &PortForwardsMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !Flags::this_build().port_forwards {
            return;
        }
        if forwards(cx).is_empty() {
            return self.open_settings_on(Cat::Forwards, window, cx);
        }
        let items = quick_menu(cx.entity().downgrade(), cx);
        let at = window.mouse_position();
        open_dropdown(window, cx, MenuFamily::Floating, at, items);
    }

    /// The editor of Settings › Port forwards, while Settings is open and that page was shown.
    fn forwards_editor(&self, cx: &App) -> Option<Entity<ForwardsEditor>> {
        self.open.settings.as_ref()?.0.read(cx).forwards.clone()
    }

    #[cfg(debug_assertions)]
    pub(crate) fn open_port_forwards_test(
        &mut self,
        test: &crate::port_forward::OpenPortForwardsTest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ssh = json!({"kind": "config-host", "host": "example"});
        let samples = [
            json!({"id": "test-local", "name": "Prod database", "kind": "local", "port": 8080,
                "host": "db", "hostPort": 5432, "ssh": ssh}),
            json!({"id": "test-here", "name": "Analytics", "kind": "local", "port": 8000,
                "host": "127.0.0.1", "hostPort": 8000, "ssh": ssh}),
            json!({"id": "test-remote", "name": "Dev server", "kind": "remote", "port": 9000,
                "host": "localhost", "hostPort": 3000, "ssh": ssh}),
            json!({"id": "test-socks", "name": "Browse as web", "kind": "socks", "port": 1080,
                "ssh": ssh}),
        ];
        // The whole stored list: `forwards` holds the first 50 only.
        let stored = crate::config::setting_value(cx, "portForwards").and_then(Value::as_array);
        let mut list = stored.cloned().unwrap_or_default();
        for s in samples {
            if !list.iter().any(|e| id_of(e) == id_of(&s)) {
                list.push(s);
            }
        }
        crate::config::set_setting(cx, "portForwards", list.into());
        self.open_settings_on(Cat::Forwards, window, cx);
        let (which, state) = test.show.split_once(':').unwrap_or((test.show.as_str(), ""));
        let id = format!("test-{}", if which.is_empty() { "local" } else { which });
        // The state as its picture shows it, with no ssh behind it.
        let listed = forwards(cx).iter().any(|f| id_of(f) == Some(id.as_str()));
        if listed && cx.has_global::<PortForwards>() {
            match state {
                "on" => PortForwards::fake_on(&id, cx),
                "connecting" => {
                    PortForwards::fake_on(&id, cx);
                    PortForwards::fake_state(&id, Status::Connecting { retry_in_s: None }, cx);
                }
                "failed" => {
                    let why = "Login failed: Permission denied (publickey)";
                    PortForwards::fake_state(&id, Status::Failed(why.into()), cx);
                }
                _ => {}
            }
        }
        if let Some(editor) = self.forwards_editor(cx) {
            editor.update(cx, |e, cx| e.select(id, cx));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{SharedString, TestAppContext, VisualTestContext};
    use manifold_ui::OverlayHost;
    use std::sync::mpsc::{self, Receiver};
    use std::time::Duration;

    /// The main window on a config holding SSH profile p1 ("prod") and `list`, the forwards'
    /// controller on it.
    fn main_on(
        list: Value,
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                c.insert("sshProfiles".into(), json!([{"id": "p1", "name": "prod", "host": "h"}]));
                c
            });
            crate::config::set_setting(cx, "portForwards", list);
            let main = window.window_handle().downcast::<Workspace>().unwrap();
            PortForwards::install(main, cx);
        });
        draw(cx);
        (view, cx)
    }

    /// The window drawn again, and what that started settled.
    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        draw(cx);
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"));
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        draw(cx);
    }

    fn overlay(cx: &mut VisualTestContext) -> Entity<OverlayHost> {
        cx.update(|window, cx| OverlayHost::for_window(window, cx)).expect("an overlay")
    }

    fn menu_open(cx: &mut VisualTestContext) -> bool {
        let overlay = overlay(cx);
        cx.update(|_, cx| overlay.read(cx).menu_open())
    }

    /// The page Settings shows, if it is open.
    fn settings_page(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Cat> {
        cx.update(|_, cx| Some(view.read(cx).open.settings.as_ref()?.0.read(cx).cat))
    }

    /// Settings › Port forwards opened, and its editor.
    fn editor(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<ForwardsEditor> {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_port_forwards(&OpenPortForwards, window, cx))
        });
        draw(cx);
        cx.update(|_, cx| view.read(cx).forwards_editor(cx)).expect("the page's editor")
    }

    fn status(id: &str, cx: &mut VisualTestContext) -> Status {
        cx.update(|_, cx| cx.global::<PortForwards>().status(id))
    }

    fn db(ssh: Value) -> Value {
        json!({"id": "a1", "name": "DB", "kind": "local", "port": 8080, "host": "db",
            "hostPort": 5432, "ssh": ssh})
    }

    /// Two forwards on a host ssh's own rules refuse (a leading `-`): a switch-on goes all the way
    /// to the spawn, which turns it down before any ssh runs.
    fn two() -> Value {
        let ssh = json!({"kind": "config-host", "host": "-bastion"});
        json!([
            {"id": "a1", "name": "DB", "kind": "local", "port": 8080, "host": "db",
                "hostPort": 5432, "ssh": ssh},
            {"id": "b2", "name": "Web", "kind": "socks", "port": 1080, "ssh": ssh},
        ])
    }

    /// Every text of the quick menu's rows: label, right side and tip.
    fn quick_texts(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        let ws = view.downgrade();
        let items = cx.update(|_, cx| quick_menu(ws, cx));
        let texts = items.into_iter().flat_map(|i| match i {
            MenuItem::Item { label, right, tip, .. } => vec![Some(label), right, tip],
            _ => Vec::new(),
        });
        texts.flatten().map(|t| t.to_string()).collect()
    }

    /// #961: WHEN screenshot mode is on THEN the Port forwards quick menu shows no host (hosts
    /// hidden) and no folder or user name its kinds hide: no forward's name, target or ssh's
    /// words; off, all of them.
    #[gpui::test]
    fn the_quick_menu_names_no_host_in_screenshot_mode(cx: &mut TestAppContext) {
        use crate::workspace::screenshot::ScreenshotMode;
        let words = "ssh: connect to host prod-db-7 as kq-user: refused";
        let list = json!([
            {"id": "a1", "name": "prod-db-7", "kind": "local", "port": 8080, "host": "db-host-q",
                "hostPort": 5432, "ssh": {"kind": "profile", "id": "p1"}},
            {"id": "b2", "name": "kq-user tunnel", "kind": "remote", "port": 9000,
                "host": "db-host-q", "hostPort": 80, "ssh": {"kind": "profile", "id": "p1"}},
            {"id": "c3", "name": "Web", "kind": "socks", "port": 1080,
                "ssh": {"kind": "profile", "id": "p1"}},
            {"id": "d4", "name": "ann@stage", "kind": "socks", "port": 1081,
                "ssh": {"kind": "profile", "id": "p1"}},
        ]);
        let (view, cx) = main_on(list, cx);
        cx.update(|_, cx| PortForwards::fake_on("c3", cx));
        cx.update(|_, cx| PortForwards::fake_state("c3", Status::Failed(words.into()), cx));
        let secrets = ["prod-db-7", "kq-user", "db-host-q", "ann@stage"];
        let off = quick_texts(&view, cx);
        for word in secrets {
            assert!(off.iter().any(|t| t.contains(word)), "the setup shows no {word}: {off:?}");
        }
        cx.update(|_, cx| cx.set_global(ScreenshotMode(true)));
        let on = quick_texts(&view, cx);
        for word in secrets {
            assert!(on.iter().all(|t| !t.contains(word)), "{word} shows: {on:?}");
        }
        for text in ["Forward 1", "Port 8080", "Server 9000", "Forward 3", "Failed"] {
            assert!(on.iter().any(|t| t == text), "no {text}: {on:?}");
        }
        // Hosts shown, user names hidden: the names and targets show, ssh's words do not.
        cx.update(|_, cx| crate::config::set_setting(cx, "screenshotHideHosts", json!(false)));
        let hosts = quick_texts(&view, cx);
        assert!(hosts.iter().any(|t| t.contains("db-host-q")), "no target: {hosts:?}");
        assert!(hosts.iter().all(|t| !t.contains(words)), "ssh's words show: {hosts:?}");
        // A name with a user in it, as an SSH profile's.
        assert!(hosts.iter().all(|t| !t.contains("ann@")), "a user name shows: {hosts:?}");
        assert!(hosts.iter().any(|t| t == "Forward 4"), "no Forward 4: {hosts:?}");
        assert!(hosts.iter().any(|t| t == "kq-user tunnel"), "a name shows no more: {hosts:?}");
    }

    /// #393: the title bar's icon lists every forward, ✓ on the one that is on, and a click on a
    /// row switches it off, or on.
    #[gpui::test]
    fn the_icon_lists_every_forward_and_a_click_switches_it(cx: &mut TestAppContext) {
        if !Flags::this_build().port_forwards {
            return;
        }
        let (view, cx) = main_on(two(), cx);
        cx.update(|_, cx| PortForwards::fake_on("a1", cx));
        click("tool-forwards", cx);
        assert!(menu_open(cx), "no menu");
        assert_eq!(settings_page(&view, cx), None, "Settings opened over the menu");
        // Row 0 is the caption; the forwards follow in the list's order.
        assert!(cx.debug_bounds("menu-check-1").is_some(), "no ✓ on the forward that is on");
        assert!(cx.debug_bounds("menu-check-2").is_none(), "a ✓ on the one that is off");
        assert!(cx.debug_bounds("menu-row-2").is_some(), "the second forward is not listed");
        click("menu-row-1", cx);
        assert_eq!(status("a1", cx), Status::Off, "the click did not switch it off");
        click("tool-forwards", cx);
        click("menu-row-2", cx);
        let refused = Status::Failed("Not a usable SSH host".into());
        assert_eq!(status("b2", cx), refused, "the click did not switch it on");
    }

    /// #393: a forward neither on nor off says so on the right of its row, with a dot.
    #[gpui::test]
    fn a_forward_connecting_or_failed_shows_its_state_with_a_dot(cx: &mut TestAppContext) {
        let (view, cx) = main_on(two(), cx);
        cx.update(|_, cx| {
            PortForwards::fake_on("a1", cx);
            PortForwards::fake_state("a1", Status::Connecting { retry_in_s: None }, cx);
            PortForwards::fake_state("b2", Status::Failed("Port in use: bind failed".into()), cx);
        });
        assert_eq!(status("a1", cx), Status::Connecting { retry_in_s: None });
        let items = cx.update(|_, cx| quick_menu(view.downgrade(), cx));
        let rows: Vec<_> = items
            .iter()
            .filter_map(|i| match i {
                MenuItem::Item { label, right, dot, current, tip, .. } => {
                    Some((label.to_string(), right.clone(), dot.is_some(), *current, tip.clone()))
                }
                _ => None,
            })
            .collect();
        let connecting = Some(SharedString::from("Connecting\u{2026}"));
        assert_eq!(rows[0], ("DB".to_owned(), connecting, true, true, None));
        let failed = rows[1].clone();
        let in_use = Some(SharedString::from("Port in use"));
        assert_eq!((failed.1, failed.2, failed.3), (in_use, true, false));
        assert_eq!(failed.4.as_deref(), Some("Port in use: bind failed"), "the reason's tip");
        // Off, it says where it goes, with no dot.
        cx.update(|_, cx| PortForwards::switch_off("b2", cx));
        let items = cx.update(|_, cx| quick_menu(view.downgrade(), cx));
        let MenuItem::Item { right, dot, .. } = &items[2] else { panic!("not a row") };
        assert_eq!((right.as_deref(), dot.is_some()), (Some("SOCKS 1080"), false));
    }

    /// #393: with no forward the icon opens the editor at once, no menu.
    #[gpui::test]
    fn with_no_forward_the_icon_opens_the_editor(cx: &mut TestAppContext) {
        if !Flags::this_build().port_forwards {
            return;
        }
        let (view, cx) = main_on(json!([]), cx);
        click("tool-forwards", cx);
        assert!(!menu_open(cx), "a menu with nothing in it");
        assert_eq!(settings_page(&view, cx), Some(Cat::Forwards));
    }

    /// #393: "Edit forwards…" and "New forward" open the editor in Settings, in the main window;
    /// "New forward" lists its kinds beside the row (#674), and the pick is open there.
    #[gpui::test]
    fn the_menu_opens_the_editor_in_settings_not_a_window(cx: &mut TestAppContext) {
        if !Flags::this_build().port_forwards {
            return;
        }
        let (view, cx) = main_on(two(), cx);
        let windows = cx.update(|_, cx| cx.windows().len());
        click("tool-forwards", cx);
        // Caption, two forwards, the separator: New forward is row 4, Edit forwards… row 5.
        click("menu-row-5", cx);
        assert_eq!(settings_page(&view, cx), Some(Cat::Forwards));
        assert!(!menu_open(cx));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.open.settings = None;
                window.focus(&ws.focus, cx);
                cx.notify();
            })
        });
        click("tool-forwards", cx);
        click("menu-row-4", cx);
        assert_eq!(settings_page(&view, cx), None, "Settings opened before a kind was picked");
        // Local, Remote, SOCKS.
        click("submenu-row-1", cx);
        assert_eq!(settings_page(&view, cx), Some(Cat::Forwards));
        assert!(!menu_open(cx), "a second question for the kind");
        let editor = cx.update(|_, cx| view.read(cx).forwards_editor(cx)).expect("the editor");
        let new = cx.update(|_, cx| editor.read(cx).draft.as_ref().map(|d| (d.kind, d.id.clone())));
        assert_eq!(new, Some((Kind::Remote, None)), "the picked kind is not open as a new forward");
        assert_eq!(cx.update(|_, cx| cx.windows().len()), windows, "a window of its own opened");
    }

    /// #393: "New forward" asks for the kind first, a sentence each, and the new forward has its
    /// row at once, marked "not saved", until it is added.
    #[gpui::test]
    fn a_new_forward_picks_its_kind_and_has_its_row_at_once(cx: &mut TestAppContext) {
        let (view, cx) = main_on(json!([db(json!({"kind": "profile", "id": "p1"}))]), cx);
        let editor = editor(&view, cx);
        assert!(cx.debug_bounds("pf-unsaved").is_none());
        click("pf-new", cx);
        assert!(menu_open(cx), "no kinds to pick from");
        for (row, kind) in Kind::ALL.iter().enumerate() {
            let sel = format!("menu-label-{}", row + 1).leak();
            assert!(cx.debug_bounds(sel).is_some(), "{kind:?} is not offered");
        }
        let kinds = kind_items(|_: Kind, _: &mut Window, _: &mut App| {}, None);
        let said =
            |i: &MenuItem| matches!(i, MenuItem::Item { meta: Some(m), .. } if !m.is_empty());
        assert!(kinds.len() == 3 && kinds.iter().all(said), "a kind without its sentence");
        click("menu-row-2", cx);
        let picked =
            cx.update(|_, cx| editor.read(cx).draft.as_ref().map(|d| (d.kind, d.id.clone())));
        assert_eq!(picked, Some((Kind::Remote, None)));
        assert!(cx.debug_bounds("pf-unsaved").is_some(), "the new forward has no row");
        // Pressed again while it is open, "New forward" shows it rather than starting another.
        click("pf-new", cx);
        assert!(!menu_open(cx), "a second new forward over the open one");
        let kept =
            cx.update(|_, cx| editor.read(cx).draft.as_ref().map(|d| (d.kind, d.id.clone())));
        assert_eq!(kept, Some((Kind::Remote, None)));
        // Added, it is one of the list's rows.
        cx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                let d = e.draft.as_ref().unwrap();
                d.port.update(cx, |f, cx| f.set_text("9000", cx));
                d.host_port.update(cx, |f, cx| f.set_text("3000", cx));
                e.save(window, cx);
            })
        });
        draw(cx);
        assert!(cx.debug_bounds("pf-unsaved").is_none(), "still marked after it was added");
        assert_eq!(cx.update(|_, cx| forwards(cx).len()), 2);
    }

    /// #393: the open forward's kind is a heading, not three buttons; ⋯ changes it.
    #[gpui::test]
    fn the_kind_is_a_heading_and_changes_behind_more(cx: &mut TestAppContext) {
        let (view, cx) = main_on(json!([db(json!({"kind": "profile", "id": "p1"}))]), cx);
        let editor = editor(&view, cx);
        assert!(cx.debug_bounds("pf-kind-head").is_some(), "no heading");
        assert!(cx.debug_bounds("pf-kind").is_none(), "the kind is still three buttons");
        click("pf-more", cx);
        assert!(menu_open(cx));
        // Caption, then Local (✓), Remote, SOCKS.
        assert!(cx.debug_bounds("menu-check-1").is_some(), "no ✓ on the kind it has");
        click("menu-row-3", cx);
        let kind = cx.update(|_, cx| editor.read(cx).draft.as_ref().map(|d| d.kind));
        assert_eq!(kind, Some(Kind::Socks));
    }

    /// ssh's question `prompt` for forward `id`, asked on a thread as the askpass broker asks it,
    /// through the prompter a switch-on by hand gives that forward: what ssh hears comes back.
    fn ask(id: &str, prompt: &'static str, cx: &mut VisualTestContext) -> Receiver<Option<String>> {
        // Through the app, not the window: it may be gone.
        let prompter =
            cx.cx.update(|cx| crate::port_forward::prompter(id, cx)).expect("a prompter");
        let (said, heard) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = said.send(prompter(prompt, ""));
        });
        heard
    }

    /// The forwards' clock on until `done`, at most 200 of its looks.
    fn tick_until(
        cx: &mut VisualTestContext,
        mut done: impl FnMut(&mut VisualTestContext) -> bool,
    ) {
        for _ in 0..200 {
            cx.executor().advance_clock(crate::port_forward::TICK);
            cx.run_until_parked();
            if done(cx) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// #393: a forward's password question is a dialog in the main window.
    #[gpui::test]
    fn a_forwards_question_is_a_dialog_in_the_main_window(cx: &mut TestAppContext) {
        let (_, cx) = main_on(two(), cx);
        let heard = ask("a1", "ops@h's password: ", cx);
        let overlay = overlay(cx);
        let dialogs =
            |cx: &mut VisualTestContext| cx.update(|_, cx| overlay.read(cx).dialog_count());
        tick_until(cx, |cx| dialogs(cx) > 0);
        assert_eq!(dialogs(cx), 1, "no dialog in the main window");
        assert_eq!(cx.update(|_, cx| cx.windows().len()), 1);
        // Esc is a Cancel, which ssh hears.
        draw(cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(heard.recv_timeout(Duration::from_secs(20)), Ok(None));
    }

    struct Blank;

    impl Render for Blank {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    /// The main window closed on a question while the app lives on: the next question does not
    /// wait for a dialog nobody can answer, ssh hears a Cancel.
    #[gpui::test]
    fn a_question_after_the_main_window_closed_is_cancelled(cx: &mut TestAppContext) {
        let (_, cx) = main_on(two(), cx);
        // Another window (an SFTP one), so the app does not quit with the main one.
        let _other = cx.add_window(|_, _| Blank);
        let _first = ask("a1", "ops@h's password: ", cx);
        let overlay = overlay(cx);
        let dialogs =
            |cx: &mut VisualTestContext| cx.update(|_, cx| overlay.read(cx).dialog_count());
        tick_until(cx, |cx| dialogs(cx) > 0);
        assert_eq!(dialogs(cx), 1, "the first question's dialog never came up");
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        let second = ask("b2", "ops@h's password: ", cx);
        let mut answer = Err(mpsc::TryRecvError::Empty);
        for _ in 0..200 {
            cx.executor().advance_clock(crate::port_forward::TICK);
            cx.run_until_parked();
            answer = second.try_recv();
            if answer.is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(answer, Ok(None), "the question waited for a window that is gone");
    }

    /// Settings closed as Esc or a click beside it closes it.
    fn close_settings(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| panel.update(cx, |p, cx| p.close(cx)));
        cx.run_until_parked();
        assert_eq!(settings_page(view, cx), None, "Settings did not close");
    }

    /// #393: a new forward not added yet is there again when Settings opens again, with the
    /// servers there are now.
    #[gpui::test]
    fn a_new_forward_outlives_settings_closing(cx: &mut TestAppContext) {
        let (view, cx) = main_on(json!([db(json!({"kind": "profile", "id": "p1"}))]), cx);
        let first = editor(&view, cx);
        cx.update(|window, cx| first.update(cx, |e, cx| e.new_draft(Kind::Socks, window, cx)));
        close_settings(&view, cx);
        // A profile added meanwhile, in the SSH page or by a sync.
        cx.update(|_, cx| {
            let two = json!([{"id": "p1", "name": "prod", "host": "h"},
                {"id": "p2", "name": "staging", "host": "s"}]);
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                c.insert("sshProfiles".into(), two);
                c
            });
        });
        let again = editor(&view, cx);
        assert_eq!(again.entity_id(), first.entity_id(), "a new editor");
        let (draft, servers) = cx.update(|_, cx| {
            let d = again.read(cx).draft.as_ref().expect("the new forward");
            let names: Vec<String> = d.servers.iter().map(|(_, l)| l.clone()).collect();
            ((d.kind, d.id.clone()), names)
        });
        assert_eq!(draft, (Kind::Socks, None));
        assert!(servers.contains(&"staging".to_owned()), "{servers:?}");
        assert!(cx.debug_bounds("pf-unsaved").is_some(), "its row is gone");
    }

    /// #393: an open saved forward keeps what was typed while Settings is closed; changed or
    /// deleted elsewhere meanwhile (a sync), it opens as it is now and a Save never writes the old
    /// one back, nor adds a deleted one again.
    #[gpui::test]
    fn a_saved_forward_is_kept_until_it_changes_elsewhere(cx: &mut TestAppContext) {
        let (view, cx) = main_on(json!([db(json!({"kind": "profile", "id": "p1"}))]), cx);
        let first = editor(&view, cx);
        let port = |e: &Entity<ForwardsEditor>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| e.read(cx).draft.as_ref().map(|d| text_of(&d.port, cx)))
        };
        let stored = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| forwards(cx).first().map(|f| f["port"].clone()))
        };
        let sync = |port: u16, cx: &mut VisualTestContext| {
            let mut moved = db(json!({"kind": "profile", "id": "p1"}));
            moved["port"] = json!(port);
            cx.update(|_, cx| crate::config::set_setting(cx, "portForwards", json!([moved])));
        };
        // Typed, closed, opened again: still there.
        cx.update(|_, cx| {
            first.update(cx, |e, cx| {
                let d = e.draft.as_ref().expect("the forward is open");
                d.port.update(cx, |f, cx| f.set_text("7070", cx));
            })
        });
        close_settings(&view, cx);
        let again = editor(&view, cx);
        assert_eq!(again.entity_id(), first.entity_id(), "what was typed went with Settings");
        assert_eq!(port(&again, cx).as_deref(), Some("7070"));
        // A sync moves it while the page is open: Save keeps the new port and shows it.
        sync(9090, cx);
        cx.update(|window, cx| again.update(cx, |e, cx| e.save(window, cx)));
        assert_eq!(stored(cx), Some(json!(9090)), "the old port was saved over the new one");
        assert_eq!(port(&again, cx).as_deref(), Some("9090"));
        // Saved twice in a row: each Save of one's own goes through (a Save moves its base).
        for p in [7171u16, 7272] {
            cx.update(|window, cx| {
                again.update(cx, |e, cx| {
                    let d = e.draft.as_ref().expect("the forward is open");
                    d.port.update(cx, |f, cx| f.set_text(&p.to_string(), cx));
                    e.save(window, cx);
                })
            });
            assert_eq!(stored(cx), Some(json!(p)), "a Save of one's own was refused");
        }
        // Moved again while another page shows: back on the page, the new port.
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Terminal, cx)));
        sync(9191, cx);
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Forwards, cx)));
        assert_eq!(port(&again, cx).as_deref(), Some("9191"));
        // Deleted elsewhere: Save does not add it again.
        cx.update(|_, cx| crate::config::set_setting(cx, "portForwards", json!([])));
        cx.update(|window, cx| again.update(cx, |e, cx| e.save(window, cx)));
        assert_eq!(cx.update(|_, cx| forwards(cx).len()), 0, "the deleted forward came back");
        assert!(cx.update(|_, cx| again.read(cx).draft.is_none()), "it is still open");
    }

    /// A forward's question comes to the front over another of the app's windows in front.
    #[gpui::test]
    fn a_question_comes_forward_over_the_apps_own_window(cx: &mut TestAppContext) {
        let (_, cx) = main_on(two(), cx);
        let main = cx.update(|window, _| window.window_handle());
        let other = cx.add_window(|_, _| Blank);
        other.update(&mut cx.cx, |_, window, _| window.activate_window()).unwrap();
        cx.run_until_parked();
        let active = |cx: &mut VisualTestContext| cx.cx.update(|cx| cx.active_window());
        assert_eq!(active(cx), Some(gpui::AnyWindowHandle::from(other)));
        let _heard = ask("a1", "ops@h's password: ", cx);
        let overlay = overlay(cx);
        let dialogs =
            |cx: &mut VisualTestContext| cx.update(|_, cx| overlay.read(cx).dialog_count());
        tick_until(cx, |cx| dialogs(cx) > 0);
        assert_eq!(dialogs(cx), 1, "no dialog in the main window");
        assert_eq!(active(cx), Some(main), "the question stayed behind the app's other window");
    }

    /// With none of the app's windows in front (another app is), a question does not come
    /// forward: what is typed there must not land in its field.
    #[gpui::test]
    fn a_question_stays_behind_another_app(cx: &mut TestAppContext) {
        let (_, cx) = main_on(two(), cx);
        cx.deactivate_window();
        let active = |cx: &mut VisualTestContext| cx.cx.update(|cx| cx.active_window());
        assert_eq!(active(cx), None);
        let _heard = ask("a1", "ops@h's password: ", cx);
        let overlay = overlay(cx);
        let dialogs =
            |cx: &mut VisualTestContext| cx.update(|_, cx| overlay.read(cx).dialog_count());
        tick_until(cx, |cx| dialogs(cx) > 0);
        assert_eq!(dialogs(cx), 1, "no dialog in the main window");
        assert_eq!(active(cx), None, "the question came forward over another app");
    }

    #[gpui::test]
    fn the_kind_switch_redraws_the_draft_and_its_sentence(cx: &mut TestAppContext) {
        let (view, cx) = main_on(json!([db(json!({"kind": "profile", "id": "p1"}))]), cx);
        let win = editor(&view, cx);
        let (json, server) = cx.update(|_, cx| {
            win.update(cx, |w, cx| w.set_kind(Kind::Socks, cx));
            let d = win.read(cx).draft.as_ref().expect("the first forward is open");
            (d.to_json(cx), d.picked(cx).map(|(_, l)| l.clone()))
        });
        assert_eq!(json["kind"], "socks");
        assert!(json.get("host").is_none() && json.get("hostPort").is_none(), "{json}");
        assert_eq!(server.as_deref(), Some("prod"));
        let f = pf::parse(&json).unwrap();
        let want = "Set a SOCKS proxy to localhost:8080 \u{2192} browse as prod.";
        assert_eq!(pf::sentence(&f, "prod"), want);
    }

    /// #675: narrower than the list and the editor side by side, the list goes over the editor,
    /// as wide as it, instead of leaving an empty strip beside itself.
    #[gpui::test]
    fn a_narrow_page_puts_a_full_width_list_over_the_editor(cx: &mut TestAppContext) {
        let (view, cx) = main_on(json!([db(json!({"kind": "profile", "id": "p1"}))]), cx);
        let boxes = |cx: &mut VisualTestContext| {
            // The second draw has the width the first one measured.
            draw(cx);
            draw(cx);
            let list = cx.debug_bounds("pf-list-box").expect("no list");
            let editor = cx.debug_bounds("pf-editor").expect("no editor");
            (list, editor)
        };
        cx.simulate_resize(gpui::size(px(700.0), px(900.0)));
        editor(&view, cx);
        let (list, editor) = boxes(cx);
        assert!(list.bottom() <= editor.top(), "the editor is not under the list");
        assert!(near(list.left(), editor.left()), "{list:?} {editor:?}");
        assert!(near(list.right(), editor.right()), "an empty strip beside the list");
        cx.simulate_resize(gpui::size(px(1500.0), px(900.0)));
        let (list, editor) = boxes(cx);
        assert!(near(list.right(), editor.left()), "the editor is not beside the list");
        assert!(near(list.size.width, px(LIST_W)), "{list:?}");
    }

    /// #675: a new forward says what is wrong only once a port is typed or Add is pressed.
    #[gpui::test]
    fn a_new_forward_is_wrong_only_once_a_port_is_typed_or_add_pressed(cx: &mut TestAppContext) {
        let (view, cx) = main_on(json!([db(json!({"kind": "profile", "id": "p1"}))]), cx);
        // Tall enough that Add is on screen.
        cx.simulate_resize(gpui::size(px(1400.0), px(1100.0)));
        let win = editor(&view, cx);
        let problem = |cx: &mut VisualTestContext| cx.debug_bounds("pf-problem").is_some();
        let fresh = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| win.update(cx, |w, cx| w.new_draft(Kind::Local, window, cx)));
            draw(cx);
        };
        fresh(cx);
        assert!(!problem(cx), "an error before anything was typed");
        click("button:pf-save", cx);
        assert!(problem(cx), "Add said nothing");
        fresh(cx);
        let port = cx.update(|_, cx| win.read(cx).draft.as_ref().expect("a draft").port.clone());
        cx.update(|_, cx| port.update(cx, |f, cx| f.set_text("0", cx)));
        draw(cx);
        assert!(problem(cx), "a typed port said nothing");
    }

    /// A click on the open forward's row (its switch included) keeps what was typed.
    #[gpui::test]
    fn selecting_the_open_forward_keeps_what_was_typed(cx: &mut TestAppContext) {
        let (view, cx) = main_on(json!([db(json!({"kind": "profile", "id": "p1"}))]), cx);
        let win = editor(&view, cx);
        let kind = cx.update(|_, cx| {
            win.update(cx, |w, cx| {
                w.set_kind(Kind::Remote, cx);
                w.select("a1".into(), cx);
            });
            win.read(cx).draft.as_ref().map(|d| d.kind)
        });
        assert_eq!(kind, Some(Kind::Remote));
    }

    /// The open forward's id, and whether a dialog is up.
    fn open_and_asked(
        win: &Entity<ForwardsEditor>,
        cx: &mut VisualTestContext,
    ) -> (Option<String>, bool) {
        draw(cx);
        let overlay = overlay(cx);
        cx.update(|_, cx| {
            let id = win.read(cx).draft.as_ref().and_then(|d| d.id.clone());
            (id, overlay.read(cx).dialog_count() > 0)
        })
    }

    /// The open forward's name typed over with `name`.
    fn type_name(win: &Entity<ForwardsEditor>, name: &str, cx: &mut VisualTestContext) {
        let field = cx.update(|_, cx| win.read(cx).draft.as_ref().expect("a draft").name.clone());
        cx.update(|_, cx| field.update(cx, |f, cx| f.set_text(name, cx)));
        draw(cx);
    }

    /// #894: switching to another forward asks first while the open one has unsaved edits:
    /// Cancel keeps them, Discard drops them and opens the other.
    #[gpui::test]
    fn switching_away_from_unsaved_edits_asks_first(cx: &mut TestAppContext) {
        let (view, cx) = main_on(two(), cx);
        let win = editor(&view, cx);
        assert_eq!(open_and_asked(&win, cx), (Some("a1".into()), false));
        type_name(&win, "Renamed", cx);
        cx.update(|window, cx| win.update(cx, |w, cx| w.pick("b2".into(), window, cx)));
        assert_eq!(open_and_asked(&win, cx), (Some("a1".into()), true), "asked first");
        click("button:dialog-choice-0", cx);
        assert_eq!(open_and_asked(&win, cx), (Some("a1".into()), false), "Cancel keeps it");
        let name = cx.update(|_, cx| text_of(&win.read(cx).draft.as_ref().unwrap().name, cx));
        assert_eq!(name, "Renamed", "with what was typed");
        cx.update(|window, cx| win.update(cx, |w, cx| w.pick("b2".into(), window, cx)));
        click("button:dialog-choice-1", cx);
        assert_eq!(open_and_asked(&win, cx), (Some("b2".into()), false), "Discard switches");
    }

    /// #894: a new forward over unsaved edits asks too, and one with edits is kept for its
    /// own row's click.
    #[gpui::test]
    fn a_new_forward_over_unsaved_edits_asks_first(cx: &mut TestAppContext) {
        let (view, cx) = main_on(two(), cx);
        let win = editor(&view, cx);
        type_name(&win, "Renamed", cx);
        cx.update(|window, cx| win.update(cx, |w, cx| w.pick("a1".into(), window, cx)));
        assert_eq!(open_and_asked(&win, cx), (Some("a1".into()), false), "its own row");
        cx.update(|window, cx| win.update(cx, |w, cx| w.start_new(Kind::Local, window, cx)));
        assert_eq!(open_and_asked(&win, cx), (Some("a1".into()), true), "asked first");
        click("button:dialog-choice-1", cx);
        assert_eq!(open_and_asked(&win, cx), (None, false), "Discard opens the new one");
        // The new one, typed into, is asked about as well.
        type_name(&win, "Mine", cx);
        cx.update(|window, cx| win.update(cx, |w, cx| w.pick("b2".into(), window, cx)));
        assert_eq!(open_and_asked(&win, cx), (None, true), "a new forward's edits ask too");
    }

    /// #894: with no edits, switching and a new forward ask nothing.
    #[gpui::test]
    fn switching_without_edits_asks_nothing(cx: &mut TestAppContext) {
        let (view, cx) = main_on(two(), cx);
        let win = editor(&view, cx);
        cx.update(|window, cx| win.update(cx, |w, cx| w.pick("b2".into(), window, cx)));
        assert_eq!(open_and_asked(&win, cx), (Some("b2".into()), false));
        cx.update(|window, cx| win.update(cx, |w, cx| w.start_new(Kind::Remote, window, cx)));
        assert_eq!(open_and_asked(&win, cx), (None, false));
        cx.update(|window, cx| win.update(cx, |w, cx| w.pick("a1".into(), window, cx)));
        assert_eq!(open_and_asked(&win, cx), (Some("a1".into()), false), "untouched new one");
    }

    /// #894: what the user did not change asks nothing: a server the editor picks once there is
    /// one, nor a kind the title bar picks for the forward not added yet.
    #[gpui::test]
    fn what_the_user_did_not_change_asks_nothing(cx: &mut TestAppContext) {
        let (view, cx) = main_on(two(), cx);
        let win = editor(&view, cx);
        // A new forward opened while there was no server to pick (no profile, no ssh_config
        // host); a profile is there when the page shows again.
        cx.update(|window, cx| {
            win.update(cx, |w, cx| {
                w.new_draft(Kind::Local, window, cx);
                let d = w.draft.as_mut().expect("the new forward");
                d.server = None;
                d.servers.clear();
                d.opened = d.to_json(cx);
                w.shown_again(cx);
            })
        });
        let picked = cx.update(|_, cx| win.read(cx).draft.as_ref().unwrap().picked(cx).is_some());
        assert!(picked, "no server picked");
        cx.update(|window, cx| win.update(cx, |w, cx| w.pick("a1".into(), window, cx)));
        assert_eq!(open_and_asked(&win, cx), (Some("a1".into()), false), "a picked server asks");
        if !Flags::this_build().port_forwards {
            return;
        }
        for kind in [Kind::Remote, Kind::Socks] {
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.new_forward(kind, window, cx)));
            draw(cx);
        }
        let win = cx.update(|_, cx| view.read(cx).forwards_editor(cx)).expect("the editor");
        let kind = cx.update(|_, cx| win.read(cx).draft.as_ref().map(|d| (d.kind, d.id.clone())));
        assert_eq!(kind, Some((Kind::Socks, None)));
        cx.update(|window, cx| win.update(cx, |w, cx| w.pick("b2".into(), window, cx)));
        assert_eq!(open_and_asked(&win, cx), (Some("b2".into()), false), "a picked kind asks");
    }

    /// A forward whose server is gone shows it as missing and keeps it on save.
    #[gpui::test]
    fn a_missing_server_is_shown_and_kept(cx: &mut TestAppContext) {
        let gone = json!({"kind": "profile", "id": "gone"});
        let (view, cx) = main_on(json!([db(gone.clone())]), cx);
        let win = editor(&view, cx);
        let (ssh, label) = cx.update(|_, cx| {
            let d = win.read(cx).draft.as_ref().expect("the forward is open");
            (d.to_json(cx)["ssh"].clone(), d.picked(cx).map(|(_, l)| l.clone()))
        });
        assert_eq!(ssh, gone);
        assert_eq!(label.as_deref(), Some("Missing server"));
    }

    /// A save writes back every stored entry, not only the 50 the list shows.
    #[gpui::test]
    fn a_save_keeps_the_entries_past_the_shown_fifty(cx: &mut TestAppContext) {
        let (view, cx) = main_on(json!([db(json!({"kind": "profile", "id": "p1"}))]), cx);
        let win = editor(&view, cx);
        let len = cx.update(|window, cx| {
            let mut all = forwards(cx);
            all.extend((0..60).map(|i| json!({"id": format!("x{i}")})));
            crate::config::set_setting(cx, "portForwards", all.into());
            win.update(cx, |w, cx| w.save(window, cx));
            let stored = crate::config::setting_value(cx, "portForwards");
            stored.and_then(Value::as_array).map(Vec::len)
        });
        assert_eq!(len, Some(61));
    }

    /// A new forward saved after a sync filled the list stays an unsaved draft, and says why.
    #[gpui::test]
    fn a_new_forward_without_room_stays_unsaved(cx: &mut TestAppContext) {
        let (view, cx) = main_on(json!([db(json!({"kind": "profile", "id": "p1"}))]), cx);
        let win = editor(&view, cx);
        let (len, draft_id, selected) = cx.update(|window, cx| {
            win.update(cx, |w, cx| {
                w.new_draft(Kind::Local, window, cx);
                let d = w.draft.as_ref().expect("a new draft");
                let typed = [
                    (d.port.clone(), "8081"),
                    (d.host.clone(), "db"),
                    (d.host_port.clone(), "5432"),
                ];
                for (field, text) in typed {
                    field.update(cx, |f, cx| f.set_text(text, cx));
                }
            });
            let full = (0..pf::MAX_FORWARDS).map(|i| json!({"id": format!("x{i}")}));
            crate::config::set_setting(cx, "portForwards", full.collect::<Vec<_>>().into());
            win.update(cx, |w, cx| w.save(window, cx));
            let w = win.read(cx);
            let stored = crate::config::setting_value(cx, "portForwards");
            (
                stored.and_then(Value::as_array).map(Vec::len),
                w.draft.as_ref().map(|d| d.id.clone()),
                w.selected.clone(),
            )
        });
        assert_eq!(len, Some(pf::MAX_FORWARDS));
        assert_eq!(draft_id, Some(None), "the draft is still a new one");
        assert_eq!(selected, None);
        let overlay = overlay(cx);
        assert!(cx.update(|_, cx| overlay.read(cx).toast_showing()), "nothing said why");
    }

    /// The menu a click on `selector` opens, and where `selector` was when it was clicked (the
    /// Settings card still drops in, so a later frame has it elsewhere).
    fn menu_of(selector: &'static str, cx: &mut VisualTestContext) -> [gpui::Bounds<Pixels>; 2] {
        draw(cx);
        let button = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"));
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        draw(cx);
        [cx.debug_bounds("menu").expect("no menu"), button]
    }

    /// Within the half pixel a menu's place is rounded by.
    fn near(a: Pixels, b: Pixels) -> bool {
        (a - b).abs() <= px(0.5)
    }

    /// #674: "+ New forward" hangs its kinds just below itself, left edges in line (they opened
    /// at the pointer, over the button's right half), the sentences in one column.
    #[gpui::test]
    fn new_forward_hangs_its_kinds_below_the_button(cx: &mut TestAppContext) {
        let (view, cx) = main_on(json!([db(json!({"kind": "profile", "id": "p1"}))]), cx);
        editor(&view, cx);
        let [menu, button] = menu_of("pf-new", cx);
        assert!(near(menu.left(), button.left()), "not on the button's left edge: {menu:?}");
        assert!(near(menu.top(), button.bottom() + px(4.0)), "not just below it: {menu:?}");
        // Row 0 is the caption.
        let starts = ["menu-about-1", "menu-about-2", "menu-about-3"]
            .map(|s| cx.debug_bounds(s).expect("a kind without its sentence").left());
        assert!(starts[0] == starts[1] && starts[1] == starts[2], "ragged: {starts:?}");
    }

    /// #674: a forward's ⋯ hangs Change kind below itself with its right edge on the ⋯'s, so
    /// the menu stays inside the Settings card the ⋯ is at the right end of.
    #[gpui::test]
    fn change_kind_hangs_below_more_on_its_right_edge(cx: &mut TestAppContext) {
        let (view, cx) = main_on(json!([db(json!({"kind": "profile", "id": "p1"}))]), cx);
        editor(&view, cx);
        let [menu, more] = menu_of("pf-more", cx);
        assert!(near(menu.right(), more.right()), "not on the ⋯'s right edge: {menu:?}");
        assert!(near(menu.top(), more.bottom() + px(4.0)), "not just below it: {menu:?}");
    }

    /// #674: a kind picked in the title bar's menu while a new forward is not added yet makes
    /// that one the picked kind: no second new forward, and the pick is not thrown away.
    #[gpui::test]
    fn a_kind_picked_over_an_unsaved_forward_changes_it(cx: &mut TestAppContext) {
        if !Flags::this_build().port_forwards {
            return;
        }
        let (view, cx) = main_on(two(), cx);
        // The new forward's kind, its id and its name field after a pick of `kind`.
        let mut pick = |kind: Kind| {
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.new_forward(kind, window, cx)));
            draw(cx);
            let editor = cx.update(|_, cx| view.read(cx).forwards_editor(cx)).expect("the editor");
            cx.update(|_, cx| {
                let d = editor.read(cx).draft.as_ref().expect("a new forward");
                (d.kind, d.id.clone(), d.name.entity_id())
            })
        };
        let (kind, id, first) = pick(Kind::Remote);
        assert_eq!((kind, id), (Kind::Remote, None));
        // The same name field: the forward not added yet, with what was typed, not another.
        let (kind, id, second) = pick(Kind::Socks);
        assert_eq!((kind, id), (Kind::Socks, None), "the picked kind was thrown away");
        assert_eq!(second, first, "a second new forward");
    }

    /// #674: the title bar's icon hangs its menu below the bar, right edges in line: over none
    /// of the bar, where the window's buttons are.
    #[gpui::test]
    fn the_icons_menu_hangs_below_the_title_bar(cx: &mut TestAppContext) {
        if !Flags::this_build().port_forwards {
            return;
        }
        let (_view, cx) = main_on(two(), cx);
        let [menu, icon] = menu_of("tool-forwards", cx);
        assert!(near(menu.right(), icon.right()), "not on the icon's right edge: {menu:?}");
        let bar = px(crate::window_chrome::TITLE_BAR_HEIGHT);
        assert!(menu.top() >= bar, "over the title bar: {menu:?}");
        assert!(menu.top() <= bar + px(8.0), "away from the bar: {menu:?}");
    }

    /// #690: a target on the server itself hangs its port under the server; another host is a
    /// machine of its own past it.
    #[gpui::test]
    fn the_scene_draws_a_machine_past_the_server_only_for_another_host(cx: &mut TestAppContext) {
        if !Flags::this_build().port_forwards {
            return;
        }
        let mut here = db(json!({"kind": "profile", "id": "p1"}));
        here["id"] = "b2".into();
        here["host"] = "127.0.0.1".into();
        let (view, cx) = main_on(json!([db(json!({"kind": "profile", "id": "p1"})), here]), cx);
        let editor = editor(&view, cx);
        assert!(cx.debug_bounds("pf-third").is_some(), "db is not a machine of its own");
        assert!(cx.debug_bounds("pf-server-tag").is_none(), "db's port hangs under the server");
        // Three machines fit Settings' width whole, and the tunnel runs from This PC's icon to
        // the server's: the ways lie under the machines on one skeleton.
        let at = |selector: &'static str, cx: &mut VisualTestContext| {
            cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"))
        };
        let (scene, tag) = (at("pf-scene", cx), at("pf-third-tag", cx));
        assert!(tag.right() <= scene.right(), "cut on the right: {tag:?} in {scene:?}");
        assert!(at("pf-pc-tag", cx).left() >= scene.left(), "cut on the left");
        let (pc, tunnel, server) = (at("pf-pc", cx), at("pf-tunnel", cx), at("pf-server", cx));
        let close = |a: Pixels, b: Pixels| (a - b).abs() < px(1.0);
        let joined = close(tunnel.left(), pc.right()) && close(tunnel.right(), server.left());
        assert!(joined, "{pc:?} {tunnel:?} {server:?}");
        cx.update(|_, cx| editor.update(cx, |e, cx| e.select("b2".into(), cx)));
        draw(cx);
        assert!(cx.debug_bounds("pf-third").is_none(), "127.0.0.1 drawn as a machine of its own");
        assert!(cx.debug_bounds("pf-server-tag").is_some(), "no port under the server");
        // The wall's hole is the SSH profile's port: 22 unless it names another, and ssh_config's
        // own for a host of it.
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                let other = json!({"id": "p2", "host": "h", "port": 2222});
                c.insert("sshProfiles".into(), json!([{"id": "p1", "host": "h"}, other]));
                c
            });
            assert_eq!(hole_of(&json!({"kind": "profile", "id": "p1"}), cx), ":22");
            assert_eq!(hole_of(&json!({"kind": "profile", "id": "p2"}), cx), ":2222");
            assert_eq!(hole_of(&json!({"kind": "config-host", "host": "box"}), cx), "ssh");
        });
    }

    /// #690: the scene's top right says the state of a saved forward, in its words; a new one
    /// not added yet has none.
    #[gpui::test]
    fn the_scene_says_the_state_of_a_saved_forward(cx: &mut TestAppContext) {
        if !Flags::this_build().port_forwards {
            return;
        }
        let (view, cx) = main_on(json!([db(json!({"kind": "profile", "id": "p1"}))]), cx);
        let editor = editor(&view, cx);
        assert!(cx.debug_bounds("pf-scene-state").is_some(), "no state on a saved forward");
        cx.update(|window, cx| editor.update(cx, |e, cx| e.new_draft(Kind::Local, window, cx)));
        draw(cx);
        assert!(cx.debug_bounds("pf-scene-state").is_none(), "a state on one not added yet");
        let failed = Status::Failed("Login failed".into());
        let texts = [Status::Off, Status::Connecting { retry_in_s: None }, Status::On, failed];
        let texts = texts.map(|status| status_text(&status));
        assert_eq!(texts, ["Off", "Connecting\u{2026}", "On", "Login failed"]);
    }

    /// #690: while a saved Local forward is on, a button beside the sentence opens its address in
    /// the browser; while it is off, there is none.
    #[gpui::test]
    fn a_local_forward_that_is_on_opens_its_address(cx: &mut TestAppContext) {
        if !Flags::this_build().port_forwards {
            return;
        }
        let (view, cx) = main_on(json!([db(json!({"kind": "profile", "id": "p1"}))]), cx);
        editor(&view, cx);
        assert!(cx.debug_bounds("pf-open").is_none(), "a button while it is off");
        cx.update(|_, cx| PortForwards::fake_on("a1", cx));
        click("pf-open", cx);
        assert_eq!(cx.opened_url().as_deref(), Some("http://localhost:8080"));
    }

    /// #940: WHEN a layout places the port forwards in the body THEN each shows there with its
    /// switch, which switches it.
    #[gpui::test]
    fn the_forwards_column_lists_and_switches(cx: &mut TestAppContext) {
        if !Flags::this_build().port_forwards {
            return;
        }
        let (view, cx) = main_on(two(), cx);
        let text = r#"{"body":{"row":["panes",{"block":"forwards","size":320}]}}"#;
        crate::workspace::areas::tests::use_file(&view, text, cx);
        assert!(cx.debug_bounds("pf-switch-0").is_some(), "the first forward is not listed");
        // A change of state that keeps what runs asks for its own frame (no draw here).
        cx.update(|_, cx| PortForwards::fake_on("a1", cx));
        assert!(cx.debug_bounds("pf-dot-0-on").is_some(), "the forward that is on is not shown");
        let connecting = Status::Connecting { retry_in_s: None };
        cx.update(|_, cx| PortForwards::fake_state("a1", connecting, cx));
        assert!(cx.debug_bounds("pf-dot-0-connecting").is_some(), "the column shows an old state");
        click("pf-switch-1", cx);
        let refused = Status::Failed("Not a usable SSH host".into());
        assert_eq!(status("b2", cx), refused, "the switch did not switch it on");
        assert_eq!(settings_page(&view, cx), None, "the switch opened Settings");
    }

    /// #940: with no port forward yet the column offers to make one, in Settings.
    #[gpui::test]
    fn the_forwards_column_without_forwards_offers_one(cx: &mut TestAppContext) {
        if !Flags::this_build().port_forwards {
            return;
        }
        let (view, cx) = main_on(json!([]), cx);
        let text = r#"{"body":{"row":["panes",{"block":"forwards","size":320}]}}"#;
        crate::workspace::areas::tests::use_file(&view, text, cx);
        click("button:forwards-new", cx);
        assert_eq!(settings_page(&view, cx), Some(Cat::Forwards));
    }

    /// #1073: WHEN a layout names `manifold-forwards` THEN it lists each forward with its state;
    /// WHEN the user turns one off there THEN it stops.
    #[gpui::test]
    fn the_forwards_mod_lists_each_with_its_state_and_switches_it(cx: &mut TestAppContext) {
        if !Flags::this_build().port_forwards || !crate::mods::enabled() {
            return;
        }
        use manifold_mods::runner::Out;
        use manifold_mods::view::Node;
        let (view, cx) = main_on(two(), cx);
        cx.update(|_, cx| {
            PortForwards::fake_on("a1", cx);
            PortForwards::fake_state("b2", Status::Failed("Port in use: bind failed".into()), cx);
        });
        let facts = cx.update(|_, cx| forwards_for_mods(cx));
        assert_eq!(facts[0]["state"], "on");
        assert_eq!(
            (&facts[1]["state"], &facts[1]["why"]),
            (&json!("failed"), &json!("Port in use: bind failed"))
        );
        let tmp = tempfile::tempdir().unwrap();
        let item =
            manifold_core::shipped::MODS.iter().find(|m| m.id == "manifold-forwards").unwrap();
        let file = |name: &str| item.files.iter().find(|(p, _)| *p == name).unwrap().1;
        let mods = [(item.id, file("mod.json"), file("main.js"))];
        let said = cx.update(|_, cx| crate::mods::test_mods(cx, tmp.path(), &mods));
        let text = r#"{"body":{"row":["panes",{"block":"mod:manifold-forwards","size":300}]}}"#;
        let layout = manifold_core::window_layout::parse("test", text).layout.unwrap();
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.layout = std::rc::Rc::new(layout);
                cx.notify();
            })
        });
        draw(cx);
        fn find(node: &Node, f: &dyn Fn(&Node) -> bool) -> Option<u32> {
            match node {
                Node::Button { click, .. } if f(node) => Some(*click),
                Node::Column(parts) | Node::Row(parts) => parts.iter().find_map(|p| find(p, f)),
                _ => None,
            }
        }
        let turn_off = |n: &Node| matches!(n, Node::Button { label, .. } if label == "Turn off");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut click = None;
        let mut acted = false;
        while !acted {
            let left = end.saturating_duration_since(std::time::Instant::now());
            let out = said.recv_timeout(left).expect("the mod did not list or switch in 20 s");
            match &out {
                Out::Show(_, node) if click.is_none() => click = find(node, &turn_off),
                Out::Act(..) => acted = true,
                _ => {}
            }
            cx.update(|_, cx| crate::mods::take_out(out, cx));
            draw(cx);
            if let Some(c) = click.filter(|_| !acted) {
                cx.update(|_, cx| crate::mods::click(cx, "manifold-forwards", None, c));
            }
        }
        draw(cx);
        assert_eq!(status("a1", cx), Status::Off, "the mod's Turn off did not stop it");
        // Now off, its Turn on starts it again (no ssh in the test: it is on at once).
        cx.update(|_, cx| PortForwards::fake_starts(Status::On, cx));
        let turn_on = |n: &Node| matches!(n, Node::Button { label, .. } if label == "Turn on");
        let (mut click, mut acted) = (None, false);
        while !acted {
            let left = end.saturating_duration_since(std::time::Instant::now());
            let out = said.recv_timeout(left).expect("the mod did not switch it on in 20 s");
            match &out {
                Out::Show(_, node) if click.is_none() => click = find(node, &turn_on),
                Out::Act(..) => acted = true,
                _ => {}
            }
            cx.update(|_, cx| crate::mods::take_out(out, cx));
            draw(cx);
            if let Some(c) = click.filter(|_| !acted) {
                cx.update(|_, cx| crate::mods::click(cx, "manifold-forwards", None, c));
            }
        }
        draw(cx);
        assert_eq!(status("a1", cx), Status::On, "the mod's Turn on did not start it");
    }
}
