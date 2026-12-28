//! An agent's own sign-in with no terminal in sight ([`trunkr_pulse::sign_in`]): its program runs
//! hidden, the page opens in the browser, and it ends by itself. One per account at a time, whoever
//! asked for it: a chat and Settings show the same one.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{App, AppContext as _, BorrowAppContext as _, Context, Entity, Global, Task};
use trunkr_core::agents::AgentDef;
use trunkr_process::{Io, Running};
use trunkr_pulse::accounts::{Prepare, Vars, account_key};
use trunkr_pulse::sign_in::{SignIn, Step};

/// After that nobody signs in any more, and the program ends.
const MOST: Duration = Duration::from_secs(10 * 60);

/// The sign-ins under way, by account.
#[derive(Default)]
struct UnderWay(HashMap<String, Entity<AgentSignIn>>);

impl Global for UnderWay {}

/// What a sign-in starts with: the agent as this PC starts it, and its account.
pub(crate) struct Who {
    pub def: &'static AgentDef,
    pub command: String,
    pub account: Option<String>,
    pub vars: Vars,
    pub prepare: Option<Prepare>,
}

pub(crate) struct AgentSignIn {
    key: String,
    state: SignIn,
    running: Option<Running>,
    _work: Option<Task<()>>,
    _late: Option<Task<()>>,
}

/// The one of `agent`'s `account` that is under way.
pub(crate) fn under_way(
    agent: &str,
    account: Option<&str>,
    cx: &App,
) -> Option<Entity<AgentSignIn>> {
    cx.try_global::<UnderWay>()?.0.get(&account_key(agent, account)).cloned()
}

/// Signs in to `who`: the one under way for the same account, its page opened again, or a new one.
/// `None`: this agent has no such way.
pub(crate) fn begin(who: Who, cx: &mut App) -> Option<Entity<AgentSignIn>> {
    if let Some(runs) = under_way(who.def.id, who.account.as_deref(), cx) {
        runs.update(cx, |runs, cx| runs.open_page(cx));
        return Some(runs);
    }
    let state = SignIn::new(who.def.id, crate::updates::VERSION)?;
    let key = account_key(who.def.id, who.account.as_deref());
    let made = cx.new(|cx| {
        let mut made = AgentSignIn::new(key.clone(), state);
        made.start(who, cx);
        made
    });
    cx.default_global::<UnderWay>().0.insert(key, made.clone());
    Some(made)
}

impl AgentSignIn {
    fn new(key: String, state: SignIn) -> AgentSignIn {
        AgentSignIn { key, state, running: None, _work: None, _late: None }
    }

    fn start(&mut self, who: Who, cx: &mut Context<Self>) {
        let args = self.state.args().iter().map(|a| (*a).to_owned()).collect();
        let up = cx.background_spawn(async move {
            if let Some(prepare) = who.prepare {
                prepare.run()?;
            }
            let missing = || format!("{} is not installed here", who.def.name);
            let (program, env) =
                crate::agents::run_alone(&who.command, who.vars).ok_or_else(missing)?;
            // Never a project's folder: its settings are none of this.
            let home = trunkr_config::paths::home_dir().unwrap_or_else(|| PathBuf::from("."));
            let launch = trunkr_process::Launch { program, args };
            trunkr_process::spawn(&launch, &home, &env).map_err(|e| {
                log::error!("sign-in: {} did not start: {e}", who.def.id);
                "It could not be started".to_owned()
            })
        });
        self._work = Some(cx.spawn(async move |this, cx| {
            let events = match up.await {
                Ok(running) => {
                    let events = running.events.clone();
                    let kept = this.update(cx, |this, cx| {
                        this.running = Some(running);
                        this.follow(cx);
                    });
                    if kept.is_err() {
                        return;
                    }
                    events
                }
                Err(why) => {
                    let _ = this.update(cx, |this, cx| this.hears(Io::Exited(why), cx));
                    return;
                }
            };
            while let Ok(io) = events.recv().await {
                if !this.update(cx, |this, cx| this.hears(io, cx)).is_ok_and(|goes_on| goes_on) {
                    return;
                }
            }
        }));
        self._late = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MOST).await;
            let _ = this.update(cx, |this, cx| {
                this.hears(Io::Exited("Nobody signed in for 10 minutes".into()), cx)
            });
        }));
    }

    /// `false` once it is over.
    pub(crate) fn hears(&mut self, io: Io, cx: &mut Context<Self>) -> bool {
        match io {
            Io::Line(line) => self.state.receive(&line),
            Io::Exited(why) => self.state.ended(why == "ended" || why.starts_with("ended: "), &why),
        }
        self.follow(cx);
        !self.state.over()
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        if let Some(running) = &self.running {
            self.state.take_out().into_iter().for_each(|line| running.send(line));
        }
        if self.state.take_open().is_some() {
            self.open_page(cx);
        }
        if self.state.over() {
            self.running = None;
            self._late = None;
            self.forget(cx);
        }
        cx.notify();
    }

    fn forget(&self, cx: &mut Context<Self>) {
        if cx.has_global::<UnderWay>() {
            cx.update_global::<UnderWay, _>(|all, _| all.0.remove(&self.key));
        }
    }

    pub(crate) fn step(&self) -> &Step {
        self.state.step()
    }

    pub(crate) fn link(&self) -> Option<&str> {
        self.state.link()
    }

    pub(crate) fn takes_code(&self) -> bool {
        self.state.takes_code()
    }

    /// The page once more, in the browser the user has.
    pub(crate) fn open_page(&mut self, cx: &mut Context<Self>) {
        if let Some(link) = self.state.link() {
            crate::pane::open_link(link, cx);
        }
    }

    pub(crate) fn code(&mut self, code: &str, cx: &mut Context<Self>) -> bool {
        let took = self.state.code(code);
        self.follow(cx);
        took
    }

    /// The user leaves it: its program ends.
    pub(crate) fn cancel(&mut self, cx: &mut Context<Self>) {
        self.state.ended(false, "Cancelled");
        self._work = None;
        self.follow(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    /// WHEN a sign-in for an account is under way THEN a second wish for the same one gets it, and
    /// once it is over there is none any more.
    #[gpui::test]
    fn an_account_has_one_sign_in_at_a_time(cx: &mut TestAppContext) {
        let def = trunkr_core::agents::find("claude").unwrap();
        let key = account_key(def.id, None);
        let made = cx.new(|_| AgentSignIn::new(key.clone(), SignIn::new(def.id, "1").unwrap()));
        cx.update(|cx| cx.default_global::<UnderWay>().0.insert(key, made.clone()));
        let who = || Who {
            def,
            command: "claude".into(),
            account: None,
            vars: Vec::new(),
            prepare: None,
        };
        let second = cx.update(|cx| begin(who(), cx)).unwrap();
        assert_eq!(second, made);
        cx.update(|cx| {
            assert!(under_way("claude", Some("other"), cx).is_none());
            made.update(cx, |made, cx| {
                assert!(made.hears(Io::Line("https://claude.ai/oauth?x=1".into()), cx));
                assert!(!made.hears(Io::Exited("ended".into()), cx));
                assert_eq!(made.step(), &Step::Done);
            });
            assert!(under_way("claude", None, cx).is_none());
        });
    }
}
