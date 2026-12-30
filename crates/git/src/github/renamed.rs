//! A repository that goes by another name at GitHub than an address here says.
//!
//! GitHub leads an old name on for git and for gh alike, so nothing fails and nobody notices, until
//! somebody makes a repository under the old name: the address leads to a stranger's then. The new name
//! comes along with what is asked anyway ([`Gh::rules`]), and with a push, whose answer says it.
//! [`Gh::renamed`] tells it from the addresses, [`Git::set_addresses`] writes the new one. Who may gives it
//! another name there with [`Gh::rename`], which changes no address here.

use std::time::Instant;

use trunkr_core::sftp::visible_name;

use super::{Addresses, Gh, Repository, Trouble, held, is_plain};
use crate::run::{Call, LOCAL, WRITE, Watch};
use crate::service::{Git, RepoAt, failure, not_run};

/// Said of an address that this repository's own settings do not hold: the user's own, or a file they
/// include.
pub const ELSEWHERE: &str = "Its address is set outside this repository";
const CHANGED: &str = "The address changed meanwhile";

/// The longest name GitHub gives a repository.
const LONGEST: usize = 100;

/// Why a repository at GitHub cannot be called `name`, in one line. GitHub would put a `-` for a sign it
/// does not take, and so give it a name that nobody typed.
pub fn name_problem(name: &str) -> Option<&'static str> {
    if name.len() > LONGEST {
        return Some("Longer than GitHub takes");
    }
    // `is_plain` keeps a name from being read as an option.
    let git = name.to_ascii_lowercase().ends_with(".git");
    (git || !is_plain(name)).then_some("GitHub takes letters, digits, - _ and .")
}

/// A remote whose repository has another name now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Renamed {
    pub remote: String,
    /// It is where the project itself is: `origin`, or the only remote.
    pub own: bool,
    pub from: Repository,
    pub to: Repository,
}

impl Renamed {
    /// What the user is told, in one line.
    pub fn line(&self) -> String {
        let same_owner = self.from.owner.eq_ignore_ascii_case(&self.to.owner);
        match self.own {
            true if same_owner => format!("Now called {} on GitHub", self.to.name),
            true => format!("Now at {} on GitHub", self.to.shown()),
            false => format!("{} is now {} on GitHub", visible_name(&self.remote), self.to.shown()),
        }
    }

    /// The old name and the new one, as they are kept: GitHub takes them in any case.
    pub fn names(&self) -> (String, String) {
        (self.from.arg().to_ascii_lowercase(), self.to.arg().to_ascii_lowercase())
    }

    /// The way back, for where GitHub went it.
    pub fn undo(&self) -> Renamed {
        let Renamed { remote, own, from, to } = self.clone();
        Renamed { remote, own, from: to, to: from }
    }

    /// The remote, and what its repository was called and is, for a journal: never the address itself,
    /// which may hold a sign-in.
    pub fn to_kept(&self) -> (String, String, String) {
        (self.remote.clone(), self.from.arg(), self.to.arg())
    }

    /// [`Self::to_kept`], read again.
    pub fn from_kept((remote, from, to): &(String, String, String)) -> Option<Renamed> {
        let of = |names: &str| Repository::parse(&format!("https://{names}"));
        Some(Renamed { remote: remote.clone(), own: true, from: of(from)?, to: of(to)? })
    }
}

/// An address in a repository's own settings, and what it is to be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Readdress {
    /// `remote.origin.url`.
    key: String,
    old: String,
    new: String,
}

impl Readdress {
    /// The way back.
    pub fn undo(&self) -> Readdress {
        Readdress { key: self.key.clone(), old: self.new.clone(), new: self.old.clone() }
    }
}

/// `address` with the names of `to` in place of those of `from`. The rest stays as the user wrote it: a
/// sign-in, a port, a host alias, a short form of their own. `None`: it does not end in these names.
fn readdress(address: &str, from: &Repository, to: &Repository) -> Option<String> {
    let body = address.trim_end_matches('/');
    let slash = &address[body.len()..];
    let (body, git) = body.strip_suffix(".git").map_or((body, ""), |body| (body, ".git"));
    let (start, names) = body.split_at_checked(body.len().checked_sub(from.shown().len())?)?;
    let is = names.eq_ignore_ascii_case(&from.shown()) && start.ends_with(['/', ':']);
    is.then(|| format!("{start}{}{git}{slash}", to.shown()))
}

/// Where a server says, beside the answer to a push, that the repository is now.
fn moved_to(stderr: &str) -> Option<Repository> {
    let mut said = stderr.lines().filter_map(|line| line.strip_prefix("remote:")).map(str::trim);
    said.find(|line| line.contains("repository moved"))?;
    Repository::parse(said.find(|line| !line.is_empty())?)
}

/// The remote the project itself is at.
fn own(all: &[Addresses]) -> Option<&Addresses> {
    let origin = all.iter().find(|it| it.remote == "origin");
    origin.or_else(|| all.first().filter(|_| all.len() == 1))
}

impl Git {
    /// What the answer to a push to `remote` says of the repository's name.
    pub(crate) fn hear_name(&self, at: &RepoAt, remote: &str, stderr: &str) {
        let to = moved_to(stderr);
        // Most repositories never move: nothing is asked for them.
        if to.is_none() && held(&self.names).is_empty() {
            return;
        }
        let all = self.addresses(at).unwrap_or_default();
        let Some(from) = all.into_iter().find(|it| it.remote == remote).and_then(|it| it.push)
        else {
            return;
        };
        let to = to.filter(|to| to.host == from.host).unwrap_or_else(|| from.clone());
        held(&self.names).insert(from, (Instant::now(), to));
    }

    /// The addresses of the remotes in `renamed` that hold an old name, as this repository's own
    /// settings have them. None: they are set elsewhere ([`ELSEWHERE`]).
    pub fn old_addresses(
        &self,
        at: &RepoAt,
        renamed: &[Renamed],
    ) -> Result<Vec<Readdress>, String> {
        self.gate(&at.root)?;
        let args = ["config", "--local", "-z", "--get-regexp", r"^remote\..*\.(url|pushurl)$"];
        let out = self.run(&Call::new(&args, &at.root, &LOCAL)).map_err(not_run)?;
        // 1: there is none.
        if out.code > 1 {
            return Err(failure(&out.stderr, "git config failed"));
        }
        let mut found = Vec::new();
        for (key, old) in out.stdout.split('\0').filter_map(|line| line.split_once('\n')) {
            let name = key
                .strip_prefix("remote.")
                .and_then(|key| key.strip_suffix(".url").or_else(|| key.strip_suffix(".pushurl")));
            let its = renamed.iter().filter(|it| name == Some(&*it.remote));
            // A remote may go to several places, which bear the same names on other hosts.
            let new = its
                .filter_map(|it| Some((it, readdress(old, &it.from, &it.to)?)))
                .find(|(it, _)| self.is_address_of(at, old, &it.from));
            if let Some((_, new)) = new {
                found.push(Readdress { key: key.to_owned(), old: old.to_owned(), new });
            }
        }
        Ok(found)
    }

    /// Whether `address` is that of `repository`: as it stands, or with the short form the user's
    /// settings have for its start written out.
    fn is_address_of(&self, at: &RepoAt, address: &str, repository: &Repository) -> bool {
        let is = |address: &str| Repository::parse(address).is_some_and(|it| it.same(repository));
        if is(address) {
            return true;
        }
        // It asks no remote.
        let args = ["ls-remote", "--get-url", "--", address];
        let out = self.run(&Call::new(&args, &at.root, &LOCAL));
        out.is_ok_and(|out| out.code == 0 && is(out.stdout.trim_end_matches(['\r', '\n'])))
    }

    /// Writes the new address of each of `all`, or none: one that is not the old one any more is
    /// somebody else's by now.
    pub fn set_addresses(&self, at: &RepoAt, all: &[Readdress]) -> Result<(), String> {
        self.gate(&at.root)?;
        // git adds the new one where nothing has the old value.
        if !all.iter().all(|it| self.has_address(at, it)) {
            return Err(CHANGED.into());
        }
        for (done, it) in all.iter().enumerate() {
            if let Err(why) = self.set_address(at, it) {
                for back in &all[..done] {
                    let _ = self.set_address(at, &back.undo());
                }
                return Err(why);
            }
        }
        Ok(())
    }

    fn has_address(&self, at: &RepoAt, it: &Readdress) -> bool {
        let args = ["config", "--local", "-z", "--get-all", &it.key];
        let out = self.run(&Call::new(&args, &at.root, &LOCAL));
        out.is_ok_and(|out| out.stdout.split('\0').any(|value| value == it.old))
    }

    fn set_address(&self, at: &RepoAt, it: &Readdress) -> Result<(), String> {
        let args =
            ["config", "--local", "--fixed-value", "--replace-all", &it.key, &it.new, &it.old];
        let out = self.write(&Call::new(&args, &at.root, &WRITE)).map_err(not_run)?;
        if out.code == 0 { Ok(()) } else { Err(failure(&out.stderr, "git config failed")) }
    }
}

impl Gh {
    /// Notes what GitHub calls the repository that was asked for as `asked`.
    pub(super) fn note_name(&self, asked: &Repository, full: &str) {
        // Another host would be a stranger's word.
        if let Some(name) = Repository::parse(&format!("https://{}/{full}", asked.host)) {
            held(&self.known).names.insert(asked.clone(), (Instant::now(), name));
        }
    }

    /// The remotes of `at` whose repository goes by another name now, as far as GitHub said it lately:
    /// it is not asked for that. The project's own comes first.
    pub fn renamed(&self, git: &Git, at: &RepoAt) -> Vec<Renamed> {
        let mut heard = held(&git.names).clone();
        for (asked, said) in &held(&self.known).names {
            if heard.get(asked).is_none_or(|(when, _)| *when < said.0) {
                heard.insert(asked.clone(), said.clone());
            }
        }
        heard.retain(|asked, (_, name)| !name.same(asked));
        if heard.is_empty() {
            return Vec::new();
        }
        let all = git.addresses(at).unwrap_or_default();
        let project = own(&all).map(|it| it.remote.clone());
        let mut found: Vec<Renamed> = Vec::new();
        for it in all {
            for from in [it.fetch, it.push].into_iter().flatten() {
                let Some((_, (_, to))) = heard.iter().find(|(asked, _)| asked.same(&from)) else {
                    continue;
                };
                let own = project.as_ref() == Some(&it.remote);
                let new = Renamed { remote: it.remote.clone(), own, from, to: to.clone() };
                if !found.contains(&new) {
                    found.push(new);
                }
            }
        }
        found.sort_by_key(|it| !it.own);
        found
    }

    /// [`Self::renamed`], after asking GitHub what the project's own repository is called. One request
    /// an hour at most.
    pub fn ask_name(&self, git: &Git, at: &RepoAt, watch: &Watch) -> Result<Vec<Renamed>, Trouble> {
        let all = git.addresses(at).map_err(Trouble::Failed)?;
        let repository = own(&all).and_then(|it| it.fetch.clone().or_else(|| it.push.clone()));
        if let Some(repository) = repository
            && self.is_github(&repository, watch)?
        {
            self.rules(&repository, watch)?;
        }
        Ok(self.renamed(git, at))
    }

    /// The project's own repository as GitHub calls it now, if whoever is signed in may give it another
    /// name there. One request an hour at most.
    pub fn may_rename(
        &self,
        git: &Git,
        at: &RepoAt,
        watch: &Watch,
    ) -> Result<Option<Repository>, Trouble> {
        let all = git.addresses(at).map_err(Trouble::Failed)?;
        let Some(asked) = own(&all).and_then(|it| it.fetch.clone().or_else(|| it.push.clone()))
        else {
            return Ok(None);
        };
        if !self.is_github(&asked, watch)? || !self.rules(&asked, watch)?.may_rename {
            return Ok(None);
        }
        Ok(held(&self.known).names.get(&asked).map(|(_, name)| name.clone()))
    }

    /// GitHub calls `repository` `name` from now on, and leads its old name on to it. When gh fails, or
    /// gives no answer, it may be called so all the same: then GitHub says what it is.
    pub fn rename(&self, repository: &Repository, name: &str) -> Result<Repository, Trouble> {
        if let Some(why) = name_problem(name) {
            return Err(Trouble::Failed(why.into()));
        }
        let new = repository.called(name);
        let done = self.over(repository, &["repo", "rename", name, "--yes"]);
        held(&self.known).rules.retain(|it, _| !it.same(repository) && !it.same(&new));
        match done {
            Ok(()) => {}
            Err(why @ (Trouble::NoGh | Trouble::SignedOut(_) | Trouble::Limited(_))) => {
                return Err(why);
            }
            Err(why) => {
                self.rules(repository, &Watch::default()).map_err(|_| why.clone())?;
                let now = held(&self.known).names.get(repository).map(|(_, now)| now.clone());
                if !now.is_some_and(|now| now.name == new.name) {
                    return Err(why);
                }
            }
        }
        let names = &mut held(&self.known).names;
        names.retain(|asked, _| !asked.same(&new));
        // Those of before lead on to it too.
        for (_, it) in names.iter_mut().filter(|(_, it)| it.1.same(repository)) {
            *it = (Instant::now(), new.clone());
        }
        names.insert(repository.clone(), (Instant::now(), new.clone()));
        Ok(new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(address: &str) -> Repository {
        Repository::parse(address).unwrap()
    }

    #[test]
    fn only_the_names_of_an_address_change() {
        let (from, to) = (at("https://github.com/jane/shop"), at("https://github.com/acme/store"));
        for (old, new) in [
            ("https://github.com/jane/shop", "https://github.com/acme/store"),
            ("https://github.com/Jane/Shop.git", "https://github.com/acme/store.git"),
            ("https://github.com/jane/shop/", "https://github.com/acme/store/"),
            ("https://jane:x@github.com/jane/shop.git", "https://jane:x@github.com/acme/store.git"),
            ("git@github.com:jane/shop.git", "git@github.com:acme/store.git"),
            ("git@github.com-work:jane/shop", "git@github.com-work:acme/store"),
            (
                "ssh://git@ssh.github.com:443/jane/shop.git",
                "ssh://git@ssh.github.com:443/acme/store.git",
            ),
            ("gh:jane/shop", "gh:acme/store"),
        ] {
            assert_eq!(readdress(old, &from, &to).as_deref(), Some(new), "{old}");
        }
        for other in [
            "https://github.com/jane/shop-old",
            "https://github.com/jane/old-shop",
            "https://github.com/mary-jane/shop",
            "https://github.com/jane/shop/wiki",
            "jane/shop",
            "gh:shop",
            "\u{e4}/shop",
            "",
        ] {
            assert_eq!(readdress(other, &from, &to), None, "{other}");
        }
    }

    #[test]
    fn only_a_name_that_github_keeps_as_it_is_will_do() {
        for name in ["store", "Store.js", "my_store-2", "a", &"a".repeat(100)] {
            assert_eq!(name_problem(name), None, "{name}");
        }
        for name in ["", ".", "..", "my store", "-store", "store.git", "st\u{f6}re", "a/b"] {
            assert!(name_problem(name).is_some_and(|why| why.contains("letters")), "{name}");
        }
        assert_eq!(name_problem(&"a".repeat(101)), Some("Longer than GitHub takes"));
    }

    #[test]
    fn a_new_name_is_said_in_one_line() {
        let said = |own, to: &str| {
            let (from, to) = (at("git@github.com:jane/shop"), at(to));
            Renamed { remote: "upstream".into(), own, from, to }
        };
        let store = said(true, "git@github.com:Jane/store");
        assert_eq!(store.line(), "Now called store on GitHub");
        assert_eq!(store.names(), ("github.com/jane/shop".into(), "github.com/jane/store".into()));
        assert_eq!(said(true, "git@github.com:acme/shop").line(), "Now at acme/shop on GitHub");
        let fork = said(false, "git@github.com:acme/shop");
        assert_eq!(fork.line(), "upstream is now acme/shop on GitHub");
    }

    #[test]
    fn a_push_tells_where_a_repository_is_now() {
        let said = "remote: \nremote: This repository moved. Please use the new location:        \n\
                    remote:   https://github.com/acme/store.git        \nTo github.com:jane/shop\n";
        assert_eq!(moved_to(said), Some(at("https://github.com/acme/store")));
        for other in [
            "remote: This repository moved. Please use the new location:\nTo x\n",
            "remote: This repository moved.\nremote: see the page\n",
            "remote:   https://github.com/acme/store.git\n",
            "This repository moved\nhttps://github.com/acme/store.git\n",
        ] {
            assert_eq!(moved_to(other), None, "{other}");
        }
    }
}
