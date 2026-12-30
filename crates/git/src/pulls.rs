//! The pull requests of many branches at once, as short as the row of each shows them: one question
//! for all of a repository's worktrees, where [`Gh::look`] takes several for the branch on screen.

use std::collections::HashSet;

use serde_json::Value;
use trunkr_core::sftp::visible_name;

use crate::checks::{State, TOLD, Tally, failures};
use crate::finish::Merged;
use crate::github::{Gh, Moves, PullRequest, Repository, Spot, Stage, Trouble, listed, pick};
use crate::run::Watch;

/// How many branches one question names.
const AT_ONCE: usize = 25;

/// What one of them is asked for. Of each name a few: a stranger's copy may use the same.
const ROW: &str = "fragment Row on PullRequest{number title state isDraft headRefOid updatedAt \
                   baseRefName headRepositoryOwner{login} \
                   commits(last:1){nodes{commit{statusCheckRollup{state}}}}}";

/// A pull request, as the row of its worktree shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowPull {
    pub repository: Repository,
    pub number: u64,
    pub title: String,
    pub stage: Stage,
    pub draft: bool,
    pub base: String,
    /// How its checks stand together. `None`: it has none.
    checks: Option<State>,
    /// The commit it is at.
    head: String,
}

/// The mark of a pull request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Open, and nothing checks it.
    Open,
    Draft,
    Runs,
    Failed,
    Passed,
    Merged,
    Closed,
}

impl RowPull {
    pub fn mark(&self) -> Mark {
        match (self.stage, self.checks) {
            (Stage::Merged, _) => Mark::Merged,
            (Stage::Closed, _) => Mark::Closed,
            (_, Some(State::Running)) => Mark::Runs,
            (_, Some(State::Failed)) => Mark::Failed,
            _ if self.draft => Mark::Draft,
            (_, Some(State::Passed)) => Mark::Passed,
            _ => Mark::Open,
        }
    }

    /// `#214: checks failed`, `#214: merged into main`.
    pub fn line(&self) -> String {
        let says = match self.mark() {
            Mark::Open => "open".to_owned(),
            Mark::Draft => "draft".to_owned(),
            Mark::Runs => "checks running".to_owned(),
            Mark::Failed => "checks failed".to_owned(),
            Mark::Passed => "checks passed".to_owned(),
            Mark::Merged => format!("merged into {}", visible_name(&self.base)),
            Mark::Closed => "closed".to_owned(),
        };
        format!("#{}: {says}", self.number)
    }

    /// The commit it was merged at.
    pub fn merged_at(&self) -> Option<&str> {
        (self.stage == Stage::Merged && !self.head.is_empty()).then_some(&self.head)
    }

    /// What finishing it here goes by. `None`: it was not merged.
    pub fn merged(&self) -> Option<Merged> {
        let (repository, base) = (self.repository.clone(), self.base.clone());
        let merged = Merged { repository, base, head: self.head.clone() };
        (self.stage == Stage::Merged).then_some(merged)
    }

    fn runs(&self) -> bool {
        self.stage == Stage::Open && self.checks == Some(State::Running)
    }
}

/// The same as the tab Git has it.
impl From<&PullRequest> for RowPull {
    fn from(pull: &PullRequest) -> RowPull {
        let tally = Tally::of(&pull.checks);
        RowPull {
            repository: pull.repository.clone(),
            number: pull.number,
            title: pull.title.clone(),
            stage: pull.stage,
            draft: pull.draft,
            base: pull.base.clone(),
            checks: match (tally.failed, tally.running, tally.passed) {
                (0, 0, 0) => None,
                (0, 0, _) => Some(State::Passed),
                (0, _, _) => Some(State::Running),
                _ => Some(State::Failed),
            },
            head: pull.head.clone(),
        }
    }
}

/// What happened to a pull request that somebody who was not looking wants to know.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum News {
    Merged,
    /// All of its checks ended.
    Passed,
    /// One did not pass. Others may still run.
    Failed,
}

/// Tells of the pull requests that were seen open what happened to them since: one that was merged, or
/// whose checks ended, before it was first seen is no news.
#[derive(Default)]
pub struct Watched {
    /// Those whose checks were seen running, by their address.
    run: HashSet<String>,
}

impl Watched {
    /// `now` is what was found, and `last` what was before.
    pub fn news(&mut self, last: Option<&RowPull>, now: &RowPull) -> Option<News> {
        let address = now.repository.pull_url(now.number);
        let same =
            last.filter(|last| last.number == now.number && last.repository == now.repository);
        match (now.stage, now.checks) {
            (Stage::Open, Some(State::Running)) => {
                self.run.insert(address);
                None
            }
            (Stage::Open, checks) => {
                let ran = self.run.remove(&address);
                let news = match checks? {
                    State::Passed => News::Passed,
                    State::Failed => News::Failed,
                    _ => return None,
                };
                ran.then_some(news)
            }
            (stage, _) => {
                self.run.remove(&address);
                let was_open = same.is_some_and(|last| last.stage == Stage::Open);
                (stage == Stage::Merged && was_open).then_some(News::Merged)
            }
        }
    }

    /// Other checks of `pull` still run: how they end is what there is to tell.
    pub fn go_on(&mut self, pull: &RowPull) {
        self.run.insert(pull.repository.pull_url(pull.number));
    }

    /// Whether the end of any checks is waited for.
    pub fn waits(&self) -> bool {
        !self.run.is_empty()
    }

    /// Only those among `found` are listed any more.
    pub fn keep(&mut self, found: &[Option<RowPull>]) {
        let listed: HashSet<String> =
            found.iter().flatten().map(|it| it.repository.pull_url(it.number)).collect();
        self.run.retain(|address| listed.contains(address));
    }
}

/// When to ask again after `now` was the answer, and `last` the one before.
pub fn moves(last: &[Option<RowPull>], now: &[Option<RowPull>]) -> Moves {
    let runs = now.iter().flatten().any(RowPull::runs);
    Moves { runs, changed: last != now, ..Moves::default() }
}

/// The question about `some` branches of one repository. Their names are variables: nothing a branch
/// is called becomes a part of it.
fn question(some: &[&Spot]) -> String {
    let every = |each: fn(usize) -> String| (0..some.len()).map(each).collect::<String>();
    let names = every(|n| format!(",$b{n}:String!"));
    let asks = every(|n| {
        format!(
            "b{n}:pullRequests(headRefName:$b{n},first:10,\
             orderBy:{{field:UPDATED_AT,direction:DESC}}){{nodes{{...Row}}}}"
        )
    });
    format!(
        "query TrunkrRows($owner:String!,$name:String!{names}){{\
         repository(owner:$owner,name:$name){{{asks}}}}}{ROW}"
    )
}

/// The pull request of `spot`'s branch among `nodes`.
fn pull_of(nodes: &Value, spot: &Spot, repository: &Repository) -> Option<RowPull> {
    let number = pick(&listed(nodes), spot)?;
    let node = nodes.as_array()?.iter().find(|it| it["number"].as_u64() == Some(number))?;
    let text = |key: &str| node[key].as_str().unwrap_or_default().to_owned();
    let rollup = &node["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"];
    Some(RowPull {
        repository: repository.clone(),
        number,
        title: text("title"),
        stage: Stage::parse(&text("state")),
        draft: node["isDraft"].as_bool().unwrap_or(false),
        base: text("baseRefName"),
        checks: match rollup.as_str() {
            Some("SUCCESS") => Some(State::Passed),
            Some("FAILURE" | "ERROR") => Some(State::Failed),
            Some("PENDING" | "EXPECTED") => Some(State::Running),
            _ => None,
        },
        head: text("headRefOid"),
    })
}

impl Gh {
    /// All there is to know of `pull`.
    pub fn whole(&self, pull: &RowPull, watch: &Watch) -> Result<PullRequest, Trouble> {
        self.view(&pull.repository, pull.number, watch)
    }

    /// What an agent is told of the checks of `pull` that failed: their names, and the ends of the logs
    /// of the first ones.
    pub fn told(&self, pull: &PullRequest, watch: &Watch) -> Result<String, Trouble> {
        let failed = pull.failed();
        let mut logs = Vec::new();
        for check in failed.iter().take(TOLD) {
            logs.push(match check.job {
                Some(job) => match self.log(&pull.repository, job, watch) {
                    Ok(log) => Some(log),
                    // Its name says something too.
                    Err(Trouble::Failed(_) | Trouble::NoAccess(_)) => None,
                    Err(why) => return Err(why),
                },
                None => None,
            });
        }
        Ok(failures(pull.number, &pull.branch, &failed, &logs))
    }

    /// The pull request of each of `spots`, `None` where it has none. One call for a repository
    /// with up to [`AT_ONCE`] of them.
    pub fn pulls(&self, spots: &[Spot], watch: &Watch) -> Result<Vec<Option<RowPull>>, Trouble> {
        let mut found: Vec<Option<RowPull>> = vec![None; spots.len()];
        let mut bases: Vec<&Repository> = Vec::new();
        for base in spots.iter().flat_map(|spot| &spot.bases) {
            if !bases.contains(&&base.repository) {
                bases.push(&base.repository);
            }
        }
        let (mut answered, mut refused) = (false, None);
        for base in bases {
            if !self.is_github(base, watch)? {
                continue;
            }
            let of_base = |spot: &Spot| spot.bases.iter().any(|it| it.repository == *base);
            let left: Vec<usize> =
                (0..spots.len()).filter(|&n| found[n].is_none() && of_base(&spots[n])).collect();
            for some in left.chunks(AT_ONCE) {
                let asked: Vec<&Spot> = some.iter().map(|&n| &spots[n]).collect();
                match self.pulls_in(base, &asked, watch) {
                    Ok(pulls) => {
                        answered = true;
                        some.iter().zip(pulls).for_each(|(&n, pull)| found[n] = pull);
                    }
                    // Somebody else's: the user's own is asked too.
                    Err(no @ Trouble::NoAccess(_)) => {
                        refused = Some(no);
                        break;
                    }
                    Err(trouble) => return Err(trouble),
                }
            }
        }
        match refused {
            Some(refused) if !answered => Err(refused),
            _ => Ok(found),
        }
    }

    fn pulls_in(
        &self,
        base: &Repository,
        spots: &[&Spot],
        watch: &Watch,
    ) -> Result<Vec<Option<RowPull>>, Trouble> {
        let mut fields = vec![
            format!("query={}", question(spots)),
            format!("owner={}", base.owner),
            format!("name={}", base.name),
        ];
        fields.extend(spots.iter().enumerate().map(|(n, spot)| format!("b{n}={}", spot.branch)));
        let host = format!("--hostname={}", base.host());
        let mut args = vec!["api", "graphql", &host];
        for field in &fields {
            args.extend(["--raw-field", field]);
        }
        let answer = self.json(base, &args, watch)?;
        let all = &answer["data"]["repository"];
        if !all.is_object() {
            return Err(Trouble::NoAccess(base.shown()));
        }
        let of = |(n, spot): (usize, &&Spot)| pull_of(&all[format!("b{n}")]["nodes"], spot, base);
        Ok(spots.iter().enumerate().map(of).collect())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::json;

    use super::*;
    use crate::github::{addresses, spot};
    use crate::run::Output;

    fn node(number: u64, state: &str, head: &str, owner: &str, checks: Option<&str>) -> Value {
        let rollup = checks.map(|state| json!({"state": state}));
        json!({"number": number, "title": "T", "state": state, "isDraft": false, "headRefOid": head,
               "updatedAt": "2026-12-30", "baseRefName": "main",
               "headRepositoryOwner": {"login": owner},
               "commits": {"nodes": [{"commit": {"statusCheckRollup": rollup}}]}})
    }

    fn spots(names: &[&str]) -> Vec<Spot> {
        let remotes = "origin\thttps://github.com/acme/shop.git (fetch)\n\
                       origin\thttps://github.com/acme/shop.git (push)\n";
        let of =
            |name: &&str| spot(&addresses(remotes), "origin", name, vec!["1a".into()]).unwrap();
        names.iter().map(of).collect()
    }

    /// What happened while it was watched is told once: its merge, and the end of checks seen running.
    #[test]
    fn only_what_happened_since_is_news() {
        let of = |state: &str, checks: Option<&str>| {
            let nodes = json!([node(3, state, "1a", "acme", checks)]);
            pull_of(&nodes, &spots(&["x"])[0], &spots(&["x"])[0].head).unwrap()
        };
        let runs = of("OPEN", Some("PENDING"));
        let (passed, failed) = (of("OPEN", Some("SUCCESS")), of("OPEN", Some("FAILURE")));
        let merged = of("MERGED", Some("SUCCESS"));
        let mut watched = Watched::default();
        assert_eq!(watched.news(None, &merged), None, "merged before the first look");
        assert_eq!(watched.news(None, &passed), None);
        assert_eq!(watched.news(Some(&passed), &runs), None);
        assert!(watched.waits());
        assert_eq!(watched.news(Some(&runs), &passed), Some(News::Passed));
        assert_eq!(watched.news(Some(&passed), &passed), None, "once");
        assert_eq!(watched.news(Some(&passed), &runs), None);
        assert_eq!(watched.news(Some(&runs), &failed), Some(News::Failed));
        watched.go_on(&failed);
        assert_eq!(watched.news(Some(&failed), &failed), Some(News::Failed), "others still ran");
        assert_eq!(watched.news(Some(&failed), &merged), Some(News::Merged));
        watched.go_on(&failed);
        watched.keep(&[None, Some(passed)]);
        assert!(watched.waits());
        watched.keep(&[None]);
        assert!(!watched.waits());
        assert_eq!(merged.merged().unwrap().head, "1a");
        assert_eq!(runs.merged(), None);
    }

    /// All of a repository's branches go into one question, a name never into its text, and each has
    /// the pull request of its own branch at its own commit.
    #[test]
    fn one_question_tells_the_pull_request_of_every_branch() {
        let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
        let seen = calls.clone();
        let answer = json!({"data": {"repository": {
            "b0": {"nodes": [node(7, "OPEN", "ff", "stranger", None),
                             node(3, "OPEN", "2b", "acme", Some("PENDING"))]},
            "b1": {"nodes": [node(5, "MERGED", "1a", "acme", Some("SUCCESS"))]},
            "b2": {"nodes": [node(2, "MERGED", "0c", "acme", Some("SUCCESS"))]},
            "b3": {"nodes": []}}}});
        let gh = Gh::new(
            Box::new(move |call| {
                seen.lock().unwrap().push(call.args.iter().map(|a| a.to_string()).collect());
                Ok(Output { stdout: answer.to_string(), ..Output::default() })
            }),
            ".",
        );
        let spots = spots(&["feat/x", "done", "again", "x\"){evil"]);
        let found = gh.pulls(&spots, &Watch::default()).unwrap();
        let says: Vec<Option<String>> =
            found.iter().map(|it| it.as_ref().map(RowPull::line)).collect();
        let line = |text: &str| Some(text.to_owned());
        assert_eq!(says, [line("#3: checks running"), line("#5: merged into main"), None, None]);
        assert_eq!(found[1].as_ref().unwrap().merged_at(), Some("1a"));
        assert_eq!(moves(&[], &found), Moves { runs: true, changed: true, ..Moves::default() });
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(!calls[0][4].contains("evil") && calls[0].contains(&"b3=x\"){evil".to_owned()));
    }
}
