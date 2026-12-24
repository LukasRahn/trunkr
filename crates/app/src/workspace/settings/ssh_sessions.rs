//! Settings → SSH: the remote tmux sessions under a keep-alive profile (Electron's
//! `settings-ssh.ts` Sessions list and its two `ssh:*TmuxSession*` handlers, #562). Sessions opens
//! the list under the row and reads it from the host with a one-off ssh; End asks, ends that one
//! session and reads the list again. The rules are `trunkr_core::ssh_tmux`.

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use chrono::TimeZone;
use gpui::{AnyElement, App, Context, Task, WeakEntity, Window, div, prelude::*, px};
use serde_json::{Map, Value};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::names::TMUX_PREFIX;
use trunkr_core::ssh::identity_file_on_disk;
use trunkr_core::ssh_tmux::{self, RemoteSession};
use trunkr_ui::{Button, ButtonVariant, Pressed, Size, Tip, confirm, hsla};

use super::{SettingsPanel, config_of, hash};

/// How long a one-off ssh may take in all: ConnectTimeout covers the handshake only, this also a
/// connection that stalls after it.
const EXEC_TIMEOUT: Duration = Duration::from_secs(20);

/// The sessions listed under a keep-alive profile.
pub(super) struct SshSessions {
    /// The profile whose list is open.
    profile: String,
    view: View,
    /// The ssh call under way: closing or reopening the list drops it, and its answer with it.
    _task: Option<Task<()>>,
}

enum View {
    /// One line in place of the list: "Connecting…", an error, or why there is nothing.
    Note(String),
    /// The sessions, each after whether a pane here still uses it (then it has no End).
    Rows(Vec<(bool, RemoteSession)>),
}

impl SettingsPanel {
    /// The profile row's Sessions: opens its list and reads it, or closes it.
    pub(super) fn toggle_ssh_sessions(&mut self, profile: &str, cx: &mut Context<Self>) {
        if self.ssh_sessions.as_ref().is_some_and(|s| s.profile == profile) {
            self.ssh_sessions = None;
            cx.notify();
        } else {
            self.load_ssh_sessions(profile.to_owned(), cx);
        }
    }

    /// Reads the sessions on `profile`'s host afresh: "Connecting…" until the answer is in.
    fn load_ssh_sessions(&mut self, profile: String, cx: &mut Context<Self>) {
        let (view, task) = match profile_args(cx, &profile, ssh_tmux::list_args) {
            Err(note) => (View::Note(note), None),
            Ok(args) => {
                let task = cx.spawn(async move |this, cx| {
                    let out = cx.background_spawn(async move { ssh_exec(&args) }).await;
                    let _ = this.update(cx, |this, cx| this.show_ssh_sessions(out, cx));
                });
                (View::Note("Connecting\u{2026}".into()), Some(task))
            }
        };
        self.ssh_sessions = Some(SshSessions { profile, view, _task: task });
        cx.notify();
    }

    fn show_ssh_sessions(&mut self, out: Result<String, String>, cx: &mut Context<Self>) {
        let live = self.live_ssh_sessions(cx);
        let Some(open) = &mut self.ssh_sessions else { return };
        open.view = match out.map(|out| ssh_tmux::parse_list(&out)) {
            Err(e) => View::Note(e),
            Ok((true, _)) => View::Note("tmux is not installed on this host.".into()),
            Ok((false, sessions)) if sessions.is_empty() => {
                View::Note("No Trunkr sessions on this host.".into())
            }
            Ok((false, sessions)) => {
                View::Rows(sessions.into_iter().map(|s| (live.contains(&s.id), s)).collect())
            }
        };
        cx.notify();
    }

    /// Ends session `id` on `profile`'s host, then reads the list again: that is what counts.
    fn end_ssh_session(&mut self, profile: String, id: &str, cx: &mut Context<Self>) {
        if self.ssh_sessions.as_ref().is_none_or(|s| s.profile != profile) {
            return;
        }
        // Decided now, against what runs now and the config, never from what the list showed.
        let live = self.live_ssh_sessions(cx);
        let args = profile_args(cx, &profile, |p, key| ssh_tmux::kill_args(p, id, &live, key));
        let Some(open) = &mut self.ssh_sessions else { return };
        match args {
            Err(note) => open.view = View::Note(note),
            Ok(args) => {
                open._task = Some(cx.spawn(async move |this, cx| {
                    let out = cx.background_spawn(async move { ssh_exec(&args) }).await;
                    let _ = this.update(cx, |this, cx| match out {
                        Ok(_) => this.load_ssh_sessions(profile, cx),
                        Err(e) => {
                            if let Some(open) = &mut this.ssh_sessions {
                                open.view = View::Note(e);
                            }
                            cx.notify();
                        }
                    });
                }));
            }
        }
        cx.notify();
    }

    /// Every session a pane of this app still uses: the running panes' (a torn-off one too) and
    /// the saved layouts'.
    fn live_ssh_sessions(&self, cx: &App) -> HashSet<String> {
        let running: Vec<String> = match self.workspace.upgrade() {
            Some(w) => {
                w.read(cx).panes.values().filter_map(|p| p.launch.ssh_session.clone()).collect()
            }
            None => Vec::new(),
        };
        let none = Map::new();
        ssh_tmux::live_session_ids(config_of(cx).unwrap_or(&none), running)
    }

    /// The list under `p`'s row while it is open; a profile that is no longer keep-alive has none.
    pub(super) fn ssh_sessions_box(
        &self,
        p: &Value,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.ssh_sessions.as_ref()?;
        let profile = p.get("id").and_then(Value::as_str)?;
        if open.profile != profile || !ssh_tmux::keep_alive(p) {
            return None;
        }
        let rows: Vec<AnyElement> = match &open.view {
            View::Note(note) => vec![note_row(note, t)],
            View::Rows(rows) => {
                rows.iter().map(|(live, s)| session_row(profile, s, *live, t, cx)).collect()
            }
        };
        let line = |i: usize| div().when(i > 0, |d| d.border_t_1().border_color(hsla(t.border)));
        let rows = rows.into_iter().enumerate().map(|(i, row)| line(i).child(row));
        Some(div().pl(px(14.0)).flex().flex_col().children(rows).into_any_element())
    }
}

/// One session: its name, when it was made and its state, and End unless a pane here uses it.
fn session_row(
    profile: &str,
    s: &RemoteSession,
    live: bool,
    t: &ChromeTheme,
    cx: &mut Context<SettingsPanel>,
) -> AnyElement {
    let state = if live {
        "in use"
    } else if s.attached {
        "attached"
    } else {
        "orphaned"
    };
    let key = hash(&s.id);
    let meta = format!("{} \u{b7} {state}", created_text(s.created));
    let end = (!live).then(|| {
        let (profile, id, attached) = (profile.to_owned(), s.id.clone(), s.attached);
        let end = Button::new(("set-ssh-sess-end", hash(&s.id)), "End")
            .size(Size::Compact)
            .variant(ButtonVariant::Ghost)
            .on_press(cx.listener(move |_, _: &Pressed, window, cx| {
                let panel = cx.entity().downgrade();
                ask_end(panel, &profile, &id, attached, window, cx);
            }));
        Tip::new(("set-ssh-sess-end-tip", hash(&s.id)), "End this remote tmux session", end)
    });
    div()
        .flex()
        .items_center()
        .gap(px(10.0))
        .pr(px(14.0))
        .py(px(6.0))
        .child(
            trunkr_ui::cut_text(("set-ssh-sess-name", key), format!("{TMUX_PREFIX}{}", s.id))
                .flex_1()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text)),
        )
        .child(
            trunkr_ui::cut_text(("set-ssh-sess-meta", key), meta)
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint)),
        )
        .children(end)
        .into_any_element()
}

fn note_row(note: &str, t: &ChromeTheme) -> AnyElement {
    div()
        .pr(px(14.0))
        .py(px(10.0))
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text_faint))
        .child(note.to_owned())
        .into_any_element()
}

/// When tmux made a session, as a local date.
fn created_text(secs: u64) -> String {
    match chrono::Local.timestamp_opt(secs as i64, 0).single() {
        Some(t) => t.format("%Y-%m-%d").to_string(),
        None => String::new(),
    }
}

/// "End session …?", and on yes the kill. An attached session says what that ends.
fn ask_end(
    panel: WeakEntity<SettingsPanel>,
    profile: &str,
    id: &str,
    attached: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let title = format!("End session \u{201c}{TMUX_PREFIX}{id}\u{201d}?");
    let body = if attached {
        "A client is attached to this session right now. Ending it terminates whatever runs inside."
    } else {
        "Ends the remote tmux session and whatever still runs inside it."
    };
    let (profile, id) = (profile.to_owned(), id.to_owned());
    confirm(window, cx, title, body, "End session", "Cancel", move |ok, _, cx| {
        if ok {
            let _ = panel.update(cx, |panel, cx| panel.end_ssh_session(profile, &id, cx));
        }
    });
}

/// `make`'s argv for profile `id`, with this device's key-file check, or why there is none.
fn profile_args(
    cx: &App,
    id: &str,
    make: impl FnOnce(&Value, &dyn Fn(&str) -> bool) -> Result<Vec<String>, String>,
) -> Result<Vec<String>, String> {
    let profiles = crate::config::ssh_profiles(cx);
    let p = profiles
        .iter()
        .find(|p| p.get("id").and_then(Value::as_str) == Some(id))
        .ok_or("Profile no longer exists")?;
    let home = trunkr_config::paths::home_dir().unwrap_or_default();
    // A folder is no key (#740): ssh would fail on it.
    if let Some(problem) = trunkr_core::ssh::key_folder_problem(p, &home, Path::is_dir) {
        return Err(problem.into());
    }
    make(p, &|file| identity_file_on_disk(file, &home, Path::exists))
}

/// Runs the system ssh with `args` for one answer (Electron's `sshExec`): no terminal and nothing
/// that could ask ([`ssh_tmux::EXEC_ENV`]), at most [`EXEC_TIMEOUT`]. Its output when it exits 0,
/// else why not, in one line.
fn ssh_exec(args: &[String]) -> Result<String, String> {
    let program = trunkr_term::which("ssh").ok_or("ssh client not found on this system")?;
    let env = ssh_tmux::EXEC_ENV.map(|(k, v)| (k.to_owned(), v.map(str::to_owned)));
    let never = AtomicBool::new(false);
    let ran = crate::ssh_exec::run(&program, args, &env, EXEC_TIMEOUT, &never, |_| ())
        .map_err(|e| format!("Could not start ssh: {e}"))?;
    match ran.code {
        Some(0) => Ok(ran.stdout),
        _ => Err(ssh_tmux::error_text(&ran.stderr, ran.timed_out)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use serde_json::json;
    use trunkr_config::repair::Platform;
    use trunkr_config::store::ConfigFile;

    /// #569: the session list's ssh logs in with this device's key file, not the synced one.
    #[gpui::test]
    fn the_session_list_uses_this_devices_key_file(cx: &mut gpui::TestAppContext) {
        let here = std::env::current_exe().unwrap().to_string_lossy().into_owned();
        let mut file = ConfigFile::detached(Platform::current());
        let p = json!({"id": "p1", "name": "box", "host": "box.lan", "keepAlive": true,
            "identityFile": "/other-pc/id"});
        file.config.insert("sshProfiles".into(), json!([p]));
        trunkr_core::ssh::set_device_key(&mut file.config, "p1", Some(here.as_str()));
        cx.update(|cx| {
            cx.set_global(AppConfig(file));
            let args = profile_args(cx, "p1", ssh_tmux::list_args).unwrap();
            let at = args.iter().position(|a| a == "-i").expect("a key file");
            assert_eq!(args[at + 1], here);
        });
    }
}
