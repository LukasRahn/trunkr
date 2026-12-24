//! The parser of git's status against frozen answers, `git-status.json`. Never re-bless it to make a
//! change pass: what a user reads of a repository starts there.

use serde_json::{Value, json};
use trunkr_git::status::{RepoStatus, parse_status_v2};

/// The porcelain each answer in the fixture belongs to, a case per line: `name=record|record|…`,
/// each record NUL-terminated as `git status -z` writes it.
const CASES: &str = "\
empty=
clean-tracking=# branch.oid abc1234def|# branch.head main|# branch.upstream origin/main|# branch.ab +0 -0
ahead-behind=# branch.oid abc1234def|# branch.head feat/x|# branch.upstream origin/feat/x|# branch.ab +3 -7
ab-malformed=# branch.oid abc|# branch.head main|# branch.upstream o/m|# branch.ab 3 7
ab-negative=# branch.oid abc|# branch.head main|# branch.upstream o/m|# branch.ab +-1 --2
detached=# branch.oid deadbeefcafe|# branch.head (detached)
initial=# branch.oid (initial)|# branch.head main|? new.txt
branch-with-space=# branch.oid abc|# branch.head weird name|# branch.unknown x y
mixed=# branch.oid abc1234|# branch.head main|# branch.upstream origin/main|# branch.ab +2 -1|1 M. N... 100644 100644 100644 aaa bbb staged.txt|1 .M N... 100644 100644 100644 ccc ddd mod.txt|1 MM N... 100644 100644 100644 eee fff both.txt|1 A. N... 000000 100644 100644 000 111 added.txt|1 .D N... 100644 100644 000000 222 333 gone.txt|1 D. N... 100644 000000 000000 444 000 removed.txt|1 .T N... 100644 100644 120000 555 666 typechange.txt|1 AD N... 000000 100644 000000 000 777 add-then-del.txt|2 R. N... 100644 100644 100644 888 999 R100 new name.txt|old name.txt|2 RM N... 100644 100644 100644 888 999 R90 renamed-mod.txt|orig.txt|2 C. N... 100644 100644 100644 888 999 C75 copied.txt|src.txt|u UU N... 100644 100644 100644 100644 h1 h2 h3 conflict both.txt|u AA N... 000000 100644 100644 100644 h1 h2 h3 aa.txt|? untracked file.txt|? dir/nested.txt|! ignored.txt
rename-origin-looks-like-record=# branch.head main|2 R. N... 100644 100644 100644 a b R100 dst|? not-untracked-its-the-origin|? real-untracked
unknown-record-types=# branch.head main|x weird|# |#nospace|?";

fn porcelain() -> Vec<(&'static str, String)> {
    let mut cases: Vec<(&str, String)> = CASES
        .lines()
        .map(|line| {
            let (name, records) = line.split_once('=').unwrap();
            let records = records.split('|').filter(|r| !r.is_empty());
            (name, records.map(|r| format!("{r}\0")).collect())
        })
        .collect();
    let last = "# branch.head main\x001 .M N... 100644 100644 100644 a b last.txt";
    cases.push(("no-trailing-nul", last.into()));
    cases
}

fn golden() -> Value {
    serde_json::from_str(include_str!("fixtures/git-status.json")).unwrap()
}

/// The frozen object for a status.
fn to_json(s: &RepoStatus) -> Value {
    json!({
        "kind": "repo",
        "branch": s.branch,
        "oid": s.oid,
        "staged": s.staged,
        "unstaged": s.unstaged,
        "untracked": s.untracked,
        "conflicts": s.conflicts,
        "ahead": s.ahead,
        "behind": s.behind,
        "upstream": s.upstream,
    })
}

#[test]
fn the_parser_answers_as_frozen() {
    let golden = golden();
    let cases = porcelain();
    for (name, raw) in &cases {
        let s = parse_status_v2(raw);
        assert_eq!(to_json(&s), golden["v2"][*name], "{name}");
    }
    let mut names: Vec<&str> = cases.iter().map(|(name, _)| *name).collect();
    let pinned = golden["v2"].as_object().unwrap();
    let mut pinned: Vec<&str> = pinned.keys().map(String::as_str).collect();
    names.sort();
    pinned.sort();
    assert_eq!(names, pinned);
}
