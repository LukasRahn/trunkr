//! Which files of a branch the user has looked at. Each is kept with what it changed then
//! ([`crate::whole::Read::seal`]): once that is something else, it is to be looked at again.

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::notes::same_checkout;

/// The most files that are kept, of all branches.
const MOST: usize = 10_000;
/// So long one is kept, in milliseconds.
const KEPT: u64 = 90 * 24 * 60 * 60 * 1000;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Look {
    /// The checkout ([`crate::service::RepoAt::key`]), its branch and the file.
    root: String,
    branch: String,
    path: String,
    seal: u64,
    when: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Looked(Vec<Look>);

impl Looked {
    /// The files of the branch `branch` in the checkout `root`, and what each changed.
    pub fn of(&self, root: &str, branch: &str) -> HashMap<String, u64> {
        let own = self.0.iter().filter(|look| look.is_of(root, branch));
        own.map(|look| (look.path.clone(), look.seal)).collect()
    }

    /// `path` was looked at when it changed what `seal` stands for. `None`: it was not.
    pub fn set(&mut self, root: &str, branch: &str, path: &str, seal: Option<u64>, now: u64) {
        self.0.retain(|look| look.path != path || !look.is_of(root, branch));
        let Some(seal) = seal else { return };
        if self.0.len() >= MOST {
            self.0.remove(0);
        }
        let (root, branch, path) = (root.to_owned(), branch.to_owned(), path.to_owned());
        self.0.push(Look { root, branch, path, seal, when: now });
    }

    pub(crate) fn roots(&mut self) -> impl Iterator<Item = &mut String> {
        self.0.iter_mut().map(|look| &mut look.root)
    }

    pub(crate) fn expire(&mut self, now: u64) {
        self.0.retain(|look| now.saturating_sub(look.when) < KEPT);
    }

    pub(crate) fn json(&self) -> Value {
        let one = |look: &Look| {
            json!([look.root, look.branch, look.path, format!("{:016x}", look.seal), look.when])
        };
        self.0.iter().map(one).collect()
    }

    /// One that does not read is left out.
    pub(crate) fn parse(list: &Value) -> Looked {
        let one = |look: &Value| {
            let text = |at: usize| look[at].as_str().map(str::to_owned);
            Some(Look {
                root: text(0)?,
                branch: text(1)?,
                path: text(2)?,
                seal: u64::from_str_radix(look[3].as_str()?, 16).ok()?,
                when: look[4].as_u64()?,
            })
        };
        Looked(list.as_array().into_iter().flatten().filter_map(one).take(MOST).collect())
    }
}

impl Look {
    fn is_of(&self, root: &str, branch: &str) -> bool {
        self.branch == branch && same_checkout(&self.root, root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WHEN a file was looked at, THEN that is known of this branch in this checkout alone, until it is
    /// taken back or long ago.
    #[test]
    fn a_file_is_looked_at_in_its_branch() {
        let mut all = Looked::default();
        all.set("/code/shop", "feat/x", "a.rs", Some(u64::MAX), 1);
        all.set("/code/shop", "feat/x", "b.rs", Some(7), 2);
        all.set("/code/shop", "feat/x", "a.rs", Some(8), 3);
        all.set("/code/shop", "feat/y", "a.rs", Some(9), 4);
        let of = |all: &Looked, root: &str, branch: &str| {
            let mut own: Vec<_> = all.of(root, branch).into_iter().collect();
            own.sort();
            own
        };
        let want = [("a.rs".to_owned(), 8), ("b.rs".to_owned(), 7)];
        assert_eq!(of(&all, "/code/shop", "feat/x"), want);
        assert_eq!(of(&all, "/code/other", "feat/x"), []);
        assert_eq!(Looked::parse(&all.json()), all);
        assert_eq!(Looked::parse(&json!([["/x", "b", "c", "no", 1], 3])), Looked::default());
        assert_eq!(Looked::parse(&Value::Null), Looked::default());

        all.set("/code/shop", "feat/x", "a.rs", None, 5);
        assert_eq!(of(&all, "/code/shop", "feat/x"), [("b.rs".to_owned(), 7)]);
        all.expire(3 + KEPT);
        assert_eq!(of(&all, "/code/shop", "feat/x"), []);
        assert_eq!(of(&all, "/code/shop", "feat/y").len(), 1);
    }
}
