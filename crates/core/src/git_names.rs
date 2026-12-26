//! Branch and worktree names, checked before they reach `git`: the checks of the tab Git and of
//! `trunkr_git`.

use crate::js::js_space;
use crate::pane_names::says_little;
use crate::sftp::is_device_name;
use std::path::{Path, PathBuf};

/// What git itself drops when it moves into another repository (`git rev-parse
/// --local-env-vars`), and `GIT_NAMESPACE`, which picks the refs git reads. Started from a hook or
/// a shell with `GIT_DIR` set, the root probe would answer for that, not the folder
/// `trunkr_git::preflight` read. Without `GIT_CONFIG_COUNT` git reads no `GIT_CONFIG_KEY_<n>`. Kept:
/// the user's own settings that name no repository (`GIT_CONFIG_GLOBAL`, `GIT_CONFIG_SYSTEM`,
/// `GIT_CEILING_DIRECTORIES`), which the git they type in a pane goes by too.
pub const REPO_ENV: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_CONFIG",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_DIR",
    "GIT_GRAFT_FILE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_INTERNAL_SUPER_PREFIX",
    "GIT_NAMESPACE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_OBJECT_DIRECTORY",
    "GIT_PREFIX",
    "GIT_REPLACE_REF_BASE",
    "GIT_SHALLOW_FILE",
    "GIT_WORK_TREE",
];

/// Why `name` cannot be a branch, or `None` when it can. A leading `-` would make git read the
/// branch as an option (argv injection). The rest approximates git's own ref rules (no space or
/// control character, none of `~^:?*[]\`, no `..` or `@{`, no leading, trailing or doubled `/`, no
/// trailing `.` or `.lock`), so a bad name fails before git is spawned; whoever spawns git checks
/// again at the sink. The name is judged trimmed, as JavaScript's `trim` would.
pub fn validate_branch_name(name: &str) -> Option<&'static str> {
    let n = name.trim_matches(js_space);
    if n.is_empty() {
        return Some("Enter a branch name");
    }
    if n.starts_with('-') {
        return Some(r#"Branch name cannot start with "-""#);
    }
    if n.starts_with('/') || n.ends_with('/') || n.contains("//") {
        return Some(r#"Invalid "/" placement"#);
    }
    if n.ends_with('.') || n.ends_with(".lock") {
        return Some(r#"Branch name cannot end with "." or ".lock""#);
    }
    if n.contains("..") || n.contains("@{") {
        return Some("Branch name has an invalid sequence");
    }
    if n.contains(' ') {
        return Some("A branch name has no spaces");
    }
    let bad = |c: char| matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | ']' | '\\');
    if n.chars().any(|c| bad(c) || c.is_ascii_control()) {
        return Some("Branch name has an invalid character");
    }
    None
}

/// A folder name for `branch`: every run of path separators, ref-illegal characters (space, tab,
/// `~^:?*[]`) and what Windows takes in no name (`"<>|`) becomes one `-`, dashes at either end go,
/// and nothing left is `work`. A name Windows keeps for a device gets a `-` (`con-`), everywhere: the
/// same branch makes the same folder on each of the user's devices.
pub fn worktree_slug(branch: &str) -> String {
    let mut out = String::with_capacity(branch.len());
    let mut in_run = false;
    for c in branch.chars() {
        if c == '\t' || r#"/\ ~^:?*[]"<>|"#.contains(c) {
            if !in_run {
                out.push('-');
            }
            in_run = true;
        } else {
            out.push(c);
            in_run = false;
        }
    }
    let slug = out.trim_matches('-');
    let base = slug.split('.').next().unwrap_or_default();
    if is_device_name(base) {
        return format!("{base}-{}", &slug[base.len()..]);
    }
    if slug.is_empty() { "work".to_owned() } else { slug.to_owned() }
}

/// The longest branch name made of a topic.
const TOPIC_BRANCH_LEN: usize = 40;

/// The branch a topic becomes ("Fix the login redirect": `fix-the-login-redirect`): its words in
/// lower case, plain ASCII, cut after a whole one that says something ("add-a-coupon-field", never
/// "add-a-coupon-field-to-the"). `None` where nothing is left of it, or that is still no branch: a
/// topic is text from outside.
pub fn topic_branch(topic: &str) -> Option<String> {
    let mut plain = String::new();
    for c in topic.chars().flat_map(char::to_lowercase) {
        match (c.is_ascii_alphanumeric(), ascii_of(c)) {
            (true, _) => plain.push(c),
            (_, Some(ascii)) => plain.push_str(ascii),
            // "don't" is one word, and an accent on its own belongs to the letter before it.
            _ if matches!(c, '\'' | '\u{2019}' | '\u{300}'..='\u{36f}') => {}
            _ => plain.push(' '),
        }
    }
    let mut slug = String::new();
    for word in plain.split_whitespace() {
        let room = TOPIC_BRANCH_LEN - slug.len();
        if slug.is_empty() {
            slug.push_str(&word[..word.len().min(room)]);
        } else if word.len() < room {
            slug.push('-');
            slug.push_str(word);
        } else {
            while let Some((rest, _)) = slug.rsplit_once('-').filter(|(_, w)| says_little(w)) {
                slug.truncate(rest.len());
            }
            break;
        }
    }
    // On Windows and macOS `head` is git's own HEAD.
    let taken = is_device_name(&slug) || slug == "head";
    let slug = if taken { format!("{slug}-1") } else { slug };
    validate_branch_name(&slug).is_none().then_some(slug)
}

/// The lower-case Latin letters with accents, and how plain ASCII writes them.
const ACCENTS: [(&str, &str); 24] = [
    ("äæ", "ae"),
    ("öøœ", "oe"),
    ("ü", "ue"),
    ("ß", "ss"),
    ("þ", "th"),
    ("àáâãåāăą", "a"),
    ("çćĉċč", "c"),
    ("ðďđ", "d"),
    ("èéêëēĕėęě", "e"),
    ("ĝğġģ", "g"),
    ("ĥħ", "h"),
    ("ìíîïĩīĭįı", "i"),
    ("ĵ", "j"),
    ("ķ", "k"),
    ("ĺļľŀł", "l"),
    ("ñńņň", "n"),
    ("òóôõōŏő", "o"),
    ("ŕŗř", "r"),
    ("śŝşš", "s"),
    ("ţťŧ", "t"),
    ("ùúûũūŭůűų", "u"),
    ("ŵ", "w"),
    ("ýÿŷ", "y"),
    ("źżž", "z"),
];

fn ascii_of(c: char) -> Option<&'static str> {
    ACCENTS.iter().find(|(accented, _)| accented.contains(c)).map(|&(_, ascii)| ascii)
}

/// Where the worktree for `branch` of the repo at `root` goes: `<parent>/<repo>.worktrees/<slug>`.
/// Outside the repo, so it shows in neither its status nor the Files watcher, yet right beside it.
///
/// Rebuilt from its components, as Node's `join` does: git prints the top level with `/` on
/// Windows, and a path compared as text against a stored one must not mix `/` and `\`.
pub fn worktree_path(root: &Path, branch: &str) -> PathBuf {
    worktrees_folder(root).join(worktree_slug(branch)).components().collect()
}

/// [`worktree_path`] on a server: a path of its system as text, whatever this one's separator is.
pub fn worktree_path_there(root: &str, branch: &str) -> String {
    format!("{}/{}", worktrees_folder_there(root), worktree_slug(branch))
}

/// The folder beside the repo at `root` that keeps the worktrees made here.
pub fn worktrees_folder(root: &Path) -> PathBuf {
    let mut dir = root.file_name().unwrap_or_default().to_os_string();
    dir.push(".worktrees");
    root.with_file_name(dir)
}

/// [`worktrees_folder`] on a server.
pub fn worktrees_folder_there(root: &str) -> String {
    format!("{}.worktrees", root.trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_a_normal_slash_namespaced_branch() {
        assert_eq!(validate_branch_name("mani/adalbert"), None);
        // Judged trimmed, like JavaScript's trim (which takes U+FEFF too).
        assert_eq!(validate_branch_name(" mani/adalbert\u{feff}"), None);
    }

    #[test]
    fn rejects_empty_leading_dash_spaces_dots_and_other_ref_illegal_input() {
        for bad in ["", "  ", "-oops", "has space", "a..b", "foo~1", "ends/", "x.lock"] {
            assert!(validate_branch_name(bad).is_some(), "{bad:?}");
        }
        for bad in ["/lead", "a//b", "dot.", "a@{0}", "a:b", "a?b", "a*b", "a[b]", r"a\b"] {
            assert!(validate_branch_name(bad).is_some(), "{bad:?}");
        }
        for bad in ["tab\there", "nul\u{0}", "del\u{7f}", "esc\u{1b}"] {
            assert!(validate_branch_name(bad).is_some(), "{bad:?}");
        }
    }

    #[test]
    fn says_what_is_wrong() {
        assert_eq!(validate_branch_name(" "), Some("Enter a branch name"));
        assert_eq!(validate_branch_name("-x"), Some(r#"Branch name cannot start with "-""#));
        assert_eq!(validate_branch_name("x/"), Some(r#"Invalid "/" placement"#));
        let dot = Some(r#"Branch name cannot end with "." or ".lock""#);
        assert_eq!(validate_branch_name("x."), dot);
        assert_eq!(validate_branch_name("a@{b"), Some("Branch name has an invalid sequence"));
        assert_eq!(validate_branch_name("a b"), Some("A branch name has no spaces"));
        assert_eq!(validate_branch_name("a^b"), Some("Branch name has an invalid character"));
    }

    #[test]
    fn slug_collapses_path_separators_and_unsafe_chars_to_dashes() {
        assert_eq!(worktree_slug("mani/adalbert"), "mani-adalbert");
        assert_eq!(worktree_slug("feature/a b"), "feature-a-b");
        assert_eq!(worktree_slug(r"a/\ b"), "a-b");
        assert_eq!(worktree_slug("-x-"), "x");
        assert_eq!(worktree_slug("//"), "work");
        assert_eq!(worktree_slug(""), "work");
        assert_eq!(worktree_slug("fix<a>|b"), "fix-a-b");
    }

    #[test]
    fn a_slug_is_never_a_device_of_windows() {
        assert_eq!(worktree_slug("con"), "con-");
        assert_eq!(worktree_slug("/NUL/"), "NUL-");
        assert_eq!(worktree_slug("aux.fix"), "aux-.fix");
        assert_eq!(worktree_slug("com1"), "com1-");
        assert_eq!(worktree_slug("feat/con"), "feat-con");
        assert_eq!(worktree_slug("console"), "console");
    }

    #[test]
    fn a_topic_becomes_a_plain_branch_name() {
        let branch = |topic: &str| topic_branch(topic);
        assert_eq!(branch("Fix login redirect").as_deref(), Some("fix-login-redirect"));
        assert_eq!(branch("  Don\u{2019}t (re)load #12! ").as_deref(), Some("dont-re-load-12"));
        assert_eq!(branch("Größe der Café-Liste").as_deref(), Some("groesse-der-cafe-liste"));
        let long = "Rework the settings page so that every section can be found";
        assert_eq!(branch(long).as_deref(), Some("rework-the-settings-page"));
        let whole = "Move the login to";
        assert_eq!(branch(whole).as_deref(), Some("move-the-login-to"), "nothing was cut");
        assert_eq!(branch(&"x".repeat(60)).map(|b| b.len()), Some(TOPIC_BRANCH_LEN));
        for nothing in ["", "  ", "\u{65e5}\u{672c}", "--", "\u{1b}\u{202e}"] {
            assert_eq!(branch(nothing), None, "{nothing:?}");
        }
        assert_eq!(branch("--force").as_deref(), Some("force"), "never an option");
        assert_eq!(branch("a\nb; rm -rf ~").as_deref(), Some("a-b-rm-rf"));
        assert_eq!(branch("con").as_deref(), Some("con-1"));
        assert_eq!(branch("HEAD").as_deref(), Some("head-1"));
        assert_eq!(branch("Cafe\u{301} \u{130}list").as_deref(), Some("cafe-ilist"));
        assert_eq!(branch("../../etc/passwd").as_deref(), Some("etc-passwd"));
        assert_eq!(branch("\u{1f680}\u{1f525}"), None, "only emoji");
    }

    #[test]
    fn a_worktree_sits_beside_its_repo() {
        let path = worktree_path(Path::new("/home/u/repo"), "mani/fix-auth");
        assert_eq!(path, Path::new("/home/u/repo.worktrees/mani-fix-auth"));
        let path = worktree_path(Path::new("/home/u/repo/"), "x");
        assert_eq!(path, Path::new("/home/u/repo.worktrees/x"));
        // A `.` segment goes, as in Node's `join`. Compared as text, since `Path` equality skips a
        // `.` too; the separator is the platform's (Windows writes `\` for the rebuilt path).
        let path = worktree_path(Path::new("/home/u/./repo"), "x");
        let want = ["", "home", "u", "repo.worktrees", "x"].join(std::path::MAIN_SEPARATOR_STR);
        assert_eq!(path.to_str(), Some(want.as_str()));
    }

    /// The same rule on a server, with its separator on every system.
    #[test]
    fn a_worktree_on_a_server_sits_beside_its_repo() {
        let path = worktree_path_there("/home/u/repo", "mani/fix-auth");
        assert_eq!(path, "/home/u/repo.worktrees/mani-fix-auth");
        assert_eq!(worktree_path_there("/srv/my repo/", "x"), "/srv/my repo.worktrees/x");
    }

    #[cfg(windows)]
    #[test]
    fn a_worktree_path_has_one_kind_of_separator_on_windows() {
        // `git rev-parse --show-toplevel` answers with forward slashes there.
        let path = worktree_path(Path::new("C:/Users/x/repo"), "mani/fix");
        assert_eq!(path.to_str(), Some(r"C:\Users\x\repo.worktrees\mani-fix"));
    }
}
