//! A folder on a server, as "Add project" and "Change server" ask for it: the servers there are and
//! the hosts of the user's SSH config, the path there, and one line on what is at that path. A click
//! on a server connects it, one on a host makes it a server first. What is handed on is the path the
//! server itself gives for the folder, never what was typed.

mod browse;
mod look;

use std::collections::HashSet;
use std::time::Duration;

use gpui::{
    AnyElement, App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    ScrollHandle, SharedString, Subscription, Task, WeakEntity, Window, div, prelude::*, px,
};
use serde_json::Value;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::server_place::ServerPlace;
use trunkr_core::sftp::visible_name;
use trunkr_core::ssh::profile_destination;
use trunkr_core::ssh_form::{PasswordChange, ProfileDraft, save_profile};
use trunkr_core::ssh_reconnect::{ExitReason, exit_reason_from_log};
use trunkr_ui::{
    Button, ButtonVariant, Pressed, RowKey, ScrollArea, Size, TextField, TextFieldEvent,
    TextFieldOptions, Tip, chrome, cut_text, flash_refused, hsla, pressable,
};

pub(in crate::workspace) use browse::bindings;
pub(in crate::workspace) use look::Found;

use super::Workspace;
use super::saved::new_id;
use super::settings::ssh::{Entered, ProfileForm, ask_profile, labelled};
use crate::config;
use crate::icons::{self, icon};
use crate::list_keys::ListKeys;
use crate::servers::{self, Link, Servers};

/// How long after the last key the server is asked about the path.
const TYPED: Duration = Duration::from_millis(300);
/// How tall it is at least, whatever shows, so that the dialog around it does not jump.
pub(in crate::workspace) const HEIGHT: f32 = 274.0;
/// How much of the hosts shows over the form of the first server.
const HOSTS: f32 = 120.0;
const NOT_CONNECTED: &str = "Not connected";
/// Hosts of many an SSH config that are no servers to work on.
const NO_SERVERS: [&str; 5] =
    ["github.com", "gitlab.com", "bitbucket.org", "codeberg.org", "ssh.dev.azure.com"];

/// A row of the list.
#[derive(Clone, Debug, PartialEq)]
enum Row {
    /// An SSH profile, by its id.
    Server(String),
    Add,
    /// A host of the user's SSH config that is no server here yet.
    Host(String),
}

/// What is known of the path.
#[derive(Clone, Debug, PartialEq)]
enum Look {
    /// None is typed.
    Empty,
    Connecting,
    /// There is no connection.
    Off(Why),
    Looking,
    /// Why it cannot be the folder.
    Bad(String),
    Found(Found),
}

/// Why there is no connection.
#[derive(Clone, Debug, PartialEq)]
struct Why {
    says: String,
    /// More of it, on hover: what ssh said itself.
    tip: Option<String>,
    /// What is saved of the server may be wrong.
    edit: bool,
}

const KEY_CHANGED: &str = "The server shows another key than the one this device knows it by. Find \
    out why before you remove the old one from the file known_hosts.";

impl Why {
    fn off() -> Why {
        Why { says: NOT_CONNECTED.into(), tip: None, edit: false }
    }

    /// `line`: ssh's own last word, or one of ours.
    fn of(line: &str) -> Why {
        let line = visible_name(line);
        let says = match exit_reason_from_log(&line) {
            Some(ExitReason::Auth | ExitReason::TooManyAuth) => {
                "Login failed: check the user and the password"
            }
            Some(ExitReason::HostKey) => {
                let tip = Some(KEY_CHANGED.to_owned());
                return Why { says: "Its key is not the known one".into(), tip, edit: false };
            }
            Some(ExitReason::Unresolved) => "There is no server at this address",
            Some(ExitReason::Timeout | ExitReason::Refused | ExitReason::Unreachable) => {
                "The server does not answer"
            }
            Some(_) => "The connection was lost",
            None => return Why { edit: line != NOT_CONNECTED, says: line, tip: None },
        };
        Why { says: says.into(), tip: Some(line), edit: true }
    }
}

pub(in crate::workspace) enum FolderEvent {
    /// Another server was picked, or the form of a new one came or went.
    Moved,
    /// The user wants this folder.
    Take(Found),
}

pub(in crate::workspace) struct ServerFolder {
    workspace: WeakEntity<Workspace>,
    rows: Vec<Row>,
    /// The SSH profile of the server that is picked.
    picked: Option<String>,
    /// Those whose connection was begun for this card.
    began: HashSet<String>,
    /// The form of a new server, while it shows, and its Enter.
    adding: Option<(Entity<ProfileForm>, Subscription)>,
    keys: ListKeys<Row>,
    scroll: ScrollHandle,
    field: Entity<TextField>,
    look: Look,
    /// How the picked server was connected at the last look.
    link: Option<Link>,
    /// Counts the looks: the answer of an older one is dropped.
    seq: u64,
    work: Option<Task<()>>,
    /// The user already said yes, while the path is still looked at.
    wants: bool,
    /// The server is asked for its agents once more.
    seeking: Option<Task<()>>,
    _events: [Subscription; 3],
}

impl EventEmitter<FolderEvent> for ServerFolder {}

fn text<'a>(profile: &'a Value, key: &str) -> &'a str {
    profile.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The servers of `profiles`, the way to a new one, and those of the `hosts` that are none yet.
fn rows(profiles: &[Value], hosts: Vec<String>) -> Vec<Row> {
    let ids = profiles.iter().map(|p| text(p, "id")).filter(|id| !id.is_empty());
    let servers = ids.map(|id| Row::Server(id.to_owned()));
    let known = |host: &str| {
        let is = |p: &Value| ["name", "host"].iter().any(|k| text(p, k).eq_ignore_ascii_case(host));
        NO_SERVERS.contains(&host) || profiles.iter().any(is)
    };
    let hosts = hosts.into_iter().filter(|host| !known(host)).map(Row::Host);
    servers.chain([Row::Add]).chain(hosts).collect()
}

fn rows_now(cx: &App) -> Vec<Row> {
    let home = trunkr_config::paths::home_dir().unwrap_or_default();
    rows(&config::ssh_profiles(cx), crate::launch::config_hosts(&home))
}

impl ServerFolder {
    /// For a new project. Where there is no server yet it begins with the form of one.
    pub fn of_new(
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::new(workspace, None, window, cx);
        if this.is_first() {
            this.show_form(window, cx);
        }
        this
    }

    /// For a project that is on the server folder `at` now.
    pub fn of_project(
        workspace: WeakEntity<Workspace>,
        at: &ServerPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::new(workspace, Some(at), window, cx);
        if servers::name(&at.profile, cx).is_some() {
            this.picked = Some(at.profile.clone());
            this.keys.mark(Row::Server(at.profile.clone()));
            this.connect(cx);
        }
        this
    }

    fn new(
        workspace: WeakEntity<Workspace>,
        now: Option<&ServerPlace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let opts = TextFieldOptions {
            placeholder: "~/work/api".into(),
            initial: now.map(|now| now.folder.clone()).unwrap_or_default().into(),
            ..TextFieldOptions::default()
        };
        let field = cx.new(|cx| TextField::new(opts, cx));
        let typed = cx.subscribe_in(&field, window, |this, _, event, _, cx| match event {
            TextFieldEvent::Changed => this.typed(cx),
            TextFieldEvent::Submit => this.take_folder(cx),
        });
        let links = cx.observe_global::<Servers>(Self::follow);
        // The server that was picked needs no connection for it any more.
        let closed = cx.on_release(|this: &mut Self, cx| {
            let _ = this.workspace.update(cx, |ws, _| ws.choosing_on(None));
        });
        ServerFolder {
            workspace,
            rows: rows_now(cx),
            picked: None,
            began: HashSet::new(),
            adding: None,
            keys: ListKeys::new(cx),
            scroll: ScrollHandle::new(),
            field,
            look: Look::Empty,
            link: None,
            seq: 0,
            work: None,
            wants: false,
            seeking: None,
            _events: [typed, links, closed],
        }
    }

    /// Whether there is no server yet.
    fn is_first(&self) -> bool {
        !self.rows.iter().any(|row| matches!(row, Row::Server(_)))
    }

    /// The word on the button that says yes, where that does not take a folder.
    pub fn yes(&self) -> Option<&'static str> {
        self.adding.as_ref().map(|_| "Add server")
    }

    /// Whether a yes makes sense: there is a folder, or one is looked at, or a form to save.
    pub fn can_take(&self) -> bool {
        self.adding.is_some() || matches!(self.look, Look::Found(_) | Look::Looking)
    }

    pub fn focus(&self, cx: &App) -> FocusHandle {
        match &self.adding {
            Some((form, _)) => form.read(cx).host_focus(cx),
            None if self.picked.is_some() => self.field.focus_handle(cx),
            None => self.keys.focus.clone(),
        }
    }

    /// The rows the list has now: over the form of the first server only the hosts.
    fn shown(&self) -> Vec<Row> {
        let all = self.adding.is_none();
        let shows = |row: &&Row| all || (self.is_first() && matches!(row, Row::Host(_)));
        self.rows.iter().filter(shows).cloned().collect()
    }

    fn press(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        match row {
            Row::Server(id) => self.pick(&id, window, cx),
            Row::Host(host) => self.take_over(host, window, cx),
            Row::Add => {
                self.unpick(cx);
                self.show_form(window, cx);
                self.moved(window, cx);
            }
        }
    }

    /// The server `profile` picked, as from the list: it gets connected.
    pub fn pick(&mut self, profile: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.unpick(cx);
        self.adding = None;
        self.picked = Some(profile.to_owned());
        self.keys.mark(Row::Server(profile.to_owned()));
        self.connect(cx);
        self.moved(window, cx);
    }

    fn unpick(&mut self, cx: &mut Context<Self>) {
        self.seq += 1;
        (self.picked, self.link, self.work, self.seeking) = (None, None, None, None);
        self.wants = false;
        self.look = Look::Empty;
        self.choosing(cx);
    }

    /// The keyboard goes to what shows now.
    fn moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus(cx), cx);
        cx.emit(FolderEvent::Moved);
        cx.notify();
    }

    /// Makes `host` of the SSH config a server of the list. ssh reads the rest of it there, as it
    /// goes by the same name.
    fn take_over(&mut self, host: String, window: &mut Window, cx: &mut Context<Self>) {
        let (draft, id) = (ProfileDraft { host, ..ProfileDraft::default() }, new_id());
        let profiles = config::list(cx, "sshProfiles");
        match save_profile(&profiles, None, &draft, &PasswordChange::Keep, &id) {
            Ok(next) => {
                config::update(cx, |c| {
                    let mut c = c.clone();
                    c.insert("sshProfiles".into(), next.into());
                    c
                });
                self.rows = rows_now(cx);
                self.pick(&id, window, cx);
            }
            Err((_, why)) => flash_refused(window, cx, why),
        }
    }

    fn show_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = cx.new(|cx| ProfileForm::new(None, cx));
        let entered = cx.subscribe_in(&form, window, |this, _, _: &Entered, window, cx| {
            this.save_form(window, cx);
        });
        self.adding = Some((form, entered));
    }

    fn save_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.adding.as_ref().map(|(form, _)| form.clone()) else { return };
        if !form.update(cx, |form, cx| form.save(window, cx)) {
            return;
        }
        self.rows = rows_now(cx);
        if let Some(id) = form.read(cx).id() {
            self.pick(&id, window, cx);
        }
    }

    /// The dialog of what is saved of the picked server. Saved, it is tried again.
    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.picked.clone() else { return };
        let mut profiles = config::list(cx, "sshProfiles").into_iter();
        let Some(profile) = profiles.find(|p| text(p, "id") == id) else { return };
        let this = cx.weak_entity();
        ask_profile(Some(profile), window, cx, move |saved, _, cx| {
            if saved.is_some() {
                let _ = this.update(cx, |this, cx| {
                    this.rows = rows_now(cx);
                    this.try_again(cx);
                });
            }
        });
    }

    /// The picked server stays connected while this is up.
    fn choosing(&self, cx: &mut Context<Self>) {
        // The card may be on its way up in the window's own update.
        let (workspace, chosen) = (self.workspace.clone(), self.picked.clone());
        cx.defer(move |cx| {
            let _ = workspace.update(cx, |ws, _| ws.choosing_on(chosen));
        });
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        self.choosing(cx);
        let Some(id) = self.picked.clone() else { return };
        self.look = Look::Connecting;
        if !matches!(servers::link(&id, cx), Link::On | Link::Connecting) {
            self.began.insert(id.clone());
        }
        Servers::connect(&id, cx);
        // By then the click on its way there shows: `connect` begins after this update.
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = this.update(cx, |this, cx| this.follow(cx));
        });
    }

    /// The user waits for the connection no longer. It ends if it was begun for this card alone: a
    /// project or a pane on the server may wait for it too.
    fn stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = self.picked.take();
        self.unpick(cx);
        self.moved(window, cx);
        let Some(id) = picked.filter(|id| self.began.contains(id)) else { return };
        let workspace = self.workspace.clone();
        // By then the workspace knows that nothing is picked here.
        cx.defer(move |cx| {
            let used = workspace.read_with(cx, |ws, _| ws.servers_in_use().any(|used| used == id));
            if !used.unwrap_or(false) {
                Servers::disconnect(&id, cx);
            }
        });
    }

    /// The connection to the picked server may be another one by now.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.picked.clone() else { return };
        // It may have said which agents it has.
        cx.notify();
        let link = servers::link(&id, cx);
        if self.link.as_ref() == Some(&link) {
            return;
        }
        self.look = match &link {
            Link::On => {
                self.link = Some(link);
                return self.look_at(cx);
            }
            Link::Connecting => Look::Connecting,
            Link::Off | Link::Held | Link::Retry { .. } => Look::Off(Why::off()),
            Link::Failed(why) => Look::Off(Why::of(why)),
        };
        self.link = Some(link);
        self.seq += 1;
        self.work = None;
    }

    fn text(&self, cx: &App) -> String {
        self.field.read(cx).text(cx).trim().to_owned()
    }

    fn typed(&mut self, cx: &mut Context<Self>) {
        self.wants = false;
        if self.link != Some(Link::On) {
            return;
        }
        self.seq += 1;
        self.look = if self.text(cx).is_empty() { Look::Empty } else { Look::Looking };
        cx.notify();
        self.work = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPED).await;
            let _ = this.update(cx, |this, cx| this.look_at(cx));
        }));
    }

    /// Asks the server what is at the path. The connection for it is made even without one: ssh's
    /// questions come while the server is being picked, not later.
    fn look_at(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.picked.clone() else { return };
        self.seq += 1;
        let (seq, typed) = (self.seq, self.text(cx));
        if !matches!(self.look, Look::Looking) {
            self.look = Look::Connecting;
        }
        cx.notify();
        let (files, git) = (servers::files(&id, cx), servers::git(&id, cx));
        self.work = Some(cx.spawn(async move |this, cx| {
            let files = files.recv().await.unwrap_or_else(|_| Err(NOT_CONNECTED.into()));
            let found = match files {
                Err(why) => Look::Off(Why::of(&why)),
                Ok(_) if typed.is_empty() => Look::Empty,
                Ok(files) => {
                    let looks = this.update(cx, |this, cx| {
                        let ours = this.seq == seq;
                        if ours {
                            this.look = Look::Looking;
                            cx.notify();
                        }
                        ours
                    });
                    if !looks.unwrap_or(false) {
                        return;
                    }
                    let look = move || look::look_there(&files, &git, &id, &typed);
                    match cx.background_spawn(async move { look() }).await {
                        Ok(found) => Look::Found(found),
                        Err(look::No::Bad(why)) => Look::Bad(why),
                        Err(look::No::Lost) => Look::Off(Why::off()),
                    }
                }
            };
            let _ = this.update(cx, |this, cx| this.looked(seq, found, cx));
        }));
    }

    fn looked(&mut self, seq: u64, look: Look, cx: &mut Context<Self>) {
        if self.seq != seq {
            return;
        }
        self.look = look;
        if std::mem::take(&mut self.wants) {
            self.take_folder(cx);
        }
        cx.notify();
    }

    /// The user's yes: the form of a new server is saved, or the folder is taken.
    pub fn take(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.adding {
            Some(_) => self.save_form(window, cx),
            None => self.take_folder(cx),
        }
    }

    /// While the path is looked at it counts once that is done.
    fn take_folder(&mut self, cx: &mut Context<Self>) {
        match &self.look {
            Look::Found(found) => cx.emit(FolderEvent::Take(found.clone())),
            Look::Looking => self.wants = true,
            Look::Off(_) => self.try_again(cx),
            Look::Empty | Look::Connecting | Look::Bad(_) => {}
        }
    }

    fn try_again(&mut self, cx: &mut Context<Self>) {
        // The lasting connection may stand while the one for the files failed.
        if self.link == Some(Link::On) {
            return self.look_at(cx);
        }
        self.link = None;
        self.connect(cx);
        cx.notify();
    }

    /// Asks the server for its agents again: one may have been installed there meanwhile.
    fn seek(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.picked.clone() else { return };
        let asked = servers::find_agents(&id, cx);
        self.seeking = Some(cx.spawn(async move |this, cx| {
            asked.await;
            let _ = this.update(cx, |this, cx| {
                this.seeking = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.picked.clone() else { return };
        let this = cx.weak_entity();
        let from = match &self.look {
            Look::Found(found) => Some(found.place.folder.clone()),
            _ => None,
        };
        browse::open(&id, from, window, cx, move |folder, window, cx| {
            let _ = this.update(cx, |this, cx| {
                this.field.update(cx, |field, cx| field.set_text(&folder, cx));
                window.focus(&this.field.focus_handle(cx), cx);
                this.look_at(cx);
            });
        });
    }

    /// The keys of the list, while it has the keyboard.
    fn list_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = RowKey::of(&e.keystroke) else { return };
        if !self.keys.focus.is_focused(window) {
            return;
        }
        let rows = self.shown();
        let Some(at) = self.keys.place(&rows, |row, mark| row == mark) else { return };
        let to = key.to(Some(at), rows.len(), rows.len());
        let row = rows[to.unwrap_or(at)].clone();
        self.keys.mark(row.clone());
        match key {
            _ if to.is_some() => cx.notify(),
            RowKey::Open => self.press(row, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// What stands in `row`: its icon, its name and, faint, the address of a server.
    fn words(row: &Row, t: &ChromeTheme, cx: &App) -> [AnyElement; 3] {
        let (glyph, name, to) = match row {
            Row::Server(id) => {
                let profiles = config::ssh_profiles(cx);
                let to = profiles.iter().find(|p| text(p, "id") == id).map(profile_destination);
                let name = servers::name(id, cx).unwrap_or_default();
                (icons::SERVER, name, to.map(|to| visible_name(&to)).unwrap_or_default())
            }
            Row::Host(host) => (icons::SERVER, visible_name(host), String::new()),
            Row::Add => (icons::PLUS, "Add a server\u{2026}".to_owned(), String::new()),
        };
        let to = if to == name { String::new() } else { to };
        let key = match row {
            Row::Server(key) | Row::Host(key) => key,
            Row::Add => "",
        };
        let id = |part: &str| SharedString::from(format!("{part}-{key}"));
        let (name_id, to_id) = (id("server-name"), id("server-to"));
        let to = cut_text(to_id, to)
            .flex_1()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint));
        [
            icon(glyph, tokens::ICON).flex_none().text_color(hsla(t.text_dim)).into_any_element(),
            cut_text(name_id, name).max_w(gpui::relative(0.5)).into_any_element(),
            to.into_any_element(),
        ]
    }

    /// The server that is picked, and the way back to the others.
    fn chosen(&self, id: &str, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let other = Button::new("server-folder-other", "Other server")
            .size(Size::Regular)
            .on_press(cx.listener(|this, _, window, cx| {
                this.unpick(cx);
                this.moved(window, cx);
            }));
        let server = div()
            .debug_selector(|| "server-chosen".into())
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(tokens::CTL_H))
            .px(px(tokens::SPACE_MD))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .bg(hsla(t.hover_on(t.bg_elev)))
            .text_size(px(tokens::UI_FONT_SM))
            .children(Self::words(&Row::Server(id.to_owned()), t, cx));
        div().flex().gap(px(tokens::SPACE_SM)).child(server).child(other)
    }

    /// The words over a part of what is offered.
    fn caption(says: &'static str, t: &ChromeTheme) -> Div {
        div()
            .pb(px(tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text))
            .child(says)
    }

    fn row(&self, at: usize, row: Row, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let first_host = |row: &Row| matches!(row, Row::Host(_));
        let hover = t.hover_on(t.bg_elev);
        let caption = (first_host(&row) && self.shown().iter().position(first_host) == Some(at))
            .then(|| {
                let above = if at > 0 { tokens::SPACE_MD } else { 0.0 };
                Self::caption("From your SSH config", t).pt(px(above))
            });
        let says = div()
            .id(("server-row", at))
            .debug_selector(move || format!("server-row-{at}"))
            .relative()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(tokens::ROW_H))
            .px(px(tokens::SPACE_SM))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .text_size(px(tokens::UI_FONT_SM))
            .cursor_pointer()
            .hover(move |s| s.bg(hsla(hover)))
            .children(Self::words(&row, t, cx))
            .on_click(cx.listener(move |this, _, window, cx| this.press(row.clone(), window, cx)));
        div().flex().flex_col().flex_none().children(caption).child(says)
    }

    fn list(&self, window: &Window, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let rows = self.shown();
        let at = self.keys.show(window).then(|| self.keys.place(&rows, |row, mark| row == mark));
        let at = at.flatten();
        let made = rows.into_iter().enumerate().map(|(i, row)| {
            let ring = (at == Some(i)).then(|| {
                let ring = div().absolute().bottom_0().left_0().w_full().h(px(tokens::ROW_H));
                ring.child(self.keys.ring(i, t))
            });
            self.row(i, row, t, cx).relative().children(ring).into_any_element()
        });
        let made: Vec<AnyElement> = made.collect();
        div()
            .track_focus(&self.keys.focus)
            .on_key_down(cx.listener(Self::list_key))
            .flex()
            .flex_col()
            .min_h(px(0.0))
            .child(ScrollArea::new("server-rows", &self.scroll).fit().children(made))
    }

    /// One line under what is asked: `says`, and the ways on.
    fn line(says: impl IntoElement, ways: Vec<Button>) -> Div {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(tokens::CTL_H_SM))
            .text_size(px(tokens::UI_FONT_SM))
            .child(div().flex().flex_1().min_w(px(0.0)).child(says))
            .children(ways.into_iter().map(|way| div().flex_none().child(way)))
    }

    /// What is known of the path.
    fn found_line(&self, id: &str, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let way = |id: &'static str, label: &'static str| {
            Button::new(id, label).size(Size::Compact).variant(ButtonVariant::Ghost)
        };
        let mut ways = Vec::new();
        let mut tip = None;
        let (says, colour) = match &self.look {
            Look::Empty => (String::new(), t.text_faint),
            Look::Connecting => {
                let stop = way("server-folder-stop", "Stop");
                ways.push(stop.on_press(cx.listener(|this, _, window, cx| this.stop(window, cx))));
                let name = servers::name(id, cx).unwrap_or_default();
                (format!("Connecting to {name}\u{2026}"), t.text_dim)
            }
            Look::Looking => ("Looking\u{2026}".to_owned(), t.text_faint),
            Look::Off(why) => {
                if why.edit {
                    let edit = way("server-folder-edit", "Edit server\u{2026}");
                    let edit =
                        edit.on_press(cx.listener(|this, _, window, cx| this.edit(window, cx)));
                    ways.push(edit);
                }
                let again = way("server-folder-again", "Try again");
                ways.push(again.on_press(cx.listener(|this, _, _, cx| this.try_again(cx))));
                tip = why.tip.clone();
                (why.says.clone(), t.danger)
            }
            Look::Bad(why) => (why.clone(), t.danger),
            Look::Found(found) => {
                tip = found.tip.map(str::to_owned);
                (found.says.clone(), t.text_dim)
            }
        };
        let says = cut_text("server-folder-says", says).text_color(hsla(colour));
        let says = match tip {
            Some(tip) => Tip::new("server-folder-why", tip, says).into_any_element(),
            None => says.into_any_element(),
        };
        Self::line(says, ways).debug_selector(|| "server-folder-line".into())
    }

    /// Which agents work on the connected server: with the login they have there, and only one that
    /// is there.
    fn agents_line(&self, id: &str, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let found = servers::agents(id, cx);
        let missing = found.is_some_and(|found| !found.iter().any(|command| command == "claude"));
        let faint = |says: String| {
            let says = cut_text("server-folder-note", says);
            Self::line(says.text_color(hsla(t.text_faint)), Vec::new())
        };
        if self.seeking.is_some() {
            return faint("Looking for Claude Code\u{2026}".into());
        }
        if !missing {
            let name = servers::name(id, cx).unwrap_or_default();
            return faint(format!("Agents there use the login they have on {name}"));
        }
        let again = Button::new("server-folder-seek", "Look again")
            .size(Size::Compact)
            .variant(ButtonVariant::Ghost)
            .on_press(cx.listener(|this, _, _, cx| this.seek(cx)));
        let says = Tip::new(
            "server-folder-no-claude",
            "Install it on the server to work with Claude Code there. Terminals and other agents \
             work without it.",
            div().text_color(hsla(t.warning)).child("No Claude Code found there"),
        );
        Self::line(says, vec![again])
    }

    /// The form of a new server, and over it the way back or the hosts that need none.
    fn form(
        &self,
        form: Entity<ProfileForm>,
        window: &Window,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let back = (!self.is_first()).then(|| {
            let hover = hsla(t.text);
            let back = div()
                .id("server-form-back")
                .debug_selector(|| "server-form-back".into())
                .flex()
                .flex_none()
                .items_center()
                .gap(px(tokens::SPACE_XS))
                .h(px(tokens::CTL_H_SM))
                .mb(px(tokens::SPACE_SM))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .hover(move |s| s.text_color(hover))
                .child(icon(icons::LEFT, 14.0).text_color(hsla(t.text_dim)))
                .child("Your servers");
            let go = cx.listener(|this, _: &Pressed, window, cx| {
                this.adding = None;
                this.moved(window, cx);
            });
            div().flex().child(pressable("server-form-back", back, tokens::RADIUS_SM, go))
        });
        let hosts = !self.shown().is_empty();
        let hosts = hosts.then(|| {
            let list = self.list(window, t, cx).max_h(px(HOSTS));
            let or = Self::caption("Or another one", t).pt(px(tokens::SPACE_MD));
            div().flex().flex_col().child(list).child(or)
        });
        div().children(back).children(hosts).child(form)
    }
}

impl Render for ServerFolder {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let part = div().flex().flex_col();
        if let Some((form, _)) = &self.adding {
            let form = form.clone();
            return part.min_h(px(HEIGHT)).child(self.form(form, window, &t, cx));
        }
        let part = part.h(px(HEIGHT));
        let Some(id) = self.picked.clone() else {
            return part.child(self.list(window, &t, cx));
        };
        let browse = Button::new("server-folder-browse", "Browse\u{2026}")
            .size(Size::Regular)
            .disabled(self.link != Some(Link::On))
            .on_press(cx.listener(|this, _, window, cx| this.browse(window, cx)));
        let field = div()
            .flex()
            .gap(px(tokens::SPACE_SM))
            .child(div().flex_1().min_w(px(0.0)).child(self.field.clone()))
            .child(browse);
        let on = self.link == Some(Link::On);
        part.child(labelled("Server", false, self.chosen(&id, &t, cx), &t))
            .child(labelled("Folder", false, field, &t).mb(px(tokens::SPACE_XS)))
            .child(self.found_line(&id, &t, cx))
            .when(on, |d| d.child(self.agents_line(&id, &t, cx)))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A host of the SSH config is offered until it is a server, and one that only has git never.
    #[test]
    fn the_hosts_of_the_ssh_config_come_after_the_servers() {
        let saved = [json!({"id": "p1", "name": "Shop", "host": "shop.example"})];
        let hosts = ["shop", "github.com", "bastion"].map(String::from);
        let host = |name: &str| Row::Host(name.to_owned());
        let all = [Row::Server("p1".into()), Row::Add, host("bastion")];
        assert_eq!(rows(&saved, hosts.to_vec()), all);
        assert_eq!(rows(&[], hosts.to_vec()), [Row::Add, host("shop"), host("bastion")]);
    }

    /// What ssh says, in words that lead on. Its own are there on hover.
    #[test]
    fn a_failed_connection_says_what_to_do() {
        let of = |line: &str| {
            let why = Why::of(line);
            (why.says, why.tip.is_some(), why.edit)
        };
        let denied = "me@shop.example: Permission denied (publickey,password).";
        assert_eq!(
            of(denied),
            ("Login failed: check the user and the password".into(), true, true)
        );
        let key = "Host key verification failed.";
        assert_eq!(of(key), ("Its key is not the known one".into(), true, false));
        let refused = "ssh: connect to host shop.example port 22: Connection refused";
        assert_eq!(of(refused), ("The server does not answer".into(), true, true));
        let gone = "ssh: Could not resolve hostname shop.example: No such host is known.";
        assert_eq!(of(gone), ("There is no server at this address".into(), true, true));
        assert_eq!(of(NOT_CONNECTED), (NOT_CONNECTED.into(), false, false));
        let no_shell = "Shop has no sh: a Linux or macOS server is needed";
        assert_eq!(of(no_shell), (no_shell.into(), false, true));
    }
}
