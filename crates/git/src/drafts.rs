//! What was written for a commit or a pull request and is not sent yet, by checkout, and what comes
//! behind a commit in each repository. The list is a file on this device alone (it holds paths of
//! this device), which [`Drafts`] reads and writes as text.

use serde_json::{Value, json};

use crate::github::New;
use crate::steps::After;

/// The texts, in the order of their checkouts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Drafts {
    pub commits: Vec<Commit>,
    pub pulls: Vec<Pull>,
    /// By [`crate::service::RepoAt::repository`], where the user chose one.
    pub ways: Vec<(String, After)>,
}

/// The message of a commit to come.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    /// The checkout ([`crate::service::RepoAt::key`]).
    pub root: String,
    pub text: String,
    /// The commit an amend would replace.
    pub amend: Option<String>,
}

/// A pull request to be made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pull {
    pub root: String,
    pub branch: String,
    pub new: New,
}

impl Drafts {
    /// `None`: it is no such list, or one of a later version.
    pub fn parse(text: &str) -> Option<Drafts> {
        let file: Value = serde_json::from_str(text).ok()?;
        if file["version"] != 1 {
            return None;
        }
        let commits = file["commits"].as_array()?.iter().filter_map(parse_commit).collect();
        let pulls = file["pulls"].as_array()?.iter().filter_map(parse_pull).collect();
        // A file of before has none.
        let ways = file["ways"].as_array().into_iter().flatten().filter_map(parse_way).collect();
        Some(Drafts { commits, pulls, ways })
    }

    pub fn to_json(&self) -> String {
        let commit = |commit: &Commit| {
            let Commit { root, text, amend } = commit;
            json!({ "root": root, "text": text, "amend": amend })
        };
        let pull = |pull: &Pull| {
            let Pull { root, branch, new } = pull;
            let New { title, text, base, draft } = new;
            json!({
                "root": root, "branch": branch,
                "title": title, "text": text, "base": base, "draft": draft,
            })
        };
        let commits: Vec<Value> = self.commits.iter().map(commit).collect();
        let pulls: Vec<Value> = self.pulls.iter().map(pull).collect();
        let way = |(root, after): &(String, After)| json!({ "root": root, "then": after.name() });
        let ways: Vec<Value> = self.ways.iter().map(way).collect();
        let all = json!({ "version": 1, "commits": commits, "pulls": pulls, "ways": ways });
        format!("{all:#}\n")
    }
}

fn text(value: &Value, key: &str) -> Option<String> {
    value[key].as_str().map(str::to_owned)
}

fn parse_commit(value: &Value) -> Option<Commit> {
    let (root, amend) = (text(value, "root")?, text(value, "amend"));
    Some(Commit { root, text: text(value, "text")?, amend })
}

fn parse_way(value: &Value) -> Option<(String, After)> {
    Some((text(value, "root")?, After::from_name(value["then"].as_str()?)?))
}

fn parse_pull(value: &Value) -> Option<Pull> {
    let (title, base) = (text(value, "title")?, text(value, "base")?);
    let new = New { title, text: text(value, "text")?, base, draft: value["draft"].as_bool()? };
    Some(Pull { root: text(value, "root")?, branch: text(value, "branch")?, new })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_reads_back_as_it_was_written() {
        let commit = |root: &str, amend: Option<&str>| Commit {
            root: root.into(),
            text: "Fix the login\n\nIt \"failed\".".into(),
            amend: amend.map(Into::into),
        };
        let new = New {
            title: "Login".into(),
            text: "One\nTwo".into(),
            base: "main".into(),
            draft: true,
        };
        let pull = Pull { root: "/a".into(), branch: "login".into(), new };
        let all = Drafts {
            commits: vec![commit("/a", None), commit("/b", Some("c0"))],
            pulls: vec![pull],
            ways: vec![("/a/.git".into(), After::Nothing), ("/b/.git".into(), After::PullRequest)],
        };
        assert_eq!(Drafts::parse(&all.to_json()), Some(all.clone()));
        // No list of ours, or one of a later version: not to be written over.
        for bad in
            ["", "[]", "{\"commits\": []}", "{\"version\": 2, \"commits\": [], \"pulls\": []}"]
        {
            assert_eq!(Drafts::parse(bad), None, "{bad}");
        }
        let old = Drafts::parse("{\"version\": 1, \"commits\": [], \"pulls\": []}");
        assert_eq!(old, Some(Drafts::default()), "a file of before");
        // One bad entry does not cost the others.
        let bad = all.to_json().replacen("\"root\": \"/a\"", "\"root\": 7", 1);
        assert_eq!(Drafts::parse(&bad).unwrap().commits, [commit("/b", Some("c0"))]);
    }
}
