//! The two versions of a file that is no text, whole, for a picture that is shown before and after.
//! Which two they are is the diff's word ([`Side`]).

use std::fs;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use crate::diff::{Side, TOO_LARGE, is_object_id, plain_file};
use crate::run::{Call, PICTURE, Watch};
use crate::service::{Disk, Git, NOT_ON_A_SERVER, RepoAt, not_run};

/// What a file holds in one of its versions. `None`: it is not in it.
pub type Version = Option<Vec<u8>>;

impl Git {
    /// What `path` held before and holds after what a diff of `side` shows, and a renamed one under
    /// its old path `from`. `Err` says in a few words why neither is shown.
    pub fn versions(
        &self,
        at: &RepoAt,
        side: &Side,
        path: &str,
        from: Option<&str>,
        watch: &Watch,
    ) -> Result<(Version, Version), String> {
        self.gate(&at.root)?;
        if at.disk != Disk::Here {
            return Err(NOT_ON_A_SERVER.into());
        }
        let old = from.unwrap_or(path);
        let kept = |name: String| self.kept(at, &name, watch);
        Ok(match side {
            Side::New => (None, lies(at, path)?),
            // Of a file in conflict nothing is staged but this branch's version.
            Side::Unstaged => {
                let staged = kept(format!(":0:{old}"))?;
                let before = staged.map_or_else(|| kept(format!(":2:{old}")), |now| Ok(Some(now)));
                (before?, lies(at, path)?)
            }
            Side::Staged => (kept(format!("HEAD:{old}"))?, kept(format!(":0:{path}"))?),
            Side::Commit { id, parent } => {
                if ![Some(id), parent.as_ref()].into_iter().flatten().all(|id| is_object_id(id)) {
                    return Err("This is not a commit".into());
                }
                let before = parent.as_ref().map(|parent| kept(format!("{parent}:{old}")));
                (before.transpose()?.flatten(), kept(format!("{id}:{path}"))?)
            }
            Side::Since(base) => {
                if !is_object_id(base) {
                    return Err("This is not a commit".into());
                }
                (kept(format!("{base}:{old}"))?, lies(at, path)?)
            }
        })
    }

    /// The version git keeps under `name`. git says of one that is not there what it says of a wrong
    /// name: the diff named it, so it is not there.
    fn kept(&self, at: &RepoAt, name: &str, watch: &Watch) -> Result<Version, String> {
        let raw = Mutex::new(Vec::new());
        let args = ["--no-optional-locks", "cat-file", "blob", name];
        let call =
            Call { watch: Some(watch), raw: Some(&raw), ..Call::new(&args, &at.root, &PICTURE) };
        let out = self.run(&call).map_err(not_run)?;
        if out.cut {
            return Err(TOO_LARGE.into());
        }
        let bytes = raw.into_inner().unwrap_or_else(PoisonError::into_inner);
        Ok((out.code == 0).then_some(bytes))
    }
}

/// The file as it lies in the checkout.
fn lies(at: &RepoAt, path: &str) -> Result<Version, String> {
    let root = Path::new(&at.root);
    if fs::symlink_metadata(root.join(path)).is_err() {
        return Ok(None);
    }
    let real_root = fs::canonicalize(root).map_err(|_| "Could not read this folder")?;
    Ok(Some(plain_file(&real_root, root, path, PICTURE.max_out)?))
}
