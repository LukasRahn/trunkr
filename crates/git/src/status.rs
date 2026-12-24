//! What a repository's state reads as: the parse of `git status --porcelain=v2 --branch -z`, and
//! the git menu's head.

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

fn plural(n: i64, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

fn dirty(s: &RepoStatus) -> i64 {
    (s.staged + s.unstaged + s.untracked) as i64
}

/// The branch, else the detached commit.
fn head_name(s: &RepoStatus) -> String {
    match &s.branch {
        Some(branch) => branch.clone(),
        None if s.oid.is_empty() => "detached".into(),
        None => s.oid.chars().take(7).collect(),
    }
}

/// `↑2`, `↓1`: commits ahead of and behind the upstream, none at zero.
fn arrows(s: &RepoStatus) -> Vec<String> {
    let ahead = s.ahead.filter(|&n| n != 0).map(|n| format!("↑{n}"));
    let behind = s.behind.filter(|&n| n != 0).map(|n| format!("↓{n}"));
    ahead.into_iter().chain(behind).collect()
}

/// The git menu's head (#583): `main ↑1 ↓2`, then `3 changed · tracks origin/main`, then the
/// conflicts when there are any.
pub fn menu_head(s: &RepoStatus) -> Vec<String> {
    let first = std::iter::once(head_name(s)).chain(arrows(s)).collect::<Vec<_>>().join(" ");
    let changes = match dirty(s) {
        0 => "No changes".to_owned(),
        n => format!("{n} changed"),
    };
    let tracks = match s.upstream.as_deref().filter(|u| !u.is_empty()) {
        Some(upstream) => format!("tracks {upstream}"),
        None => "no upstream".to_owned(),
    };
    let mut lines = vec![first, format!("{changes} · {tracks}")];
    if s.conflicts > 0 {
        lines.push(plural(s.conflicts as i64, "conflict"));
    }
    lines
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

    fn repo() -> RepoStatus {
        RepoStatus { branch: Some("main".into()), oid: "abc1234def".into(), ..Default::default() }
    }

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

    /// #583: the menu's head is the branch with its arrows, then the changes and the upstream in
    /// one line, then the conflicts only when there are some.
    #[test]
    fn the_menu_head_is_two_lines_and_conflicts() {
        let mut s = repo();
        assert_eq!(menu_head(&s), ["main", "No changes · no upstream"]);
        s.upstream = Some("origin/main".into());
        (s.ahead, s.behind, s.unstaged, s.untracked, s.conflicts) = (Some(1), Some(2), 2, 1, 2);
        assert_eq!(menu_head(&s), ["main ↑1 ↓2", "3 changed · tracks origin/main", "2 conflicts"]);
        s.branch = None;
        assert_eq!(menu_head(&s)[0], "abc1234 ↑1 ↓2", "detached: the commit");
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
