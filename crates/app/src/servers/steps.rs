//! The steps under way on a server that may take minutes. While there is one, its server stays
//! connected; and one that waits for another's end can say for which.

use std::sync::{Arc, Mutex, PoisonError};

use trunkr_git::run::Call;

/// One of them.
struct Step {
    id: u64,
    what: &'static str,
    /// Where its program runs.
    folder: String,
    /// The worktree it makes or takes away.
    worktree: Option<String>,
    /// The connection it goes over, once that is known.
    on: Option<usize>,
    /// It has its turn there.
    runs: bool,
}

#[derive(Default)]
struct List {
    last: u64,
    all: Vec<Step>,
    /// It changed since somebody looked ([`Steps::moved`]).
    moved: bool,
}

/// All of a server.
#[derive(Clone, Default)]
pub struct Steps(Arc<Mutex<List>>);

/// Holds a step's place on the list until it is over.
pub struct Under {
    of: Steps,
    id: u64,
    /// Whether it is over soon as a rule, and runs none of the repository's hooks.
    pub is_short: bool,
}

impl Steps {
    fn with<T>(&self, of: impl FnOnce(&mut List) -> T) -> T {
        of(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn begin(&self, call: &Call) -> Under {
        let (what, verb) = named(call.args);
        // No branch begins with a `/`, and nothing else on that line does.
        let path = || call.args.iter().find(|arg| arg.starts_with('/')).map(|p| (*p).to_owned());
        let worktree = (verb == "worktree").then(path).flatten();
        let id = self.with(|list| {
            list.last += 1;
            let (id, folder) = (list.last, call.cwd.to_owned());
            list.all.push(Step { id, what, folder, worktree, on: None, runs: false });
            id
        });
        Under { of: self.clone(), id, is_short: what == STAGING }
    }

    pub fn any(&self) -> bool {
        self.with(|list| !list.all.is_empty())
    }

    /// Whether what [`Self::waits_for`] says may be another thing than at the last call of this.
    pub fn moved(&self) -> bool {
        self.with(|list| std::mem::take(&mut list.moved))
    }

    /// What the step on `folder`, a checkout's or that of a worktree which is made or taken away,
    /// waits for: what that is called, and where it runs.
    pub fn waits_for(&self, folder: &str) -> Option<(&'static str, String)> {
        self.with(|List { all, .. }| {
            let ours = |step: &&Step| step.worktree.as_deref().unwrap_or(&step.folder) == folder;
            let on = all.iter().filter(ours).find(|step| !step.runs)?.on?;
            let first = all.iter().find(|step| step.runs && step.on == Some(on))?;
            Some((first.what, first.folder.clone()))
        })
    }
}

impl Under {
    fn change(&self, to: impl FnOnce(&mut Step)) {
        self.of.with(|list| {
            list.moved = true;
            list.all.iter_mut().find(|step| step.id == self.id).map(to);
        });
    }

    /// It goes over `runner`, and waits for its turn there.
    pub fn goes_over<T>(&self, runner: &Arc<T>) {
        self.change(|step| step.on = Some(Arc::as_ptr(runner).cast::<()>() as usize));
    }

    pub fn runs(&self) {
        self.change(|step| step.runs = true);
    }
}

impl Drop for Under {
    fn drop(&mut self) {
        self.of.with(|list| {
            list.moved = true;
            list.all.retain(|step| step.id != self.id);
        });
    }
}

const STAGING: &str = "the staging";

/// What the user knows git's or gh's `args` as, and git's own word for it.
fn named<'a>(args: &[&'a str]) -> (&'static str, &'a str) {
    let mut words = args.iter().copied();
    let verb = loop {
        match words.next() {
            Some("-c") => _ = words.next(),
            Some(option) if option.starts_with('-') => {}
            verb => break verb.unwrap_or_default(),
        }
    };
    let what = match (verb, words.next().unwrap_or_default()) {
        ("push", _) => "the push",
        ("fetch", _) => "the fetch",
        ("merge", "--ff-only") => "the pull",
        ("commit", _) => "the commit",
        ("add" | "reset" | "rm", _) => STAGING,
        ("checkout", _) => "the branch switch",
        ("stash", _) => "changes to be put aside",
        ("merge", _) => "the merge",
        ("rebase", _) => "the rebase",
        ("worktree", "add") => "the new worktree",
        ("worktree", _) => "the removal of a worktree",
        ("run", _) => "a log from GitHub",
        _ => "another step",
    };
    (what, verb)
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_git::run::HOOKS;

    #[test]
    fn a_step_that_waits_names_the_one_before_it() {
        let (steps, first, second) = (Steps::default(), Arc::new(1), Arc::new(2));
        let begin = |args: &[&str], folder: &str| steps.begin(&Call::new(args, folder, &HOOKS));
        let push = begin(&["-c", "core.fsmonitor=", "push", "--porcelain"], "/srv/shop");
        push.goes_over(&second);
        let commit = begin(&["commit", "-F", "-"], "/srv/api");
        assert_eq!(steps.waits_for("/srv/api"), None, "it has no way there yet");
        commit.goes_over(&second);
        assert_eq!(steps.waits_for("/srv/api"), None, "nothing runs before it");
        push.runs();
        let for_push = Some(("the push", "/srv/shop".to_owned()));
        assert_eq!(steps.waits_for("/srv/api"), for_push);
        assert_eq!(steps.waits_for("/srv/shop"), None);
        // Another worktree of the project that pushes is no word about the push.
        let args = ["worktree", "add", "-b", "fix/login", "--", "/srv/shop-fix-login", "main"];
        let made = begin(&args, "/srv/shop");
        made.goes_over(&second);
        assert_eq!(steps.waits_for("/srv/shop-fix-login"), for_push);
        assert_eq!(steps.waits_for("/srv/shop"), None);
        // What goes over the other connection does not wait for this one.
        let stage = begin(&["--literal-pathspecs", "add", "-A"], "/srv/web");
        stage.goes_over(&first);
        assert_eq!(steps.waits_for("/srv/web"), None);
        assert!(stage.is_short && !push.is_short && !commit.is_short && !made.is_short);
        drop(push);
        commit.runs();
        assert_eq!(steps.waits_for("/srv/api"), None);
        assert_eq!(
            steps.waits_for("/srv/shop-fix-login"),
            Some(("the commit", "/srv/api".to_owned()))
        );
        drop((commit, made, stage));
        assert!(!steps.any());
    }
}
