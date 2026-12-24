//! What a repository's state reads as (Electron's `src/shared/git-status.ts`): the parse of
//! `git status --porcelain=v2 --branch -z`, the badge text and its spelled-out lines. The branch
//! name check and the worktree folder from the same file are `manifold_core::git_names`.

use unicode_segmentation::UnicodeSegmentation;

/// What the badge shows for a pane's folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitStatus {
    Repo(RepoStatus),
    NotRepo,
    NoGit,
    /// A real repository root the user has not vouched for on this device. Nothing but the root
    /// probe ran there; the badge shows the trust prompt with this root.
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

/// The badge: `⎇ main · 3 changed · 1 conflict · ↑2 ↓1`, a part left out at zero. The counts are
/// words, not glyphs: a bare `●6` read as "what six?".
pub fn badge_text(s: &RepoStatus) -> String {
    let mut parts = vec![format!("⎇ {}", head_name(s))];
    if dirty(s) > 0 {
        parts.push(format!("{} changed", dirty(s)));
    }
    if s.conflicts > 0 {
        parts.push(plural(s.conflicts as i64, "conflict"));
    }
    let tracking = arrows(s);
    if !tracking.is_empty() {
        parts.push(tracking.join(" "));
    }
    parts.join(" · ")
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
/// conflicts when there are any. What each count means stays in the badge's tooltip.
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

/// A header tag shows at most this many characters; its tooltip carries the whole text.
pub const TAG_MAX_CHARS: usize = 24;

/// The badge as the pane header's tag shows it (`tagText`): without the leading `⎇ `, which the
/// tag's icon stands for, and capped with an ellipsis so one long branch name cannot push the rest
/// of the header out. By grapheme, so a cap never splits an emoji or an accented letter.
pub fn tag_text(badge: &str) -> String {
    let bare = badge.strip_prefix("⎇ ").unwrap_or(badge);
    let graphemes: Vec<&str> = bare.graphemes(true).collect();
    if graphemes.len() > TAG_MAX_CHARS {
        format!("{}…", graphemes[..TAG_MAX_CHARS - 1].concat())
    } else {
        bare.to_owned()
    }
}

/// One full sentence per badge part, joined with ` · ` for the badge's tooltip. Same input as
/// [`badge_text`], so the two cannot disagree.
pub fn status_detail(s: &RepoStatus) -> Vec<String> {
    let mut lines = vec![head_line(s), changes_line(s)];
    if s.conflicts > 0 {
        let files = plural(s.conflicts as i64, "file");
        lines.push(format!("{files} with merge conflicts to resolve"));
    }
    lines.push(tracking_line(s));
    lines
}

fn head_line(s: &RepoStatus) -> String {
    match s.branch.as_deref().filter(|b| !b.is_empty()) {
        Some(branch) => format!("On branch {branch}"),
        None if s.oid.is_empty() => "Detached HEAD, no commit yet".into(),
        None => format!("Detached HEAD at {}", s.oid.chars().take(7).collect::<String>()),
    }
}

fn changes_line(s: &RepoStatus) -> String {
    if dirty(s) == 0 {
        return "No uncommitted changes".into();
    }
    let kinds = [
        (s.staged, "staged"),
        (s.unstaged, "modified"),
        (s.untracked, "untracked (new, not added yet)"),
    ];
    let kinds: Vec<String> =
        kinds.iter().filter(|(n, _)| *n > 0).map(|(n, kind)| format!("{n} {kind}")).collect();
    format!("{} not committed yet: {}", plural(dirty(s), "changed file"), kinds.join(", "))
}

fn tracking_line(s: &RepoStatus) -> String {
    let Some(upstream) = s.upstream.as_deref().filter(|u| !u.is_empty()) else {
        return "No upstream branch: nothing to push or pull".into();
    };
    let (ahead, behind) = (s.ahead.unwrap_or(0), s.behind.unwrap_or(0));
    if ahead == 0 && behind == 0 {
        return format!("Up to date with {upstream}");
    }
    let mut parts = Vec::new();
    if ahead != 0 {
        parts.push(format!("↑{ahead} = {} to push", plural(ahead, "commit")));
    }
    if behind != 0 {
        parts.push(format!("↓{behind} = {} to pull", plural(behind, "commit")));
    }
    format!("{} ({upstream})", parts.join(", "))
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
    fn the_badge_sums_the_changes_into_one_worded_count() {
        assert_eq!(badge_text(&repo()), "⎇ main");
        let dirty = RepoStatus { staged: 1, unstaged: 2, untracked: 3, ..repo() };
        assert_eq!(badge_text(&dirty), "⎇ main · 6 changed");
    }

    #[test]
    fn the_badge_shows_conflicts_and_tracking_in_a_fixed_order() {
        let s = RepoStatus { unstaged: 1, conflicts: 2, ahead: Some(3), behind: Some(4), ..repo() };
        assert_eq!(badge_text(&s), "⎇ main · 1 changed · 2 conflicts · ↑3 ↓4");
        assert_eq!(badge_text(&RepoStatus { conflicts: 1, ..repo() }), "⎇ main · 1 conflict");
        let up_to_date = RepoStatus { ahead: Some(0), behind: Some(0), ..repo() };
        assert_eq!(badge_text(&up_to_date), "⎇ main");
    }

    #[test]
    fn a_detached_badge_shows_the_short_oid_or_a_word() {
        assert_eq!(badge_text(&RepoStatus { branch: None, ..repo() }), "⎇ abc1234");
        let fresh = RepoStatus { branch: None, oid: String::new(), ..repo() };
        assert_eq!(badge_text(&fresh), "⎇ detached");
    }

    #[test]
    fn the_tag_drops_the_glyph_and_caps_by_grapheme() {
        assert_eq!(tag_text("⎇ main · 2 changed"), "main · 2 changed");
        let long = format!("⎇ {}", "b".repeat(30));
        assert_eq!(tag_text(&long), format!("{}…", "b".repeat(23)));
        assert_eq!(tag_text(&format!("⎇ {}", "c".repeat(24))), "c".repeat(24));
        // 25 family emoji: the cap keeps 23 whole ones, never half a ZWJ sequence.
        let family = "👨‍👩‍👧";
        assert_eq!(tag_text(&family.repeat(25)), format!("{}…", family.repeat(23)));
    }

    #[test]
    fn the_detail_spells_every_part_out() {
        let lines = status_detail(&RepoStatus { staged: 2, untracked: 4, ..repo() });
        assert_eq!(lines[0], "On branch main");
        let changed =
            "6 changed files not committed yet: 2 staged, 4 untracked (new, not added yet)";
        assert_eq!(lines[1], changed);
        assert_eq!(status_detail(&repo())[1], "No uncommitted changes");
        let conflicts = status_detail(&RepoStatus { conflicts: 3, ..repo() });
        assert!(conflicts.contains(&"3 files with merge conflicts to resolve".into()));
        let mut tracked = RepoStatus { ahead: Some(2), behind: Some(1), ..repo() };
        tracked.upstream = Some("o/m".into());
        let last = "↑2 = 2 commits to push, ↓1 = 1 commit to pull (o/m)";
        assert_eq!(status_detail(&tracked).last().unwrap(), last);
        let none = "No upstream branch: nothing to push or pull";
        assert_eq!(status_detail(&repo()).last().unwrap(), none);
    }
}
