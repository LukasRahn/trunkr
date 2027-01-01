//! A repository at GitHub: told by the addresses of its remotes, and asked through `gh`, GitHub's own
//! program.
//!
//! An address may carry a sign-in and may name any host. So nothing of it is kept or opened but a
//! host, an owner and a name of plain letters, and every link is built from these.
//!
//! git and gh stay apart. What the repository knows is asked of git, behind the trust gate
//! ([`Git::spot`], [`Git::proposal`]). gh runs in no repository and is told by name which one is meant
//! ([`Gh`]). Its sign-in is its own: nothing here reads, keeps or shows it. What it answers is written
//! by a server, so it is shown and never followed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::sftp::visible_name;
use trunkr_core::workspace_files::read_file;

use crate::checks::{Check, Job, Log, State, Tally, checks};
use crate::folder_move::RENAMING;
use crate::graph::Oid;
use crate::remote::{Standing, There};
use crate::run::{
    Call, Failed, GH, GH_LOG, GH_WRITE, LOCAL, Output, Run, SCAN, Watch, one_line, run_gh,
};
use crate::service::{Disk, Git, RepoAt, failure, not_run};

mod renamed;

pub use renamed::{ELSEWHERE, Readdress, Renamed, name_problem};

const GITHUB: &str = "github.com";

/// A repository at GitHub, or at a host that may run one of its own.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Repository {
    host: String,
    pub(crate) owner: String,
    pub(crate) name: String,
}

/// Whether `part` can be a host, an owner or a name.
fn is_plain(part: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"._-".contains(&byte);
    !matches!(part, "" | "." | "..") && !part.starts_with('-') && part.bytes().all(plain)
}

/// A remote of a repository that is one at GitHub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    /// `origin`.
    name: String,
    repository: Repository,
}

impl Repository {
    /// What a remote's address names: `https://github.com/owner/name.git`,
    /// `git@github.com:owner/name.git` or `ssh://git@github.com/owner/name`, also through a host
    /// alias `github.com-work` of the user's ssh settings, and the same at another host. `None`: none
    /// of these.
    pub fn parse(address: &str) -> Option<Repository> {
        let (host, path, ssh) = if let Some(rest) = address.strip_prefix("https://") {
            let (host, path) = rest.split_once('/')?;
            (host, path, false)
        } else if let Some(rest) = address.strip_prefix("ssh://") {
            let (host, path) = rest.split_once('/')?;
            (host.rsplit_once(':').map_or(host, |(host, _)| host), path, true)
        } else {
            let (host, path) = address.split_once(':')?;
            // Another protocol, or a path on this computer.
            if path.starts_with("//") {
                return None;
            }
            (host, path, true)
        };
        let mut host = host.rsplit('@').next()?.to_ascii_lowercase();
        if ssh && (host == "ssh.github.com" || host.starts_with("github.com-")) {
            host = GITHUB.into();
        }

        // One letter is a drive.
        if host.len() < 2 || !is_plain(&host) {
            return None;
        }
        let path = path.trim_matches('/');
        let (owner, name) = path.strip_suffix(".git").unwrap_or(path).split_once('/')?;
        let both = is_plain(owner) && is_plain(name);
        both.then(|| Repository { host, owner: owner.into(), name: name.into() })
    }

    /// Whether these parts name it: GitHub takes them in any case.
    pub(crate) fn is(&self, host: &str, owner: &str, name: &str) -> bool {
        let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
        same(&self.host, host) && same(&self.owner, owner) && same(&self.name, name)
    }

    fn same(&self, other: &Repository) -> bool {
        self.is(&other.host, &other.owner, &other.name)
    }

    /// At github.com, not at a company's own.
    fn is_public(&self) -> bool {
        self.host == GITHUB
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// `owner/name`.
    pub fn shown(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The one of the same owner that is called `name`.
    pub fn called(&self, name: &str) -> Repository {
        Repository { name: name.to_owned(), ..self.clone() }
    }

    /// As gh takes it: with its host, so none of gh's settings names another.
    pub fn arg(&self) -> String {
        format!("{}/{}/{}", self.host, self.owner, self.name)
    }

    pub fn commit_url(&self, id: Oid) -> String {
        format!("https://{}/commit/{id}", self.arg())
    }

    pub fn pull_url(&self, number: u64) -> String {
        format!("https://{}/pull/{number}", self.arg())
    }
}

/// What the two addresses of a remote name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Addresses {
    pub(crate) remote: String,
    fetch: Option<Repository>,
    push: Option<Repository>,
}

impl Git {
    /// The remotes that are at github.com, `origin` first.
    pub fn github_remotes(&self, at: &RepoAt) -> Result<Vec<Remote>, String> {
        Ok(remotes(self.addresses(at)?))
    }

    /// The remote `repository` is known by here, `origin` before another.
    pub(crate) fn remote_of(
        &self,
        at: &RepoAt,
        repository: &Repository,
    ) -> Result<Option<String>, String> {
        let is = |it: &Addresses| it.fetch.as_ref().is_some_and(|it| it.same(repository));
        let mut found = self.addresses(at)?;
        found.retain(is);
        found.sort_by_key(|it| it.remote != "origin");
        Ok(found.into_iter().next().map(|it| it.remote))
    }

    fn addresses(&self, at: &RepoAt) -> Result<Vec<Addresses>, String> {
        self.gate(&at.root)?;
        let out = self.run(&Call::new(&["remote", "-v"], &at.root, &LOCAL)).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git remote failed"));
        }
        Ok(addresses(&out.stdout))
    }

    /// The page of a commit: at the first of `remotes` that is known to have it.
    pub fn commit_page(&self, at: &RepoAt, remotes: &[Remote], id: Oid) -> Result<String, String> {
        self.gate(&at.root)?;
        let contains = format!("--contains={id}");
        let args = ["for-each-ref", "--format=%(refname)", &contains, "refs/remotes"];
        let out = self.run(&Call::new(&args, &at.root, &SCAN)).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git for-each-ref failed"));
        }
        let has_it = |remote: &&Remote| {
            let refs = format!("refs/remotes/{}/", remote.name);
            out.stdout.lines().any(|line| line.starts_with(&refs))
        };
        let remote = remotes.iter().find(has_it).ok_or("Not on GitHub yet. Push it first")?;
        Ok(remote.repository.commit_url(id))
    }

    /// Where the branch that goes to `to` has its pull request. `head`: the commit it is at here.
    /// `None`: that remote names no repository a pull request could be in.
    pub fn spot(&self, at: &RepoAt, to: &There, head: &str) -> Result<Option<Spot>, String> {
        let addresses = self.addresses(at)?;
        let id = ["for-each-ref", "--format=%(objectname)", &to.full];
        let out = self.run(&Call::new(&id, &at.root, &LOCAL)).map_err(not_run)?;
        let there = out.stdout.trim();
        let tips = [head, there].into_iter().filter(|tip| !tip.is_empty()).map(str::to_owned);
        let remote = to.remote.as_deref().unwrap_or_default();
        Ok(spot(&addresses, remote, &to.name, tips.collect()))
    }

    /// What a new pull request of `branch`, the one checked out, into `base` of `remote` could say.
    pub fn proposal(
        &self,
        at: &RepoAt,
        remote: &str,
        base: &str,
        branch: &str,
    ) -> Result<Proposal, String> {
        self.gate(&at.root)?;
        let range = format!("refs/remotes/{remote}/{base}..refs/heads/{branch}");
        let args = ["log", "--max-count=50", "-z", "--format=%s%x00%b", &range, "--"];
        let out = self.run(&Call::new(&args, &at.root, &SCAN)).map_err(not_run)?;
        // The base was never fetched, for example. Nothing is known then of what it would bring.
        let commits = (out.code == 0).then(|| commits(&out.stdout));
        let mut proposal = proposal(branch, commits.as_deref());
        if proposal.text.is_empty() && at.disk == Disk::Here {
            proposal.text = template(Path::new(&at.root)).unwrap_or_default();
        }
        Ok(proposal)
    }

    /// The branches of `remote`, the one with the newest commit first.
    pub fn branches_at(&self, at: &RepoAt, remote: &str) -> Result<Vec<String>, String> {
        let all = self.branches(&at.root)?.all.into_iter();
        let there = all.filter(|branch| branch.remote.as_deref() == Some(remote));
        Ok(there.map(|branch| branch.name).collect())
    }
}

/// `git remote -v`: `origin TAB address (fetch)`, and a line for `(push)`.
pub(crate) fn addresses(listed: &str) -> Vec<Addresses> {
    let mut found: Vec<Addresses> = Vec::new();
    for line in listed.lines() {
        let Some((name, rest)) = line.split_once('\t') else { continue };
        let at = found.iter().position(|it| it.remote == name).unwrap_or_else(|| {
            found.push(Addresses { remote: name.to_owned(), fetch: None, push: None });
            found.len() - 1
        });
        // Of several addresses to push to the first counts.
        if let Some((address, _)) = rest.split_once(" (fetch)") {
            found[at].fetch = Repository::parse(address);
        } else if let Some((address, _)) = rest.split_once(" (push)") {
            found[at].push = found[at].push.take().or_else(|| Repository::parse(address));
        }
    }
    found
}

fn remotes(addresses: Vec<Addresses>) -> Vec<Remote> {
    let public = |it: Addresses| {
        let repository = it.fetch.filter(Repository::is_public)?;
        Some(Remote { name: it.remote, repository })
    };
    let mut found: Vec<Remote> = addresses.into_iter().filter_map(public).collect();
    found.sort_by_key(|remote| remote.name != "origin");
    found
}

/// Where a branch's pull request is looked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spot {
    /// Where the branch is pushed to, and its name there.
    pub head: Repository,
    pub branch: String,
    /// The commits it is at: here, and as far as known at the remote.
    tips: Vec<String>,
    /// Where it would be taken in, the first choice first.
    pub bases: Vec<Base>,
}

impl Spot {
    /// The commit the branch is at at the remote, as far as known here.
    pub(crate) fn at_remote(&self) -> Option<&str> {
        self.tips.get(1).map(String::as_str)
    }
}

/// A repository a branch is taken in at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Base {
    /// The remote it is known by here.
    pub remote: String,
    pub repository: Repository,
}

/// A copy of somebody else's repository has that one as the remote `upstream`: it is asked first.
pub(crate) fn spot(
    addresses: &[Addresses],
    remote: &str,
    branch: &str,
    tips: Vec<String>,
) -> Option<Spot> {
    let of = |name: &str| addresses.iter().find(|it| it.remote == name);
    let head = of(remote)?.push.clone()?;
    let mut bases = vec![Base { remote: remote.to_owned(), repository: head.clone() }];
    let upstream = of("upstream").and_then(|it| it.fetch.clone());
    if let Some(repository) = upstream.filter(|it| it.host == head.host && !it.same(&head)) {
        bases.insert(0, Base { remote: "upstream".into(), repository });
    }
    Some(Spot { head, branch: branch.to_owned(), tips, bases })
}

/// What a new pull request says at first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Proposal {
    pub title: String,
    pub text: String,
    /// How many commits it would bring, 50 at most. `None`: nobody knows here.
    pub commits: Option<usize>,
}

/// A commit's subject and the rest of its message.
type Said = (String, String);

/// `log -z --format=%s%x00%b`.
fn commits(out: &str) -> Vec<Said> {
    let fields: Vec<&str> = out.split('\0').collect();
    let (records, _) = fields.as_chunks::<2>();
    records.iter().map(|[subject, body]| (subject.to_string(), body.trim().to_owned())).collect()
}

/// One commit says it itself. Several are listed, under the branch's name as words. The newest comes
/// first in `commits`.
fn proposal(branch: &str, commits: Option<&[Said]>) -> Proposal {
    let count = commits.map(<[Said]>::len);
    let (title, text) = match commits {
        Some([(subject, body)]) => (subject.clone(), body.clone()),
        Some(several) => {
            let lines: Vec<String> =
                several.iter().rev().map(|(subject, _)| format!("- {subject}")).collect();
            (as_words(branch), lines.join("\n"))
        }
        None => (as_words(branch), String::new()),
    };
    Proposal { title, text, commits: count }
}

/// `feat/login-form` reads "Login form".
fn as_words(branch: &str) -> String {
    let words = branch.rsplit('/').next().unwrap_or(branch).replace(['-', '_'], " ");
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => branch.to_owned(),
    }
}

/// The text the repository wants a pull request to begin with.
pub(crate) fn template(root: &Path) -> Option<String> {
    let places = [
        ".github/pull_request_template.md",
        ".github/PULL_REQUEST_TEMPLATE.md",
        "pull_request_template.md",
        "PULL_REQUEST_TEMPLATE.md",
    ];
    let text = places.iter().find_map(|place| read_file(root, place).ok())?.content;
    Some(text.trim_start_matches('\u{feff}').replace("\r\n", "\n").trim_end().to_owned())
}

/// Why GitHub gave no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// There is no gh on this computer.
    NoGh,
    /// gh is not signed in to this host.
    SignedOut(String),
    /// The repository is not there for who is signed in.
    NoAccess(String),
    /// Nothing is asked before then, in milliseconds since 1970.
    Limited(u64),
    Offline,
    /// The user ended it.
    Cancelled,
    /// What gh or git said.
    Failed(String),
}

impl Trouble {
    pub fn line(&self) -> String {
        match self {
            Trouble::NoGh => "GitHub CLI not found".into(),
            Trouble::SignedOut(_) => "Not signed in to GitHub".into(),
            Trouble::NoAccess(repository) => format!("No access to {repository}"),
            Trouble::Limited(_) => "GitHub limits requests".into(),
            Trouble::Offline => "GitHub not reached".into(),
            Trouble::Cancelled => "Cancelled".into(),
            Trouble::Failed(why) => why.clone(),
        }
    }
}

/// What gh and the system say when the network is the reason.
const NO_NETWORK: [&str; 10] = [
    "error connecting to",
    "dial tcp",
    "no such host",
    "connection refused",
    "connection reset",
    "network is unreachable",
    "timeout",
    "timed out",
    "proxyconnect",
    ": eof",
];

/// How long nothing is asked once GitHub said that it was too much.
const PAUSE_MS: u64 = 15 * 60 * 1000;

/// Reads why a call to `repository` failed.
fn trouble(out: &Output, repository: &Repository, now: u64) -> Trouble {
    let said = out.stderr.to_lowercase();
    let has = |words: &str| said.contains(words);
    if has("rate limit") {
        Trouble::Limited(now + PAUSE_MS)
    } else if out.code == 4 || has("gh auth login") || has("http 401") {
        Trouble::SignedOut(repository.host.clone())
    } else if has("could not resolve to a repository") {
        Trouble::NoAccess(repository.shown())
    } else if NO_NETWORK.iter().any(|words| has(words)) {
        Trouble::Offline
    } else if has("name already exists") {
        Trouble::Failed("The name is taken on GitHub".into())
    } else {
        // The first line says it, what follows is advice for the command line.
        let line = out.stderr.lines().map(str::trim).find(|line| !line.is_empty());
        let line = line.unwrap_or("gh failed").trim_start_matches(['X', '!', '\u{2717}', ' ']);
        Trouble::Failed(one_line(line.strip_prefix("GraphQL: ").unwrap_or(line)))
    }
}

/// What a repository allows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rules {
    pub default_branch: String,
    archived: bool,
    /// The ways a pull request is merged there.
    pub ways: Vec<Way>,
    /// Whoever is signed in may merge.
    may_write: bool,
    /// They may give it another name.
    may_rename: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Squash,
    Merge,
    Rebase,
}

impl Way {
    fn flag(self) -> &'static str {
        match self {
            Way::Squash => "--squash",
            Way::Merge => "--merge",
            Way::Rebase => "--rebase",
        }
    }
}

fn rules(answer: &Value) -> Rules {
    let yes = |key: &str| answer[key].as_bool().unwrap_or(false);
    let ways = [
        (Way::Squash, "squashMergeAllowed"),
        (Way::Merge, "mergeCommitAllowed"),
        (Way::Rebase, "rebaseMergeAllowed"),
    ];
    let default = answer["defaultBranchRef"]["name"].as_str().filter(|name| !name.is_empty());
    let rights = answer["viewerPermission"].as_str().unwrap_or_default();
    Rules {
        default_branch: default.unwrap_or("main").to_owned(),
        archived: yes("isArchived"),
        ways: ways.into_iter().filter(|(_, key)| yes(key)).map(|(way, _)| way).collect(),
        // Without a word GitHub decides.
        may_write: !matches!(rights, "READ" | "TRIAGE" | "NONE"),
        may_rename: rights == "ADMIN" && !yes("isArchived"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Open,
    Merged,
    Closed,
}

impl Stage {
    pub(crate) fn parse(word: &str) -> Stage {
        match word {
            "OPEN" => Stage::Open,
            "MERGED" => Stage::Merged,
            _ => Stage::Closed,
        }
    }
}

/// Whether GitHub would merge it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ready {
    Yes,
    /// GitHub has not found out yet.
    Unknown,
    Blocked,
    Behind,
    Conflicts,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequest {
    /// Where it is taken in.
    pub repository: Repository,
    pub number: u64,
    pub title: String,
    pub stage: Stage,
    pub draft: bool,
    /// The commit it was at when it was read.
    pub(crate) head: String,
    pub branch: String,
    pub base: String,
    ready: Ready,
    /// "Approved", "Review needed". `None`: nobody has to.
    pub review: Option<&'static str>,
    pub checks: Vec<Check>,
    /// When something happened to it last, a comment too.
    pub updated: String,
}

/// Whether it can be merged is not known yet.
pub const STILL_CHECKING: &str = "GitHub is still checking";

/// What can be done to have a pull request merged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Merge {
    /// It can be merged now.
    Now,
    /// It says itself that it is not finished.
    Draft,
    /// Not now, and why.
    Not(String),
}

impl PullRequest {
    pub fn url(&self) -> String {
        self.repository.pull_url(self.number)
    }

    pub fn failed(&self) -> Vec<&Check> {
        self.checks.iter().filter(|check| check.state == State::Failed).collect()
    }

    /// `to_push`: how many commits here it does not have.
    pub fn merge(&self, rules: &Rules, to_push: u32) -> Merge {
        let not = |why: &str| Merge::Not(why.to_owned());
        let base = visible_name(&self.base);
        match self.ready {
            _ if self.draft => Merge::Draft,
            _ if rules.archived => not("The repository is archived"),
            _ if !rules.may_write => not("You may not merge here"),
            _ if to_push == 1 => not("Push 1 commit first"),
            _ if to_push > 1 => Merge::Not(format!("Push {to_push} commits first")),
            Ready::Conflicts => Merge::Not(format!("Conflicts with {base}")),
            Ready::Blocked => not("Blocked by the branch rules"),
            Ready::Behind => Merge::Not(format!("{base} has new commits")),
            Ready::Unknown => not(STILL_CHECKING),
            Ready::Yes if rules.ways.is_empty() => not("No way to merge is allowed here"),
            Ready::Yes => Merge::Now,
        }
    }

    /// Whether it waits for what is new in its base.
    pub fn is_behind(&self) -> bool {
        self.stage == Stage::Open && matches!(self.ready, Ready::Behind | Ready::Conflicts)
    }

    /// What speaks against merging it now, though GitHub would.
    pub fn doubts(&self) -> Option<String> {
        let tally = Tally::of(&self.checks);
        let count = |n: usize, one: &str, more: &str| match n {
            0 => None,
            1 => Some(format!("1 check {one}")),
            n => Some(format!("{n} checks {more}")),
        };
        let parts = [
            count(tally.failed, "failed", "failed"),
            count(tally.running, "is still running", "are still running"),
        ];
        let said: Vec<String> = parts.into_iter().flatten().collect();
        (!said.is_empty()).then(|| format!("{}.", said.join(", ")))
    }

    /// Whether to ask again soon: GitHub is still finding out whether it can be merged.
    pub fn is_unsettled(&self) -> bool {
        self.stage == Stage::Open && !self.draft && self.ready == Ready::Unknown
    }

    pub fn runs(&self) -> bool {
        self.stage == Stage::Open && self.checks.iter().any(|check| check.state == State::Running)
    }
}

/// What came of a merge GitHub was asked for ([`Gh::merge`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taken {
    Merged,
    /// It is open still: the branch it goes into has a merge queue.
    Queued,
    /// GitHub took it, and could not be asked what became of it.
    Sent,
}

const VIEW: &str = "number,title,state,isDraft,headRefOid,headRefName,baseRefName,mergeable,\
                    mergeStateStatus,reviewDecision,statusCheckRollup,updatedAt";

fn pull_request(answer: &Value, repository: &Repository) -> Option<PullRequest> {
    let text = |key: &str| answer[key].as_str().unwrap_or_default();
    let ready = match (text("mergeable"), text("mergeStateStatus")) {
        ("CONFLICTING", _) | (_, "DIRTY") => Ready::Conflicts,
        (_, "CLEAN" | "HAS_HOOKS" | "UNSTABLE") => Ready::Yes,
        (_, "BLOCKED") => Ready::Blocked,
        (_, "BEHIND") => Ready::Behind,
        _ => Ready::Unknown,
    };
    Some(PullRequest {
        repository: repository.clone(),
        number: answer["number"].as_u64()?,
        title: text("title").to_owned(),
        stage: Stage::parse(text("state")),
        draft: answer["isDraft"].as_bool().unwrap_or(false),
        head: text("headRefOid").to_owned(),
        branch: text("headRefName").to_owned(),
        base: text("baseRefName").to_owned(),
        ready,
        review: match text("reviewDecision") {
            "APPROVED" => Some("Approved"),
            "CHANGES_REQUESTED" => Some("Changes requested"),
            "REVIEW_REQUIRED" => Some("Review needed"),
            _ => None,
        },
        checks: checks(&answer["statusCheckRollup"], repository),
        updated: text("updatedAt").to_owned(),
    })
}

/// A pull request as a list has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Listed {
    pub(crate) number: u64,
    stage: Stage,
    head: String,
    owner: String,
    updated: String,
}

pub(crate) fn listed(answer: &Value) -> Vec<Listed> {
    let one = |it: &Value| {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        Some(Listed {
            number: it["number"].as_u64()?,
            stage: Stage::parse(it["state"].as_str()?),
            head: text(&it["headRefOid"]),
            owner: text(&it["headRepositoryOwner"]["login"]),
            updated: text(&it["updatedAt"]),
        })
    };
    answer.as_array().into_iter().flatten().filter_map(one).collect()
}

/// The one of `spot`'s branch. A list goes by the branch's name alone, which a stranger's copy may have
/// too. One that is over counts only while the branch is still at its last commit: a name used
/// again must not show last year's.
pub(crate) fn pick(listed: &[Listed], spot: &Spot) -> Option<u64> {
    let own = listed.iter().filter(|it| it.owner.eq_ignore_ascii_case(&spot.head.owner));
    let mine = own.filter(|it| it.stage == Stage::Open || spot.tips.contains(&it.head));
    let best = mine.max_by(|a, b| {
        let rank = |it: &Listed| (it.stage == Stage::Open, it.updated.clone());
        rank(a).cmp(&rank(b))
    });
    best.map(|it| it.number)
}

/// A pull request to be made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct New {
    pub title: String,
    pub text: String,
    pub base: String,
    pub draft: bool,
}

/// What is asked of GitHub: the branch checked out, and where it stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub at: RepoAt,
    pub standing: Standing,
    /// The commit it is at.
    pub head: String,
}

/// What there is of a branch at GitHub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    NoGitHub,
    /// The branch everybody's work goes to.
    Default,
    /// It is not at the remote.
    Unpublished,
    /// It has no pull request.
    None(Box<Blank>),
    Pull(Box<Shown>),
}

/// A branch without a pull request, and what one would be made of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blank {
    pub spot: Spot,
    pub base: Base,
    pub rules: Rules,
    pub proposal: Proposal,
    /// The branches it could go into, the usual one first.
    pub bases: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub pull: PullRequest,
    pub rules: Rules,
    /// The branch it goes into, at the remote that is known by here. `None`: not looked up yet.
    pub from: Option<There>,
}

/// How long what a repository allows is kept.
const RULES_KEPT: Duration = Duration::from_secs(3600);

/// What GitHub said before.
#[derive(Default)]
struct Known {
    /// Whether gh is signed in to a host that is not github.com.
    hosts: HashMap<String, bool>,
    rules: HashMap<Repository, (Instant, Rules)>,
    /// What a repository that was asked for goes by, and when that was said.
    names: HashMap<Repository, (Instant, Repository)>,
    /// Nothing is asked before then.
    until: u64,
}

/// GitHub, asked through gh, one call at a time.
pub struct Gh {
    start: Run,
    /// A folder of the app's own to run in.
    folder: String,
    one: Mutex<()>,
    known: Mutex<Known>,
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The [`Run`] of the gh that `find` finds. It is looked for at the first call, and again while there
/// is none.
pub fn installed(find: impl Fn() -> Option<PathBuf> + Send + Sync + 'static) -> Run {
    let found: Mutex<Option<PathBuf>> = Mutex::default();
    Box::new(move |call| {
        let known = held(&found).clone();
        let program = known.or_else(&find).ok_or(Failed::Spawn)?;
        let out = run_gh(&program, call);
        *held(&found) = (out != Err(Failed::Spawn)).then_some(program);
        out
    })
}

impl Gh {
    pub fn new(start: Run, folder: &str) -> Gh {
        Gh { start, folder: folder.to_owned(), one: Mutex::default(), known: Mutex::default() }
    }

    /// One call about `repository`, once the one before it is over.
    fn call(&self, repository: &Repository, call: Call) -> Result<Output, Trouble> {
        let out = self.output(call)?;
        if out.code == 0 {
            return Ok(out);
        }
        let trouble = trouble(&out, repository, epoch_now_ms());
        if let Trouble::Limited(until) = trouble {
            held(&self.known).until = until;
        }
        Err(trouble)
    }

    fn output(&self, call: Call) -> Result<Output, Trouble> {
        let _one = held(&self.one);
        let (until, now) = (held(&self.known).until, epoch_now_ms());
        // A clock set back must not make a pause of a day.
        if until > now && until - now <= PAUSE_MS {
            return Err(Trouble::Limited(until));
        }
        let out = (self.start)(&Call { cwd: &self.folder, ..call });
        out.map_err(|failed| match failed {
            Failed::Spawn | Failed::NoFolder => Trouble::NoGh,
            Failed::Broken => Trouble::Failed("gh could not be started".into()),
            Failed::TimedOut | Failed::Lost => Trouble::Offline,
            Failed::Cancelled => Trouble::Cancelled,
            Failed::Held => Trouble::Failed(RENAMING.into()),
        })
    }

    pub(crate) fn json(
        &self,
        repository: &Repository,
        args: &[&str],
        watch: &Watch,
    ) -> Result<Value, Trouble> {
        let call = Call { watch: Some(watch), ..Call::new(args, "", &GH) };
        let out = self.call(repository, call)?;
        serde_json::from_str(&out.stdout).map_err(|_| Trouble::Failed("gh gave no answer".into()))
    }

    /// Forgets which hosts gh is not signed in to: the user asks anew.
    pub fn ask_hosts_again(&self) {
        held(&self.known).hosts.retain(|_, signed_in| *signed_in);
    }

    /// Whether there is GitHub at the repository's host. Any but github.com counts once gh is signed
    /// in there.
    pub(crate) fn is_github(
        &self,
        repository: &Repository,
        watch: &Watch,
    ) -> Result<bool, Trouble> {
        if repository.is_public() {
            return Ok(true);
        }
        if let Some(known) = held(&self.known).hosts.get(&repository.host) {
            return Ok(*known);
        }
        let host = format!("--hostname={}", repository.host);
        let args = ["auth", "status", &host];
        let out = self.output(Call { watch: Some(watch), ..Call::new(&args, "", &GH) })?;
        // One it was signed in to once is GitHub, whatever is wrong with the sign-in now.
        let known = out.code == 0 || !out.stderr.contains("not logged into");
        held(&self.known).hosts.insert(repository.host.clone(), known);
        Ok(known)
    }

    fn rules(&self, repository: &Repository, watch: &Watch) -> Result<Rules, Trouble> {
        if let Some((at, rules)) = held(&self.known).rules.get(repository)
            && at.elapsed() < RULES_KEPT
        {
            return Ok(rules.clone());
        }
        let fields = "--json=defaultBranchRef,isArchived,squashMergeAllowed,mergeCommitAllowed,\
                      rebaseMergeAllowed,viewerPermission,nameWithOwner";
        let answer = self.json(repository, &["repo", "view", &repository.arg(), fields], watch)?;
        let rules = rules(&answer);
        // It leads an old name on, and says the new one.
        self.note_name(repository, answer["nameWithOwner"].as_str().unwrap_or_default());
        held(&self.known).rules.insert(repository.clone(), (Instant::now(), rules.clone()));
        Ok(rules)
    }

    fn find(&self, spot: &Spot, base: &Repository, watch: &Watch) -> Result<Option<u64>, Trouble> {
        let (repo, head) = (format!("--repo={}", base.arg()), format!("--head={}", spot.branch));
        let fields = "--json=number,state,headRefOid,headRepositoryOwner,updatedAt";
        let args = ["pr", "list", &repo, &head, "--state=all", "--limit=20", fields];
        Ok(pick(&listed(&self.json(base, &args, watch)?), spot))
    }

    pub(crate) fn view(
        &self,
        repository: &Repository,
        number: u64,
        watch: &Watch,
    ) -> Result<PullRequest, Trouble> {
        let (repo, number) = (format!("--repo={}", repository.arg()), number.to_string());
        let args = ["pr", "view", &number, &repo, &format!("--json={VIEW}")];
        let answer = self.json(repository, &args, watch)?;
        pull_request(&answer, repository).ok_or(Trouble::Failed("gh gave no answer".into()))
    }

    /// What GitHub has of a branch. `last`: the pull request it had, which is looked at first while it
    /// is open.
    pub fn look(
        &self,
        git: &Git,
        ask: &Ask,
        last: Option<&PullRequest>,
        watch: &Watch,
    ) -> Result<Found, Trouble> {
        let failed = Trouble::Failed;
        let Some(to) = &ask.standing.target else {
            // Several remotes, and nothing says which.
            let all = git.addresses(&ask.at).map_err(failed)?;
            for repository in all.into_iter().filter_map(|it| it.push) {
                if self.is_github(&repository, watch)? {
                    return Ok(Found::Unpublished);
                }
            }
            return Ok(Found::NoGitHub);
        };
        let Some(spot) = git.spot(&ask.at, to, &ask.head).map_err(failed)? else {
            return Ok(Found::NoGitHub);
        };
        if !self.is_github(&spot.head, watch)? {
            return Ok(Found::NoGitHub);
        }
        let there = to.apart.is_some();
        if !there && !ask.standing.removed {
            return Ok(Found::Unpublished);
        }
        let mut refused = None;
        let mut first = None;
        for base in &spot.bases {
            let rules = match self.rules(&base.repository, watch) {
                // Somebody else's: the user's own is asked too.
                Err(no @ Trouble::NoAccess(_)) => {
                    refused = Some(no);
                    continue;
                }
                rules => rules?,
            };
            if base.repository.same(&spot.head) && spot.branch == rules.default_branch {
                return Ok(Found::Default);
            }
            let open = last.filter(|it| it.stage == Stage::Open && it.branch == spot.branch);
            if let Some(last) = open.filter(|it| it.repository == base.repository) {
                let pull = self.view(&base.repository, last.number, watch)?;
                if pull.stage == Stage::Open {
                    let from = Some(There::new(&base.remote, &pull.base));
                    return Ok(Found::Pull(Box::new(Shown { pull, rules, from })));
                }
            }
            if let Some(number) = self.find(&spot, &base.repository, watch)? {
                let pull = self.view(&base.repository, number, watch)?;
                let from = Some(There::new(&base.remote, &pull.base));
                return Ok(Found::Pull(Box::new(Shown { pull, rules, from })));
            }
            first.get_or_insert((base.clone(), rules));
        }
        let Some((base, rules)) = first else {
            return Err(refused.unwrap_or(Trouble::NoAccess(spot.head.shown())));
        };
        if !there {
            return Ok(Found::Unpublished);
        }
        let mut bases = git.branches_at(&ask.at, &base.remote).unwrap_or_default();
        bases.retain(|name| *name != rules.default_branch);
        if base.repository.same(&spot.head) {
            bases.retain(|name| *name != spot.branch);
        }
        bases.insert(0, rules.default_branch.clone());
        let branch = ask.standing.branch.as_deref().unwrap_or_default();
        let proposal = git.proposal(&ask.at, &base.remote, &rules.default_branch, branch);
        let proposal = proposal.map_err(failed)?;
        Ok(Found::None(Box::new(Blank { spot, base, rules, proposal, bases })))
    }

    /// Makes a pull request and reads it. When gh fails, or gives no answer, it is looked for first: it
    /// may be there all the same, and is never made twice.
    pub fn create(&self, blank: &Blank, new: &New, watch: &Watch) -> Result<PullRequest, Trouble> {
        let (spot, base) = (&blank.spot, &blank.base.repository);
        let own = base.owner.eq_ignore_ascii_case(&spot.head.owner);
        let head = match own {
            true => spot.branch.clone(),
            false => format!("{}:{}", spot.head.owner, spot.branch),
        };
        let given = [
            format!("--repo={}", base.arg()),
            format!("--head={head}"),
            format!("--base={}", new.base),
            format!("--title={}", new.title),
        ];
        let mut args = vec!["pr", "create"];
        args.extend(given.iter().map(String::as_str));
        args.push("--body-file=-");
        if new.draft {
            args.push("--draft");
        }
        let call = Call::new(&args, "", &GH_WRITE);
        let made = self.call(base, Call { stdin: Some(new.text.as_bytes()), ..call });
        let number = match &made {
            Ok(said) => {
                said.stdout.trim().rsplit('/').next().and_then(|number| number.parse().ok())
            }
            Err(Trouble::NoGh | Trouble::SignedOut(_) | Trouble::Limited(_)) => None,
            Err(_) => self.find(spot, base, watch).ok().flatten(),
        };
        match (number, made) {
            (Some(number), _) => {
                let pull = self.view(base, number, watch)?;
                match pull.stage {
                    Stage::Open => Ok(pull),
                    _ => Err(Trouble::Failed("GitHub made no pull request".into())),
                }
            }
            (None, Err(why)) => Err(why),
            (None, Ok(_)) => Err(Trouble::Failed("gh gave no answer".into())),
        }
    }

    /// Says that a draft is finished.
    pub fn finish_draft(&self, pull: &PullRequest) -> Result<(), Trouble> {
        self.over(&pull.repository, &["pr", "ready", &pull.number.to_string()])
    }

    /// Merges it as it was shown: GitHub refuses when the branch moved since. When gh fails, or
    /// gives no answer, it may be merged all the same; and when it does not, it may only stand in the
    /// line where the branch has a merge queue. So GitHub says what came of it.
    pub fn merge(&self, pull: &PullRequest, way: Way) -> Result<Taken, Trouble> {
        let (number, head) =
            (pull.number.to_string(), format!("--match-head-commit={}", pull.head));
        let done = self.over(&pull.repository, &["pr", "merge", &number, way.flag(), &head]);
        if let Err(Trouble::NoGh | Trouble::SignedOut(_) | Trouble::Limited(_)) = done {
            return done.map(|()| Taken::Sent);
        }
        let now = self.view(&pull.repository, pull.number, &Watch::default());
        match (now.map(|now| now.stage), done) {
            (Ok(Stage::Merged), _) => Ok(Taken::Merged),
            (_, Err(why)) => Err(why),
            (Ok(_), Ok(())) => Ok(Taken::Queued),
            (Err(_), Ok(())) => Ok(Taken::Sent),
        }
    }

    /// Runs again what failed in the run a job is a part of.
    pub fn run_again(&self, repository: &Repository, job: Job) -> Result<(), Trouble> {
        self.over(repository, &["run", "rerun", &job.run.to_string(), "--failed"])
    }

    /// A step at GitHub that has nothing to answer but that it worked.
    fn over(&self, repository: &Repository, args: &[&str]) -> Result<(), Trouble> {
        let repo = format!("--repo={}", repository.arg());
        let args = [args, &[repo.as_str()]].concat();
        self.call(repository, Call::new(&args, "", &GH_WRITE)).map(drop)
    }

    /// The end of a job's log: of its steps that failed, else of all.
    pub fn log(&self, repository: &Repository, job: Job, watch: &Watch) -> Result<Log, Trouble> {
        let (repo, id) = (format!("--repo={}", repository.arg()), format!("--job={}", job.id));
        let read = |which: &str| {
            let args = ["run", "view", &repo, &id, which];
            let call = Call { watch: Some(watch), tail: true, ..Call::new(&args, "", &GH_LOG) };
            let out = self.call(repository, call)?;
            Ok(Log::parse(&out.stdout, out.cut))
        };
        // One that ran out of time has no step that failed.
        match read("--log-failed")? {
            log if log.is_empty() => read("--log"),
            log => Ok(log),
        }
    }
}

/// When GitHub is asked again, in milliseconds of the caller's clock.
#[derive(Debug, Default)]
pub struct Pace {
    /// `None`: at once.
    next: Option<u64>,
    asked: Option<u64>,
    running: bool,
    /// Something was done since the question that runs.
    again: bool,
    /// The pause while a check runs.
    pause: u64,
    /// How many answers in a row did not say whether it can be merged.
    unsettled: u8,
}

/// What an answer says about the next question. Nothing: it stays as it is until somebody does
/// something.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Moves {
    /// GitHub knows more in a moment.
    pub unsettled: bool,
    /// A check runs.
    pub runs: bool,
    /// It is not what the answer before said.
    pub changed: bool,
}

impl Pace {
    const SOON: u64 = 5_000;
    const FIRST: u64 = 30_000;
    const LONGEST: u64 = 120_000;
    const REST: u64 = 5 * 60_000;
    /// An answer this young is shown again as it is.
    const FRESH: u64 = 10_000;

    /// Something was done, or the user asks: at once.
    pub fn hint(&mut self) {
        (self.next, self.pause, self.unsettled) = (None, 0, 0);
        self.again = self.running;
    }

    /// Somebody looks at it again.
    pub fn show(&mut self, now: u64) {
        if self.asked.is_none_or(|asked| now >= asked + Self::FRESH) {
            self.next = None;
        }
    }

    /// Whether to ask now; true means that it is asked from here on, until [`Self::answered`].
    pub fn due(&mut self, now: u64) -> bool {
        let due = !self.running && self.next.is_none_or(|next| now >= next);
        self.running |= due;
        due
    }

    pub fn answered(&mut self, now: u64, moves: Moves) {
        self.running = false;
        self.asked = Some(now);
        let pause = if moves.unsettled && self.unsettled < 3 {
            self.unsettled += 1;
            Self::SOON
        } else if moves.runs {
            let same = !moves.changed && self.pause > 0;
            self.pause = if same { (self.pause * 2).min(Self::LONGEST) } else { Self::FIRST };
            self.pause
        } else {
            Self::REST
        };
        if !moves.unsettled {
            self.unsettled = 0;
        }
        self.next = (!std::mem::take(&mut self.again)).then_some(now + pause);
    }

    /// The question that runs is given up: the next one is due at once.
    pub fn forget(&mut self) {
        *self = Pace::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(address: &str) -> Repository {
        Repository::parse(address).unwrap()
    }

    #[test]
    fn only_a_plain_address_names_a_repository() {
        let page = |address: &str| Some(Repository::parse(address)?.arg());
        for address in [
            "https://github.com/jane/app.js.git",
            "https://jane:secret@GitHub.com/jane/app.js",
            "https://github.com/jane/app.js/",
            "git@github.com:jane/app.js.git",
            "git@github.com-work:jane/app.js.git",
            "ssh://git@ssh.github.com:443/jane/app.js.git",
        ] {
            assert_eq!(page(address).as_deref(), Some("github.com/jane/app.js"), "{address}");
        }
        // Another host is told apart, and asked about before it is taken for GitHub.
        for (address, host) in [
            ("https://github.com.evil.example/jane/app", "github.com.evil.example"),
            ("https://github.com@evil.example/jane/app", "evil.example"),
            ("https://github.com-work/jane/app", "github.com-work"),
            ("ssh://git@git.example:2222/jane/app.git", "git.example"),
            ("work:jane/app", "work"),
        ] {
            let repository = at(address);
            assert_eq!((repository.host(), repository.is_public()), (host, false), "{address}");
        }
        for address in [
            "https://example.com/github.com/jane/app",
            "https://github.com/jane",
            "https://github.com/jane/app/pulls",
            "https://github.com/jane/a%2e",
            "https://github.com/jane/a b",
            "https://github.com/-x/app",
            "https://github.com/jane/-app",
            "https://github.com/../app",
            "https://-host/jane/app",
            "https://host:8443/jane/app",
            "http://github.com/jane/app",
            "file:///jane/app",
            "git://github.com/jane/app",
            "/srv/github.com/jane/app",
            "C:/github.com/jane",
            "c:jane/app",
            "",
        ] {
            assert_eq!(page(address), None, "{address}");
        }
        let id = Oid::parse(&"a".repeat(40)).unwrap();
        let app = at("git@github.com:jane/app");
        assert_eq!(app.commit_url(id), format!("https://github.com/jane/app/commit/{id}"));
        assert_eq!(app.pull_url(7), "https://github.com/jane/app/pull/7");
    }

    const LISTED: &str = "fork\tgit@github.com:me/app.git (fetch)\n\
                          fork\tgit@github.com:me/app.git (push)\n\
                          near\t/srv/app.git (fetch)\nnear\t/srv/app.git (push)\n\
                          origin\thttps://github.com/jane/app (fetch) [blob:none]\n\
                          origin\thttps://example.com/x (push)\n\
                          origin\tgit@github.com:jane/own.git (push)\n";

    #[test]
    fn origin_is_the_first_of_the_remotes() {
        let found = remotes(addresses(LISTED));
        let names: Vec<String> = found.into_iter().map(|remote| remote.name).collect();
        assert_eq!(names, ["origin", "fork"]);
    }

    #[test]
    fn a_copy_asks_the_repository_it_is_of_first() {
        let bases = |listed: &str, remote: &str| {
            let spot = spot(&addresses(listed), remote, "x", Vec::new())?;
            let bases = spot.bases.iter().map(|it| (it.remote.clone(), it.repository.shown()));
            Some((spot.head.shown(), bases.collect::<Vec<_>>()))
        };
        let pair = |remote: &str, name: &str| (remote.to_owned(), name.to_owned());
        // It goes by where a push goes.
        let own = Some(("jane/own".into(), vec![pair("origin", "jane/own")]));
        assert_eq!(bases(LISTED, "origin"), own);
        let up = "origin\thttps://github.com/me/app (fetch)\norigin\thttps://github.com/me/app (push)\n\
                  upstream\thttps://github.com/jane/app (fetch)\n\
                  upstream\tno_push (push)\n";
        let both = vec![pair("upstream", "jane/app"), pair("origin", "me/app")];
        assert_eq!(bases(up, "origin"), Some(("me/app".into(), both)));
        assert_eq!(bases(up, "upstream"), None, "nothing can be pushed there");
        assert_eq!((bases(LISTED, "near"), bases(LISTED, "gone")), (None, None));
    }

    /// The branch's name is all a list goes by, and names are used by strangers and used again.
    #[test]
    fn the_open_one_of_this_branch_is_taken() {
        let one = |number, state: &str, head: &str, owner: &str, updated: &str| {
            json!({"number": number, "state": state, "headRefOid": head, "updatedAt": updated,
                   "headRepositoryOwner": {"id": "x", "login": owner}})
        };
        let spot = Spot {
            head: at("https://github.com/Jane/app"),
            branch: "fix".into(),
            tips: vec!["here".into(), "there".into()],
            bases: Vec::new(),
        };
        let pick = |all: Vec<Value>| super::pick(&listed(&Value::Array(all)), &spot);
        let stranger = one(9, "OPEN", "here", "mallory", "2026-12-25T10:00:00Z");
        let old = one(1, "MERGED", "last year", "jane", "2026-12-25T10:00:00Z");
        let merged = one(2, "MERGED", "there", "jane", "2026-12-24T10:00:00Z");
        let closed = one(3, "CLOSED", "here", "jane", "2026-12-23T10:00:00Z");
        let open = one(4, "OPEN", "moved", "jane", "2026-12-01T10:00:00Z");
        assert_eq!(pick(vec![stranger.clone(), old.clone()]), None);
        assert_eq!(pick(vec![closed.clone(), merged.clone(), old]), Some(2));
        assert_eq!(pick(vec![merged, stranger, open, closed]), Some(4));
        // The repository of a fork that is gone.
        let gone = json!({"number": 5, "state": "OPEN", "headRepositoryOwner": null});
        assert_eq!(pick(vec![gone]), None);
    }

    #[test]
    fn a_new_one_is_named_after_its_commits() {
        let one = commits("Add a list\0\nIt is short.\n\0");
        let said = proposal("feat/login-form", Some(&one));
        let want =
            Proposal { title: "Add a list".into(), text: "It is short.".into(), commits: Some(1) };
        assert_eq!(said, want);
        let two = commits("Second\0\0First\0body\0");
        let said = proposal("feat/login-form", Some(&two));
        assert_eq!((&*said.title, &*said.text), ("Login form", "- First\n- Second"));
        assert_eq!(proposal("fix_it", None).title, "Fix it");
        assert_eq!(proposal("x/--", Some(&[])).title, "x/--");
    }

    #[test]
    fn a_template_of_the_repository_is_found() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(template(tmp.path()), None);
        std::fs::write(tmp.path().join("pull_request_template.md"), "\u{feff}What\r\n\r\nWhy\r\n")
            .unwrap();
        assert_eq!(template(tmp.path()).as_deref(), Some("What\n\nWhy"));
    }

    /// What gh 2.95 really says.
    #[test]
    fn the_reason_of_a_failure_is_told_apart() {
        let app = at("git@git.example:jane/app");
        let why = |code: i32, stderr: &str| {
            trouble(&Output { code, stderr: stderr.into(), ..Output::default() }, &app, 1_000)
        };
        let signed_out = Trouble::SignedOut("git.example".into());
        assert_eq!(
            why(4, "To get started with GitHub CLI, please run:  gh auth login\n"),
            signed_out
        );
        let bad = "HTTP 401: Bad credentials (https://git.example/api/graphql)\n\
                   Try authenticating with:  gh auth login -h git.example\n";
        assert_eq!(why(1, bad), signed_out);
        let limit =
            "HTTP 403: API rate limit exceeded for user ID 1. (https://api.github.com/graphql)";
        assert_eq!(why(1, limit), Trouble::Limited(1_000 + PAUSE_MS));
        assert_eq!(why(1, "You have exceeded a secondary rate limit"), Trouble::Limited(901_000));
        let gone =
            "GraphQL: Could not resolve to a Repository with the name 'jane/app'. (repository)";
        assert_eq!(why(1, gone), Trouble::NoAccess("jane/app".into()));
        for offline in [
            "error connecting to api.github.com\ncheck your internet connection",
            "Post \"https://api.github.com/graphql\": dial tcp: lookup api.github.com: no such host",
            "Post \"http://api.github.localhost/graphql\": EOF",
            "net/http: TLS handshake timeout",
        ] {
            assert_eq!(why(1, offline), Trouble::Offline, "{offline}");
        }
        let failed = |line: &str| Trouble::Failed(line.into());
        assert_eq!(
            why(1, "GraphQL: Head branch was modified. Review and try the merge again.\n"),
            failed("Head branch was modified. Review and try the merge again.")
        );
        let policy = "X Pull request jane/app#42 is not mergeable: the base branch policy prohibits \
                      the merge.\nTo use administrator privileges, add the `--admin` flag.\n";
        assert_eq!(
            why(1, policy),
            failed(
                "Pull request jane/app#42 is not mergeable: the base branch policy prohibits \
                 the merge."
            )
        );
        assert_eq!(why(1, ""), failed("gh failed"));
        assert_eq!(why(1, "\u{1b}[2Jno"), failed("\u{241b}[2Jno"));
    }

    fn allowed() -> Rules {
        rules(&json!({
            "defaultBranchRef": {"name": "trunk"}, "isArchived": false,
            "squashMergeAllowed": true, "mergeCommitAllowed": false, "rebaseMergeAllowed": true,
            "viewerPermission": "WRITE",
        }))
    }

    fn pull(more: Value) -> PullRequest {
        let mut answer = json!({
            "number": 42, "title": "Add the login", "state": "OPEN", "isDraft": false,
            "headRefOid": "aa", "headRefName": "feat/login", "baseRefName": "main",
            "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN", "reviewDecision": "",
            "statusCheckRollup": [],
        });
        answer.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        pull_request(&answer, &at("https://github.com/jane/app")).unwrap()
    }

    #[test]
    fn whether_it_can_be_merged_is_said_in_words() {
        let rules = allowed();
        assert_eq!(
            (rules.default_branch.as_str(), &rules.ways[..]),
            ("trunk", &[Way::Squash, Way::Rebase][..])
        );
        let state = |word: &str| pull(json!({"mergeStateStatus": word}));
        let merge = |pull: PullRequest| pull.merge(&rules, 0);
        let not = |why: &str| Merge::Not(why.into());
        for ready in ["CLEAN", "HAS_HOOKS", "UNSTABLE"] {
            assert_eq!(merge(state(ready)), Merge::Now, "{ready}");
        }
        assert_eq!(merge(state("BLOCKED")), not("Blocked by the branch rules"));
        assert_eq!(merge(state("BEHIND")), not("main has new commits"));
        assert_eq!(merge(state("DIRTY")), not("Conflicts with main"));
        assert_eq!(merge(state("A_NEW_ONE")), not("GitHub is still checking"));
        assert!(state("UNKNOWN").is_unsettled());
        assert_eq!(
            merge(pull(json!({"isDraft": true, "mergeStateStatus": "BLOCKED"}))),
            Merge::Draft
        );
        assert_eq!(state("CLEAN").merge(&rules, 1), not("Push 1 commit first"));
        assert_eq!(state("CLEAN").merge(&rules, 2), not("Push 2 commits first"));
        let reads = Rules { may_write: false, ..rules.clone() };
        assert_eq!(state("CLEAN").merge(&reads, 0), not("You may not merge here"));
        let checks = json!({"statusCheckRollup": [
            {"name": "a", "status": "COMPLETED", "conclusion": "FAILURE"},
            {"name": "b", "status": "COMPLETED", "conclusion": "FAILURE"},
            {"name": "c", "status": "QUEUED", "conclusion": ""},
        ]});
        let pull = pull(checks);
        assert_eq!(pull.doubts().as_deref(), Some("2 checks failed, 1 check is still running."));
        assert!(pull.runs());
    }

    #[test]
    fn github_is_asked_no_more_than_needed() {
        let mut pace = Pace::default();
        assert!(pace.due(0) && !pace.due(0), "one at a time");
        // A check runs: every 30 seconds, longer while nothing changes.
        let mut now = 0;
        for (changed, pause) in
            [(true, 30), (false, 60), (false, 120), (false, 120), (true, 30), (false, 60)]
        {
            pace.answered(now, Moves { runs: true, changed, ..Moves::default() });
            assert!(!pace.due(now + pause * 1_000 - 1), "{pause}");
            now += pause * 1_000;
            assert!(pace.due(now), "{pause}");
        }
        // Nothing moves.
        pace.answered(now, Moves::default());
        assert!(!pace.due(now + 299_000));
        // A look right after it shows the same, a later one asks.
        pace.show(now + 9_000);
        assert!(!pace.due(now + 9_000));
        pace.show(now + 10_000);
        assert!(pace.due(now + 10_000));
        // Something was done while a question ran: its answer is older.
        pace.hint();
        pace.answered(now, Moves::default());
        assert!(pace.due(now));
        // Three more looks at one that is not decided, then as often as its checks want.
        let undecided = Moves { unsettled: true, runs: true, changed: true };
        for pause in [5_000, 5_000, 5_000, 30_000] {
            pace.answered(now, undecided);
            assert!(!pace.due(now + pause - 1));
            now += pause;
            assert!(pace.due(now));
        }
    }
}
