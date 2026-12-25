//! The repository's page at GitHub, told by the addresses of its remotes.
//!
//! An address may carry a sign-in and may name any host. So nothing of it is kept or opened but an
//! owner and a name of plain letters, and every link is built from those two.

use crate::graph::Oid;
use crate::run::{Call, LOCAL, SCAN};
use crate::service::{Git, RepoAt, failure, not_run};

/// A repository at github.com.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repository {
    owner: String,
    name: String,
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
    /// alias `github.com-work` of the user's ssh settings. `None`: not GitHub.
    pub fn parse(address: &str) -> Option<Repository> {
        let (host, path, ssh) = if let Some(rest) = address.strip_prefix("https://") {
            let (host, path) = rest.split_once('/')?;
            (host, path, false)
        } else if let Some(rest) = address.strip_prefix("ssh://") {
            let (host, path) = rest.split_once('/')?;
            (host.rsplit_once(':').map_or(host, |(host, _)| host), path, true)
        } else {
            let (host, path) = address.split_once(':')?;
            (host, path, true)
        };
        let host = host.rsplit('@').next()?.to_ascii_lowercase();
        let over_ssh = host == "ssh.github.com" || host.starts_with("github.com-");
        if host != "github.com" && !(ssh && over_ssh) {
            return None;
        }
        let path = path.trim_matches('/');
        let (owner, name) = path.strip_suffix(".git").unwrap_or(path).split_once('/')?;
        let is_plain = |part: &str| {
            let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"._-".contains(&byte);
            !matches!(part, "" | "." | "..") && !part.starts_with('-') && part.bytes().all(plain)
        };
        let both = is_plain(owner) && is_plain(name);
        both.then(|| Repository { owner: owner.into(), name: name.into() })
    }

    pub fn commit_url(&self, id: Oid) -> String {
        format!("https://github.com/{}/{}/commit/{id}", self.owner, self.name)
    }
}

impl Git {
    /// The remotes that are at GitHub, `origin` first.
    pub fn github_remotes(&self, at: &RepoAt) -> Result<Vec<Remote>, String> {
        self.gate(&at.root)?;
        let out = self.run(&Call::new(&["remote", "-v"], &at.root, &LOCAL)).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git remote failed"));
        }
        Ok(remotes(&out.stdout))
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
}

/// `git remote -v`: `origin TAB address (fetch)`, and a line for `(push)`.
fn remotes(listed: &str) -> Vec<Remote> {
    let remote = |line: &str| {
        let (name, rest) = line.split_once('\t')?;
        let (address, _) = rest.split_once(" (fetch)")?;
        Some(Remote { name: name.to_owned(), repository: Repository::parse(address)? })
    };
    let mut found: Vec<Remote> = listed.lines().filter_map(remote).collect();
    found.sort_by_key(|remote| remote.name != "origin");
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_address_at_github_is_a_page() {
        let page = |address: &str| {
            let repository = Repository::parse(address)?;
            Some(format!("{}/{}", repository.owner, repository.name))
        };
        for address in [
            "https://github.com/jane/app.js.git",
            "https://jane:secret@GitHub.com/jane/app.js",
            "https://github.com/jane/app.js/",
            "git@github.com:jane/app.js.git",
            "git@github.com-work:jane/app.js.git",
            "ssh://git@ssh.github.com:443/jane/app.js.git",
        ] {
            assert_eq!(page(address).as_deref(), Some("jane/app.js"), "{address}");
        }
        for address in [
            "https://github.com.evil.example/jane/app",
            "https://github.com@evil.example/jane/app",
            "https://github.com-work/jane/app",
            "https://example.com/github.com/jane/app",
            "https://github.com/jane",
            "https://github.com/jane/app/pulls",
            "https://github.com/jane/a%2e",
            "https://github.com/-x/app",
            "https://github.com/../app",
            "http://github.com/jane/app",
            "/srv/github.com/jane/app",
            "C:/github.com/jane",
            "",
        ] {
            assert_eq!(page(address), None, "{address}");
        }
        let id = Oid::parse(&"a".repeat(40)).unwrap();
        let url = Repository::parse("git@github.com:jane/app").unwrap().commit_url(id);
        assert_eq!(url, format!("https://github.com/jane/app/commit/{id}"));
    }

    #[test]
    fn origin_is_the_first_of_the_remotes() {
        let listed = "fork\tgit@github.com:me/app.git (fetch)\nfork\tgit@github.com:me/app.git (push)\n\
                      near\t/srv/app.git (fetch)\nnear\t/srv/app.git (push)\n\
                      origin\thttps://github.com/jane/app (fetch) [blob:none]\n\
                      origin\thttps://example.com/x (push)\n";
        let names: Vec<String> = remotes(listed).into_iter().map(|remote| remote.name).collect();
        assert_eq!(names, ["origin", "fork"]);
    }
}
