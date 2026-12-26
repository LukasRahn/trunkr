//! A folder on a server, as "Add project" and "Change server" ask for it: which server, the path
//! there, and one line on what is at that path. Picking a server connects it. What is handed on is
//! the path the server itself gives for the folder, never what was typed.

mod browse;
mod look;

use std::time::Duration;

use gpui::{
    Context, Div, Entity, EventEmitter, FocusHandle, Focusable, SharedString, Subscription, Task,
    WeakEntity, Window, div, prelude::*, px,
};
use serde_json::Value;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::server_place::ServerPlace;
use trunkr_core::sftp::visible_name;
use trunkr_core::ssh::profile_destination;
use trunkr_ui::{
    Button, Select, SelectEvent, Size, TextField, TextFieldEvent, TextFieldOptions, chrome,
    cut_text, hsla,
};

pub(in crate::workspace) use browse::bindings;
pub(in crate::workspace) use look::Found;

use super::Workspace;
use super::settings::add_profile;
use crate::config;
use crate::servers::{self, Link, Servers};

/// How long after the last key the server is asked about the path.
const TYPED: Duration = Duration::from_millis(300);
/// How wide the words before the fields are.
const LABEL_W: f32 = 64.0;
const NOT_CONNECTED: &str = "Not connected";

/// A row of the list of places.
#[derive(Clone, Debug, PartialEq)]
enum Row {
    /// The project's server is not on this device, and no other was picked yet.
    Unknown,
    Here,
    /// An SSH profile, by its id.
    Server(String),
    Add,
}

/// What is known of the path.
#[derive(Clone, Debug, PartialEq)]
enum Look {
    /// None is typed.
    Empty,
    Connecting,
    /// Why there is no connection.
    Off(String),
    Looking,
    /// Why it cannot be the folder.
    Bad(String),
    Found(Found),
}

pub(in crate::workspace) enum FolderEvent {
    /// Another place was picked: a server, or this computer.
    Moved,
    /// The user wants this folder.
    Take(Found),
}

pub(in crate::workspace) struct ServerFolder {
    workspace: WeakEntity<Workspace>,
    rows: Vec<Row>,
    select: Entity<Select>,
    at: usize,
    field: Entity<TextField>,
    look: Look,
    /// How the picked server was connected at the last look.
    link: Option<Link>,
    /// Counts the looks: the answer of an older one is dropped.
    seq: u64,
    work: Option<Task<()>>,
    /// The user already said yes, while the path is still looked at.
    wants: bool,
    _picks: Subscription,
    _events: [Subscription; 3],
}

impl EventEmitter<FolderEvent> for ServerFolder {}

/// The rows of the list, `first` before the servers there are, and what each says.
fn rows(first: Option<Row>, cx: &gpui::App) -> (Vec<Row>, Vec<SharedString>) {
    let mut all: Vec<(Row, SharedString)> = Vec::new();
    all.extend(first.map(|first| {
        let says = if first == Row::Here { trunkr_core::here!(Begin) } else { "Pick a server" };
        (first, says.into())
    }));
    for p in config::ssh_profiles(cx) {
        let Some(id) = p.get("id").and_then(Value::as_str) else { continue };
        let name = servers::name(id, cx).unwrap_or_default();
        let to = visible_name(&profile_destination(&p));
        let says = if name == to { name } else { format!("{name} \u{b7} {to}") };
        all.push((Row::Server(id.to_owned()), says.into()));
    }
    all.push((Row::Add, "Add server\u{2026}".into()));
    all.into_iter().unzip()
}

impl ServerFolder {
    /// For a new project, which is on this computer until a server is picked.
    pub fn of_new(
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new(workspace, Some(Row::Here), None, window, cx)
    }

    /// For a project that is on the server folder `at` now.
    pub fn of_project(
        workspace: WeakEntity<Workspace>,
        at: &ServerPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let known = servers::name(&at.profile, cx).is_some();
        let mut this = Self::new(workspace, (!known).then_some(Row::Unknown), Some(at), window, cx);
        if known {
            this.connect(cx);
        }
        this
    }

    fn new(
        workspace: WeakEntity<Workspace>,
        first: Option<Row>,
        now: Option<&ServerPlace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (rows, says) = rows(first, cx);
        let is_now = |row: &Row| now.is_some_and(|now| *row == Row::Server(now.profile.clone()));
        let at = rows.iter().position(is_now).unwrap_or(0);
        let select = cx.new(|cx| Select::new(Size::Regular, says, at, cx));
        let opts = TextFieldOptions {
            placeholder: "~/work/api".into(),
            initial: now.map(|now| now.folder.clone()).unwrap_or_default().into(),
            ..TextFieldOptions::default()
        };
        let field = cx.new(|cx| TextField::new(opts, cx));
        let typed = cx.subscribe_in(&field, window, |this, _, event, _, cx| match event {
            TextFieldEvent::Changed => this.typed(cx),
            TextFieldEvent::Submit => this.take(cx),
        });
        let links = cx.observe_global::<Servers>(Self::follow);
        // The server that was picked needs no connection for it any more.
        let closed = cx.on_release(|this: &mut Self, cx| {
            let _ = this.workspace.update(cx, |ws, _| ws.choosing_on(None));
        });
        ServerFolder {
            _picks: Self::picks(&select, window, cx),
            workspace,
            rows,
            select,
            at,
            field,
            look: Look::Empty,
            link: None,
            seq: 0,
            work: None,
            wants: false,
            _events: [typed, links, closed],
        }
    }

    fn picks(select: &Entity<Select>, window: &mut Window, cx: &mut Context<Self>) -> Subscription {
        cx.subscribe_in(select, window, |this, _, event, window, cx| {
            let SelectEvent::Changed(at) = event;
            this.picked(*at, window, cx);
        })
    }

    /// The SSH profile of the server that is picked; `None`: this computer, or none yet.
    pub fn server(&self) -> Option<&str> {
        match self.rows.get(self.at)? {
            Row::Server(id) => Some(id),
            Row::Unknown | Row::Here | Row::Add => None,
        }
    }

    /// Whether a yes makes sense: there is a folder, or one is looked at.
    pub fn can_take(&self) -> bool {
        match self.look {
            Look::Found(_) | Look::Looking => true,
            Look::Empty | Look::Connecting | Look::Off(_) | Look::Bad(_) => false,
        }
    }

    pub fn focus(&self, cx: &gpui::App) -> FocusHandle {
        match self.server() {
            Some(_) => self.field.focus_handle(cx),
            None => self.select.focus_handle(cx),
        }
    }

    /// The server `profile` picked, as from the list.
    pub fn pick(&mut self, profile: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.list_again(&Row::Server(profile.to_owned()), window, cx);
        self.moved(window, cx);
    }

    /// The list anew, with `row` picked.
    fn list_again(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.rows.first().filter(|row| matches!(row, Row::Unknown | Row::Here));
        let (rows, says) = rows(first.cloned(), cx);
        self.at = rows.iter().position(|other| other == row).unwrap_or(0);
        let at = self.at;
        self.select = cx.new(|cx| Select::new(Size::Regular, says, at, cx));
        self._picks = Self::picks(&self.select, window, cx);
        self.rows = rows;
        cx.notify();
    }

    fn picked(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.rows.get(at) == Some(&Row::Add) {
            // The list goes back to what was picked, unless a new server comes of it.
            let was = self.rows[self.at].clone();
            self.list_again(&was, window, cx);
            let this = cx.weak_entity();
            // The list's own click still holds the focus.
            window.defer(cx, move |window, cx| {
                add_profile(window, cx, move |made, window, cx| {
                    let Some(id) = made else { return };
                    let _ = this.update(cx, |this, cx| {
                        this.list_again(&Row::Server(id), window, cx);
                        this.moved(window, cx);
                    });
                });
            });
            return;
        }
        self.at = at;
        self.moved(window, cx);
    }

    /// Another place is picked: a server gets connected.
    fn moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.seq += 1;
        self.work = None;
        self.wants = false;
        self.link = None;
        self.look = Look::Empty;
        self.connect(cx);
        window.focus(&self.focus(cx), cx);
        cx.emit(FolderEvent::Moved);
        cx.notify();
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        let id = self.server().map(str::to_owned);
        // The card may be on its way up in the window's own update.
        let (workspace, chosen) = (self.workspace.clone(), id.clone());
        cx.defer(move |cx| {
            let _ = workspace.update(cx, |ws, _| ws.choosing_on(chosen));
        });
        let Some(id) = id else { return };
        self.look = Look::Connecting;
        Servers::connect(&id, cx);
        // By then the click on its way there shows: `connect` begins after this update.
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = this.update(cx, |this, cx| this.follow(cx));
        });
    }

    /// The connection to the picked server may be another one by now.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.server().map(str::to_owned) else { return };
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
            Link::Off | Link::Held | Link::Retry { .. } => Look::Off(NOT_CONNECTED.into()),
            Link::Failed(why) => Look::Off(visible_name(why)),
        };
        self.link = Some(link);
        self.seq += 1;
        self.work = None;
        cx.notify();
    }

    fn text(&self, cx: &gpui::App) -> String {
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
        let Some(id) = self.server().map(str::to_owned) else { return };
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
                Err(why) => Look::Off(visible_name(&why)),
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
                        Err(look::No::Lost) => Look::Off(NOT_CONNECTED.into()),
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
            self.take(cx);
        }
        cx.notify();
    }

    /// The user's yes. While the path is looked at it counts once that is done.
    pub fn take(&mut self, cx: &mut Context<Self>) {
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

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.server().map(str::to_owned) else { return };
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

    /// What is known of the path, on one line.
    fn line(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let name = || self.server().and_then(|id| servers::name(id, cx)).unwrap_or_default();
        let (says, colour) = match &self.look {
            Look::Empty => (String::new(), t.text_faint),
            Look::Connecting => (format!("Connecting to {}\u{2026}", name()), t.text_faint),
            Look::Looking => ("Looking\u{2026}".to_owned(), t.text_faint),
            Look::Off(why) => (why.clone(), t.danger),
            Look::Bad(why) => (why.clone(), t.danger),
            Look::Found(found) => (found.says.clone(), t.text_dim),
        };
        let again = matches!(self.look, Look::Off(_)).then(|| {
            Button::new("server-folder-again", "Try again")
                .size(Size::Compact)
                .on_press(cx.listener(|this, _, _, cx| this.try_again(cx)))
        });
        div()
            .debug_selector(|| "server-folder-line".into())
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(tokens::ROW_H))
            .ml(px(LABEL_W + tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_SM))
            .child(cut_text("server-folder-says", says).text_color(hsla(colour)))
            .children(again)
    }
}

/// `control` behind the word `label`.
fn labelled(label: &'static str, control: impl IntoElement, t: &ChromeTheme) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .child(
            div()
                .flex_none()
                .w(px(LABEL_W))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .child(label),
        )
        .child(div().flex_1().min_w(px(0.0)).child(control))
}

impl Render for ServerFolder {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let form = div().flex().flex_col().gap(px(tokens::SPACE_SM)).child(labelled(
            "Runs on",
            self.select.clone(),
            &t,
        ));
        let Some(id) = self.server() else { return form };
        let name = servers::name(id, cx).unwrap_or_default();
        let browse = Button::new("server-folder-browse", "Browse\u{2026}")
            .size(Size::Regular)
            .disabled(self.link != Some(Link::On))
            .on_press(cx.listener(|this, _, window, cx| this.browse(window, cx)));
        let field = div()
            .flex()
            .gap(px(tokens::SPACE_SM))
            .child(div().flex_1().min_w(px(0.0)).child(self.field.clone()))
            .child(browse);
        let note = format!("Agents there use the login they have on {name}.");
        form.child(labelled("Folder", field, &t)).child(self.line(&t, cx)).child(
            cut_text("server-folder-note", note)
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint)),
        )
    }
}
