//! On made-up installs in folders of their own, never on a real one.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

use serde_json::json;
use trunkr_core::rename::RESET_SUFFIX;

use super::*;
use crate::paths::{instance_key, other_reset_marker, sync_reset_marker};

/// A user whose computer ran the app under its former name, and the one before that.
struct User {
    root: tempfile::TempDir,
    places: Places,
}

fn put(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// Every file under `dir` by its path from there, with its text. Not the lock's two files, which
/// each run writes anew, and which cannot be read while it is held.
fn files(dir: &Path) -> BTreeMap<String, String> {
    fn walk(dir: &Path, root: &Path, all: &mut BTreeMap<String, String>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                walk(&path, root, all);
            } else if !name.contains("/instance.") {
                all.insert(name, fs::read_to_string(&path).unwrap());
            }
        }
    }
    let mut all = BTreeMap::new();
    walk(dir, dir, &mut all);
    all
}

impl User {
    fn new() -> User {
        let root = tempfile::tempdir().unwrap();
        let (config, home) = (root.path().join("config"), root.path().join("home"));
        fs::create_dir_all(&config).unwrap();
        fs::create_dir_all(&home).unwrap();
        let places = Places {
            data: config.join(names::DATA_DIR),
            old_data: config.join(names::OLD_DATA_DIR),
            home: home.join(names::HOME_DIR),
            old_home: home.join(names::OLD_HOME_DIR),
        };
        User { root, places }
    }

    fn with_older_install() -> User {
        let user = User::new();
        let (data, home) = (&user.places.old_data, &user.places.old_home);
        let config = names::OLD_CONFIG_FILE;
        put(&data.join(config), "{\"settings\": {\"theme\": \"ocean\"}}");
        put(&data.join(format!("{config}{}", RESET_SUFFIX)), "{\"reconciled\": []}");
        put(&data.join(format!("{config}.bak")), "{torn");
        put(&data.join("Local State"), "the key");
        put(&data.join("sync-vaults/ann.memory"), "sealed");
        put(&data.join(names::OLD_SKILLS_DIR).join("skills/tidy/SKILL.md"), "tidy");
        put(&data.join(names::OLD_PLUGINS_DIR).join("lint/plugin.json"), "{}");
        // What the app writes for itself at each start.
        put(&data.join(names::OLD_TOOLS_DIR).join(".mcp.json"), "{}");
        put(&data.join(names::OLD_TOOLS_SETS_DIR).join("0a/tools/.mcp.json"), "{}");
        let work = home.join(PROFILES).join("work");
        put(&work.join(".credentials.json"), "a login");
        let plugins = work.join("plugins");
        let at = |rest: &str| plugins.join(rest).to_string_lossy().into_owned();
        let installed = json!({"plugins": {"a@m": [{"installPath": at("cache"), "version": "1"}]}});
        put(&plugins.join("installed_plugins.json"), &installed.to_string());
        let known = json!({"m": {"installLocation": at("marketplaces"), "of": "/elsewhere"}});
        put(&plugins.join("known_marketplaces.json"), &known.to_string());
        put(&home.join(QUEUES).join(instance_key(data)).join("pane-1/1.json"), "a prompt");
        // The app before that one, whose folder is nobody's business.
        put(&data.with_file_name(names::PREDECESSOR_DIR).join(config), "theirs");
        user
    }

    /// What [`User::with_older_install`] is once all of it moved.
    fn moved(&self) -> BTreeMap<String, String> {
        let old = [names::OLD_DATA_DIR, names::OLD_HOME_DIR, names::OLD_CONFIG_FILE];
        let new = [names::DATA_DIR, names::HOME_DIR, names::CONFIG_FILE];
        let key = |dir: &Path| instance_key(dir);
        let mut all = BTreeMap::new();
        for (name, text) in files(self.root.path()) {
            if name.contains(&format!("/{}", names::OLD_TOOLS_DIR)) {
                continue;
            }
            let mut name = name.clone();
            if !name.contains(&format!("/{}/", names::PREDECESSOR_DIR)) {
                for (old, new) in old.iter().zip(new).chain([
                    (&names::OLD_SKILLS_DIR, names::SKILLS_DIR),
                    (&names::OLD_PLUGINS_DIR, names::PLUGINS_DIR),
                ]) {
                    name = name.replace(&format!("/{old}"), &format!("/{new}"));
                }
                name = name.replace(&key(&self.places.old_data), &key(&self.places.data));
            }
            let text = match name.contains("/plugins/") {
                true => {
                    let text = text.replace(names::OLD_HOME_DIR, names::HOME_DIR);
                    let map = serde_json::from_str::<Value>(&text).unwrap();
                    to_pretty(map.as_object().unwrap())
                }
                false => text,
            };
            all.insert(name, text);
        }
        all
    }

    /// Accounts of the app's in the new folder already: one of its own, and one that is in both.
    fn with_new_accounts(&self) {
        let login = |home: &Path, id: &str| home.join(PROFILES).join(id).join(".credentials.json");
        put(&login(&self.places.home, "mine"), "my login");
        put(&login(&self.places.home, "both"), "the newer login");
        put(&login(&self.places.old_home, "both"), "the older login");
        put(&self.places.old_home.join("pasted-images/1.png"), "a picture");
        let key = instance_key(&self.places.old_data);
        put(&self.places.home.join(QUEUES).join(key).join("pane-2/1.json"), "another prompt");
    }

    /// A start whose process ends right after its `left`th change; whether it got to its end.
    fn start_that_ends_after(&self, mut left: usize) -> bool {
        catch_unwind(AssertUnwindSafe(|| {
            settle(&self.places, false, &|_| false, &mut |_| {
                if left == 0 {
                    std::panic::resume_unwind(Box::new("the power goes"));
                }
                left -= 1;
            })
            .map(|run| run.data_dir)
        }))
        .is_ok()
    }

    fn start(&self) -> Settled {
        settle(&self.places, false, &|_| false, &mut |_| {}).unwrap()
    }
}

#[test]
fn a_whole_install_moves_and_nothing_stays_behind() {
    let user = User::with_older_install();
    let want = user.moved();
    let run = user.start();
    assert_eq!(run.data_dir, user.places.data);
    assert!(!run.old_home && run.instance.is_some());
    assert_eq!(files(user.root.path()), want);
    assert!(!user.places.old_data.exists() && !user.places.old_home.exists());
    // Another start finds it running, and one after it nothing to do.
    let second = settle(&user.places, false, &|_| false, &mut |_| {});
    assert_eq!(second.err(), Some(user.places.data.clone()));
    drop(run);
    let mut said = Vec::new();
    settle(&user.places, false, &|_| false, &mut |line| said.push(line)).unwrap();
    assert!(said.is_empty(), "{said:?}");
    assert_eq!(files(user.root.path()), want);
}

/// The process ends right after each change in turn; the next start finishes from there.
#[test]
fn a_stop_after_any_change_is_finished_by_the_next_start() {
    let mut stops = 0;
    loop {
        let user = User::with_older_install();
        let want = user.moved();
        // With all there is in the way.
        put(&user.places.home.join("pasted-images/1.png"), "a picture");
        fs::create_dir(&user.places.data).unwrap();
        // A write the power went in the middle of.
        let plugins = user.places.old_home.join(PROFILES).join("work/plugins");
        put(&plugins.join("installed_plugins.json.4242.0.tmp"), "{\"plug");
        let finished = user.start_that_ends_after(stops);
        // Wherever it stopped, the config is there with its marker, and the login with it.
        let (data, old_home) = user.places.in_use();
        let config = config_path(&data);
        assert!(config.is_file(), "after {stops}: {}", config.display());
        let other = other_reset_marker(&config).unwrap();
        assert!(sync_reset_marker(&config).is_file() || other.is_file(), "after {stops}");
        let home = if old_home { &user.places.old_home } else { &user.places.home };
        assert!(home.join(PROFILES).join("work/.credentials.json").is_file(), "after {stops}");

        assert_eq!(user.start().data_dir, user.places.data, "after {stops}");
        let mut now = files(user.root.path());
        let aside = |name: &String| name.contains(".aside-");
        let picture = now.keys().find(|name| aside(name)).cloned().expect("the picture's folder");
        assert_eq!(now.remove(&picture).as_deref(), Some("a picture"));
        assert_eq!(now, want, "after {stops}");
        if finished {
            break;
        }
        stops += 1;
    }
    assert!(stops >= 13, "only {stops} changes");
}

/// This app has accounts already, so the old folder in the home cannot take its place: what is only
/// in there comes over, and wherever such a start ends, no login and no prompt is lost.
#[test]
fn accounts_join_those_that_are_there() {
    let mut stops = 0;
    loop {
        let user = User::with_older_install();
        user.with_new_accounts();
        let texts = || files(user.root.path()).into_values().collect::<Vec<_>>();
        let finished = user.start_that_ends_after(stops);
        let logins = ["a login", "my login", "the newer login", "the older login"];
        for text in logins.into_iter().chain(["a prompt", "another prompt", "a picture"]) {
            assert!(texts().iter().any(|t| t == text), "after {stops}: {text}");
        }

        let run = user.start();
        assert_eq!(run.data_dir, user.places.data, "after {stops}");
        assert!(!run.old_home);
        let login = |home: &Path, id: &str| {
            fs::read_to_string(home.join(PROFILES).join(id).join(".credentials.json")).ok()
        };
        let (new, old) = (&user.places.home, &user.places.old_home);
        assert_eq!(login(new, "work").as_deref(), Some("a login"), "after {stops}");
        assert_eq!(login(new, "mine").as_deref(), Some("my login"));
        assert_eq!(login(new, "both").as_deref(), Some("the newer login"));
        let left = files(old);
        let both = format!("{PROFILES}/both/.credentials.json");
        let picture = "pasted-images/1.png".to_owned();
        assert_eq!(left.keys().collect::<Vec<_>>(), [&both, &picture], "after {stops}");
        assert_eq!(left[&both], "the older login");
        let queue = new.join(QUEUES).join(instance_key(&user.places.data));
        for (pane, prompt) in [("pane-1", "a prompt"), ("pane-2", "another prompt")] {
            let text = fs::read_to_string(queue.join(pane).join("1.json"));
            assert_eq!(text.ok().as_deref(), Some(prompt), "after {stops}");
        }
        // The account's plugins are where it is now.
        let plugins = new.join(PROFILES).join("work/plugins/installed_plugins.json");
        assert!(!fs::read_to_string(plugins).unwrap().contains(names::OLD_HOME_DIR));
        if finished {
            break;
        }
        stops += 1;
    }
    assert!(stops >= 4, "only {stops} changes");
}

/// An account a program works in stays for this start, and the data folder with it: once that is
/// moved, no start would look for the account again.
#[cfg(windows)]
#[test]
fn an_account_in_use_joins_at_a_later_start() {
    let user = User::with_older_install();
    user.with_new_accounts();
    let work = |home: &Path| home.join(PROFILES).join("work/.credentials.json");
    let open = fs::File::open(work(&user.places.old_home)).unwrap();
    let run = user.start();
    assert_eq!(run.data_dir, user.places.old_data);
    assert!(!run.old_home && run.instance.is_some());
    drop((run, open));
    assert_eq!(user.start().data_dir, user.places.data);
    assert_eq!(fs::read_to_string(work(&user.places.home)).unwrap(), "a login");
}

/// A start whose old data folder stays works in the new folder in the home already, and makes a
/// folder there for each account it finds none of. The next one brings the logins over all the same.
#[test]
fn a_folder_made_anew_does_not_keep_a_login_behind() {
    let user = User::with_older_install();
    user.with_new_accounts();
    let (new, old) = (user.places.home.join(PROFILES), user.places.old_home.join(PROFILES));
    // On macOS the login is in the keychain.
    let noted = r#"{"oauthAccount": {"emailAddress": "ann@example.com"}}"#;
    put(&old.join("mac/.claude.json"), noted);
    let run = settle(&user.places, false, &|dir| dir == user.places.old_data, &mut |_| {}).unwrap();
    assert_eq!((run.data_dir, run.old_home), (user.places.old_data.clone(), false));
    drop(run.instance);
    for id in ["work", "mac", "both"] {
        put(&new.join(id).join("settings.json"), "{}");
    }
    assert_eq!(user.start().data_dir, user.places.data);
    let text = |file: &str| fs::read_to_string(new.join(file)).unwrap_or_default();
    assert_eq!(text("work/.credentials.json"), "a login");
    assert_eq!(text("mac/.claude.json"), noted);
    assert_eq!(text("both/.credentials.json"), "the newer login");
    assert!(!old.join("work").exists() && !old.join("mac").exists());
    // What was in the way is still there, beside them.
    let made = files(&new).into_keys().filter(|name| name.contains(".aside-")).count();
    assert_eq!(made, 2);
}

/// An accounts folder that cannot be listed is not taken for an empty one: nothing moves on without
/// it, and the next start brings its accounts over.
#[cfg(windows)]
#[test]
fn accounts_that_cannot_be_listed_join_at_a_later_start() {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_FLAG_BACKUP_SEMANTICS, with which a folder opens.
    const FOLDER: u32 = 0x0200_0000;
    let user = User::with_older_install();
    user.with_new_accounts();
    let mut alone = fs::OpenOptions::new();
    alone.read(true).share_mode(0).custom_flags(FOLDER);
    let held = alone.open(user.places.old_home.join(PROFILES)).unwrap();
    let run = user.start();
    assert_eq!(run.data_dir, user.places.old_data);
    drop((run, held));
    assert_eq!(user.start().data_dir, user.places.data);
    let work = user.places.home.join(PROFILES).join("work/.credentials.json");
    assert_eq!(fs::read_to_string(work).unwrap(), "a login");
}

/// A kept terminal runs from the old data folder, and its programs work in the old home: all of it
/// stays, the config's name too. The older app started again must find it: without one it would run
/// on defaults and sync those, and the next start here would delete what it does not know from
/// every device.
#[test]
fn a_running_holder_puts_the_move_off() {
    let user = User::with_older_install();
    let (before, want) = (files(user.root.path()), user.moved());
    let run = settle(&user.places, false, &|dir| dir == user.places.old_data, &mut |_| {}).unwrap();
    assert_eq!(run.data_dir, user.places.old_data);
    assert!(run.old_home && run.instance.is_some());
    assert_eq!(files(user.root.path()), before);
    assert!(sync_reset_marker(&config_path(&run.data_dir)).is_file());
    assert!(!user.places.data.exists() && !user.places.home.exists());
    assert_eq!(user.places.in_use(), (user.places.old_data.clone(), true));
    drop(run);
    // It ended: the next start moves.
    user.start();
    assert_eq!(files(user.root.path()), want);
}

/// The older app runs: nothing moves under it.
#[test]
fn the_running_older_app_is_left_alone() {
    let user = User::with_older_install();
    let before = files(user.root.path());
    let _runs = instance::claim(&user.places.old_data, false).unwrap().unwrap();
    let start = settle(&user.places, false, &|_| false, &mut |line| panic!("{line}"));
    assert_eq!(start.err(), Some(user.places.old_data.clone()));
    assert_eq!(files(user.root.path()), before);
}

/// A program holds a file in the accounts' folder, which Windows then does not rename: the start
/// works on all of the old install, and the next one moves it.
#[cfg(windows)]
#[test]
fn a_folder_in_use_is_moved_by_a_later_start() {
    let user = User::with_older_install();
    let want = user.moved();
    let login = user.places.old_home.join(PROFILES).join("work/.credentials.json");
    let open = fs::File::open(login).unwrap();
    let run = user.start();
    assert_eq!(run.data_dir, user.places.old_data);
    assert!(run.old_home && run.instance.is_some());
    drop((run, open));
    // The same of the data folder, whose home is new by then.
    let key = fs::File::open(user.places.old_data.join("Local State")).unwrap();
    let run = user.start();
    assert_eq!(run.data_dir, user.places.old_data);
    assert!(!run.old_home && run.instance.is_some(), "the lock is taken again");
    let work = user.places.home.join(PROFILES).join("work");
    assert!(work.join(".credentials.json").is_file());
    // The account's plugins are where it is now, not where it was.
    for file in ["installed_plugins.json", "known_marketplaces.json"] {
        let text = fs::read_to_string(work.join("plugins").join(file)).unwrap();
        assert!(!text.contains(names::OLD_HOME_DIR), "{text}");
    }
    assert!(config_path(&run.data_dir).ends_with(names::OLD_CONFIG_FILE));
    drop((run, key));
    user.start();
    assert_eq!(files(user.root.path()), want);
}

#[test]
fn a_new_folder_with_a_config_is_used_and_the_old_one_left() {
    let user = User::with_older_install();
    put(&user.places.data.join(names::CONFIG_FILE), "{}");
    let before = files(user.root.path());
    let run = user.start();
    assert_eq!(run.data_dir, user.places.data);
    assert!(!run.old_home);
    assert_eq!(files(user.root.path()), before);
}

#[test]
fn something_elses_folder_under_the_new_name_is_not_touched() {
    let user = User::with_older_install();
    put(&user.places.data.join("theirs.txt"), "not ours");
    let run = user.start();
    assert_eq!(run.data_dir, user.places.old_data);
    assert!(run.old_home && user.places.old_home.is_dir());
    let theirs = files(&user.places.data);
    assert_eq!(theirs, BTreeMap::from([("theirs.txt".into(), "not ours".into())]));
}

/// Only the app before the one with the former name ran here: its accounts are its own, and this
/// app starts as on a new computer.
#[test]
fn an_even_older_apps_folders_stay() {
    let user = User::new();
    let login = user.places.old_home.join(PROFILES).join("theirs/.credentials.json");
    put(&login, "a login");
    put(&user.places.data.with_file_name(names::PREDECESSOR_DIR).join("x.json"), "{}");
    let run = user.start();
    assert_eq!(run.data_dir, user.places.data);
    assert!(!run.old_home && login.is_file() && !user.places.home.exists());
}

/// The older app made its marker anew beside the new config's: neither is written over.
#[test]
fn a_taken_name_inside_the_folder_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    put(&at(names::CONFIG_FILE), "new");
    put(&at(names::OLD_CONFIG_FILE), "old");
    let before = files(dir.path());
    config_names(dir.path(), &mut |line| panic!("{line}"));
    assert_eq!(files(dir.path()), before);
    assert_eq!(config_path(dir.path()), at(names::CONFIG_FILE));
}

/// Prompts queued under the old key join those a start in between queued under the new one.
#[test]
fn queues_join_pane_by_pane() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("old"), dir.path().join("new"));
    put(&from.join("pane-1/1.json"), "a");
    put(&from.join("pane-2/1.json"), "b");
    put(&to.join("pane-2/1.json"), "c");
    move_queues(&from, &to, &mut |_| {});
    let left = files(dir.path());
    let text = |name: &str| left.get(name).map(String::as_str);
    assert_eq!(text("new/pane-1/1.json"), Some("a"));
    assert_eq!((text("old/pane-2/1.json"), text("new/pane-2/1.json")), (Some("b"), Some("c")));
}

/// A start that stays in the old data folder works in the new folder in the home, where an agent
/// that starts in a pane makes the pane's. What was queued for the pane before comes over all the
/// same, ahead of what was queued since, and wherever a start ends none is lost or there twice.
#[test]
fn prompts_join_those_queued_for_the_pane_since() {
    let mut stops = 0;
    loop {
        let user = User::with_older_install();
        user.with_new_accounts();
        let pane =
            |home: &Path, data: &Path| home.join(QUEUES).join(instance_key(data)).join("pane-1");
        let before = pane(&user.places.old_home, &user.places.old_data);
        put(&before.join("0000000001-ffffff.txt"), "one");
        put(&before.join("0000000002-000000.txt"), "two");
        put(&before.join("session-id"), "the session before");
        let since = pane(&user.places.home, &user.places.old_data);
        put(&since.join("0000000001-000000.txt"), "three");
        put(&since.join("0000000002-ffffff.txt"), "four");
        put(&since.join("session-id"), "the session since");
        let finished = user.start_that_ends_after(stops);
        assert_eq!(user.start().data_dir, user.places.data, "after {stops}");
        let now = files(&pane(&user.places.home, &user.places.data));
        let prompts: Vec<&str> = now
            .iter()
            .filter(|(name, _)| name.ends_with(".txt"))
            .map(|(_, text)| text.as_str())
            .collect();
        assert_eq!(prompts, ["one", "two", "three", "four"], "after {stops}");
        assert_eq!(now["session-id"], "the session since");
        assert!(files(&before).keys().all(|name| !name.ends_with(".txt")), "after {stops}");
        if finished {
            break;
        }
        stops += 1;
    }
    assert!(stops >= 5, "only {stops} changes");
}

/// macOS' stores of the browser panes' pages, by the ids the data folder keeps.
#[test]
fn a_pages_store_moves_to_the_new_bundles_folder() {
    let dir = tempfile::tempdir().unwrap();
    let (webkit, panes) = (dir.path().join("WebKit"), dir.path().join("browser-panes"));
    let (feeds, claude, other) = ("0a1b-feeds", "0a1b-claude", "0a1b-other");
    put(&panes.join("feed-store-id"), feeds);
    put(&panes.join("claude-store-id"), claude);
    let store = |bundle: &str, id: &str| webkit.join(bundle).join("WebsiteDataStore").join(id);
    let old = names::OLD_BUNDLE_ID;
    put(&store(old, &feeds.to_uppercase()).join("Cookies"), "signed in");
    put(&store(old, claude).join("Cookies"), "signed in before");
    put(&store(old, other).join("Cookies"), "another's");
    // Signed in to this one since: it stays.
    put(&store("new", claude).join("Cookies"), "signed in since");
    move_page_stores(&webkit, "new", &panes, &mut |_| {});
    let cookies = |bundle: &str, id: &str| fs::read_to_string(store(bundle, id).join("Cookies"));
    assert_eq!(cookies("new", &feeds.to_uppercase()).unwrap(), "signed in");
    assert!(!store(old, &feeds.to_uppercase()).exists());
    assert_eq!(cookies("new", claude).unwrap(), "signed in since");
    assert_eq!(cookies(old, claude).unwrap(), "signed in before");
    assert!(cookies(old, other).is_ok() && !store("new", other).exists());
}

/// Another app's folder that is linked in one of them is not this app's to delete.
#[test]
fn an_unused_folder_goes_without_what_it_links_to() {
    let dir = tempfile::tempdir().unwrap();
    let (unused, theirs) = (dir.path().join("unused"), dir.path().join("theirs"));
    put(&unused.join("pending/setup.exe"), "a setup");
    put(&theirs.join("a.txt"), "theirs");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&theirs, unused.join("link")).unwrap();
    #[cfg(windows)]
    std::process::Command::new("cmd")
        .args(["/d", "/c", "mklink", "/j"])
        .args([&unused.join("link"), &theirs])
        .output()
        .unwrap();
    assert!(unused.join("link/a.txt").is_file(), "no link to try it with");
    let mut said = Vec::new();
    remove_unused(&unused, &mut |line| said.push(line));
    assert!(!unused.exists() && theirs.join("a.txt").is_file());
    remove_unused(&unused, &mut |line| said.push(line));
    assert_eq!(said.len(), 1, "{said:?}");
}

#[test]
fn the_log_says_a_wait_once() {
    let dir = tempfile::tempdir().unwrap();
    let lines = || {
        let text = fs::read_to_string(dir.path().join(LOG_FILE)).unwrap();
        parse(&text).unwrap()["lines"].as_array().unwrap().len()
    };
    keep_log(dir.path(), &[]);
    assert!(files(dir.path()).is_empty());
    let wait = ["it waits".to_owned()];
    keep_log(dir.path(), &wait);
    keep_log(dir.path(), &wait);
    assert_eq!(lines(), 1);
    let many: Vec<String> = (0..LOG_LINES).map(|n| n.to_string()).collect();
    keep_log(dir.path(), &many);
    assert_eq!(lines(), LOG_LINES);
}
