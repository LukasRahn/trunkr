//! A screenshot pasted into an SSH pane goes to its host (#764, `trunkr_sftp::paste`): over the
//! pane's profile's SFTP, logged in as Settings' login test logs in (the stored password through
//! askpass, no other question answered: nobody may be watching), and the pane gets the path there.
//! A pane on no saved profile is refused as before. ssh's keep-alive ends a host that stops
//! answering, so a copy never waits forever. The picture of an element picked on a web page goes
//! the same way (`page_pick`).

use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use gpui::{App, Context, Image, Window};
use serde_json::Value;
use trunkr_core::drop_path_quote::{PasteTarget, PathPasteRefusal};
use trunkr_core::layout::PaneId;
use trunkr_core::names::HOST_DIR;
use trunkr_core::pasted_images::{
    ImagePasteRefusal, MAX_PASTED_IMAGE_BYTES, new_pasted_image_name,
};
use trunkr_core::ssh::{SshRef, connection_of};
use trunkr_sftp::{ErrorKind, RemoteFs, paste};

use super::Workspace;
use crate::launch::SftpStart;
use crate::ssh_exec::{ask_nothing, lease_or_no_questions};

/// The profile whose host gets the image; a pane on none (a host from the ssh config, one typed
/// in) is refused as before.
fn host_of(ssh: Option<&SshRef>) -> Result<SshRef, PathPasteRefusal> {
    ssh.filter(|r| matches!(r, SshRef::Profile { .. })).cloned().ok_or(PathPasteRefusal::Remote)
}

const LOGIN_FAILED: &str = "Couldn\u{2019}t log in to copy the image";
const PROFILE_CHANGED: &str = "Its server changed in Settings: reconnect to paste an image";
/// How long the login may take before the copy gives up: as Settings' login test, and some.
const LOGIN_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Where pane leaf `ssh`'s saved profile connects now (`ssh::connection_of`, among `profiles` as
/// this device reads them): the pane remembers it as it connects, and a paste goes to the host
/// only while it is still so.
pub(super) fn profile_connection(ssh: Option<&Value>, profiles: &[Value]) -> Option<Value> {
    let Some(SshRef::Profile { id }) = ssh.and_then(SshRef::from_json) else { return None };
    let p = profiles.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(id.as_str()))?;
    Some(connection_of(p))
}

/// The one line when the copy failed.
fn copy_failed(kind: ErrorKind) -> Cow<'static, str> {
    match kind {
        ErrorKind::Permission => "No permission to copy the image there".into(),
        ErrorKind::Invalid => {
            format!("Couldn\u{2019}t copy the image: ~/{HOST_DIR} is not a folder").into()
        }
        ErrorKind::Disconnected => "Connection lost while copying the image".into(),
        _ => "Couldn\u{2019}t copy the image to the server".into(),
    }
}

impl Workspace {
    /// Pane `id` runs ssh and got `image` pasted: copied to its profile's host and its path
    /// pasted there, or its header says why not. Nothing is pasted unless the copy is whole.
    pub(super) fn paste_image_on_host(
        &mut self,
        id: PaneId,
        image: Arc<Image>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.image_to_host(id, image, window, cx, move |ws, path, window, cx| match path {
            Ok(path) => {
                let Some(view) = ws.panes.get(&id).map(|pane| pane.view.clone()) else { return };
                view.update(cx, |view, cx| view.paste_text(path, window, cx));
                ws.hint(id, "Image pasted", false, cx);
            }
            Err(why) => ws.hint(id, why, true, cx),
        });
    }

    /// `image` copied to the host of pane `id`'s profile. `done` gets the path it has there, as the
    /// pane takes one, or why there is none; it is never called once the pane is gone.
    pub(super) fn image_to_host(
        &mut self,
        id: PaneId,
        image: Arc<Image>,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Result<String, Cow<'static, str>>, &mut Window, &mut Context<Self>)
        + 'static,
    ) {
        let (reference, profiles) = match self.image_host(id, cx) {
            Ok(host) => host,
            Err(why) => return done(self, Err(why.into()), window, cx),
        };
        let asked = Arc::new(AtomicBool::new(false));
        let start = match self.sftp_start(&reference, &profiles, ask_nothing(&asked)) {
            Ok(start) => start,
            Err(why) => return done(self, Err(why.into()), window, cx),
        };
        let Ok(name) = new_pasted_image_name() else {
            return done(self, Err(ImagePasteRefusal::Failed.text().into()), window, cx);
        };
        // A login that takes too long gives up, as one that asks for more than the password.
        let (timer, stop) = (cx.background_executor().timer(LOGIN_WAIT), asked.clone());
        let give_up = async move {
            timer.await;
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
        };
        cx.background_executor().spawn(give_up).detach();
        self.hint_while(id, "Copying image\u{2026}", cx);
        cx.spawn_in(window, async move |this, cx| {
            let job = async move { copy(start, &image, &name, asked) };
            let copied = cx.background_executor().spawn(job).await;
            let _ = this.update_in(cx, |ws, window, cx| {
                ws.drop_hint(id, cx);
                let Some(pane) = ws.panes.get(&id) else { return };
                // The connection may have ended meanwhile: nothing to paste into then.
                let there = pane.view.read(cx).paste_target() == Ok(PasteTarget::Remote);
                let copied = copied.and_then(|path| {
                    if there { Ok(path) } else { Err(PathPasteRefusal::NoPane.text().into()) }
                });
                done(ws, copied, window, cx);
            });
        })
        .detach();
    }

    /// The saved profile whose host gets pane `id`'s pictures, and the profiles as this device
    /// connects with them (its own key file, #569): only while the profile is still as the pane
    /// connected.
    fn image_host(&self, id: PaneId, cx: &App) -> Result<(SshRef, Vec<Value>), &'static str> {
        let Some(pane) = self.panes.get(&id) else { return Err(PathPasteRefusal::NoPane.text()) };
        let ssh = pane.launch.ssh.as_ref().and_then(SshRef::from_json);
        let reference = host_of(ssh.as_ref()).map_err(PathPasteRefusal::text)?;
        let profiles = crate::config::ssh_profiles(cx);
        let now = profile_connection(pane.launch.ssh.as_ref(), &profiles);
        if now.is_none() || now != pane.ssh_connection {
            return Err(PROFILE_CHANGED);
        }
        Ok((reference, profiles))
    }
}

/// Off the UI thread: the PNG, the login, the copy and the text the pane gets for it; else the line
/// that says why not. The connection ends with it. A path the host's shell could not read back is
/// refused before anything is written.
fn copy(
    mut start: SftpStart,
    image: &Image,
    name: &str,
    asked: Arc<AtomicBool>,
) -> Result<String, Cow<'static, str>> {
    let png = crate::pane::file_paste::clipboard_png(image).map_err(ImagePasteRefusal::text)?;
    if png.len() > MAX_PASTED_IMAGE_BYTES {
        return Err(ImagePasteRefusal::TooLarge.text().into());
    }
    let lease = lease_or_no_questions(&mut start);
    let bind = |pid| {
        if let Some(lease) = &lease {
            lease.bind(pid);
        }
    };
    let (program, args, env) = (&start.program, &start.args, &start.env);
    let session = trunkr_sftp::connect::start_until(program, args, env, Some(asked), bind)
        .map_err(|_| LOGIN_FAILED)?;
    let copied = session.realpath(".").map_err(|e| copy_failed(e.kind)).and_then(|home| {
        let fs = RemoteFs::with_home(session.clone(), &home);
        let path = paste::host_path(&fs, &home, name);
        let text = paste::paste_text(&path, trunkr_sftp::Fs::windows_host(&fs))
            .map_err(PathPasteRefusal::text)?;
        paste::upload(&fs, &home, name, &png).map_err(|e| copy_failed(e.kind))?;
        Ok(text)
    });
    session.disconnect();
    drop(lease);
    copied
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_core::ssh::parse_destination;

    /// Acceptance: an SSH pane on no saved profile is refused as before; a profile's pane copies.
    #[test]
    fn only_a_saved_profiles_pane_copies_to_its_host() {
        let profile = SshRef::Profile { id: "p1".into() };
        assert_eq!(host_of(Some(&profile)), Ok(profile));
        let config = SshRef::ConfigHost { host: "box".into() };
        let typed = SshRef::Adhoc(parse_destination("me@box").unwrap());
        for none in [Some(&config), Some(&typed), None] {
            assert_eq!(host_of(none), Err(PathPasteRefusal::Remote), "{none:?}");
        }
        assert_eq!(PathPasteRefusal::Remote.text(), "Not on a remote pane", "as today");
    }

    /// A profile pointed elsewhere since its pane connected gets no image: it would land on a
    /// host the pane is not on (Codex's review, #772).
    #[test]
    fn a_profile_changed_since_the_pane_connected_is_told_apart() {
        let leaf = serde_json::json!({"kind": "profile", "id": "p1"});
        let profile = |host: &str| serde_json::json!({"id": "p1", "name": "Box", "host": host});
        let then = profile_connection(Some(&leaf), &[profile("a.example")]);
        assert!(then.is_some());
        assert_eq!(profile_connection(Some(&leaf), &[profile("a.example")]), then);
        assert_ne!(profile_connection(Some(&leaf), &[profile("b.example")]), then);
        assert_eq!(profile_connection(Some(&leaf), &[]), None, "the profile is gone");
        let host = serde_json::json!({"kind": "config-host", "host": "box"});
        assert_eq!(profile_connection(Some(&host), &[profile("box")]), None);
        assert!(PROFILE_CHANGED.chars().count() <= 60);
    }

    /// Acceptance: a failed copy says why, in one short line.
    #[test]
    fn a_failed_copy_says_why_in_one_line() {
        use ErrorKind::*;
        let kinds = [NotFound, Permission, Exists, NotEmpty, Unsupported, Disconnected, Invalid];
        let mut lines: Vec<_> = kinds.into_iter().chain([Failed]).map(copy_failed).collect();
        lines.extend([LOGIN_FAILED, ImagePasteRefusal::TooLarge.text()].map(Cow::from));
        lines.push(PathPasteRefusal::Unsupported.text().into());
        for line in lines {
            assert!(!line.is_empty() && !line.contains('\n'), "{line:?}");
            assert!(line.chars().count() <= 60, "{line:?}");
        }
    }
}
