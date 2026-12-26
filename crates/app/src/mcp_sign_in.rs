//! The sign-ins to the Library's servers in the app (`trunkr_account::mcp_sign_in` has the way and
//! the store): one store, which the window and the helpers' listener share, so that a server is
//! signed in to once for every agent. Whatever asks the network here runs on a thread of its own.

use std::path::Path;
use std::sync::Arc;
use std::thread;

use async_channel::Receiver;
use gpui::{App, Global};
use trunkr_account::mcp_sign_in::store::{FILE, SignIns};
use trunkr_core::mcp_library::{Access, Run, Server};
use trunkr_core::mcp_probe::Verdict;
use trunkr_secrets::SafeStorage;

use crate::config::AppConfig;
use crate::mcp_library as library;

/// This run's sign-ins; `None`: it has no data folder to keep them in.
pub struct AppSignIns(pub Option<Arc<SignIns>>);

impl Global for AppSignIns {}

/// The sign-ins kept in the data folder `dir`.
pub fn open(dir: &Path) -> Arc<SignIns> {
    let own = dir.to_path_buf();
    Arc::new(SignIns::new(dir.join(FILE), move |create| {
        let storage = match create {
            true => SafeStorage::open(&own),
            false => SafeStorage::open_read_only(&own),
        };
        storage.ok().map(Arc::new)
    }))
}

pub fn sign_ins(cx: &App) -> Option<Arc<SignIns>> {
    cx.try_global::<AppSignIns>().and_then(|app| app.0.clone())
}

/// Says of each of `servers` whether it is signed in to here.
pub fn mark(sign_ins: Option<&SignIns>, servers: &mut [Server]) {
    for server in servers {
        server.signed_in = server.signs_in() && sign_ins.is_some_and(|all| all.has(&server.id));
    }
}

/// What there is of a sign-in to `server` for a message to it; `refused`: the token it did not take.
/// May ask the network.
pub fn access(sign_ins: Option<&SignIns>, server: &Server, refused: Option<&str>) -> Access {
    match (sign_ins, &server.run) {
        (Some(sign_ins), Run::Url { url, .. }) => sign_ins.access(&server.id, url, refused),
        _ => Access::Without,
    }
}

/// `work`, which may take its time, on a thread; its answer comes on the channel, or nothing when
/// there is no thread.
pub fn beside<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (tx, rx) = async_channel::bounded(1);
    let run = move || drop(tx.send_blocking(work()));
    if thread::Builder::new().name("mcp-sign-in".into()).spawn(run).is_err() {
        log::warn!("mcp library: no thread for a sign-in");
    }
    rx
}

/// Server `id` has no sign-in here from now on; whoever gave it hears that beside. Whether it had
/// one.
pub fn forget(cx: &App, id: &str) -> bool {
    let taken = sign_ins(cx).and_then(|all| all.take(id));
    let had = taken.is_some();
    if let Some(taken) = taken {
        beside(move || taken.revoke());
    }
    had
}

/// The user's Sign out.
pub fn sign_out(cx: &mut App, id: &str) {
    if forget(cx, id) {
        library::forget_test(cx, id);
        library::found(cx, id, Verdict::SignIn);
        follow(cx);
    }
}

/// `server` was signed in to: its row says whether it works, and the agents started from now on have
/// it through the helper.
pub fn signed_in(cx: &mut App, server: &Server) {
    let there = |own: &Server| own.id == server.id && own.run == server.run && own.signs_in();
    if !library::servers(cx).iter().any(there) {
        // It went, or became another one, while the browser was open.
        forget(cx, &server.id);
        return;
    }
    library::forget_test(cx, &server.id);
    follow(cx);
    library::check(cx, server);
}

/// Everyone who follows the installed servers looks at them again: whether one is signed in to is
/// in no setting.
fn follow(cx: &mut App) {
    if cx.has_global::<AppConfig>() {
        cx.global_mut::<AppConfig>();
    }
}
