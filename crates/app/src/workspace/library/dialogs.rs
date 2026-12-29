//! The Library's dialogs for MCP servers: install, a server of your own, edit, update, remove, and
//! the import from other apps.
//!
//! Every install and update is the user's click on a dialog that shows the command or the address
//! first.

use std::rc::Rc;

use gpui::{App, Context, Div, Entity, Focusable, SharedString, Window, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::library_scope::Scope;
use trunkr_core::mcp_import::{App as OtherApp, Found, Group, Import, LeftOut, merged};
use trunkr_core::mcp_library::{self as library, Entry, EntryRun, Field, Refused, Server};
use trunkr_core::mcp_registry;
use trunkr_core::mcp_targets::AgentFile;
use trunkr_ui::{
    AreaLook, Button, Checkbox, Choice, ChoiceKind, DialogOptions, Pressed, Size, TextArea,
    TextField, TextFieldOptions, agree, chrome, confirm, hsla, info_tip, open_dialog,
};

use super::installed::FILE_TIP;
use super::scope::{Place, ScopePick};
use super::{
    HOST, Mine, address_parts, dim, error_line, field_label, get_link, lacking, page_link,
    set_scope, shown_command, shown_page, tagged,
};
use crate::agent_files::{self, Seen};
use crate::mcp_library::{self as app, McpCatalog};

/// What a variable changes for a command of the user's own ([`library::spawn_reply`]).
const APART_TIP: &str = "With a variable, npx and uvx start the server in a folder of its own. So \
                         nothing in an agent's folder gets to read it, and a package that is \
                         only there is not found.";

pub(super) fn ask_remove(server: Server, window: &mut Window, cx: &mut App) {
    let title = format!("Remove {}?", server.name);
    let gone = if server.signed_in { "Its sign-in" } else { "A key stored for it" };
    let gone = match app::folder_of(cx, &server.id) {
        Some(_) => format!("{gone} and the data it saved here are deleted."),
        None => format!("{gone} is deleted."),
    };
    let body = format!("Agents started from now on no longer have it. {gone}");
    confirm(window, cx, title, body, "Remove", "Cancel", move |remove, _, cx| {
        if remove {
            app::remove(cx, &server.id);
        }
    });
}

/// A question whose yes, `label`, is no loss: `act` on it.
pub(super) fn ask(
    title: impl Into<SharedString>,
    body: impl Into<SharedString>,
    label: &'static str,
    window: &mut Window,
    cx: &mut App,
    act: impl FnOnce(&mut App) + 'static,
) {
    agree(window, cx, title, body, label, "Cancel", move |yes, _, cx| {
        if yes {
            act(cx);
        }
    });
}

/// "Let Trunkr add servers to Codex?": asked once for each agent that reads its servers from a
/// file of its own, before that is written. `then`: a server and whom it is for from the yes on.
pub(super) fn ask_allow(
    file: &Seen,
    then: Option<(Mine, Scope)>,
    window: &mut Window,
    cx: &mut App,
) {
    let (agent, name, shown) = (file.agent, file.name, &file.shown);
    let title = format!("Let Trunkr add MCP servers to {name}?");
    let body = format!(
        "Trunkr writes the ones you choose here into {shown}. Your own entries stay as they are."
    );
    ask(title, body, "Allow", window, cx, move |cx| {
        if let Some((mine, scope)) = then {
            set_scope(&mine, scope, cx);
        }
        agent_files::allow(cx, agent);
    });
}

/// What the install dialog does with its entry.
pub(super) enum Job {
    Install,
    /// Changes an installed server (#631).
    Edit(Server),
    /// Makes an installed server what its list names for it by now.
    Update(Server),
}

impl Job {
    fn server(&self) -> Option<&Server> {
        match self {
            Job::Install => None,
            Job::Edit(server) | Job::Update(server) => Some(server),
        }
    }
}

/// The install dialog of a catalog entry: what it runs, and a field for each thing it asks for.
pub(super) struct InstallForm {
    entry: Entry,
    job: Job,
    /// What an update takes over from the installed server, apart from its keys.
    kept: Vec<(String, String)>,
    /// One for each thing that is asked here; an update asks only for what nobody has entered yet.
    fields: Vec<(library::Input, Entity<TextField>)>,
    /// The program it runs with, where this computer has none.
    lacking: Option<&'static str>,
    /// Who gets it, asked with the install; an edit and an update leave that as it is.
    scope: Option<Entity<ScopePick>>,
    pub(super) error: Option<SharedString>,
}

impl InstallForm {
    /// An edit's fields start with what was entered apart from keys, and a key's field says that
    /// one is stored. `scope`: whom an install is for, until the user changes it.
    fn new(
        entry: Entry,
        job: Job,
        scope: Scope,
        places: Vec<Place>,
        cx: &mut Context<Self>,
    ) -> Self {
        let editing = matches!(job, Job::Edit(_));
        let typed = match &job {
            Job::Install => Vec::new(),
            Job::Edit(server) => library::typed_values(&entry, server),
            Job::Update(server) => library::update_values(&entry, server),
        };
        let stored = job.server().map(library::stored_variables).unwrap_or_default();
        let entered = |input: &library::Input| match input.secret {
            true => stored.contains(&input.key),
            false => typed.iter().any(|(key, _)| *key == input.key),
        };
        let asked = |input: &&library::Input| match job {
            Job::Update(_) => input.required && !entered(input),
            _ => true,
        };
        let fields: Vec<(library::Input, Entity<TextField>)> = entry
            .inputs
            .iter()
            .filter(asked)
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
                    initial: match (editing, was) {
                        (_, Some(was)) => was.into(),
                        (true, None) => "".into(),
                        (false, None) => input.default.clone().into(),
                    },
                    masked: input.secret,
                    ..Default::default()
                };
                (input.clone(), cx.new(|cx| TextField::new(opts, cx)))
            })
            .collect();
        let missing = cx.try_global::<McpCatalog>().map(|s| s.missing.clone()).unwrap_or_default();
        let lacking = lacking(entry.needs(), &missing);
        // The command shown follows what is typed.
        for (_, field) in &fields {
            cx.observe(field, |_, _, cx| cx.notify()).detach();
        }
        let new = matches!(job, Job::Install);
        let scope = new.then(|| ScopePick::new(scope, None, places, cx));
        follow_scope(scope.as_ref(), cx);
        let kept = if matches!(job, Job::Update(_)) { typed } else { Vec::new() };
        InstallForm { entry, job, kept, fields, lacking, scope, error: None }
    }

    #[cfg(test)]
    pub(super) fn field(&self, at: usize) -> Entity<TextField> {
        self.fields[at].1.clone()
    }

    #[cfg(test)]
    pub(super) fn scope_refused(&self, cx: &App) -> Option<String> {
        self.scope.as_ref()?.read(cx).refused.text().map(str::to_owned)
    }

    #[cfg(test)]
    pub(super) fn asks(&self) -> Vec<String> {
        self.fields.iter().map(|(input, _)| input.key.clone()).collect()
    }

    /// What is typed in each field, by its input's key, and what an update takes over.
    fn values(&self, cx: &App) -> Vec<(String, String)> {
        let typed = self.fields.iter();
        let typed = typed.map(|(i, f)| (i.key.clone(), f.read(cx).text(cx).to_string()));
        self.kept.iter().cloned().chain(typed).collect()
    }

    /// The whole command, or the address, as it would be stored.
    pub(super) fn shown(&self, cx: &App) -> String {
        let values = self.values(cx);
        let next = match &self.job {
            Job::Update(server) => {
                library::edited(&self.entry, &values, server, |key| Ok(key.to_owned())).ok()
            }
            _ => None,
        };
        next.map_or_else(|| library::preview(&self.entry, &values), |next| next.shown())
    }

    /// Installs the entry with what was typed, or says at the field what is wrong with it.
    fn install(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.error = None;
        let Err(Refused { at, why }) = self.try_install(cx) else { return true };
        let field = self.fields.iter().find(|(input, _)| at == Field::Input(input.key.clone()));
        match field {
            Some((_, field)) => field.update(cx, |field, cx| field.refuse(why, window, cx)),
            None => self.error = Some(why.into()).filter(|why: &SharedString| !why.is_empty()),
        }
        cx.notify();
        false
    }

    fn try_install(&mut self, cx: &mut Context<Self>) -> Result<(), Refused> {
        let values = self.values(cx);
        if let Some(server) = self.job.server() {
            let next = library::edited(&self.entry, &values, server, |key| app::seal(cx, key))?;
            match self.job {
                Job::Update(_) => app::update(cx, next),
                _ => {
                    app::replace(cx, next.clone());
                    app::check(cx, &next);
                }
            }
            return Ok(());
        }
        let planned = library::plan(&self.entry, &values)?;
        let scope = chosen_scope(self.scope.as_ref(), cx)?;
        let id = library::unique_id(&self.entry.id, &app::servers(cx));
        let catalog = Some(self.entry.id.clone());
        let mut server =
            planned.server(id, self.entry.name.clone(), catalog, |key| app::seal(cx, key))?;
        server.scope = scope;
        add_new(server, cx);
        Ok(())
    }
}

impl Render for InstallForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let address = matches!(self.entry.run, EntryRun::Url(_));
        let older = matches!(&self.entry.run, EntryRun::Url(url) if library::is_sse(url));
        let caption =
            if address { "Connects to" } else { concat!("Runs on ", trunkr_core::here!()) };
        let keys = self.entry.inputs.iter().any(|i| i.secret);
        let was = match &self.job {
            Job::Update(server) => Some(server.shown()),
            _ => None,
        };
        let notes: Vec<&str> = match (&was, address) {
            (Some(_), true) => vec![KEPT],
            (Some(_), false) => vec![KEPT, STARTED_ONCE],
            (None, true) if older => vec!["Your agent asks you to sign in when it first uses it."],
            (None, true) => vec!["If it wants you to sign in, the Library says so."],
            (None, false) => keys
                .then_some("Keys are stored encrypted, on this device only.")
                .into_iter()
                .chain([STARTED_ONCE])
                .collect(),
        };
        let fields = self.fields.iter().map(|(input, field)| {
            div().child(field_label(input_label(input), &t)).child(field.clone())
        });
        let caption = if was.is_some() { "New" } else { caption };
        let was = was.map(|was| {
            div().debug_selector(|| "mcp-now".into()).child(shown_command("Now", was, &t))
        });
        // An unreviewed one's line below says whose it is.
        let reviewed = self.entry.category != mcp_registry::CATEGORY;
        let from = self.entry.homepage.clone().filter(|_| reviewed).map(|page| {
            let link = page_link("mcp-from".into(), shown_page(&page), Some(page), &t);
            div().flex().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_dim)).child(link)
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
            .children(from)
            .children(was)
            .child(shown_command(caption, self.shown(cx), &t))
            .children((self.entry.category == mcp_registry::CATEGORY).then(|| {
                div()
                    .debug_selector(|| "mcp-unreviewed".into())
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.warning))
                    .child(mcp_registry::whose(&self.entry))
            }))
            .children(self.lacking.map(|needs| lacks(needs, &t)))
            .children(fields)
            .children(self.scope.clone())
            .children(file_lines(self.scope.as_ref(), !older, &t, cx))
            .child(
                div()
                    .debug_selector(|| "mcp-notes".into())
                    .children(notes.into_iter().map(|n| small(n.into(), hsla(t.text_faint)))),
            )
            .children(error_line(self.error.clone(), &t))
    }
}

/// A new program is started once by itself, so that its row says at once whether it works.
const STARTED_ONCE: &str = "It is started once now to check it.";
const KEPT: &str = "Its keys and who gets it stay as they are.";

/// What the user said yes to is here: added, tried once, and written into the files of the agents
/// that read it from one, as the dialog said ([`file_lines`]).
fn add_new(server: Server, cx: &mut App) {
    let files = match server.has_launcher() {
        true => agent_files::unasked(cx, &server.scope),
        false => Vec::new(),
    };
    app::add(cx, server.clone());
    app::check(cx, &server);
    for (file, _) in files {
        agent_files::allow(cx, file.agent);
    }
}

/// A line for each agent that gets it through a file of its own, which nobody has said yes to yet:
/// this dialog's yes is that one too. `written`: it can stand in such a file.
fn file_lines(
    scope: Option<&Entity<ScopePick>>,
    written: bool,
    t: &ChromeTheme,
    cx: &App,
) -> Vec<Div> {
    let Some(pick) = scope.filter(|_| written) else { return Vec::new() };
    let files = agent_files::unasked(cx, &pick.read(cx).scope).into_iter();
    let line = |(file, shown): (&'static AgentFile, String)| {
        div()
            .debug_selector(|| format!("mcp-file-{}", file.agent))
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .child(format!("{}: Trunkr adds an entry to {shown}", file.name))
            .child(info_tip(SharedString::from(format!("mcp-file-tip-{}", file.agent)), FILE_TIP))
    };
    files.map(line).collect()
}

/// The dialog's lines follow who gets it.
fn follow_scope<T: 'static>(pick: Option<&Entity<ScopePick>>, cx: &mut Context<T>) {
    if let Some(pick) = pick {
        cx.observe(pick, |_, _, cx| cx.notify()).detach();
    }
}

/// What the user chose there. Where nobody would get it, the choice itself has said so.
fn chosen_scope(pick: Option<&Entity<ScopePick>>, cx: &mut App) -> Result<Scope, Refused> {
    let Some(pick) = pick else { return Ok(Scope::default()) };
    let chosen = pick.update(cx, |pick, cx| pick.chosen(cx));
    chosen.ok_or(Refused { at: Field::Nowhere, why: String::new() })
}

/// That a server runs with `needs`, which this computer has none of, and where to get it.
fn lacks(needs: &'static str, t: &ChromeTheme) -> Div {
    // Docker's own is free for some only.
    let free = if needs == "Docker" { "" } else { "free " };
    let here = trunkr_core::here!();
    let line = format!("This server runs with {needs}, a {free}program that is not on {here}.");
    div()
        .debug_selector(|| "mcp-lacks".into())
        .text_size(px(tokens::UI_FONT_SM))
        .child(div().text_color(hsla(t.warning)).child(line))
        .child(div().flex().text_color(hsla(t.text_dim)).children(get_link("mcp-get", needs, t)))
}

/// A field's caption in the install dialog: a variable says its name, so what the server is
/// given is never hidden behind a label (a default filled in included).
pub(super) fn input_label(input: &library::Input) -> String {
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

/// The dialog that installs `entry`, for whom `scope` says until the user changes it: nothing is
/// stored before its "Install".
pub(super) fn ask_install(
    entry: Entry,
    scope: Scope,
    places: Vec<Place>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<InstallForm> {
    install_dialog(entry, Job::Install, scope, places, window, cx)
}

/// "Update GitHub?": what `server` is now and what its list's `entry` makes of it, one under the
/// other. Nothing changes before its "Update".
pub(super) fn ask_update(
    entry: Entry,
    server: Server,
    window: &mut Window,
    cx: &mut App,
) -> Entity<InstallForm> {
    install_dialog(entry, Job::Update(server), Scope::default(), Vec::new(), window, cx)
}

/// The install dialog, for whatever `job` is.
pub(super) fn install_dialog(
    entry: Entry,
    job: Job,
    scope: Scope,
    places: Vec<Place>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<InstallForm> {
    let (title, done) = match &job {
        Job::Install => (format!("Install {}", entry.name), "Install"),
        Job::Edit(server) => (format!("Edit {}", server.name), "Save"),
        Job::Update(server) => (format!("Update {}?", server.name), "Update"),
    };
    let new = matches!(job, Job::Install);
    // A host's name is never cut, so a long one gets the room.
    let long = address_parts(&entry.line()).is_some_and(|(_, host, _)| host.len() > HOST);
    let form = cx.new(|cx| InstallForm::new(entry, job, scope, places, cx));
    let check = form.clone();
    let (done, kind) = match new && form.read(cx).lacking.is_some() {
        true => ("Install anyway", ChoiceKind::Normal),
        false => (done, ChoiceKind::Primary),
    };
    let mut install = Choice::new(done, kind, true);
    install.validate = Some(Rc::new(move |window: &mut Window, cx: &mut App| {
        check.update(cx, |form, cx| form.install(window, cx))
    }));
    let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
    let mut opts = DialogOptions::new(title, vec![cancel, install]);
    opts.content = Some(form.clone().into());
    opts.close_button = true;
    opts.focus_view = form.read(cx).fields.first().map(|(_, f)| f.focus_handle(cx));
    // One that asks for nothing is read before it is installed: a second Enter closes it.
    opts.focus = if new && opts.focus_view.is_none() { 0 } else { 1 };
    opts.width = if long { 580.0 } else { 480.0 };
    open_dialog(window, cx, opts, |_, _, _| {});
    form
}

/// "Add custom…": a name, a command line or an address, and the variables or headers it needs.
pub(super) struct CustomForm {
    /// The installed server this dialog edits (#631); `None`: it adds one.
    editing: Option<Server>,
    pub(super) name: Entity<TextField>,
    pub(super) target: Entity<TextField>,
    /// It holds an address, not a command.
    online: bool,
    pub(super) env: Entity<TextArea>,
    /// Who gets it, as in the install dialog.
    scope: Option<Entity<ScopePick>>,
    pub(super) error: Option<SharedString>,
}

impl CustomForm {
    /// `editing`: the installed server to change, its name and what it runs filled in. Its
    /// variables are never shown: the field names them and keeps them while it stays empty.
    fn new(
        editing: Option<Server>,
        scope: Scope,
        places: Vec<Place>,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = |placeholder: &'static str, initial: String, cx: &mut Context<Self>| {
            let opts = TextFieldOptions {
                placeholder: placeholder.into(),
                initial: initial.into(),
                ..Default::default()
            };
            cx.new(|cx| TextField::new(opts, cx))
        };
        let name = editing.as_ref().map(|s| s.name.clone()).unwrap_or_default();
        let target = editing.as_ref().map(library::edit_target).unwrap_or_default();
        let target = field("npx -y my-mcp-server   or   https://\u{2026}", target, cx);
        cx.observe(&target, |form, _, cx| form.follow_target(cx)).detach();
        let scope = editing.is_none().then(|| ScopePick::new(scope, None, places, cx));
        follow_scope(scope.as_ref(), cx);
        let mut form = CustomForm {
            name: field("My server", name, cx),
            target,
            online: false,
            env: cx.new(|cx| TextArea::new(3, "", cx).look(AreaLook::Settings)),
            scope,
            editing,
            error: None,
        };
        form.online = library::is_address(&form.target.read(cx).text(cx));
        form.hint(cx);
        form
    }

    /// A command has variables, an address headers: the third field is for the one that is entered.
    fn follow_target(&mut self, cx: &mut Context<Self>) {
        let online = library::is_address(&self.target.read(cx).text(cx));
        if std::mem::replace(&mut self.online, online) != online {
            self.hint(cx);
        }
        // What was wrong with it goes, and with it the button that puts it right.
        cx.notify();
    }

    /// Under the field: puts in front what an address that was held back lacks.
    fn scheme_button(&self, cx: &mut Context<Self>) -> Option<Div> {
        self.target.read(cx).refused()?;
        let typed = self.target.read(cx).text(cx).trim().to_owned();
        let address = library::meant_address(&typed)?;
        let label = format!("Add {}", &address[..address.len() - typed.len()]);
        let add = cx.listener(move |form, _: &Pressed, window, cx| {
            form.target.update(cx, |field, cx| field.set_text(&address, cx));
            window.focus(&form.target.focus_handle(cx), cx);
        });
        let button = Button::new("mcp-scheme", label).size(Size::Compact).on_press(add);
        Some(div().flex().mt(px(tokens::SPACE_XS)).child(tagged("mcp-scheme", button)))
    }

    fn hint(&self, cx: &mut Context<Self>) {
        // What is stored is of the kind the server was.
        let same = self.editing.as_ref().filter(|server| server.is_online() == self.online);
        let stored = same.map(library::stored_variables).unwrap_or_default();
        let hint = match (stored.is_empty(), self.online) {
            (true, false) => "API_KEY=\u{2026}".to_owned(),
            (true, true) => "Authorization=Bearer \u{2026}".to_owned(),
            (false, _) => format!("Stored: {}. Leave empty to keep them.", stored.join(", ")),
        };
        self.env.update(cx, |area, cx| area.set_placeholder(hint.into(), cx));
    }

    #[cfg(test)]
    pub(super) fn fill(form: &Entity<Self>, name: &str, target: &str, cx: &mut App) {
        let (name_field, target_field) = (form.read(cx).name.clone(), form.read(cx).target.clone());
        name_field.update(cx, |f, cx| f.set_text(name, cx));
        target_field.update(cx, |f, cx| f.set_text(target, cx));
    }

    /// Adds the server, or says at the field what is wrong with it.
    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.error = None;
        let Err(Refused { at, why }) = self.try_add(cx) else { return true };
        match at {
            Field::Name => self.name.update(cx, |field, cx| field.refuse(why, window, cx)),
            Field::Target => self.target.update(cx, |field, cx| field.refuse(why, window, cx)),
            Field::Lines => self.env.update(cx, |area, cx| area.refuse(why, window, cx)),
            Field::Input(_) | Field::Nowhere => {
                self.error = Some(why.into()).filter(|why: &SharedString| !why.is_empty());
            }
        }
        cx.notify();
        false
    }

    fn try_add(&mut self, cx: &mut Context<Self>) -> Result<(), Refused> {
        let name = self.name.read(cx).text(cx).to_string();
        let target = self.target.read(cx).text(cx).to_string();
        let env = self.env.read(cx).text(cx).to_string();
        if let Some(server) = &self.editing {
            let seal = |key: &str| app::seal(cx, key);
            let next = library::custom_edited(server, &name, &target, &env, seal)?;
            app::replace(cx, next.clone());
            app::check(cx, &next);
            return Ok(());
        }
        let (name, planned) = library::custom(&name, &target, &env)?;
        let scope = chosen_scope(self.scope.as_ref(), cx)?;
        let id = library::unique_id(&library::slug(&name), &app::servers(cx));
        let mut server = planned.server(id, name, None, |key| app::seal(cx, key))?;
        server.scope = scope;
        add_new(server, cx);
        Ok(())
    }
}

impl Render for CustomForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let older = self.online && library::is_sse(self.target.read(cx).text(cx).trim());
        let (more, kept, now) = match self.online {
            true => (
                "Headers \u{b7} optional, one Name=value per line",
                "Headers are stored encrypted, on this device only.",
                "The address is asked for its tools once now.",
            ),
            false => (
                "Variables \u{b7} optional, one NAME=value per line",
                "Variables are stored encrypted, on this device only.",
                "A program is started once now to check it.",
            ),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .mb(px(12.0))
            .child(div().child(field_label("Name", &t)).child(self.name.clone()))
            .child(
                div()
                    .child(field_label("Command or address", &t))
                    .child(self.target.clone())
                    .children(self.scheme_button(cx)),
            )
            .child(div().child(field_label(more, &t)).child(self.env.clone()))
            .children(self.scope.clone())
            .children(file_lines(self.scope.as_ref(), !older, &t, cx))
            .child(
                div()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(tokens::SPACE_XS))
                            .child(kept)
                            .children((!self.online).then(|| info_tip("mcp-apart", APART_TIP))),
                    )
                    .child(div().child(now)),
            )
            .children(error_line(self.error.clone(), &t))
    }
}

/// The dialog for a server that is in no list; `added` runs once it is installed.
pub(super) fn ask_custom(
    scope: Scope,
    places: Vec<Place>,
    added: impl FnOnce(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Entity<CustomForm> {
    custom_dialog(None, scope, places, added, window, cx)
}

/// The custom dialog, or with `editing` the same dialog as an installed server's edit.
pub(super) fn custom_dialog(
    editing: Option<Server>,
    scope: Scope,
    places: Vec<Place>,
    done: impl FnOnce(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Entity<CustomForm> {
    let (title, yes) = match &editing {
        Some(server) => (format!("Edit {}", server.name), "Save"),
        None => ("Add a custom MCP server".to_owned(), "Add MCP server"),
    };
    let form = cx.new(|cx| CustomForm::new(editing, scope, places, cx));
    let check = form.clone();
    let mut add = Choice::new(yes, ChoiceKind::Primary, true);
    add.validate = Some(Rc::new(move |window: &mut Window, cx: &mut App| {
        check.update(cx, |form, cx| form.add(window, cx))
    }));
    let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
    let mut opts = DialogOptions::new(title, vec![cancel, add]);
    opts.content = Some(form.clone().into());
    opts.close_button = true;
    opts.focus = 1;
    opts.focus_view = Some(form.read(cx).name.focus_handle(cx));
    opts.width = 480.0;
    open_dialog(window, cx, opts, |yes, _, cx| {
        if yes {
            done(cx);
        }
    });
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
            install_dialog(entry, Job::Edit(server), Scope::default(), Vec::new(), window, cx);
        }
        None => {
            custom_dialog(Some(server), Scope::default(), Vec::new(), |_| {}, window, cx);
        }
    }
}

/// The import dialog (#631): the servers other apps have on this computer, the ones the same apps
/// have together, each with what it runs. Only what is ticked is installed.
pub(super) struct ImportForm {
    pub(super) groups: Vec<Group>,
    /// Per group, per server in it: whether it is ticked.
    pub(super) ticked: Vec<Vec<bool>>,
    /// The ones an import cannot take, each with its app and why.
    pub(super) left_out: Vec<String>,
    /// Who gets them, as in the install dialog; `None`: there is nothing to import.
    scope: Option<Entity<ScopePick>>,
    pub(super) error: Option<SharedString>,
}

impl ImportForm {
    /// Everything is ticked but a server that is switched off where it is from, or installed here,
    /// by its name or by what it runs.
    fn new(
        apps: Vec<(OtherApp, Import)>,
        scope: Scope,
        places: Vec<Place>,
        cx: &mut Context<Self>,
    ) -> Self {
        let installed = app::servers(cx);
        let new = |found: &Found| {
            let here = |s: &Server| s.id == library::slug(&found.name) || found.is(s);
            !found.off && !installed.iter().any(here)
        };
        let groups = merged(&apps);
        let ticked = groups.iter().map(|g| g.found.iter().map(new).collect()).collect();
        let left_out = apps.iter().flat_map(|(app, import)| {
            let line = |left: &LeftOut| format!("{} ({}) {}", left.name, app.name(), left.why);
            import.left_out.iter().map(line)
        });
        let left_out = left_out.collect();
        let scope = (!groups.is_empty()).then(|| ScopePick::new(scope, None, places, cx));
        ImportForm { left_out, groups, ticked, scope, error: None }
    }

    /// Installs what is ticked; the reason when nothing is, or when one cannot be stored. Empty: the
    /// choice of who gets them says it itself.
    fn import(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let chosen = self.groups.iter().zip(&self.ticked).map(|(group, ticked)| {
            let found = group.found.iter().zip(ticked).filter(|(_, ticked)| **ticked);
            let found = found.map(|(found, _)| found.clone()).collect();
            Group { apps: group.apps.clone(), found }
        });
        let chosen: Vec<Group> = chosen.filter(|group| !group.found.is_empty()).collect();
        if chosen.is_empty() {
            return Err("Tick at least one MCP server.".into());
        }
        let scope = chosen_scope(self.scope.as_ref(), cx).map_err(|refused| refused.why)?;
        app::import(cx, &chosen, &scope)?;
        Ok(())
    }

    /// The servers of group `at`, each a checkbox with its name and what it runs.
    fn rows(&self, at: usize, cx: &mut Context<Self>) -> Div {
        let rows = self.groups[at].found.iter().zip(&self.ticked[at]).enumerate();
        let rows = rows.map(|(row, (found, ticked))| {
            let toggle = cx.listener(move |form, on: &bool, _, cx| {
                form.ticked[at][row] = *on;
                form.error = None;
                cx.notify();
            });
            let tag = format!("mcp-import-{at}-{row}");
            let boxed = Checkbox::new(SharedString::from(tag.clone()), *ticked)
                .title(found.name.clone())
                .subline(found.planned.line())
                .dense()
                .on_toggle(toggle);
            div().debug_selector(move || tag.clone()).child(boxed)
        });
        div().flex().flex_col().gap(px(8.0)).children(rows)
    }
}

/// How many of the servers that are left out a tooltip names.
const LEFT_OUT: usize = 12;

/// Why each of `left_out` cannot be taken over, one to a line.
fn why_left_out(left_out: &[String]) -> String {
    let mut lines: Vec<String> = left_out.iter().take(LEFT_OUT).cloned().collect();
    if let Some(more) = left_out.len().checked_sub(LEFT_OUT).filter(|more| *more > 0) {
        lines.push(format!("and {more} more"));
    }
    lines.join("\n")
}

impl Render for ImportForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let small = |text: String| {
            div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint)).child(text)
        };
        let groups: Vec<Div> = (0..self.groups.len())
            .map(|at| {
                let label = field_label(self.groups[at].label(), &t).mb(px(0.0));
                let group = div().flex().flex_col().gap(px(8.0));
                group.child(label).child(self.rows(at, cx))
            })
            .collect();
        let left_out = (!self.left_out.is_empty()).then(|| {
            let text = match self.left_out.len() {
                1 => "1 cannot be taken over".to_owned(),
                n => format!("{n} cannot be taken over"),
            };
            let line = div().debug_selector(|| "mcp-import-left".into()).flex().items_center();
            line.gap(px(tokens::SPACE_XS))
                .child(small(text))
                .child(info_tip("mcp-import-left-tip", why_left_out(&self.left_out)))
        });
        let nothing = self.groups.is_empty();
        let about = match nothing {
            true => {
                "Nothing found in Claude Code, Claude Desktop, Cursor, Codex, Gemini CLI or OpenCode."
            }
            false => "Keys are stored encrypted here. What an agent has already stays off for it.",
        };
        div()
            .debug_selector(|| "mcp-import".into())
            .flex()
            .flex_col()
            .gap(px(14.0))
            .mb(px(12.0))
            .children(groups)
            .children(nothing.then(|| dim(about, &t).debug_selector(|| "mcp-import-none".into())))
            .children(left_out)
            .children(self.scope.clone())
            .children((!nothing).then(|| small(about.into())))
            .children(error_line(self.error.clone(), &t))
    }
}

/// "Import MCP servers\u{2026}": what the other apps on this computer have, for whom `scope` says
/// until the user changes it; `added` runs once they are installed.
pub(super) fn ask_import(
    scope: Scope,
    places: Vec<Place>,
    added: impl FnOnce(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ImportForm> {
    ask_import_of(app::found_elsewhere(), scope, places, added, window, cx)
}

/// The import dialog for what `apps` have; with nothing to take over it says so.
pub(super) fn ask_import_of(
    apps: Vec<(OtherApp, Import)>,
    scope: Scope,
    places: Vec<Place>,
    added: impl FnOnce(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ImportForm> {
    let form = cx.new(|cx| ImportForm::new(apps, scope, places, cx));
    let check = form.clone();
    let mut import = Choice::new("Import", ChoiceKind::Primary, true);
    import.validate = Some(Rc::new(move |_: &mut Window, cx: &mut App| {
        let Err(why) = check.update(cx, |form, cx| form.import(cx)) else { return true };
        check.update(cx, |form, cx| {
            form.error = Some(why.into()).filter(|why: &SharedString| !why.is_empty());
            cx.notify();
        });
        false
    }));
    let choices = match form.read(cx).groups.is_empty() {
        true => vec![Choice::new("Close", ChoiceKind::Normal, false)],
        false => vec![Choice::new("Cancel", ChoiceKind::Normal, false), import],
    };
    let focus = choices.len() - 1;
    let mut opts = DialogOptions::new("Import MCP servers", choices);
    opts.content = Some(form.clone().into());
    opts.close_button = true;
    opts.focus = focus;
    opts.width = 500.0;
    open_dialog(window, cx, opts, |yes, _, cx| {
        if yes {
            added(cx);
        }
    });
    form
}
