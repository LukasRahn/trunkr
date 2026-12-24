//! The badge's parser and texts against what Electron's own code returned: `git-status.json` is
//! its characterization pin (`src/shared/__golden__`, 1d9af70f), copied unchanged. Never re-bless
//! it to make a change pass: the badge and its menu are what a user reads.

use manifold_git::status::{RepoStatus, badge_text, parse_status_v2, status_detail};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The porcelain each answer in the fixture belongs to (`git-status.golden.test.ts`), a case per
/// line: `name=record|record|…`, each record NUL-terminated as `git status -z` writes it.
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

/// Electron's object for a status.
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
fn the_parser_and_the_texts_answer_as_electron_did() {
    let golden = golden();
    let cases = porcelain();
    for (name, raw) in &cases {
        let s = parse_status_v2(raw);
        assert_eq!(to_json(&s), golden["v2"][*name], "{name}");
        assert_eq!(badge_text(&s), golden["badge"][*name], "{name}");
        assert_eq!(json!(status_detail(&s)), golden["detail"][*name], "{name}");
    }
    let mut names: Vec<&str> = cases.iter().map(|(name, _)| *name).collect();
    let pinned = golden["v2"].as_object().unwrap();
    let mut pinned: Vec<&str> = pinned.keys().map(String::as_str).collect();
    names.sort();
    pinned.sort();
    assert_eq!(names, pinned);
}

/// Every combination the texts branch on, hashed as Electron hashed them: SHA-256 over
/// `JSON.stringify([badge, detail])` and a NUL per status, the last loop innermost.
#[test]
fn the_texts_over_every_combination_hash_to_electrons_digest() {
    let branches = [Some("main"), None];
    let oids = ["0123456789abcdef", ""];
    let (staged, unstaged, untracked, conflicts) = ([0, 1, 2], [0, 1, 3], [0, 1, 4], [0, 1, 2]);
    let upstreams = [None, Some("origin/main")];
    let aheads = [None, Some(0), Some(1), Some(5)];
    let behinds = [None, Some(0), Some(1), Some(6)];
    let sizes = [2, 2, 3, 3, 3, 3, 2, 4, 4];
    let total: usize = sizes.iter().product();
    let mut hash = Sha256::new();
    for n in 0..total {
        let mut digit = [0; 9];
        let mut rest = n;
        for i in (0..9).rev() {
            digit[i] = rest % sizes[i];
            rest /= sizes[i];
        }
        let s = RepoStatus {
            branch: branches[digit[0]].map(Into::into),
            oid: oids[digit[1]].into(),
            staged: staged[digit[2]],
            unstaged: unstaged[digit[3]],
            untracked: untracked[digit[4]],
            conflicts: conflicts[digit[5]],
            upstream: upstreams[digit[6]].map(Into::into),
            ahead: aheads[digit[7]],
            behind: behinds[digit[8]],
        };
        hash.update(json!([badge_text(&s), status_detail(&s)]).to_string());
        hash.update("\0");
    }
    let golden = golden();
    assert_eq!(total, golden["matrixCount"]);
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(digest, golden["matrixDigest"]);
}
