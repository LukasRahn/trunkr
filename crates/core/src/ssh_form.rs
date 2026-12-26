//! Settings → SSH: what the profile and group lists show and what their Add / Edit dialogs decide.
//! The field rule and the list edits themselves are [`crate::ssh`]'s.
//!
//! A save is synchronous, so [`save_profile`] and [`save_group`] run as the dialog's check: a
//! refusal keeps it open, with everything typed still in it.

use serde_json::{Value, json};

use crate::js::js_space;
use crate::projects::entry_server;
use crate::sftp::visible_name;
use crate::ssh::{self, ProfilePatch};
use crate::ssh_options;
use crate::ssh_tmux;
use crate::workspaces::validate_unique_name;

/// The profile dialog's fields as typed. No `Debug`: it holds a typed password.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ProfileDraft {
    pub name: String,
    pub host: String,
    pub user: String,
    /// Raw text until [`parse_port`] reads it.
    pub port: String,
    pub password: String,
    /// Edit only: drop the stored password (a typed one wins over this).
    pub remove_password: bool,
    pub identity_file: Option<String>,
    pub init_command: String,
    pub keep_alive: bool,
    /// The "SSH options" field: one `-o Key=Value` / `-J jump` per line.
    pub extra_options: String,
}

fn text<'a>(p: &'a Value, key: &str) -> &'a str {
    p.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The draft an Edit starts from. The password field starts empty: empty means "keep", and the
/// stored secret is never shown.
pub fn draft_from_profile(p: &Value) -> ProfileDraft {
    ProfileDraft {
        name: text(p, "name").into(),
        host: text(p, "host").into(),
        user: text(p, "user").into(),
        // The spawn's own readers: what the form cannot show, a save would drop.
        port: ssh::port_arg(p).unwrap_or_default(),
        password: String::new(),
        remove_password: false,
        identity_file: p.get("identityFile").and_then(Value::as_str).map(str::to_owned),
        init_command: text(p, "initCommand").into(),
        keep_alive: ssh_tmux::keep_alive(p),
        extra_options: ssh_options::text(p.get("extraOptions")),
    }
}

const PORT_RANGE: &str = "Port must be 1\u{2013}65535";

/// The optional port: empty is no port, bare digits in 1–65535 the number, anything else an error
/// (digits only first: `22o22` is no port 22).
pub fn parse_port(raw: &str) -> Result<Option<u16>, &'static str> {
    let s = raw.trim_matches(js_space);
    if s.is_empty() {
        return Ok(None);
    }
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PORT_RANGE);
    }
    match s.trim_start_matches('0').len() {
        0 => Err(PORT_RANGE),
        1..=5 => {
            s.parse::<u32>().ok().filter(|&p| p <= 65535).map(|p| Some(p as u16)).ok_or(PORT_RANGE)
        }
        _ => Err(PORT_RANGE),
    }
}

/// The field a refusal puts the caret back in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftField {
    Host,
    Port,
    Options,
    Name,
}

/// What stops the draft before anything is saved: a host, a well-formed port and allowed options,
/// in that order. `None` when the dialog may save.
pub fn draft_problem(d: &ProfileDraft) -> Option<(DraftField, String)> {
    if d.host.trim_matches(js_space).is_empty() {
        return Some((DraftField::Host, "Enter a host".into()));
    }
    if let Err(e) = parse_port(&d.port) {
        return Some((DraftField::Port, e.into()));
    }
    ssh_options::parse_text(&d.extra_options).err().map(|e| (DraftField::Options, e))
}

/// How many "More options" values are set, for the count beside the closed fold.
pub fn advanced_count(d: &ProfileDraft) -> usize {
    let set = [
        d.identity_file.as_deref().is_some_and(|k| !k.is_empty()),
        !d.init_command.trim_matches(js_space).is_empty(),
        d.keep_alive,
        !d.extra_options.trim_matches(js_space).is_empty(),
    ];
    set.into_iter().filter(|&s| s).count()
}

/// What happens to the stored password on save.
#[derive(Clone, PartialEq, Eq)]
pub enum PasswordChange {
    Keep,
    Remove,
    /// The typed password, already encrypted.
    Set(String),
}

/// The fields add and edit share, out of a draft [`draft_problem`] passed: trimmed, an unnamed
/// profile named after its host.
struct Fields {
    name: String,
    host: String,
    user: String,
    port: Option<u16>,
    identity_file: Option<String>,
    keep_alive: bool,
    init_command: String,
    extra_options: Vec<String>,
}

fn fields(d: &ProfileDraft) -> Fields {
    let host = d.host.trim_matches(js_space).to_owned();
    let name = d.name.trim_matches(js_space);
    Fields {
        name: if name.is_empty() { host.clone() } else { name.to_owned() },
        user: d.user.trim_matches(js_space).to_owned(),
        port: parse_port(&d.port).ok().flatten(),
        identity_file: d.identity_file.clone().filter(|k| !k.is_empty()),
        keep_alive: d.keep_alive,
        init_command: d.init_command.trim_matches(js_space).to_owned(),
        extra_options: ssh_options::parse_text(&d.extra_options).unwrap_or_default(),
        host,
    }
}

/// A new profile (`{id, ...fields, passwordEnc}`), unset fields left out.
fn new_profile(id: &str, f: &Fields, password_enc: Option<&str>) -> Value {
    let mut p = serde_json::Map::new();
    p.insert("id".into(), id.into());
    p.insert("name".into(), f.name.as_str().into());
    p.insert("host".into(), f.host.as_str().into());
    if !f.user.is_empty() {
        p.insert("user".into(), f.user.as_str().into());
    }
    if let Some(port) = f.port {
        p.insert("port".into(), port.into());
    }
    if let Some(key) = &f.identity_file {
        p.insert("identityFile".into(), key.as_str().into());
    }
    if f.keep_alive {
        p.insert("keepAlive".into(), true.into());
    }
    if !f.init_command.is_empty() {
        p.insert("initCommand".into(), f.init_command.as_str().into());
    }
    if !f.extra_options.is_empty() {
        p.insert("extraOptions".into(), f.extra_options.clone().into());
    }
    if let Some(enc) = password_enc {
        p.insert("passwordEnc".into(), enc.into());
    }
    Value::Object(p)
}

/// The profiles after saving the dialog: profile `editing` replaced, or a new one under `new_id`
/// appended. A password saved over `editing` takes `new_id` as its [`ssh::SECRET_ID`]. `Err`: the
/// reason the dialog shows, and which field it is about. A name is unique among the other profiles
/// (a case-only rename of itself passes); the host, user, key path and options pass the field rule
/// every ssh spawn applies.
pub fn save_profile(
    profiles: &[Value],
    editing: Option<&str>,
    d: &ProfileDraft,
    password: &PasswordChange,
    new_id: &str,
) -> Result<Vec<Value>, (DraftField, String)> {
    if let Some(problem) = draft_problem(d) {
        return Err(problem);
    }
    let f = fields(d);
    let current =
        editing.map(|id| profiles.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(id)));
    if let Some(None) = current {
        return Err((DraftField::Name, "That profile no longer exists".into()));
    }
    let current = current.flatten();
    let others: Vec<&str> = profiles
        .iter()
        .filter(|p| editing.is_none_or(|id| p.get("id").and_then(Value::as_str) != Some(id)))
        .map(|p| text(p, "name"))
        .collect();
    if let Some(problem) = validate_unique_name(&f.name, &others, "profile") {
        return Err((DraftField::Name, problem));
    }
    if current.is_none() {
        let enc = match password {
            PasswordChange::Set(enc) => Some(enc.as_str()),
            _ => None,
        };
        let profile = new_profile(new_id, &f, enc);
        if let Some(problem) = ssh::field_error(&profile) {
            return Err((DraftField::Host, problem));
        }
        let mut out = profiles.to_vec();
        out.push(profile);
        return Ok(out);
    }
    let patch = ProfilePatch {
        name: &f.name,
        host: &f.host,
        user: Some(f.user.as_str()),
        port: f.port,
        identity_file: f.identity_file.as_deref(),
        keep_alive: f.keep_alive,
        init_command: Some(f.init_command.as_str()),
        password_enc: match password {
            PasswordChange::Keep => None,
            PasswordChange::Remove => Some(None),
            PasswordChange::Set(enc) => Some(Some(enc.as_str())),
        },
        secret_id: new_id,
        extra_options: &f.extra_options,
    };
    // The field rule on what will be saved, before it is: `update_profile` refuses quietly.
    let check = new_profile("", &f, None);
    if let Some(problem) = ssh::field_error(&check) {
        return Err((DraftField::Host, problem));
    }
    let id = editing.unwrap_or_default();
    Ok(ssh::update_profile(profiles, id, &patch))
}

/// The profile the dialog would save, without saving it (#706): what its Test logs in with,
/// checked as [`save_profile`] checks it. `editing`'s stored password stays unless `password`
/// changes it.
pub fn draft_profile(
    profiles: &[Value],
    editing: Option<&str>,
    d: &ProfileDraft,
    password: &PasswordChange,
) -> Result<Value, (DraftField, String)> {
    let id = editing.unwrap_or("draft");
    let saved = save_profile(profiles, editing, d, password, id)?;
    // From the end: a new one is appended there.
    let found = saved.into_iter().rev().find(|p| p.get("id").and_then(Value::as_str) == Some(id));
    found.ok_or((DraftField::Name, "That profile no longer exists".into()))
}

/// What a password field typed and a "Remove stored password" box mean on save: a typed password
/// replaces (it wins over the box), an empty field keeps, or removes with the box on.
pub fn password_change(
    typed_enc: Option<String>,
    had_password: bool,
    remove: bool,
) -> PasswordChange {
    match typed_enc {
        Some(enc) => PasswordChange::Set(enc),
        None if had_password && remove => PasswordChange::Remove,
        None => PasswordChange::Keep,
    }
}

/// The config without profile `id`: it goes out of every group in the same write, so no group is
/// left naming it, and so does this device's key file for it (#569). A config without `sshGroups`
/// gets none.
pub fn remove_profile(
    config: &serde_json::Map<String, Value>,
    id: &str,
) -> serde_json::Map<String, Value> {
    let mut next = config.clone();
    ssh::set_device_key(&mut next, id, None);
    let list = |key: &str| config.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
    let kept: Vec<Value> = list("sshProfiles")
        .into_iter()
        .filter(|p| p.get("id").and_then(Value::as_str) != Some(id))
        .collect();
    next.insert("sshProfiles".into(), kept.into());
    if config.contains_key("sshGroups") {
        next.insert("sshGroups".into(), ssh::prune_group_members(&list("sshGroups"), id).into());
    }
    next
}

/// The names of the entries of `workspaces` whose folder is on the server of profile `id`.
pub fn projects_on(workspaces: &[Value], id: &str) -> Vec<String> {
    let there = |w: &&Value| entry_server(w).is_some_and(|at| at.profile == id);
    workspaces.iter().filter(there).map(|w| visible_name(text(w, "name"))).collect()
}

/// How many projects the removal question names; the others it counts.
const NAMED: usize = 3;

/// The removal question for profile `name`, which `in_groups` groups name: they open with one pane
/// fewer afterwards. `projects` are on its server and need another one then.
pub fn remove_profile_text(name: &str, in_groups: usize, projects: &[String]) -> (String, String) {
    let mut body =
        "Panes saved with this profile will show a clear error until you pick another target."
            .to_owned();
    if in_groups > 0 {
        let groups = if in_groups == 1 {
            "1 SSH group".to_owned()
        } else {
            format!("{in_groups} SSH groups")
        };
        body.push_str(&format!(
            " It is also a member of {groups}, which will open with one pane fewer."
        ));
    }
    if !projects.is_empty() {
        let mut names = projects.iter().take(NAMED).cloned().collect::<Vec<_>>().join(", ");
        if projects.len() > NAMED {
            names.push_str(&format!(" and {} more", projects.len() - NAMED));
        }
        body.push_str(&format!(" On its server: {names}. Pick another server for them then."));
    }
    (format!("Remove SSH profile \u{201c}{name}\u{201d}?"), body)
}

/// A profile row's second line: `user@host:port`, and whether a password is stored.
pub fn profile_meta(p: &Value) -> String {
    let stored = if p.get("passwordEnc").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) {
        " \u{b7} password stored"
    } else {
        ""
    };
    format!("{}{stored}", ssh::profile_destination(p))
}

/// A group row's second line: how many panes, whose, and how many members this device lacks.
pub fn group_meta(group: &Value, profiles: &[Value]) -> String {
    let (members, missing) = ssh::resolve_group(group, profiles);
    let panes = if members.len() == 1 { "pane" } else { "panes" };
    let mut parts = vec![format!("{} {panes}", members.len())];
    let names: Vec<&str> = members.iter().map(|m| text(m, "name")).collect();
    if !names.is_empty() {
        parts.push(names.join(", "));
    }
    if missing > 0 {
        parts.push(format!("{missing} missing"));
    }
    parts.join(" \u{b7} ")
}

/// A click on a profile in the group dialog: append it as the next pane, or take it out.
pub fn toggle_member(picked: &[String], id: &str) -> Vec<String> {
    if picked.iter().any(|m| m == id) {
        picked.iter().filter(|m| *m != id).cloned().collect()
    } else {
        picked.iter().cloned().chain([id.to_owned()]).collect()
    }
}

/// The picks that still name a profile, in pick order.
pub fn picked_profiles<'a>(picked: &[String], profiles: &'a [Value]) -> Vec<&'a Value> {
    let by_id =
        |id: &String| profiles.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(id));
    picked.iter().filter_map(by_id).collect()
}

/// The line under the picks: what the group will open, in order.
pub fn pane_order_line(picked: &[&Value]) -> String {
    if picked.is_empty() {
        return "Pick at least one profile. The click order is the pane order.".into();
    }
    let panes: Vec<String> =
        picked.iter().enumerate().map(|(i, p)| format!("{} {}", i + 1, text(p, "name"))).collect();
    format!("Panes: {}", panes.join(" \u{b7} "))
}

/// The Edit dialog's note for members this device has no profile for: saving drops them.
pub fn missing_members_note(missing: usize) -> Option<String> {
    match missing {
        0 => None,
        1 => Some(
            "1 member profile is not on this device. Saving now drops it from the group.".into(),
        ),
        n => Some(format!(
            "{n} member profiles are not on this device. Saving now drops them from the group."
        )),
    }
}

/// The groups after saving the group dialog. The picks are checked against the profiles as they are
/// now: one that went since the dialog opened is refused, not dropped quietly. Then the name,
/// unique among the other groups.
pub fn save_group(
    groups: &[Value],
    profiles: &[Value],
    editing: Option<&str>,
    name: &str,
    picked: &[String],
    new_id: &str,
) -> Result<Vec<Value>, String> {
    let alive: Vec<String> =
        picked_profiles(picked, profiles).iter().map(|p| text(p, "id").to_owned()).collect();
    match picked.len() - alive.len() {
        0 if alive.is_empty() => return Err("Pick at least one profile".into()),
        0 => {}
        1 => {
            return Err(
                "A picked profile was just removed. Check the selection and save again.".into()
            );
        }
        n => {
            return Err(format!(
                "{n} picked profiles were just removed. Check the selection and save again."
            ));
        }
    }
    let id_of = |g: &Value| g.get("id").and_then(Value::as_str).map(str::to_owned);
    if let Some(id) = editing
        && !groups.iter().any(|g| id_of(g).as_deref() == Some(id))
    {
        return Err("That group no longer exists".into());
    }
    let others: Vec<&str> = groups
        .iter()
        .filter(|g| editing.is_none_or(|id| id_of(g).as_deref() != Some(id)))
        .map(|g| text(g, "name"))
        .collect();
    let name = name.trim_matches(js_space);
    if let Some(problem) = validate_unique_name(name, &others, "group") {
        return Err(problem);
    }
    Ok(match editing {
        Some(id) => ssh::update_group(groups, id, name, &alive),
        None => {
            let mut out = groups.to_vec();
            out.push(
                json!({"id": new_id, "name": name.trim_matches(js_space), "memberIds": alive}),
            );
            out
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(h: &str) -> ProfileDraft {
        ProfileDraft { host: h.into(), ..ProfileDraft::default() }
    }

    /// #706: the dialog's Test logs in with what Save would save, and saves nothing.
    #[test]
    fn draft_profile_checks_as_save_does() {
        let stored = json!({"id": "p1", "name": "core", "host": "core-sw", "passwordEnc": "v10o"});
        let profiles = vec![stored.clone()];
        let keep = PasswordChange::Keep;
        let empty = draft_profile(&profiles, None, &ProfileDraft::default(), &keep);
        assert_eq!(empty, Err((DraftField::Host, "Enter a host".into())));
        let d = ProfileDraft { name: "core".into(), user: "admin".into(), ..host("core-sw") };
        let edited = draft_profile(&profiles, Some("p1"), &d, &keep).unwrap();
        assert_eq!((edited["id"].as_str(), edited["user"].as_str()), (Some("p1"), Some("admin")));
        assert_eq!(edited["passwordEnc"], "v10o", "the stored password stays");
        let fresh = ProfileDraft { name: "new".into(), ..host("other") };
        let typed = PasswordChange::Set("e".into());
        let new = draft_profile(&profiles, None, &fresh, &typed).unwrap();
        assert_eq!(new["host"], "other");
        assert_eq!(new["passwordEnc"], "e", "the typed password");
        let twin = ProfileDraft { name: "core".into(), ..host("x") };
        let taken = draft_profile(&profiles, None, &twin, &keep).map_err(|e| e.0);
        assert_eq!(taken, Err(DraftField::Name), "a name Save refuses");
        assert_eq!(profiles, vec![stored], "nothing saved");
    }

    #[test]
    fn a_port_is_empty_or_1_to_65535_never_truncated() {
        assert_eq!(parse_port(""), Ok(None));
        assert_eq!(parse_port("   "), Ok(None));
        assert_eq!(parse_port("22"), Ok(Some(22)));
        assert_eq!(parse_port(" 2222 "), Ok(Some(2222)));
        assert_eq!(parse_port("65535"), Ok(Some(65535)));
        assert_eq!(parse_port("0022"), Ok(Some(22)));
        for bad in ["22o22", "0", "000", "65536", "-22", "2.5", "ssh", "99999999999"] {
            assert_eq!(parse_port(bad), Err("Port must be 1\u{2013}65535"), "{bad}");
        }
    }

    #[test]
    fn the_host_is_the_only_required_field_and_comes_first() {
        assert_eq!(draft_problem(&host("core-sw")), None);
        assert_eq!(
            draft_problem(&ProfileDraft::default()),
            Some((DraftField::Host, "Enter a host".into()))
        );
        assert_eq!(draft_problem(&host("   ")).map(|p| p.0), Some(DraftField::Host));
        let bad_port = ProfileDraft { port: "abc".into(), ..host("core-sw") };
        assert_eq!(draft_problem(&bad_port).map(|p| p.0), Some(DraftField::Port));
        let both = ProfileDraft { port: "abc".into(), ..ProfileDraft::default() };
        assert_eq!(draft_problem(&both).map(|p| p.0), Some(DraftField::Host));
    }

    #[test]
    fn a_refused_ssh_option_stops_the_save_after_host_and_port() {
        let d = ProfileDraft {
            extra_options: "-J bastion\n-o ProxyCommand=nc %h %p".into(),
            ..host("core-sw")
        };
        assert_eq!(
            draft_problem(&d),
            Some((DraftField::Options, "SSH option not allowed: ProxyCommand".into()))
        );
        let ok = ProfileDraft {
            extra_options: "-J bastion\n\n-o KexAlgorithms=+diffie-hellman-group14-sha1".into(),
            ..host("core-sw")
        };
        assert_eq!(draft_problem(&ok), None);
        let port_first =
            ProfileDraft { port: "x".into(), extra_options: "ProxyCommand=x".into(), ..host("h") };
        assert_eq!(draft_problem(&port_first).map(|p| p.0), Some(DraftField::Port));
    }

    #[test]
    fn the_fold_counts_each_advanced_value_once() {
        assert_eq!(advanced_count(&ProfileDraft::default()), 0);
        let key = ProfileDraft { identity_file: Some("/k".into()), ..ProfileDraft::default() };
        assert_eq!(advanced_count(&key), 1);
        let all = ProfileDraft {
            identity_file: Some("/k".into()),
            init_command: "cd /srv".into(),
            keep_alive: true,
            extra_options: "-J b".into(),
            ..ProfileDraft::default()
        };
        assert_eq!(advanced_count(&all), 4);
        let blank = ProfileDraft {
            init_command: "   ".into(),
            extra_options: " \n ".into(),
            ..ProfileDraft::default()
        };
        assert_eq!(advanced_count(&blank), 0);
    }

    #[test]
    fn an_edit_starts_from_every_field_but_never_the_password() {
        let p = json!({"id": "p1", "name": "web", "host": "example.com", "user": "ops", "port": 2222,
            "passwordEnc": "v10secret", "identityFile": "/home/me/.ssh/id_ed25519",
            "initCommand": "cd /srv", "keepAlive": true,
            "extraOptions": ["ProxyJump=bastion", "Compression=yes"], "forwards": ["-D 1080"]});
        let d = draft_from_profile(&p);
        let want = ProfileDraft {
            name: "web".into(),
            host: "example.com".into(),
            user: "ops".into(),
            port: "2222".into(),
            password: String::new(),
            remove_password: false,
            identity_file: Some("/home/me/.ssh/id_ed25519".into()),
            init_command: "cd /srv".into(),
            keep_alive: true,
            extra_options: "ProxyJump=bastion\nCompression=yes".into(),
        };
        assert!(d == want);
        // A hand-edited port 0 is no port.
        assert!(draft_from_profile(&json!({"host": "x", "port": 0})).port.is_empty());
        let bare = draft_from_profile(&json!({"id": "p2", "name": "x", "host": "x"}));
        assert!(
            bare == ProfileDraft { name: "x".into(), host: "x".into(), ..ProfileDraft::default() }
        );
    }

    #[test]
    fn a_port_and_keep_alive_the_spawn_reads_survive_an_edit() {
        // #422: a dropped port would connect to 22 and offer the stored password there.
        let list = vec![
            json!({"id": "a", "name": "web", "host": "h", "port": "2222", "keepAlive": 1,
                "passwordEnc": "v10x"}),
            json!({"id": "b", "name": "db", "host": "h", "port": 2222.0}),
        ];
        for p in &list {
            let d = draft_from_profile(p);
            assert_eq!(d.port, "2222");
            let id = text(p, "id");
            let renamed = ProfileDraft { name: format!("{id}2"), ..d };
            let out = save_profile(&list, Some(id), &renamed, &PasswordChange::Keep, "").unwrap();
            let saved = out.iter().find(|q| text(q, "id") == id).unwrap();
            assert_eq!(ssh::port_arg(saved).as_deref(), Some("2222"), "{id}");
            assert_eq!(ssh_tmux::keep_alive(saved), ssh_tmux::keep_alive(p), "{id}");
        }
        assert!(draft_from_profile(&list[0]).keep_alive);
        assert_eq!(profile_meta(&list[0]), "h:2222 \u{b7} password stored");
        // A port ssh cannot read is shown as it is, and the dialog refuses it.
        let bad = draft_from_profile(&json!({"host": "h", "port": "22x"}));
        assert_eq!(bad.port, "22x");
        assert_eq!(draft_problem(&bad).map(|p| p.0), Some(DraftField::Port));
    }

    #[test]
    fn a_new_profile_is_saved_in_its_shape_and_order() {
        let d = ProfileDraft {
            name: "  ".into(),
            host: " core-sw ".into(),
            user: " admin ".into(),
            port: "2222".into(),
            init_command: " cd /srv ".into(),
            extra_options: "-J ops@bastion\r\n compression yes ".into(),
            keep_alive: true,
            identity_file: Some("C:\\keys\\id".into()),
            ..ProfileDraft::default()
        };
        let out = save_profile(&[], None, &d, &PasswordChange::Set("v10enc".into()), "n1").unwrap();
        let text = serde_json::to_string(&out[0]).unwrap();
        assert_eq!(
            text,
            r#"{"id":"n1","name":"core-sw","host":"core-sw","user":"admin","port":2222,"identityFile":"C:\\keys\\id","keepAlive":true,"initCommand":"cd /srv","extraOptions":["ProxyJump=ops@bastion","Compression=yes"],"passwordEnc":"v10enc"}"#
        );
        // Nothing but the host: nothing else is written.
        let out = save_profile(&[], None, &host("h"), &PasswordChange::Keep, "n2").unwrap();
        assert_eq!(out[0], json!({"id": "n2", "name": "h", "host": "h"}));
    }

    #[test]
    fn a_name_is_unique_among_the_others_and_a_case_only_rename_passes() {
        let list = vec![
            json!({"id": "a", "name": "Web", "host": "w"}),
            json!({"id": "b", "name": "db", "host": "d"}),
        ];
        let named = |n: &str| ProfileDraft { name: n.into(), ..host("x") };
        let err = save_profile(&list, None, &named("web"), &PasswordChange::Keep, "c").unwrap_err();
        assert_eq!(err, (DraftField::Name, "A profile named \"web\" already exists".into()));
        assert!(save_profile(&list, Some("a"), &named("WEB"), &PasswordChange::Keep, "").is_ok());
        assert!(save_profile(&list, Some("a"), &named("DB"), &PasswordChange::Keep, "").is_err());
        // An unnamed profile takes its host's name, which counts too.
        let err = save_profile(&list, None, &host("db"), &PasswordChange::Keep, "c").unwrap_err();
        assert_eq!(err.0, DraftField::Name);
        let gone =
            save_profile(&list, Some("zz"), &named("n"), &PasswordChange::Keep, "").unwrap_err();
        assert_eq!(gone.1, "That profile no longer exists");
    }

    #[test]
    fn the_field_rule_refuses_what_ssh_would_misread() {
        for (h, u) in [("-oProxyCommand=x", ""), ("a b", ""), ("h", "-l root"), ("h", "a\"b")] {
            let d = ProfileDraft { user: u.into(), ..host(h) };
            assert!(save_profile(&[], None, &d, &PasswordChange::Keep, "n").is_err(), "{h} {u}");
            let list = vec![json!({"id": "a", "name": "x", "host": "x"})];
            assert!(
                save_profile(&list, Some("a"), &d, &PasswordChange::Keep, "").is_err(),
                "{h} {u}"
            );
        }
    }

    #[test]
    fn an_edit_keeps_the_password_unless_told_otherwise() {
        let list = vec![json!({"id": "a", "name": "web", "host": "w", "passwordEnc": "old",
            "forwards": ["-L 8080:localhost:80"]})];
        let d = draft_from_profile(&list[0]);
        let kept = save_profile(&list, Some("a"), &d, &PasswordChange::Keep, "").unwrap();
        assert_eq!(kept[0]["passwordEnc"], "old");
        // #387: the per-profile forwards are gone; an edit drops a key left from #22.
        assert_eq!(kept[0].get("forwards"), None);
        assert_eq!(kept[0].get(ssh::SECRET_REMOVED), None);
        let gone = save_profile(&list, Some("a"), &d, &PasswordChange::Remove, "").unwrap();
        assert_eq!(gone[0].get("passwordEnc"), None);
        assert_eq!(gone[0][ssh::SECRET_REMOVED], true);
        // Another edit must not take the removal back on a device that has not seen it yet.
        let again = save_profile(&gone, Some("a"), &d, &PasswordChange::Keep, "").unwrap();
        assert_eq!(again[0][ssh::SECRET_REMOVED], true);
        let new =
            save_profile(&gone, Some("a"), &d, &PasswordChange::Set("new".into()), "g2").unwrap();
        assert_eq!(new[0]["passwordEnc"], "new");
        assert_eq!(new[0].get(ssh::SECRET_REMOVED), None);
        // The id stays with its password, and a removal names it.
        assert_eq!(new[0][ssh::SECRET_ID], "g2");
        let edited = save_profile(&new, Some("a"), &d, &PasswordChange::Keep, "x").unwrap();
        assert_eq!(edited[0][ssh::SECRET_ID], "g2");
        let named = save_profile(&new, Some("a"), &d, &PasswordChange::Remove, "x").unwrap();
        assert_eq!(named[0][ssh::SECRET_ID], "g2");
        assert_eq!(named[0][ssh::SECRET_REMOVED], true);
        // Only `true` says it: a hand-edited `false` does not turn into a removal.
        let odd = vec![json!({"id": "a", "name": "web", "host": "w", "secretRemoved": false})];
        let out = save_profile(&odd, Some("a"), &d, &PasswordChange::Keep, "").unwrap();
        assert_eq!(out[0].get(ssh::SECRET_REMOVED), None);
        // A leftover forward of any shape no longer stops a save.
        let old = vec![json!({"id": "a", "name": "web", "host": "w", "forwards": ["-R 1:h:1"]})];
        let renamed = ProfileDraft { name: "web2".into(), ..draft_from_profile(&old[0]) };
        assert!(save_profile(&old, Some("a"), &renamed, &PasswordChange::Keep, "").is_ok());
    }

    #[test]
    fn a_typed_password_wins_over_the_remove_box() {
        assert!(password_change(Some("e".into()), true, true) == PasswordChange::Set("e".into()));
        assert!(password_change(None, true, true) == PasswordChange::Remove);
        assert!(password_change(None, true, false) == PasswordChange::Keep);
        // The box only exists with a stored password.
        assert!(password_change(None, false, true) == PasswordChange::Keep);
    }

    #[test]
    fn removing_a_profile_takes_it_out_of_every_group() {
        let config = json!({"sshProfiles": [{"id": "a"}, {"id": "b"}],
            "sshGroups": [{"id": "g", "name": "G", "memberIds": ["a", "b"]}],
            "settings": {"sshKeyFiles": {"a": "/k/a", "b": "/k/b"}}});
        let next = remove_profile(config.as_object().unwrap(), "a");
        assert_eq!(next["sshProfiles"], json!([{"id": "b"}]));
        assert_eq!(next["sshGroups"][0]["memberIds"], json!(["b"]));
        // This device's key file for it goes with it (#569).
        assert_eq!(next["settings"]["sshKeyFiles"], json!({"b": "/k/b"}));
        // No groups key, none written.
        let bare = json!({"sshProfiles": [{"id": "a"}]});
        let next = remove_profile(bare.as_object().unwrap(), "a");
        assert_eq!(next.get("sshGroups"), None);
        assert_eq!(
            remove_profile_text("web", 2, &[]).1,
            "Panes saved with this profile will show a clear error until you pick another target. \
             It is also a member of 2 SSH groups, which will open with one pane fewer."
        );
        assert!(remove_profile_text("web", 1, &[]).1.contains("1 SSH group,"));
        assert!(!remove_profile_text("web", 0, &[]).1.contains("member"));
    }

    #[test]
    fn removing_a_profile_names_the_projects_on_its_server() {
        let on = |name: &str, profile: &str| {
            json!({"id": name, "name": name, "rootCwd": "",
                "server": {"profile": profile, "folder": "/srv/x"}})
        };
        let mut all = vec![on("api", "a"), on("web", "b"), json!({"id": "c", "name": "here"})];
        assert_eq!(projects_on(&all, "a"), ["api"]);
        let says = |all: &[Value]| remove_profile_text("box", 0, &projects_on(all, "a")).1;
        assert!(says(&all).ends_with("On its server: api. Pick another server for them then."));
        all.extend(["b2", "b3", "b4", "b5"].map(|name| on(name, "a")));
        assert!(says(&all).contains("On its server: api, b2, b3 and 2 more."), "{}", says(&all));
        assert!(!remove_profile_text("box", 0, &projects_on(&all, "gone")).1.contains("server"));
    }

    #[test]
    fn the_rows_say_where_and_what() {
        let p = json!({"id": "a", "name": "web", "host": "h", "user": "ops", "port": 2222, "passwordEnc": "x"});
        assert_eq!(profile_meta(&p), "ops@h:2222 \u{b7} password stored");
        assert_eq!(profile_meta(&json!({"host": "h"})), "h");
        let profiles = vec![json!({"id": "a", "name": "A"}), json!({"id": "b", "name": "B"})];
        let g = json!({"memberIds": ["b", "gone", "a"]});
        assert_eq!(group_meta(&g, &profiles), "2 panes \u{b7} B, A \u{b7} 1 missing");
        assert_eq!(group_meta(&json!({"memberIds": ["a"]}), &profiles), "1 pane \u{b7} A");
        assert_eq!(group_meta(&json!({"memberIds": []}), &profiles), "0 panes");
    }

    #[test]
    fn picks_toggle_in_click_order_and_read_as_the_pane_order() {
        let ids = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let picked = toggle_member(&ids(&["a"]), "c");
        assert_eq!(picked, ids(&["a", "c"]));
        assert_eq!(toggle_member(&picked, "a"), ids(&["c"]));
        let profiles = vec![json!({"id": "a", "name": "A"}), json!({"id": "c", "name": "C"})];
        let resolved = picked_profiles(&ids(&["c", "x", "a"]), &profiles);
        assert_eq!(pane_order_line(&resolved), "Panes: 1 C \u{b7} 2 A");
        assert_eq!(
            pane_order_line(&[]),
            "Pick at least one profile. The click order is the pane order."
        );
        assert_eq!(missing_members_note(0), None);
        assert!(missing_members_note(1).unwrap().starts_with("1 member profile is"));
        assert!(missing_members_note(3).unwrap().starts_with("3 member profiles are"));
    }

    #[test]
    fn a_group_saves_live_picks_under_a_unique_name() {
        let profiles = vec![json!({"id": "a", "name": "A"}), json!({"id": "b", "name": "B"})];
        let groups = vec![json!({"id": "g1", "name": "Core", "memberIds": ["a"]})];
        let ids = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let out = save_group(&groups, &profiles, None, " Edge ", &ids(&["b", "a"]), "g2").unwrap();
        assert_eq!(out[1], json!({"id": "g2", "name": "Edge", "memberIds": ["b", "a"]}));
        assert_eq!(
            save_group(&groups, &profiles, None, "core", &ids(&["a"]), "g2").unwrap_err(),
            "A group named \"core\" already exists"
        );
        assert!(save_group(&groups, &profiles, Some("g1"), "CORE", &ids(&["b"]), "").is_ok());
        // A name of JavaScript whitespace only is no name.
        assert_eq!(
            save_group(&groups, &profiles, None, "\u{feff}", &ids(&["a"]), "g2").unwrap_err(),
            "Enter a name"
        );
        assert_eq!(
            save_group(&groups, &profiles, None, "X", &[], "g2").unwrap_err(),
            "Pick at least one profile"
        );
        assert_eq!(
            save_group(&groups, &profiles, None, "X", &ids(&["a", "gone"]), "g2").unwrap_err(),
            "A picked profile was just removed. Check the selection and save again."
        );
        assert_eq!(
            save_group(&groups, &profiles, Some("nope"), "X", &ids(&["a"]), "").unwrap_err(),
            "That group no longer exists"
        );
    }
}
