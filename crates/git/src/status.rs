//! What a repository's state reads as: the parse of `git status --porcelain=v2 --branch -z`, and
//! its text in a menu row.

use unicode_segmentation::UnicodeSegmentation;

/// What git says of a pane's folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitStatus {
    Repo(RepoStatus),
    NotRepo,
    NoGit,
    /// A real repository root the user has not vouched for on this device. Nothing but the root
    /// probe ran there; the pane's menu offers to trust this root.
    Untrusted {
        root: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoStatus {
    /// `None`: a detached HEAD.
    pub branch: Option<String>,
    /// Empty while the branch has no commit yet.
    pub oid: String,
    pub staged: usize,
    pub unstaged: usize,
    pub untracked: usize,
    pub conflicts: usize,
    /// `None`: no upstream.
    pub ahead: Option<i64>,
    pub behind: Option<i64>,
    pub upstream: Option<String>,
}

/// Parses `git status --porcelain=v2 --branch -z`: NUL-separated records. `# ` lines are headers,
/// `1`/`2` ordinary and renamed changes (XY = index and worktree state), `u` a conflict, `?` an
/// untracked file. Under `-z` a rename is followed by its origin path as a field of its own, which
/// is skipped so it is not counted.
pub fn parse_status_v2(raw: &str) -> RepoStatus {
    let mut s = RepoStatus::default();
    let mut fields = raw.split('\0');
    while let Some(f) = fields.next() {
        if f.is_empty() {
            continue;
        }
        if let Some(header) = f.strip_prefix("# ") {
            apply_header(&mut s, header);
        } else if count_record(&mut s, f) {
            fields.next();
        }
    }
    s
}

/// The headers of the same alone: the branch, its commit and how far it is from its upstream. No
/// change is counted.
pub fn parse_head_v2(raw: &str) -> RepoStatus {
    let mut s = RepoStatus::default();
    for header in raw.split('\0').map_while(|f| f.strip_prefix("# ")) {
        apply_header(&mut s, header);
    }
    s
}

/// `<key> <value…>`: the value is everything past the key, so a branch name with a space survives.
fn apply_header(s: &mut RepoStatus, header: &str) {
    let (key, val) = header.split_once(' ').unwrap_or((header, ""));
    match key {
        "branch.head" => s.branch = (val != "(detached)").then(|| val.to_owned()),
        "branch.oid" => s.oid = if val == "(initial)" { String::new() } else { val.to_owned() },
        "branch.upstream" => s.upstream = Some(val.to_owned()),
        "branch.ab" => {
            if let Some((ahead, behind)) = ahead_behind(val) {
                s.ahead = Some(ahead);
                s.behind = Some(behind);
            }
        }
        _ => {}
    }
}

/// `+<n> -<m>`, each possibly negative (`^\+(-?\d+) -(-?\d+)$`).
fn ahead_behind(val: &str) -> Option<(i64, i64)> {
    let (ahead, behind) = val.strip_prefix('+')?.split_once(" -")?;
    Some((integer(ahead)?, integer(behind)?))
}

fn integer(s: &str) -> Option<i64> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Counts one change record. True when the next field is its rename origin.
fn count_record(s: &mut RepoStatus, f: &str) -> bool {
    match f.chars().next() {
        Some(kind @ ('1' | '2')) => {
            let mut xy = f.chars().skip(2);
            if xy.next() != Some('.') {
                s.staged += 1;
            }
            if xy.next() != Some('.') {
                s.unstaged += 1;
            }
            kind == '2'
        }
        Some('u') => {
            s.conflicts += 1;
            false
        }
        Some('?') => {
            s.untracked += 1;
            false
        }
        _ => false,
    }
}

/// The longest text at a menu row's right end.
pub const TAG_MAX_CHARS: usize = 24;

/// `text` for a menu row's right end, cut with "…" so that one long branch name does not make the
/// menu wide. By grapheme, so a cut never splits an emoji or an accented letter.
pub fn tag_text(text: &str) -> String {
    let graphemes: Vec<&str> = text.graphemes(true).collect();
    if graphemes.len() > TAG_MAX_CHARS {
        format!("{}…", graphemes[..TAG_MAX_CHARS - 1].concat())
    } else {
        text.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_branch_ahead_behind_and_the_counts() {
        let raw = [
            "# branch.oid abc1234",
            "# branch.head main",
            "# branch.upstream origin/main",
            "# branch.ab +2 -1",
            "1 M. N... 100644 100644 100644 aaa bbb staged.txt",
            "1 .M N... 100644 100644 100644 ccc ddd mod.txt",
            "? untracked.txt",
            "",
        ]
        .join("\0");
        let expected = RepoStatus {
            branch: Some("main".into()),
            oid: "abc1234".into(),
            staged: 1,
            unstaged: 1,
            untracked: 1,
            conflicts: 0,
            ahead: Some(2),
            behind: Some(1),
            upstream: Some("origin/main".into()),
        };
        assert_eq!(parse_status_v2(&raw), expected);
    }

    #[test]
    fn a_detached_head_and_no_upstream_are_none() {
        let raw = ["# branch.oid deadbee", "# branch.head (detached)", ""].join("\0");
        let s = parse_status_v2(&raw);
        assert_eq!((s.branch, s.upstream, s.ahead, s.behind), (None, None, None, None));
        assert_eq!(s.oid, "deadbee");
    }

    #[test]
    fn counts_conflicts_and_skips_a_rename_origin() {
        let raw = [
            "# branch.oid abc",
            "# branch.head main",
            "u UU N... 100644 100644 100644 100644 h1 h2 h3 both.txt",
            "2 R. N... 100644 100644 100644 h4 h5 R100 new.txt",
            "? not-counted-its-the-origin",
            "? extra.txt",
            "",
        ]
        .join("\0");
        let s = parse_status_v2(&raw);
        assert_eq!((s.conflicts, s.staged, s.unstaged, s.untracked), (1, 1, 0, 1));
    }

    #[test]
    fn a_tag_is_cut_by_grapheme() {
        assert_eq!(tag_text(&"b".repeat(30)), format!("{}…", "b".repeat(23)));
        assert_eq!(tag_text(&"c".repeat(24)), "c".repeat(24));
        // 25 family emoji: the cut keeps 23 whole ones, never half a ZWJ sequence.
        let family = "👨‍👩‍👧";
        assert_eq!(tag_text(&family.repeat(25)), format!("{}…", family.repeat(23)));
    }
}
