//! A repository that has another name at GitHub by now: how it is noticed, and how the addresses here
//! follow. A real git, and a gh of the test's own; nothing goes over a network.

use std::fs;

use std::sync::{Arc, Mutex};

use serde_json::json;
use trunkr_git::github::{Gh, Renamed, Trouble};
use trunkr_git::remote::{Pushed, There};
use trunkr_git::run::{Call, Failed, Output, Watch, run_git};

mod common;
use common::{Checkout, path, plain, real, service};

/// A gh whose repositories are called `name` now, whatever they are asked for as.
fn gh(name: &'static str) -> (Gh, Arc<Mutex<Vec<String>>>) {
    let calls: Arc<Mutex<Vec<String>>> = Arc::default();
    let asked = calls.clone();
    let run = move |call: &Call| {
        asked.lock().unwrap().push(call.args[..3].join(" "));
        let stdout = json!({"defaultBranchRef": {"name": "main"}, "nameWithOwner": name});
        Ok::<_, Failed>(Output { stdout: stdout.to_string(), ..Output::default() })
    };
    (Gh::new(Box::new(run), "."), calls)
}

fn ask(gh: &Gh, here: &Checkout) -> Vec<String> {
    let found = gh.ask_name(&here.git, &here.at, &Watch::default()).unwrap();
    found.iter().map(Renamed::line).collect()
}

fn values(here: &Checkout, key: &str) -> Vec<String> {
    let all = plain(&here.dir, &["config", "--get-all", key]);
    all.lines().map(str::to_owned).collect()
}

/// The new name comes with the one question that is asked anyway, and is kept with its answer.
#[test]
fn a_new_name_is_noticed_and_only_a_new_one() {
    let tmp = tempfile::tempdir().unwrap();
    let here = Checkout::new(tmp.path());
    let old = "https://github.com/jane/shop.git";
    plain(&here.dir, &["remote", "add", "origin", old]);
    let watch = Watch::default();
    let (store, calls) = gh("jane/store");
    assert_eq!(store.renamed(&here.git, &here.at), [], "nobody said so yet");
    for _ in 0..2 {
        assert_eq!(ask(&store, &here), ["Now called store on GitHub"]);
    }
    assert_eq!(*calls.lock().unwrap(), ["repo view github.com/jane/shop"], "asked once");
    // GitHub takes a name in any case, and what is no name is none.
    for same in ["Jane/SHOP", "", "jane", "jane/sh op", "../shop"] {
        assert_eq!(ask(&gh(same).0, &here), Vec::<String>::new(), "{same}");
    }
    // A copy of somebody's: what the project itself is comes first, each by its own name.
    plain(&here.dir, &["remote", "add", "another", "git@github.com:jane/shop"]);
    let found = store.ask_name(&here.git, &here.at, &watch).unwrap();
    let said: Vec<_> = found.iter().map(|it| (it.remote.as_str(), it.own)).collect();
    assert_eq!(said, [("origin", true), ("another", false)]);
    // Without a remote of its own there is nothing to ask for.
    plain(&here.dir, &["remote", "rename", "origin", "third"]);
    let (none, calls) = gh("jane/store");
    assert_eq!(ask(&none, &here), Vec::<String>::new());
    assert!(calls.lock().unwrap().is_empty());
}

/// Every address of the repository follows, as it was written; the others, and what somebody else
/// changed meanwhile, stay. And back.
#[test]
fn the_addresses_follow_and_go_back() {
    let tmp = tempfile::tempdir().unwrap();
    let here = Checkout::new(tmp.path());
    let set = |args: &[&str]| plain(&here.dir, args);
    set(&["remote", "add", "origin", "https://github.com/jane/shop.git"]);
    set(&["remote", "add", "team.eu", "gh:Jane/shop"]);
    set(&["config", "url.https://github.com/.insteadOf", "gh:"]);
    let mirror = "git@gitlab.example:jane/shop.git";
    for push in ["git@github.com:jane/shop.git", mirror] {
        set(&["config", "--add", "remote.origin.pushurl", push]);
    }
    set(&["remote", "add", "other", "https://github.com/jane/shop-old.git"]);
    let all = || {
        ["remote.origin.url", "remote.origin.pushurl", "remote.team.eu.url", "remote.other.url"]
            .map(|key| values(&here, key))
    };
    let before = all();
    let (store, _) = gh("acme/store");
    let watch = Watch::default();
    let renamed = store.ask_name(&here.git, &here.at, &watch).unwrap();
    let addresses = here.git.old_addresses(&here.at, &renamed).unwrap();
    here.git.set_addresses(&here.at, &addresses).unwrap();
    assert_eq!(
        all(),
        [
            vec!["https://github.com/acme/store.git".to_owned()],
            vec!["git@github.com:acme/store.git".into(), mirror.into()],
            vec!["gh:acme/store".into()],
            vec!["https://github.com/jane/shop-old.git".into()],
        ]
    );
    assert_eq!(store.renamed(&here.git, &here.at), [], "there is nothing left to follow");
    let back: Vec<_> = addresses.iter().map(|it| it.undo()).collect();
    here.git.set_addresses(&here.at, &back).unwrap();
    assert_eq!(all(), before);

    // Somebody set one of them meanwhile: none of them changes, and none comes to it.
    set(&["remote", "set-url", "team.eu", "https://example.com/mine"]);
    let mine = all();
    let why = here.git.set_addresses(&here.at, &addresses);
    assert_eq!(why, Err("The address changed meanwhile".into()));
    assert_eq!(all(), mine);
}

/// One that the repository's own settings do not have is not found there, and in a repository the user
/// has not trusted nothing is asked.
#[test]
fn an_address_set_elsewhere_is_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let here = Checkout::new(tmp.path());
    let more = tmp.path().join("more");
    fs::write(&more, "[remote \"origin\"]\n\turl = https://github.com/jane/shop.git\n").unwrap();
    plain(&here.dir, &["config", "include.path", path(&more)]);
    let (store, _) = gh("jane/store");
    let watch = Watch::default();
    let renamed = store.ask_name(&here.git, &here.at, &watch).unwrap();
    assert_eq!(renamed.len(), 1);
    assert_eq!(here.git.old_addresses(&here.at, &renamed), Ok(Vec::new()));

    let stranger = service(&[]);
    assert!(matches!(store.ask_name(&stranger, &here.at, &watch), Err(Trouble::Failed(_))));
    assert_eq!(store.renamed(&stranger, &here.at), []);
    assert!(stranger.old_addresses(&here.at, &renamed).is_err());
}

/// Without gh the answer to a push says it too: what a server prints beside it.
#[test]
fn a_push_brings_the_new_name() {
    let tmp = tempfile::tempdir().unwrap();
    let app = common::repo(tmp.path(), "app");
    plain(tmp.path(), &["clone", "-q", "--bare", path(&app), "far.git"]);
    let far = real(&tmp.path().join("far.git"));
    let hook = |text: &str| {
        let file = far.join("hooks").join("post-receive");
        fs::write(&file, format!("#!/bin/sh\n{text}")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        }
    };
    plain(&app, &["remote", "add", "origin", path(&far)]);
    // The remote on this disk passes for one at GitHub.
    let there = path(&far).to_owned();
    let run = move |call: &Call| {
        let mut out = run_git(call)?;
        if call.args.ends_with(&["remote", "-v"]) {
            out.stdout = out.stdout.replace(&there, "https://github.com/jane/shop.git");
        }
        Ok(out)
    };
    let here = Checkout::at(&app, Box::new(run));
    let push = |text: &str| {
        here.write("a.txt", text);
        here.commit(text);
        let to = There::new("origin", "main");
        let sent = here.git.push(&here.at, "main", &to, false, &Watch::default());
        assert_eq!(sent, Ok(Pushed::Sent));
    };
    let nobody = Gh::new(Box::new(|_: &Call| Err(Failed::Spawn)), ".");
    let said = || {
        let found = nobody.renamed(&here.git, &here.at);
        found.iter().map(Renamed::line).collect::<Vec<_>>()
    };
    push("one");
    assert_eq!(said(), Vec::<String>::new());
    let moved = "echo 'This repository moved. Please use the new location:' >&2\n";
    hook(&format!("{moved}echo '  https://github.com/jane/store.git' >&2\n"));
    push("two");
    assert_eq!(said(), ["Now called store on GitHub"]);
    // One at another host is a stranger's word, and one that says nothing is as it was.
    hook(&format!("{moved}echo '  https://evil.example/jane/store.git' >&2\n"));
    push("three");
    assert_eq!(said(), Vec::<String>::new());
}

/// A gh signed in to a GitHub with one repository, jane's, and what it is called there. Under an old name it
/// is found too. `rights`: those of whoever is signed in.
struct Hub {
    called: Mutex<String>,
    old: Mutex<Vec<String>>,
    rights: &'static str,
    /// The next rename answers so, done or not.
    says: Mutex<Option<(bool, Result<&'static str, Failed>)>>,
    calls: Mutex<Vec<String>>,
}

impl Hub {
    fn new(called: &str, rights: &'static str) -> Arc<Hub> {
        Arc::new(Hub {
            called: Mutex::new(called.into()),
            old: Mutex::default(),
            rights,
            says: Mutex::default(),
            calls: Mutex::default(),
        })
    }

    fn gh(self: &Arc<Hub>) -> Gh {
        let hub = self.clone();
        Gh::new(Box::new(move |call: &Call| hub.answer(call.args)), ".")
    }

    fn answer(&self, args: &[&str]) -> Result<Output, Failed> {
        self.calls.lock().unwrap().push(args[..3].join(" "));
        let failed = |why: &str| Output { code: 1, stderr: why.into(), ..Output::default() };
        let mut called = self.called.lock().unwrap();
        if args[1] == "view" {
            let asked = args[2].rsplit('/').next().unwrap();
            if asked != *called && !self.old.lock().unwrap().iter().any(|old| old == asked) {
                return Ok(failed("GraphQL: Could not resolve to a Repository with the name"));
            }
            let stdout = json!({
                "nameWithOwner": format!("jane/{called}"),
                "defaultBranchRef": {"name": "main"},
                "viewerPermission": self.rights,
            });
            return Ok(Output { stdout: stdout.to_string(), ..Output::default() });
        }
        let ["repo", "rename", name, "--yes", repo] = args else { panic!("{args:?}") };
        assert_eq!(*repo, format!("--repo=github.com/jane/{called}"));
        let (done, says) = self.says.lock().unwrap().take().unwrap_or((true, Ok("")));
        if done {
            self.old.lock().unwrap().push(std::mem::replace(&mut *called, (*name).to_owned()));
        }
        match says? {
            "" => Ok(Output::default()),
            why => Ok(failed(why)),
        }
    }
}

/// Who may gives the repository another name there, and the addresses here follow by what is known then:
/// nobody has to ask for that. And back.
#[test]
fn a_repository_gets_another_name_and_its_old_one_back() {
    let tmp = tempfile::tempdir().unwrap();
    let here = Checkout::new(tmp.path());
    let watch = Watch::default();
    // The address still has the name before the one it has now.
    plain(&here.dir, &["remote", "add", "origin", "https://github.com/jane/kiosk.git"]);
    let hub = Hub::new("shop", "ADMIN");
    hub.old.lock().unwrap().push("kiosk".into());
    let gh = hub.gh();
    let shop = gh.may_rename(&here.git, &here.at, &watch).unwrap().expect("it is jane's own");
    assert_eq!(shop.shown(), "jane/shop", "as it is called there now");

    let store = gh.rename(&shop, "store").unwrap();
    assert_eq!((store.shown(), &**hub.called.lock().unwrap()), ("jane/store".into(), "store"));
    let follow = || {
        let renamed = gh.renamed(&here.git, &here.at);
        let addresses = here.git.old_addresses(&here.at, &renamed).unwrap();
        here.git.set_addresses(&here.at, &addresses).unwrap();
        values(&here, "remote.origin.url")
    };
    let asked = hub.calls.lock().unwrap().len();
    assert_eq!(follow(), ["https://github.com/jane/store.git"]);
    assert_eq!(gh.renamed(&here.git, &here.at), [], "there is nothing left to follow");
    let back = gh.rename(&store, "shop").unwrap();
    assert_eq!(
        (back.shown(), follow()),
        (shop.shown(), vec!["https://github.com/jane/shop.git".into()])
    );
    assert_eq!(hub.calls.lock().unwrap().len(), asked + 1, "GitHub was asked for nothing more");
}

/// What GitHub refuses changes nothing. A call that got no answer may have done it: GitHub is asked.
#[test]
fn a_rename_that_fails_says_why_unless_it_was_done() {
    let tmp = tempfile::tempdir().unwrap();
    let here = Checkout::new(tmp.path());
    let watch = Watch::default();
    plain(&here.dir, &["remote", "add", "origin", "https://github.com/jane/shop.git"]);
    for rights in ["WRITE", "MAINTAIN", ""] {
        let gh = Hub::new("shop", rights).gh();
        assert_eq!(gh.may_rename(&here.git, &here.at, &watch), Ok(None), "{rights}");
    }
    let hub = Hub::new("shop", "ADMIN");
    let gh = hub.gh();
    let shop = gh.may_rename(&here.git, &here.at, &watch).unwrap().unwrap();
    let try_it = |done, says| {
        *hub.says.lock().unwrap() = Some((done, says));
        gh.rename(&shop, "store").map(|new| new.shown()).map_err(|why| why.line())
    };
    let taken = "HTTP 422: Validation Failed (https://api.github.com/repos/jane/shop)\n\
                 name already exists on this account";
    assert_eq!(try_it(false, Ok(taken)), Err("The name is taken on GitHub".into()));
    assert_eq!(try_it(false, Err(Failed::TimedOut)), Err("GitHub not reached".into()));
    assert_eq!(gh.renamed(&here.git, &here.at), []);
    // An option, or a name GitHub would change, never gets there.
    let calls = hub.calls.lock().unwrap().len();
    for name in ["--help", "my store", ""] {
        assert!(gh.rename(&shop, name).is_err(), "{name}");
    }
    assert_eq!(hub.calls.lock().unwrap().len(), calls);
    assert_eq!(try_it(true, Err(Failed::TimedOut)), Ok("jane/store".into()));
    assert_eq!(gh.renamed(&here.git, &here.at).len(), 1);
}
