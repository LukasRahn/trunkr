//! The agent tools' two ends on askpass's kind of pipe (#401, flag `AGENT_TOOLS`): the app's
//! [`ToolServer`], which knows each pane's token and hands a call to the app, and the helper's
//! [`serve_stdio`], the MCP server Claude Code starts in a pane (`trunkr-askpass --mcp stdio`).
//! What a call means is decided in [`trunkr_core::agent_tools`]; this carries it.
//!
//! A token is a pane's while the pane is open (a restart gets a new one, but for a shell that ran
//! on in its holder, #765: [`Tools::restore`]), and the app learns the
//! pane from it alone, never from what the agent says. The pipe is reachable by every process of
//! the same user, as askpass's is: the token gates a call, and only from the pane's own process
//! (its shell, or its agent) and what that started ([`crate::peer`], #503): every process in the
//! pane inherits the token, and another pane's agent could read it from their environment.

use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::Value;
use trunkr_core::agent_tools::{
    HELPER_VAR, OUTSIDE_PANE, Outcome, SOCK_VAR, TOKEN_VAR, TOOLS_ON, UNKNOWN_PANE, UNREACHABLE,
    handle_about, handle_in, parse_reply, parse_request, reply_line, request_line, way_to_app,
};
use trunkr_core::workspace_about::START;

use crate::net::{Respond, Server, ask, listen, listen_former, listen_named};
use crate::service::HelperAt;
use crate::{Opts, new_token};

/// What the app does with a call: (pane, tool, arguments, the process that calls) to its outcome.
/// Called on the connection's own thread, which waits for it.
pub type Handler = Box<dyn Fn(u64, &str, &Value, Option<u32>) -> Outcome + Send + Sync>;

/// How long a call may take, the helper's wait for the app's answer included.
const CALL_TIMEOUT: Duration = Duration::from_secs(60);

/// A pane, and its process (id and start) once bound ([`Tools::bind`]).
type Pane = (u64, Option<(u32, u64)>);

/// The app's end: each pane's token, and what a call does.
pub struct Tools {
    panes: Mutex<HashMap<String, Pane>>,
    handler: Handler,
}

impl Tools {
    pub fn new(handler: Handler) -> Tools {
        Tools { panes: Mutex::default(), handler }
    }

    fn panes(&self) -> MutexGuard<'_, HashMap<String, Pane>> {
        self.panes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new token for pane `pane`, in place of the one it had; `None` when the OS gives no
    /// random token (this is on the spawn path: nothing here may panic).
    pub fn token(&self, pane: u64) -> Option<String> {
        let token = new_token()?;
        let mut panes = self.panes();
        panes.retain(|_, (p, _)| *p != pane);
        panes.insert(token.clone(), (pane, None));
        Some(token)
    }

    /// Pane `pane`'s process is `pid` (its shell, or its agent, started again too): only it and
    /// what it starts may call as the pane. One whose start cannot be read is gone: none may.
    pub fn bind(&self, pane: u64, pid: u32) {
        let root = crate::peer::root(pid);
        self.panes().values_mut().filter(|(p, _)| *p == pane).for_each(|(_, r)| *r = root);
    }

    /// Pane `pane` is gone: its token answers nothing any more.
    pub fn drop_pane(&self, pane: u64) {
        self.panes().retain(|_, (p, _)| *p != pane);
    }

    /// Pane `pane`'s token from before the app started again, bound to the process it was bound
    /// to (#765: its shell ran on in a holder): it answers again, in place of any other of the
    /// pane's, for that very process and what it started (every call checks it again). `false`
    /// when no process with that pid and start can be found.
    pub fn restore(&self, pane: u64, token: &str, root: (u32, u64)) -> bool {
        let token_like = token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit());
        if !token_like || crate::peer::root(root.0) != Some(root) {
            return false;
        }
        let mut panes = self.panes();
        panes.retain(|_, (p, _)| *p != pane);
        panes.insert(token.to_owned(), (pane, Some(root)));
        true
    }

    /// What one call line from process `peer` comes to: nothing for a process outside the pane's.
    fn call(&self, line: &str, peer: Option<u32>) -> Outcome {
        let Some((token, tool, args)) = parse_request(line) else {
            return Outcome::error("Bad request.");
        };
        let Some((pane, root)) = self.panes().get(&token).copied() else {
            return Outcome::error(UNKNOWN_PANE);
        };
        // The caller holds the token already: saying why reveals nothing.
        if !crate::peer::made_for(peer, root) {
            return Outcome::error(OUTSIDE_PANE);
        }
        // A handler that panics fails this call; the listener goes on.
        catch_unwind(AssertUnwindSafe(|| (self.handler)(pane, &tool, &args, peer)))
            .unwrap_or_else(|_| Outcome::error("Trunkr could not do that."))
    }
}

impl Respond for Tools {
    fn limits(&self) -> Opts {
        Opts::default()
    }

    // As one that waited: the user is asked after the answer, but checking a folder can take its
    // time (an offline mapped drive), and the answer still gets its linger from when it is ready.
    fn answer(&self, line: &str, peer: Option<u32>) -> (String, bool) {
        (reply_line(&self.call(line, peer)), true)
    }

    fn refuse(&self) -> String {
        reply_line(&Outcome::error("Bad request."))
    }
}

/// The tools on their pipe (a socket in `dir` elsewhere), and the helper Claude Code starts.
pub struct ToolServer {
    tools: Arc<Tools>,
    server: Server,
    helper: HelperAt,
    /// The name it asked for ([`ToolServer::start_at`]).
    name: Option<String>,
    /// The listener at that name's former address, once a pane that kept running needs it.
    former: Mutex<Option<Server>>,
}

impl ToolServer {
    /// `None` when it cannot listen: then no pane gets the tools. `helper` says where the helper
    /// is, asked for each new pane's variables, never here: a kept pane's tools come back at the
    /// start, before the holders' copy of the helper may be there (#844).
    pub fn start(
        dir: &Path,
        helper: impl Fn() -> Option<PathBuf> + Send + Sync + 'static,
        handler: Handler,
    ) -> Option<ToolServer> {
        Self::start_at(dir, None, helper, handler)
    }

    /// [`ToolServer::start`] at the address `name` makes (`net::listen_named`), the same for each
    /// run on a data folder (#765), where it can be had; else at a fresh one.
    pub fn start_at(
        dir: &Path,
        name: Option<&str>,
        helper: impl Fn() -> Option<PathBuf> + Send + Sync + 'static,
        handler: Handler,
    ) -> Option<ToolServer> {
        let tools = Arc::new(Tools::new(handler));
        let named = name.and_then(|name| listen_named(tools.clone(), dir, name).ok());
        let server = named.or_else(|| listen(tools.clone(), dir).ok())?;
        let name = name.map(str::to_owned);
        Some(ToolServer { tools, server, helper: Box::new(helper), name, former: Mutex::default() })
    }

    /// Where it listens.
    pub fn address(&self) -> &str {
        self.server.address()
    }

    /// [`Tools::restore`], for a pane whose shell was told this listener's address, or the one it
    /// had under the app's former name: that one is then served too.
    pub fn restore(&self, pane: u64, address: &str, token: &str, root: (u32, u64)) -> bool {
        self.listens_at(address) && self.tools.restore(pane, token, root)
    }

    fn listens_at(&self, address: &str) -> bool {
        if self.server.address() == address {
            return self.server.is_alive();
        }
        let Some(name) = &self.name else { return false };
        let mut former = self.former.lock().unwrap_or_else(PoisonError::into_inner);
        if former.is_none() {
            *former = listen_former(self.tools.clone(), address, name).ok();
        }
        former.as_ref().is_some_and(|server| server.address() == address && server.is_alive())
    }

    /// Pane `pane`'s variables, with a fresh token; `None` when there is none to give (no helper,
    /// no token, or the listener has stopped: its name is free for anyone to take).
    pub fn pane_env(&self, pane: u64) -> Option<[(&'static str, String); 3]> {
        if !self.server.is_alive() {
            return None;
        }
        let helper = (self.helper)()?;
        let token = self.tools.token(pane)?;
        Some([
            (HELPER_VAR, helper.to_string_lossy().into_owned()),
            (SOCK_VAR, self.server.address().to_owned()),
            (TOKEN_VAR, token),
        ])
    }

    /// [`Tools::bind`].
    pub fn bind(&self, pane: u64, pid: u32) {
        self.tools.bind(pane, pid);
    }

    pub fn drop_pane(&self, pane: u64) {
        self.tools.drop_pane(pane);
    }
}

/// The helper's end: MCP on stdin and stdout until stdin ends. A call goes to the app the
/// variables name; without them, or without an answer, it says the app is not reachable.
pub fn serve_stdio() -> ExitCode {
    let way = way_to_app(|var| std::env::var(var).ok());
    let forward = |tool: &str, args: &Value| -> Outcome {
        let Some((sock, token)) = &way else { return Outcome::error(UNREACHABLE) };
        let reply = ask(sock, &request_line(token, tool, args), CALL_TIMEOUT);
        reply.and_then(|r| parse_reply(&r)).unwrap_or_else(|| Outcome::error(UNREACHABLE))
    };
    // Started outside a Trunkr pane (an agent's own config names it), or in one while the user
    // has Trunkr's own tools switched off (asked once, here): no tools to offer.
    let in_pane = way.as_ref().is_some_and(|(sock, token)| {
        let line = request_line(token, TOOLS_ON, &Value::Object(Default::default()));
        !switched_off(ask(sock, &line, ASK_ON).and_then(|r| parse_reply(&r)))
    });
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = handle_in(&line, in_pane, forward)
            && writeln!(out, "{reply}").and_then(|()| out.flush()).is_err()
        {
            break;
        }
    }
    ExitCode::SUCCESS
}

/// The About server (#1091, `trunkr-askpass --mcp about`): what the app tells it at its start
/// for this pane's saved workspace ([`START`]) is its instructions, and `update_workspace_about`
/// goes to the app as a call of the pane. Outside a pane, in a tab that is no saved workspace, with
/// the tools off or an app that does not answer, it offers nothing.
pub fn serve_about() -> ExitCode {
    let way = way_to_app(|var| std::env::var(var).ok());
    let told = way.as_ref().and_then(|(sock, token)| {
        let line = request_line(token, START, &Value::Object(Default::default()));
        told(ask(sock, &line, ASK_ON).and_then(|r| parse_reply(&r)))
    });
    let forward = |tool: &str, args: &Value| -> Outcome {
        let Some((sock, token)) = &way else { return Outcome::error(UNREACHABLE) };
        let reply = ask(sock, &request_line(token, tool, args), CALL_TIMEOUT);
        reply.and_then(|r| parse_reply(&r)).unwrap_or_else(|| Outcome::error(UNREACHABLE))
    };
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = handle_about(&line, told.as_deref(), forward)
            && writeln!(out, "{reply}").and_then(|()| out.flush()).is_err()
        {
            break;
        }
    }
    ExitCode::SUCCESS
}

/// What the app's `answer` to [`START`] tells the About server: its text, empty in a plain tab
/// (which still offers the tool); nothing for an error (the tools off, an older app) or no
/// answer.
fn told(answer: Option<Outcome>) -> Option<String> {
    answer.filter(|a| !a.is_error).map(|a| a.text)
}

/// How long the server waits at its start for the app's word on [`TOOLS_ON`].
const ASK_ON: Duration = Duration::from_secs(5);

/// Whether the app's `answer` to [`TOOLS_ON`] says Trunkr's own tools are switched off. No
/// answer, or an app too old to know the question, offers them as before: the app refuses a call
/// while they are off anyway.
fn switched_off(answer: Option<Outcome>) -> bool {
    answer.is_some_and(|a| !a.is_error && a.text == "off")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// #1091: the About server tells what the app said, and nothing for an error or no answer.
    #[test]
    fn the_about_server_tells_only_what_the_app_said() {
        assert_eq!(told(Some(Outcome::ok("About"))), Some("About".into()));
        assert_eq!(told(Some(Outcome::ok(""))), Some(String::new()), "a plain tab");
        assert_eq!(told(Some(Outcome::error("Trunkr's tools are switched off."))), None);
        assert_eq!(told(None), None);
    }

    /// #629: a pane keeps the way to the app for the library's servers with Trunkr's own tools
    /// switched off; its own server then lists nothing, Codex's included, once the app says so.
    #[test]
    fn the_apps_own_server_offers_nothing_once_the_app_says_off() {
        assert!(switched_off(Some(Outcome::ok("off"))));
        assert!(!switched_off(Some(Outcome::ok("on"))));
        assert!(!switched_off(Some(Outcome::error("Unknown tool: tools/on"))), "an older app");
        assert!(!switched_off(None), "no answer");
    }

    fn tools() -> Tools {
        Tools::new(Box::new(|pane, tool, args, _| {
            if tool == "boom" {
                panic!("a handler that panics");
            }
            Outcome::ok(format!("{pane} {tool} {args}"))
        }))
    }

    /// A call from this process.
    fn call(t: &Tools, token: &str, tool: &str) -> Outcome {
        call_from(t, token, tool, Some(std::process::id()))
    }

    fn call_from(t: &Tools, token: &str, tool: &str, peer: Option<u32>) -> Outcome {
        parse_reply(&t.answer(&request_line(token, tool, &json!({"a": 1})), peer).0).unwrap()
    }

    /// A token for pane `pane`, whose process is this one.
    fn token(t: &Tools, pane: u64) -> String {
        let token = t.token(pane).unwrap();
        t.bind(pane, std::process::id());
        token
    }

    #[test]
    fn a_call_reaches_the_handler_as_the_pane_its_token_belongs_to() {
        let t = tools();
        let token = token(&t, 7);
        assert_eq!(call(&t, &token, "open_folder"), Outcome::ok(r#"7 open_folder {"a":1}"#));
        assert_eq!(call(&t, "not-a-token", "open_folder"), Outcome::error(UNKNOWN_PANE));
    }

    #[test]
    fn a_new_token_replaces_the_old_and_a_closed_pane_has_none() {
        let t = tools();
        let old = token(&t, 7);
        let new = token(&t, 7);
        assert_ne!(old, new);
        assert_eq!(call(&t, &old, "x"), Outcome::error(UNKNOWN_PANE));
        assert!(!call(&t, &new, "x").is_error);
        let other = token(&t, 8);
        t.drop_pane(7);
        assert_eq!(call(&t, &new, "x"), Outcome::error(UNKNOWN_PANE));
        assert!(!call(&t, &other, "x").is_error, "another pane keeps its token");
    }

    #[test]
    fn a_bad_line_or_a_panicking_handler_fails_the_call_only() {
        let t = tools();
        assert!(parse_reply(&t.answer("garbage", None).0).unwrap().is_error);
        assert!(parse_reply(&t.refuse()).unwrap().is_error);
        let token = token(&t, 1);
        assert!(call(&t, &token, "boom").is_error);
        assert!(!call(&t, &token, "x").is_error, "still serving");
    }

    /// A token is honoured only from the pane's own process and what it started (#503); the
    /// caller hears why, which tells it nothing it did not hold already.
    #[test]
    fn a_call_from_outside_the_panes_process_is_refused_and_says_why() {
        let t = tools();
        let me = Some(std::process::id());
        let token = t.token(7).unwrap();
        assert_eq!(call_from(&t, &token, "x", me), Outcome::error(OUTSIDE_PANE), "not bound yet");
        t.bind(7, std::process::id());
        assert_eq!(call_from(&t, &token, "x", None), Outcome::error(OUTSIDE_PANE));
        assert!(!call_from(&t, &token, "x", me).is_error);
        // The pane's process is gone: nobody calls as it.
        t.bind(7, u32::MAX);
        assert_eq!(call_from(&t, &token, "x", me), Outcome::error(OUTSIDE_PANE));
        // A token nobody knows still says the link has ended.
        assert_eq!(call_from(&t, &"0".repeat(64), "x", me), Outcome::error(UNKNOWN_PANE));
    }

    /// #765: a pane whose shell ran on through a restart takes its token back, answered only for
    /// the process it was bound to, and only while that process runs.
    #[test]
    fn a_token_from_before_a_restart_answers_its_own_process_again() {
        let t = tools();
        let me = Some(std::process::id());
        let root = crate::peer::root(std::process::id()).unwrap();
        let token = "ab".repeat(32);
        let older = t.token(7).unwrap();
        assert!(t.restore(7, &token, root));
        assert!(!call_from(&t, &token, "x", me).is_error);
        assert_eq!(call_from(&t, &older, "x", me), Outcome::error(UNKNOWN_PANE), "one per pane");
        assert_eq!(call_from(&t, &token, "x", None), Outcome::error(OUTSIDE_PANE));
        assert!(!t.restore(8, &"cd".repeat(32), (root.0, root.1 + 1)), "another process now");
        assert!(!t.restore(8, "short", root), "not a token");
        assert_eq!(call_from(&t, &"cd".repeat(32), "x", me), Outcome::error(UNKNOWN_PANE));
    }

    /// #765: a listener at a name keeps it for the next run on the folder; while it runs, another
    /// cannot take it, and the next one takes it once it is gone.
    #[test]
    fn a_named_listener_is_at_the_same_address_each_run() {
        let dir = tempfile::tempdir().unwrap();
        let name = crate::random_hex(16).unwrap();
        let handler =
            || -> Handler { Box::new(|pane, tool, _, _| Outcome::ok(format!("{pane}:{tool}"))) };
        let first = ToolServer::start_at(
            dir.path(),
            Some(&name),
            || Some(PathBuf::from("helper")),
            handler(),
        )
        .unwrap();
        let address = first.address().to_owned();
        assert!(address.contains(&name[..8]), "{address}");
        // #1164: the app picks a folder for the socket by this name.
        let file = crate::net::named_socket(&name).unwrap();
        #[cfg(unix)]
        assert_eq!(PathBuf::from(&address), dir.path().join(&file));
        assert!(file.contains(&name[..8]) && crate::net::named_socket("NOT-A-NAME").is_none());
        let beside = ToolServer::start_at(
            dir.path(),
            Some(&name),
            || Some(PathBuf::from("helper")),
            handler(),
        )
        .unwrap();
        assert_ne!(beside.address(), address, "a second one gets a fresh address");
        drop((first, beside));
        let next = ToolServer::start_at(
            dir.path(),
            Some(&name),
            || Some(PathBuf::from("helper")),
            handler(),
        )
        .unwrap();
        assert_eq!(next.address(), address);
        let root = crate::peer::root(std::process::id()).unwrap();
        let token = "ef".repeat(32);
        assert!(!next.restore(3, "elsewhere", &token, root), "told another address");
        assert!(next.restore(3, &address, &token, root));
        let line = request_line(&token, "open_folder", &json!({}));
        let reply = ask(&address, &line, Duration::from_secs(10)).unwrap();
        assert_eq!(parse_reply(&reply), Some(Outcome::ok("3:open_folder")));
        assert!(
            ToolServer::start_at(
                dir.path(),
                Some("NOT-A-NAME"),
                || Some(PathBuf::from("helper")),
                handler()
            )
            .is_some_and(|fresh| fresh.address() != address),
            "a bad name gets a fresh address"
        );
    }

    /// A pane that kept running since before the rename was told the former address: it is served
    /// beside today's, from the first such pane on, and nothing but that very address is.
    #[test]
    fn a_kept_panes_former_address_is_served_too() {
        use trunkr_core::names::{ASKPASS_PIPE, OLD_ASKPASS_PIPE, OLD_SOCKET_DIR, SOCKET_DIR};
        let dir = tempfile::tempdir().unwrap();
        let name = crate::random_hex(16).unwrap();
        let handler: Handler = Box::new(|pane, tool, _, _| Outcome::ok(format!("{pane}:{tool}")));
        let short = dir.path().join(format!("{SOCKET_DIR}key"));
        let helper = || Some(PathBuf::from("helper"));
        let server = ToolServer::start_at(&short, Some(&name), helper, handler).unwrap();
        let (now, before) = match cfg!(windows) {
            true => (ASKPASS_PIPE, OLD_ASKPASS_PIPE),
            false => (SOCKET_DIR, OLD_SOCKET_DIR),
        };
        let former = server.address().replace(now, before);
        assert_ne!(former, server.address());
        let root = crate::peer::root(std::process::id()).unwrap();
        let (one, two) = ("ab".repeat(32), "cd".repeat(32));
        let other = former.replace(&name[..8], "00000000");
        assert!(!server.restore(1, &other, &one, root), "another listener's");
        assert!(server.former.lock().unwrap().is_none());
        assert!(server.restore(1, &former, &one, root) && server.restore(2, &former, &two, root));
        let call = |address: &str, token: &str| {
            let line = request_line(token, "open_folder", &json!({}));
            parse_reply(&ask(address, &line, Duration::from_secs(10)).unwrap())
        };
        assert_eq!(call(&former, &one), Some(Outcome::ok("1:open_folder")));
        assert_eq!(call(&former, &two), Some(Outcome::ok("2:open_folder")));
        // A new pane is told today's names and address only.
        let env = server.pane_env(3).unwrap();
        assert_eq!(env[1], (SOCK_VAR, server.address().to_owned()));
        server.bind(3, std::process::id());
        assert_eq!(call(server.address(), &env[2].1), Some(Outcome::ok("3:open_folder")));
    }

    /// #844: the start and a kept pane's tools coming back ask nothing about the helper, which may
    /// still be on its way; a new pane's variables ask, and without one the pane gets no tools.
    #[test]
    fn the_helper_is_asked_for_at_a_new_panes_variables_only() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        let dir = tempfile::tempdir().unwrap();
        let (asked, here) = (Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(None)));
        let (count, at) = (asked.clone(), here.clone());
        let helper = move || {
            count.fetch_add(1, Ordering::SeqCst);
            at.lock().unwrap().clone()
        };
        let handler: Handler = Box::new(|pane, tool, _, _| Outcome::ok(format!("{pane}:{tool}")));
        let server = ToolServer::start(dir.path(), helper, handler).unwrap();
        let root = crate::peer::root(std::process::id()).unwrap();
        assert!(server.restore(1, server.address(), &"ab".repeat(32), root));
        assert_eq!(asked.load(Ordering::SeqCst), 0, "the start and a restore wait for nothing");
        assert!(server.pane_env(2).is_none(), "no helper yet: no tools");
        assert_eq!(server.tools.panes().len(), 1, "and no token for it: the restored pane's only");
        *here.lock().unwrap() = Some(PathBuf::from("helper"));
        let env = server.pane_env(3).expect("the helper that came");
        assert_eq!(env[0], (HELPER_VAR, "helper".to_owned()));
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_call_over_the_pipe_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let handler: Handler = Box::new(|pane, tool, _, _| Outcome::ok(format!("{pane}:{tool}")));
        let server =
            ToolServer::start(dir.path(), || Some(PathBuf::from("helper")), handler).unwrap();
        let env = server.pane_env(3).unwrap();
        // The pane's process is this test's: the pipe tells the broker who called.
        server.bind(3, std::process::id());
        let var = |k: &str| env.iter().find(|(key, _)| *key == k).unwrap().1.clone();
        assert_eq!(var(HELPER_VAR), "helper");
        let line = request_line(&var(TOKEN_VAR), "open_folder", &json!({}));
        let reply = ask(&var(SOCK_VAR), &line, Duration::from_secs(10)).unwrap();
        assert_eq!(parse_reply(&reply), Some(Outcome::ok("3:open_folder")));
        server.drop_pane(3);
        let reply = ask(&var(SOCK_VAR), &line, Duration::from_secs(10)).unwrap();
        assert_eq!(parse_reply(&reply), Some(Outcome::error(UNKNOWN_PANE)));
    }
}
