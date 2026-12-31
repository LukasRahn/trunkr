use super::*;
use serde_json::json;

const ONE: &str = "7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92";
const TWO: &str = "0f6c1e3a-1111-4222-8333-944455556666";
const THREE: &str = "11111111-1111-4222-8333-944455556666";

/// The folders of two accounts, and projects that need no folder of their own.
struct Accounts(tempfile::TempDir);

fn code(name: &str) -> String {
    if cfg!(windows) { format!(r"C:\code\{name}") } else { format!("/code/{name}") }
}

fn moves(from: &str, to: &str) -> Moves {
    Moves::rename(&code(from), to, true, cfg!(windows))
}

impl Accounts {
    fn new() -> Accounts {
        Accounts(tempfile::tempdir().unwrap())
    }

    fn all(&self) -> Vec<PathBuf> {
        ["a", "b"].map(|name| self.0.path().join(name)).into()
    }

    fn write(&self, account: &str, project: &str, at: &str, text: &str) {
        let projects = self.0.path().join(account).join("projects");
        let file = projects.join(mangle_project_dir(&code(project))).join(at);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    /// A conversation that began in `folder`, in the folder Claude Code has for `project`.
    fn talk(&self, account: &str, project: &str, sid: &str, folder: &str) {
        let cwd = json!(code(folder));
        let text = format!("{{\"type\":\"mode\"}}\n{{\"cwd\":{cwd},\"sid\":\"{sid}\"}}\n");
        self.write(account, project, &format!("{sid}.jsonl"), &text);
        self.write(account, project, &format!("{sid}/subagents/agent-1.jsonl"), sid);
    }

    /// Every file and what is in it, by `account/project/place`, the part of the name all have left out.
    fn tree(&self) -> Vec<(String, String)> {
        let prefix = format!("{}-", mangle_project_dir(&code("")));
        let mut out = Vec::new();
        for account in ["a", "b"] {
            let projects = self.0.path().join(account).join("projects");
            for at in listed(&projects) {
                let text = fs::read_to_string(projects.join(&at)).unwrap();
                let at = at.to_str().unwrap().replace('\\', "/");
                out.push((format!("{account}/{}", at.replacen(&prefix, "", 1)), text));
            }
        }
        out
    }

    /// The names of it alone, without the subagents'.
    fn names(&self) -> Vec<String> {
        let all = self.tree().into_iter().map(|(at, _)| at);
        all.filter(|at| !at.contains("subagents")).collect()
    }
}

fn go(accounts: &Accounts, moves: &Moves, known: &[&str]) -> Carried {
    let known: Vec<String> = known.iter().map(|name| code(name)).collect();
    move_buckets(&accounts.all(), moves, &known, &Past::default(), &[])
}

#[test]
fn conversations_and_notes_go_along_in_every_account_and_come_back() {
    let it = Accounts::new();
    it.talk("a", "shop", ONE, "shop");
    it.talk("b", "shop", TWO, "shop");
    it.write("a", "shop", "memory/MEMORY.md", "- [Rows](rows.md)\n");
    // A worktree's, one nobody lists any more, one with notes alone, and a folder inside.
    it.talk("a", "shop.worktrees/fix", TWO, "shop.worktrees/fix");
    it.talk("b", "shop.worktrees/gone", THREE, "shop.worktrees/gone");
    it.write("b", "shop.worktrees/notes", "memory/a.md", "a");
    it.talk("a", "shop/apps/web", THREE, "shop/apps/web");
    // Two that begin alike.
    it.talk("a", "shop-old", ONE, "shop-old");
    it.write("b", "shop-older", "memory/a.md", "not ours");
    let before = it.tree();

    let there = moves("shop", "store");
    let done = go(&it, &there, &["shop", "shop.worktrees/fix", "shop.worktrees/notes", "docs"]);
    assert_eq!((done.buckets.len(), done.left), (6, Left::default()));
    let after: Vec<_> = before
        .iter()
        .map(|(at, text)| match at.contains("shop-old") {
            true => (at.clone(), text.clone()),
            false => (at.replacen("shop", "store", 1), text.clone()),
        })
        .collect();
    let sorted = |mut tree: Vec<(String, String)>| {
        tree.sort();
        tree
    };
    assert_eq!(sorted(it.tree()), sorted(after));
    assert_eq!(go(&it, &there, &["shop"]), Carried::default(), "again: nothing is left");

    // What was said and noted meanwhile goes back too.
    it.talk("a", "store", THREE, "store");
    assert!(done.buckets.iter().all(|bucket| bucket.undo().is_none()));
    let mut now = it.tree();
    now.retain(|(at, _)| !(at.contains(THREE) && at.starts_with("a/") && !at.contains("apps")));
    assert_eq!(sorted(now), sorted(before));
    assert!(it.names().iter().any(|at| at.ends_with(&format!("shop/{THREE}.jsonl"))));
}

/// `shop.app` and `shop-app` have one folder there: only what names the renamed one goes, and both have
/// the notes.
#[test]
fn a_project_that_only_looks_alike_keeps_its_conversations() {
    let it = Accounts::new();
    it.talk("a", "shop.app", ONE, "shop.app");
    it.talk("a", "shop-app", TWO, "shop-app");
    it.write("a", "shop-app", "memory/a.md", "a");
    // Another account has the neighbour's alone, though the name is known.
    it.talk("b", "shop-app", THREE, "shop-app");
    let before = it.tree();
    let done = go(&it, &moves("shop.app", "store"), &["shop.app"]);
    assert_eq!((done.buckets.len(), done.left), (1, Left::default()));
    let one = |project: &str, sid: &str| format!("a/{project}/{sid}.jsonl");
    let want = [
        one("shop-app", TWO),
        "a/shop-app/memory/a.md".into(),
        one("store", ONE),
        "a/store/memory/a.md".into(),
        format!("b/shop-app/{THREE}.jsonl"),
    ];
    assert_eq!(it.names(), want);
    assert_eq!(done.buckets[0].undo(), Left::default());
    assert_eq!(it.tree(), before);
    // To the look-alike's name: it is there already.
    let same = Moves::rename(&code("shop.app"), "shop-app", true, cfg!(windows));
    assert_eq!(go(&it, &same, &["shop.app"]), Carried::default());
}

/// Conversations and notes of a project that had the name before stay, next to those that come.
#[test]
fn a_name_that_was_used_before_loses_nothing() {
    let it = Accounts::new();
    it.talk("a", "shop", ONE, "shop");
    it.write("a", "shop", "memory/MEMORY.md", "# Notes\n\n- [Rows](rows.md)\n- [New](new.md)\n");
    it.write("a", "shop", "memory/rows.md", "ours");
    it.write("a", "shop", "memory/new.md", "new");
    it.talk("a", "store", TWO, "store");
    it.write("a", "store", "memory/MEMORY.md", "- [Rows](rows.md)\n- [Left](left.md)\n");
    it.write("a", "store", "memory/rows.md", "theirs");
    it.write("a", "store", "memory/left.md", "left");
    // One conversation in both, which went on in the one that is there.
    let begun = format!("{{\"cwd\":{}}}\n", json!(code("shop")));
    it.write("a", "shop", &format!("{THREE}.jsonl"), &begun);
    it.write("a", "store", &format!("{THREE}.jsonl"), &format!("{begun}more\n"));
    let before = it.tree();

    let done = go(&it, &moves("shop", "store"), &["shop"]);
    assert_eq!((done.buckets.len(), done.left), (1, Left::default()));
    let tree = it.tree();
    let text = |at: &str| {
        let found = tree.iter().find(|(name, _)| name.ends_with(at));
        found.unwrap_or_else(|| panic!("{at}: {tree:?}")).1.clone()
    };
    assert_eq!(text("store/memory/rows.md"), "ours");
    assert_eq!(text("store/memory/rows.md.replaced"), "theirs");
    assert_eq!(text("store/memory/left.md"), "left");
    let index = "# Notes\n\n- [Rows](rows.md)\n- [New](new.md)\n- [Left](left.md)\n";
    assert_eq!(text("store/memory/MEMORY.md"), index);
    assert_eq!(text(&format!("store/{THREE}.jsonl")), format!("{begun}more\n"));
    for sid in [ONE, TWO] {
        text(&format!("store/{sid}.jsonl"));
    }

    assert_eq!(done.buckets[0].undo(), Left::default());
    let plain = |tree: Vec<(String, String)>| -> Vec<_> {
        // The last line end of an index is not the user's word.
        tree.into_iter().map(|(at, text)| (at, text.trim_end().to_owned())).collect()
    };
    assert_eq!(plain(it.tree()), plain(before.clone()));
    // Whatever else is under the new name goes back with it, but not what was there before.
    it.talk("a", "store/api", ONE, "store/api");
    let back = moves("shop", "store").back();
    let more = move_buckets(&it.all(), &back, &[], &Past::default(), &done.buckets);
    assert_eq!((more.buckets.len(), more.left), (1, Left::default()));
    assert!(
        it.names().contains(&format!("a/shop/api/{ONE}.jsonl").replace("shop/api", "shop-api"))
    );
    assert!(it.names().contains(&format!("a/store/{TWO}.jsonl")));
}

/// A conversation from before an earlier rename names the folder as it was called then.
#[test]
fn a_second_rename_finds_the_conversations_of_before_the_first() {
    let it = Accounts::new();
    it.talk("a", "store", ONE, "shop");
    // One that was brought here from anywhere is where Claude Code looks for it.
    it.talk("a", "store", TWO, "elsewhere");
    let mut config = Map::new();
    Past::note(&mut config, &moves("shop", "store"), 5);
    let past = Past::load(&config, cfg!(windows));
    let done = move_buckets(&it.all(), &moves("store", "market"), &[], &past, &[]);
    assert_eq!((done.buckets.len(), done.left), (1, Left::default()));
    assert!(it.names().iter().all(|at| at.starts_with("a/market/")), "{:?}", it.names());
}

#[cfg(windows)]
#[test]
fn what_is_held_stays_whole_and_is_counted() {
    let it = Accounts::new();
    it.talk("a", "shop", ONE, "shop");
    it.talk("a", "shop", TWO, "shop");
    it.write("a", "shop", "memory/a.md", "a");
    it.write("a", "shop", "memory/b.md", "b");
    let bucket = it.all()[0].join("projects").join(mangle_project_dir(&code("shop")));
    let log = bucket.join(format!("{ONE}.jsonl"));
    // Shared as Windows' own programs do: no one may delete or rename it.
    use std::os::windows::fs::OpenOptionsExt;
    let hold = |at: &str| File::options().read(true).share_mode(1).open(bucket.join(at)).unwrap();
    let sub = format!("{ONE}/subagents/agent-1.jsonl");
    let held = [&*format!("{ONE}.jsonl"), &sub, "memory/a.md"].map(hold);
    let done = go(&it, &moves("shop", "store"), &["shop"]);
    assert_eq!((done.buckets.len(), done.left), (1, Left { conversations: 1, notes: 1 }));
    drop(held);
    assert!(log.is_file());
    assert!(it.names().contains(&format!("a/store/{TWO}.jsonl")));
    // The next try takes it along.
    let again = go(&it, &moves("shop", "store"), &["shop"]);
    assert_eq!((again.buckets.len(), again.left), (1, Left::default()));
    assert!(it.names().iter().all(|at| at.starts_with("a/store/")));
}

#[test]
fn what_the_user_allowed_in_a_folder_goes_along() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join(".claude.json");
    let key = |name: &str| code(name).replace('\\', "/");
    move_project_entry(&file, &moves("shop", "store")).expect("there is none");
    assert!(!file.exists());
    let write = |config: &Value| fs::write(&file, config.to_string()).unwrap();
    let read = || read_json(&file).unwrap();
    let entry =
        json!({"allowedTools": ["Bash(npm test)"], TRUSTED: true, "mcpServers": {"db": {}}});
    write(&json!({"numStartups": 7, "projects": {
        key("shop"): entry,
        key("shop.worktrees/fix"): {"allowedTools": []},
        key("shop-old"): {TRUSTED: true},
    }}));
    let before = read();
    move_project_entry(&file, &moves("shop", "store")).unwrap();
    let want = json!({"numStartups": 7, "projects": {
        key("shop-old"): {TRUSTED: true},
        key("store"): entry,
        key("store.worktrees/fix"): {"allowedTools": []},
    }});
    assert_eq!(read(), want);
    let written = fs::metadata(&file).unwrap().modified().unwrap();
    // An agent that was ended while it wrote the file has left its lock.
    fs::create_dir(tmp.path().join(".claude.json.lock")).unwrap();
    move_project_entry(&file, &moves("shop", "store")).expect("again: nothing left to move");
    assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), written);
    move_project_entry(&file, &moves("shop", "store").back()).unwrap();
    assert_eq!(read(), before);
    assert!(!tmp.path().join(".claude.json.lock").exists());

    // Of a folder that had the name before, all but its trust fills what is missing.
    write(&json!({"projects": {
        key("shop"): {"allowedTools": ["ours"]},
        key("store"): {"allowedTools": ["theirs"], TRUSTED: true, "lastCost": 3},
    }}));
    move_project_entry(&file, &moves("shop", "store")).unwrap();
    let want = json!({"projects": {key("store"): {"allowedTools": ["ours"], "lastCost": 3}}});
    assert_eq!(read(), want);
}

/// Of a folder nobody can tell to be the one of before: its servers come along, what was allowed does not.
#[test]
fn a_folder_that_may_be_another_gets_the_servers_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join(".claude.json");
    let key = |name: &str| code(name).replace('\\', "/");
    let shop = json!({TRUSTED: true, "allowedTools": ["Bash"], "mcpServers": {"db": 1, "web": 1}});
    let write = |config: &Value| fs::write(&file, config.to_string()).unwrap();
    for (there, want) in [
        (None, json!({"mcpServers": {"db": 1, "web": 1}})),
        (Some(json!({"mcpServers": {"db": 2}})), json!({"mcpServers": {"db": 2, "web": 1}})),
    ] {
        let mut all = json!({"projects": {key("shop"): shop, key("till"): {TRUSTED: true}}});
        if let Some(there) = there {
            all["projects"][key("store")] = there;
        }
        write(&all);
        copy_project_servers(&file, &moves("shop", "store")).unwrap();
        all["projects"][key("store")] = want;
        assert_eq!(read_json(&file).unwrap(), all);
    }
}
