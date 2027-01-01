//! A project gets another name in a window, on a real disk with a real git: nothing of it is lost, whether
//! it works or not. The shells and agents are made up, the agents' folders in a home of the test's own.

use std::sync::Mutex;

use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::json;
use trunkr_git::drafts::{Commit, Drafts};
use trunkr_git::github::Repository;
use trunkr_git::notes::{Lines, Note, Notes};
use trunkr_pulse::memory::mangle_project_dir;
use trunkr_pulse::{Agent, PulseInfo, Status};

use super::super::clone::tests::{click, draw, title, until};
use super::super::tests::{
    change, folders, forget_ends, plain, real_repository, shown, tab, window_in,
};
use super::*;
use crate::folder_move::{DRAFTS_FILE, NOTES_FILE};
use crate::page_store::store;
use crate::workspace::failover::tests::{SID, Start, claude_in, noted_starts, write};
use crate::workspace::projects::drafts::JustStart;

type Cx = VisualTestContext;

/// "shop" with a worktree "fix", a terminal in the one and an agent in the other.
pub(in crate::workspace::projects) struct Shop {
    _dir: tempfile::TempDir,
    code: PathBuf,
    pub(in crate::workspace::projects) data: PathBuf,
    /// Where Claude Code keeps its projects.
    claude: PathBuf,
    starts: Arc<Mutex<Vec<Start>>>,
}

impl Shop {
    pub(in crate::workspace::projects) fn at(&self, path: &str) -> String {
        path.split('/').fold(self.code.clone(), |at, part| at.join(part)).to_string_lossy().into()
    }

    /// Where the conversation about the folder `path` is kept.
    pub(in crate::workspace::projects) fn log(&self, path: &str) -> PathBuf {
        self.claude.join(mangle_project_dir(&self.at(path))).join(format!("{SID}.jsonl"))
    }

    /// A commit message that was begun in each of `folders`, and a note on a line there.
    fn write_texts(&self, folders: &[&String]) {
        let folders = || folders.iter().map(|folder| folder.replace('\\', "/"));
        let commit = |root: String| Commit { text: format!("Of {root}"), root, amend: None };
        let drafts = Drafts { commits: folders().map(commit).collect(), ..Drafts::default() };
        fs::write(self.data.join(DRAFTS_FILE), drafts.to_json()).unwrap();
        let mut notes = Notes::default();
        for root in folders() {
            let lines = Lines { old_side: false, first: 1, last: 1, quote: vec!["a".into()] };
            let (path, text) = ("a.txt".to_owned(), format!("Of {root}"));
            let note = Note { id: 0, root, path, commit: None, lines, text, sent_at: None };
            notes.add(note, epoch_now_ms()).unwrap();
        }
        fs::write(self.data.join(NOTES_FILE), notes.to_json()).unwrap();
    }

    /// By the files those are of the checkouts of the project `name`, and nothing else is there.
    fn texts_are_in(&self, name: &str) {
        let read = |file: &str| fs::read_to_string(self.data.join(file)).unwrap();
        let drafts = Drafts::parse(&read(DRAFTS_FILE)).unwrap();
        let notes = Notes::parse(&read(NOTES_FILE)).unwrap();
        assert_eq!(drafts.commits.len(), 2);
        for checkout in ["", ".worktrees/fix"] {
            let [now, was] = [name, "shop"].map(|it| self.at(&format!("{it}{checkout}")));
            let (now, text) = (now.replace('\\', "/"), format!("Of {}", was.replace('\\', "/")));
            let own = drafts.commits.iter().find(|it| it.root == now);
            assert_eq!(own.map(|it| &it.text), Some(&text), "{:?}", drafts.commits);
            let own: Vec<_> = notes.of(&now).map(|note| &note.text).collect();
            assert_eq!(own, [&text]);
        }
    }

    fn wish(&self, name: &str) -> Wish {
        Wish { folder: self.at("shop"), name: name.into(), ..Wish::default() }
    }

    /// The panes that started since the last look: their folders and what was typed in them.
    fn started(&self) -> Vec<(PathBuf, Vec<String>)> {
        let mut starts: Vec<_> = self.starts.lock().unwrap().drain(..).collect();
        starts.sort_by(|a, b| a.cwd.cmp(&b.cwd));
        starts.into_iter().map(|start| (start.cwd, start.lines)).collect()
    }

    /// Both panes started in the project `name`, the agent with its conversation.
    fn both_in(&self, name: &str) -> Vec<(PathBuf, Vec<String>)> {
        let mut both = vec![
            (self.at(name).into(), Vec::new()),
            (
                self.at(&format!("{name}.worktrees/fix")).into(),
                vec![format!("claude --resume {SID}")],
            ),
        ];
        both.sort();
        both
    }
}

pub(in crate::workspace::projects) fn open(
    cx: &mut TestAppContext,
) -> (Entity<Workspace>, &mut Cx, Shop) {
    let dir = tempfile::tempdir().unwrap();
    let [code, data, home] = folders(&dir, ["code", "data", "home"]);
    let mut shop = Shop {
        _dir: dir,
        code: code.into(),
        data: data.into(),
        claude: PathBuf::new(),
        starts: Arc::default(),
    };
    let (main, fix) = (shop.at("shop"), shop.at("shop.worktrees/fix"));
    fs::create_dir(&main).unwrap();
    real_repository(&main, true, cx);
    plain(&main, &["worktree", "add", "-q", "-b", "fix", &fix]);
    let entries = json!([
        {"id": "shop", "name": "shop", "rootCwd": main, "grid": {"rows": 1, "cols": 1}},
    ]);
    shop.write_texts(&[&main, &fix]);
    let tabs = vec![tab(1, "1", &main, Some("shop")), tab(2, "2", &fix, None)];
    let (view, cx) = window_in(&shop.data, entries, tabs, cx);
    shop.starts = noted_starts(&view, cx);
    forget_ends(&view, cx);
    change(&view, cx, |ws, window, cx| {
        ws.launcher.set_home(home.into());
        for pane in [1, 2] {
            let launch = ws.panes[&pane].launch.clone();
            ws.start_pane(pane, launch, window, cx);
        }
    });
    until(&view, cx, |ws| [1, 2].iter().all(|pane| ws.is_live(*pane)));
    change(&view, cx, |ws, _, cx| {
        ws.panes[&2].view.update(cx, |view, cx| view.set_status(claude_in(SID), cx));
        shop.claude = ws.launcher.side(Agent::Claude, None).unwrap().folder.join("projects");
        ws.refresh_projects(cx);
    });
    write(&shop.log("shop.worktrees/fix"), &row(&fix));
    until(&view, cx, |ws| ws.projects.built[0].checkouts.len() == 2);
    shop.started();
    (view, cx, shop)
}

/// The first row of a conversation in `folder`.
fn row(folder: &str) -> String {
    format!("{}\n", json!({"type": "user", "cwd": folder}))
}

fn rename(view: &Entity<Workspace>, wish: Wish, cx: &mut Cx) {
    change(view, cx, |ws, window, cx| ws.rename_folder(wish, None, window, cx));
}

/// Waits for the question and says yes.
fn agree(view: &Entity<Workspace>, cx: &mut Cx) {
    asks(view, cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
}

fn asks(view: &Entity<Workspace>, cx: &mut Cx) {
    let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
    for _ in 0..1000 {
        if cx.update(|_, cx| overlay.read(cx).dialog_count()) > 0 {
            return draw(cx);
        }
        std::thread::sleep(Duration::from_millis(10));
        cx.run_until_parked();
    }
    panic!("nothing is asked: {:?}", said(view, cx));
}

pub(in crate::workspace::projects) fn said(view: &Entity<Workspace>, cx: &mut Cx) -> Vec<String> {
    let all = cx.update(|_, cx| view.read(cx).messages());
    all.into_iter().map(|(title, line)| format!("{title}: {line}")).collect()
}

/// Waits until the rename is over, whatever came of it, and both panes run.
pub(in crate::workspace::projects) fn is_over(view: &Entity<Workspace>, cx: &mut Cx) {
    until(view, cx, |ws| {
        ws.projects.renaming.is_none()
            && !ws.messages().is_empty()
            && [1, 2].iter().all(|pane| ws.is_live(*pane) && !ws.moving(*pane))
    });
}

pub(in crate::workspace::projects) fn press_message(view: &Entity<Workspace>, cx: &mut Cx) {
    std::thread::sleep(trunkr_ui::GUARD);
    crate::workspace::messages::tests::a_moment(cx);
    let id = cx.update(|_, cx| view.read(cx).last_message()).expect("a message");
    click(&format!("button:message-action-{id}"), cx);
}

/// The name, folder and tabs of the one project, and the folders of its checkouts.
pub(in crate::workspace::projects) fn project(
    view: &Entity<Workspace>,
    cx: &mut Cx,
) -> (String, String, Vec<String>) {
    cx.update(|_, cx| {
        let project = &view.read(cx).projects.built[0];
        let checkouts = project.checkouts.iter().map(|it| it.folder.clone());
        (project.name.clone(), project.folder.clone(), checkouts.collect())
    })
}

pub(in crate::workspace::projects) fn is_linked(shop: &Shop, name: &str) {
    let fix = shop.at(&format!("{name}.worktrees/fix"));
    assert_eq!(plain(&fix, &["rev-parse", "--abbrev-ref", "HEAD"]), "fix");
    let listed = plain(&shop.at(name), &["worktree", "list", "--porcelain"]);
    // One whose case alone is another it names as before.
    let plainly = |text: &str| text.replace('\\', "/").to_lowercase();
    assert!(plainly(&listed).contains(&plainly(&fix)), "{listed}");
    assert!(!listed.contains("prunable"), "{listed}");
}

/// The question says what restarts. Then the folder, its worktrees, the conversation, the project and its
/// panes are all under the new name, and Undo brings all of it back without a question.
#[gpui::test]
fn a_folder_gets_its_name_with_all_that_hangs_on_it(cx: &mut TestAppContext) {
    let (view, cx, shop) = open(cx);
    rename(&view, shop.wish("store"), cx);
    asks(&view, cx);
    let question = "Rename \u{201c}shop\u{201d} to \u{201c}store\u{201d}?";
    assert_eq!(title(&view, cx).as_deref(), Some(question));
    let lines = shown(cx);
    for line in ["Along", "1 worktree", "Restarts", "1 agent and 1 terminal"] {
        assert!(lines.iter().any(|it| it == line), "no {line:?} in {lines:?}");
    }
    assert!(Path::new(&shop.at("shop")).is_dir(), "before the user said so");
    agree(&view, cx);
    is_over(&view, cx);
    assert_eq!(said(&view, cx), ["Renamed to store: 1 worktree and 1 agent went along"]);
    assert!(!Path::new(&shop.at("shop")).exists());
    assert!(!Path::new(&shop.at("shop.worktrees")).exists());
    is_linked(&shop, "store");
    assert_eq!(shop.started(), shop.both_in("store"));
    assert!(shop.log("store.worktrees/fix").is_file() && !shop.log("shop.worktrees/fix").exists());
    let main = |name: &str| {
        let all = vec![shop.at(name), shop.at(&format!("{name}.worktrees/fix"))];
        (name.to_owned(), shop.at(name), all)
    };
    assert_eq!(project(&view, cx), main("store"));
    // The next listing finds what the window has: nothing is a checkout that went, or a new one.
    change(&view, cx, |ws, _, cx| ws.refresh_projects(cx));
    assert_eq!(project(&view, cx), main("store"));
    let journals = |shop: &Shop| trunkr_config::folder_move::read(&shop.data, WINDOWS).len();
    until(&view, cx, |_| journals(&shop) == 0);
    let config = trunkr_config::rename::config_path(&shop.data);
    let written =
        || -> Config { serde_json::from_str(&fs::read_to_string(&config).unwrap()).unwrap() };
    let linked = || written()["pathLinks"]["links"].clone();
    // The path that other devices look for it under stays.
    assert_eq!(written()["workspaces"][0]["rootCwd"], json!(shop.at("shop")));
    assert_eq!(linked(), json!({"workspace:shop": shop.at("store")}));
    assert_eq!(written()["workspaces"][0]["name"], json!("store"));

    press_message(&view, cx);
    until(&view, cx, |ws| ws.projects.renaming.is_none() && ws.projects.built[0].name == "shop");
    until(&view, cx, |ws| [1, 2].iter().all(|pane| ws.is_live(*pane) && !ws.moving(*pane)));
    assert_eq!(title(&view, cx), None, "nothing is lost, so nothing is asked");
    assert_eq!(said(&view, cx), Vec::<String>::new(), "they know");
    is_linked(&shop, "shop");
    assert_eq!(shop.started(), shop.both_in("shop"));
    assert!(shop.log("shop.worktrees/fix").is_file() && !shop.log("store.worktrees/fix").exists());
    assert!(!Path::new(&shop.at("store")).exists());
    assert_eq!(project(&view, cx), main("shop"));
    assert_eq!(linked(), json!({}));
}

/// What the user wrote is of the same checkouts under their new names, and theirs still once git listed
/// them anew: the name they gave the worktree, a commit message, a note on a line, a memory note, a page of
/// an agent's, the files opened last, and a file that is not saved yet, which keeps its tab and is saved
/// where it is now.
#[gpui::test]
fn what_the_user_wrote_goes_along(cx: &mut TestAppContext) {
    let (view, cx, shop) = open(cx);
    let memory = |name: &str| {
        let project = shop.claude.join(mangle_project_dir(&shop.at(name)));
        project.join("memory").join("MEMORY.md")
    };
    write(&memory("shop"), "- [Tax](tax.md)\n");
    let doc = cx.update(|_, cx| view.read(cx).files.as_ref().unwrap().read(cx).doc_for_test());
    change(&view, cx, |ws, window, cx| {
        ws.projects.kept.set_name(&shop.at("shop.worktrees/fix"), "Mine", WINDOWS);
        ws.refresh_projects(cx);
        let id = ws.files_id(1).unwrap();
        ws.open_path(1, &id, "a.txt".into(), None, None, window, cx);
    });
    cx.update(|_, cx| {
        assert_eq!(doc.read(cx).path(), Some("a.txt"));
        doc.update(cx, |doc, cx| doc.type_text("mine ", cx));
    });
    let names = |cx: &mut Cx| {
        cx.update(|_, cx| {
            let checkouts = &view.read(cx).projects.built[0].checkouts;
            checkouts.iter().map(|it| it.name.clone()).collect::<Vec<_>>()
        })
    };
    let unsaved = |cx: &mut Cx| cx.update(|_, cx| view.read(cx).unsaved_docs(cx));
    let writer = trunkr_chat::pages::Writer {
        agent: "claude".into(),
        conversation: None,
        folder: shop.at("shop"),
    };
    let html = "<h1>Sales</h1>".into();
    let page =
        trunkr_chat::pages::Written { block: 0, title: "Sales".into(), nth: 0, html, at: None };
    cx.update(|_, cx| store(cx).read(cx).note(writer, vec![page], "a{}\n".into()));
    let page_in = |folder: &str, cx: &mut Cx| {
        let of = |cx: &mut App| store(cx).read(cx).pages().all().first().map(|p| p.folder.clone());
        until(&view, cx, |_| true);
        cx.update(|_, cx| of(cx)).as_deref() == Some(folder)
    };
    let waits_for_page = |folder: &str, cx: &mut Cx| {
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while !page_in(folder, cx) {
            assert!(std::time::Instant::now() < end, "the page is not in {folder}");
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
        }
    };
    waits_for_page(&shop.at("shop"), cx);
    // Its tab in the row, and among the files opened last.
    let listed = |cx: &mut Cx| {
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let docs = ws.side.docs_in(ws.chosen_place().as_ref()).len();
            let folder = crate::file_lists::Folder::of(&ws.files_id(1).unwrap(), cx).unwrap();
            (docs, crate::file_lists::lists(cx).read(cx).recent(&folder))
        })
    };
    assert_eq!(listed(cx), (1, vec!["a.txt".to_owned()]));
    let named = names(cx);
    assert!(named.contains(&Some("Mine".to_owned())), "{named:?}");
    assert_eq!(unsaved(cx), ["a.txt"]);
    for (name, was) in [("store", "shop"), ("shop", "store")] {
        match name {
            "store" => {
                rename(&view, shop.wish(name), cx);
                agree(&view, cx);
                is_over(&view, cx);
            }
            _ => press_message(&view, cx),
        }
        until(&view, cx, |ws| {
            ws.projects.renaming.is_none() && ws.projects.built[0].folder == shop.at(name)
        });
        // git lists anew: nothing is a worktree that went.
        let key = projects::listing_key(&shop.at(name), WINDOWS);
        change(&view, cx, |ws, _, cx| {
            let rows = &mut ws.projects.listings.get_mut(&key).unwrap().rows;
            rows.iter_mut().for_each(|row| row.branch = None);
            ws.project_changed(&shop.at(name), cx);
        });
        until(&view, cx, |ws| ws.projects.listings[&key].rows.iter().any(|it| it.branch.is_some()));
        shop.texts_are_in(name);
        assert_eq!(names(cx), named);
        assert!(memory(name).is_file() && !memory(was).exists());
        waits_for_page(&shop.at(name), cx);
        assert_eq!(listed(cx), (1, vec!["a.txt".to_owned()]), "under {name}");
        assert_eq!(unsaved(cx), ["a.txt"]);
    }
    rename(&view, shop.wish("store"), cx);
    agree(&view, cx);
    until(&view, cx, |ws| ws.projects.built[0].folder == shop.at("store"));
    is_over(&view, cx);
    doc.update_in(cx, |doc, window, cx| doc.save_then(window, cx, |_, _| {}));
    until(&view, cx, |_| {
        fs::read_to_string(shop.at("store/a.txt")).is_ok_and(|text| text == "mine a\n")
    });
    assert_eq!(unsaved(cx), Vec::<String>::new());
    assert!(!Path::new(&shop.at("shop")).exists());
}

/// WHEN a worktree was removed and its project's folder got another name since THEN Undo brings it back
/// beside the folder as it is called now, with its tab and what was written there, where its agent's
/// conversation went too; over nothing that lies in that place by now, and once it is free with
/// another try.
#[gpui::test]
fn a_removed_worktree_comes_back_to_a_folder_renamed_since(cx: &mut TestAppContext) {
    let (view, cx, shop) = open(cx);
    let fix = shop.at("shop.worktrees/fix");
    change(&view, cx, |ws, window, cx| ws.ask_remove_worktree("shop", &fix, window, cx));
    asks(&view, cx);
    cx.simulate_keystrokes("tab enter");
    until(&view, cx, |ws| !ws.messages().is_empty());
    assert_eq!(said(&view, cx), ["Removed fix: The branch is deleted"]);
    assert!(!Path::new(&shop.at("shop.worktrees")).exists(), "it was the last one in there");
    shop.started();

    rename(&view, shop.wish("store"), cx);
    agree(&view, cx);
    until(&view, cx, |ws| ws.messages().len() == 2 && ws.is_live(1) && !ws.moving(1));
    assert!(shop.log("store.worktrees/fix").is_file(), "its conversation stayed behind");
    let there = shop.at("store.worktrees/fix");
    fs::create_dir_all(&there).unwrap();
    fs::write(Path::new(&there).join("mine.txt"), "mine").unwrap();
    // The one about the new name lies over it.
    change(&view, cx, |ws, _, cx| ws.take_message(ws.last_message().unwrap(), cx));
    press_message(&view, cx);
    let taken = "fix: Not brought back. Something else is in its folder by now";
    until(&view, cx, |ws| !ws.messages().is_empty());
    assert_eq!(said(&view, cx), [taken]);
    assert_eq!(fs::read(Path::new(&there).join("mine.txt")).unwrap(), b"mine");

    fs::remove_dir_all(&there).unwrap();
    press_message(&view, cx);
    until(&view, cx, |ws| ws.projects.built[0].checkouts.len() == 2 && ws.tabs.count() == 2);
    until(&view, cx, |ws| ws.is_live(ws.active));
    is_linked(&shop, "store");
    let all = vec![shop.at("store"), there.clone()];
    assert_eq!(project(&view, cx), ("store".to_owned(), shop.at("store"), all));
    let started = shop.started();
    let own = started.iter().filter(|(folder, _)| *folder == Path::new(&there));
    assert_eq!(own.count(), 1, "its tab came back elsewhere: {started:?}");
    assert!(!Path::new(&shop.at("shop")).exists());
    assert!(!Path::new(&shop.at("shop.worktrees")).exists());
    cx.update(|_, cx| {
        let git = view.read(cx).git_panel.clone().unwrap();
        assert!(git.read(cx).has_draft(&there) && !git.read(cx).has_draft(&fix));
    });
}

/// Cancel, Escape and a name that nothing can have leave everything alone.
#[gpui::test]
fn what_is_not_agreed_to_changes_nothing(cx: &mut TestAppContext) {
    let (view, cx, shop) = open(cx);
    rename(&view, shop.wish("store"), cx);
    asks(&view, cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!((title(&view, cx), said(&view, cx)), (None, Vec::new()));
    fs::create_dir(shop.at("taken")).unwrap();
    for (name, why) in [
        ("taken", "Not renamed. taken is there already"),
        ("shop", "Not renamed. It is called that already"),
    ] {
        rename(&view, shop.wish(name), cx);
        until(&view, cx, |ws| ws.messages().last().is_some_and(|(_, line)| line == why));
    }
    rename(&view, shop.wish("a/b"), cx);
    until(&view, cx, |ws| ws.messages().len() == 3 && ws.projects.renaming.is_none());
    is_linked(&shop, "shop");
    assert_eq!(shop.started(), []);
    assert!(shop.log("shop.worktrees/fix").is_file());
}

/// The words in the prompt of an agent at work go with it: the question names them, and goes on in red.
#[gpui::test]
fn words_that_wait_in_a_prompt_are_named(cx: &mut TestAppContext) {
    let (view, cx, shop) = open(cx);
    let costs = |cx: &mut Cx| cx.update(|_, cx| view.read(cx).costs_of(&[1, 2], cx));
    change(&view, cx, |ws, _, cx| {
        ws.panes[&2].view.update(cx, |view, cx| {
            let info = PulseInfo { status: Status::Working, ..claude_in(SID) };
            view.set_status(info, cx);
        });
    });
    let now = costs(cx);
    assert_eq!((now.ends.working, now.ends.unsent, now.loses()), (1, 0, false));
    cx.update(|_, cx| {
        let pane = view.read(cx).panes[&2].view.read(cx);
        let rule = "\u{2500}".repeat(30);
        let prompt = format!("\x1b[2J\x1b[H{rule}\r\n\u{276f} And a mail\r\n{rule}\r\n");
        pane.feed_output(prompt.as_bytes());
        pane.set_draft(true);
    });
    let now = costs(cx);
    assert_eq!((now.ends.working, now.ends.unsent, now.loses()), (1, 1, true));
    rename(&view, shop.wish("store"), cx);
    asks(&view, cx);
    let lines = shown(cx);
    assert!(lines.iter().any(|line| line == "1 typed prompt"), "{lines:?}");
}

/// A program of somebody else's that stands in the folder is named before anything ends, and another try
/// goes on once it is gone.
#[cfg(windows)]
#[gpui::test]
fn a_program_in_the_folder_is_named_first(cx: &mut TestAppContext) {
    use std::process::{Command, Stdio};
    let (view, cx, shop) = open(cx);
    let mut other = Command::new("cmd")
        .args(["/d", "/q", "/k"])
        .current_dir(shop.at("shop"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    // What this process started counts as the panes' otherwise.
    change(&view, cx, |ws, window, cx| {
        let look = Look { ours: Some(Vec::new()), ..ws.look_for(shop.wish("store"), cx) };
        let wish = shop.wish("store");
        ws.in_background(
            window,
            cx,
            move |git| look.run(git),
            move |ws, found, window, cx| {
                ws.rename_or_ask(wish, found.unwrap(), None, window, cx);
            },
        );
    });
    asks(&view, cx);
    let lines = shown(cx);
    assert!(lines.iter().any(|line| line == "Open in"), "{lines:?}");
    assert!(lines.iter().any(|line| line == "Try again"), "{lines:?}");
    assert!(!lines.iter().any(|line| line == "Rename"), "{lines:?}");
    assert_eq!(shop.started(), [], "nothing ended for it");
    drop(other.stdin.take());
    let _ = other.kill();
    other.wait().unwrap();
    cx.simulate_keystrokes("enter");
    agree(&view, cx);
    is_over(&view, cx);
    is_linked(&shop, "store");
}

/// A file that a program keeps open holds the folder where it is: everything is as before, the panes go on
/// there, and another try gets it through.
#[cfg(windows)]
#[gpui::test]
fn a_folder_that_is_held_stays_as_it_was(cx: &mut TestAppContext) {
    use std::os::windows::fs::OpenOptionsExt;
    let (view, cx, shop) = open(cx);
    let held = fs::OpenOptions::new().read(true).share_mode(1).open(shop.at("shop/a.txt")).unwrap();
    rename(&view, shop.wish("store"), cx);
    agree(&view, cx);
    is_over(&view, cx);
    let line = &said(&view, cx)[0];
    assert!(line.starts_with("The folder is in use: ") && line.contains(" open"), "{line}");
    is_linked(&shop, "shop");
    assert!(!Path::new(&shop.at("store")).exists());
    assert!(!Path::new(&shop.at("store.worktrees")).exists());
    assert_eq!(shop.started(), shop.both_in("shop"));
    assert!(shop.log("shop.worktrees/fix").is_file() && !shop.log("store.worktrees/fix").exists());
    assert_eq!(project(&view, cx).0, "shop");
    assert_eq!(trunkr_config::folder_move::read(&shop.data, WINDOWS).len(), 0);
    let trusted = |folder: String, cx: &mut Cx| cx.update(|_, cx| service(cx).is_trusted(&folder));
    assert!(trusted(shop.at("shop"), cx) && !trusted(shop.at("store"), cx));
    drop(held);
    press_message(&view, cx);
    agree(&view, cx);
    until(&view, cx, |ws| ws.projects.built[0].name == "store");
    is_over(&view, cx);
    is_linked(&shop, "store");
    assert!(trusted(shop.at("store"), cx) && !trusted(shop.at("shop"), cx));
}

/// A memory note that a program holds stays behind, and is told of: a second try takes it along.
#[cfg(windows)]
#[gpui::test]
fn a_note_that_stays_behind_is_told_of(cx: &mut TestAppContext) {
    use std::os::windows::fs::OpenOptionsExt;
    let (view, cx, shop) = open(cx);
    let [old, new] = ["shop", "store"].map(|name| {
        let of = |it: &str| shop.log(name).with_file_name("memory").join(it);
        [of("tax.md"), of("MEMORY.md")]
    });
    old.iter().for_each(|file| write(file, "- [Tax](tax.md)\n"));
    let held = fs::OpenOptions::new().read(true).share_mode(1).open(&old[0]).unwrap();
    rename(&view, shop.wish("store"), cx);
    agree(&view, cx);
    until(&view, cx, |ws| ws.messages().len() == 2);
    is_over(&view, cx);
    assert_eq!(said(&view, cx).iter().filter(|it| *it == "store: 1 note stayed behind").count(), 1);
    assert_eq!(
        [&old[0], &old[1], &new[0], &new[1]].map(|it| it.is_file()),
        [true, false, false, true]
    );
    drop(held);
    std::thread::sleep(trunkr_ui::GUARD);
    let id = cx.update(|_, cx| view.read(cx).last_message()).unwrap() - 1;
    // It lies behind the other one: the pointer spreads them out.
    crate::workspace::messages::tests::a_moment(cx);
    let pile = cx.debug_bounds("message-1").expect("the messages");
    cx.simulate_mouse_move(pile.center(), None, gpui::Modifiers::none());
    until(&view, cx, |ws| ws.messages().len() == 2);
    crate::workspace::messages::tests::a_moment(cx);
    click(&format!("button:message-action-{id}"), cx);
    for _ in 0..500 {
        cx.run_until_parked();
        if new[0].is_file() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(new.iter().all(|it| it.is_file()) && !old[0].exists());
    assert_eq!(said(&view, cx).len(), 1, "nothing stayed behind");
}

/// A pane that is opened in the folder while it gets its name starts with the others, in the new one.
#[gpui::test]
fn a_pane_that_comes_meanwhile_starts_in_the_new_folder(cx: &mut TestAppContext) {
    let (view, cx, shop) = open(cx);
    rename(&view, shop.wish("store"), cx);
    asks(&view, cx);
    let old = shop.at("shop");
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| {
            let look = ws.look_for(shop.wish("store"), cx);
            let found = look.run(&service(cx)).unwrap();
            ws.rename_now(shop.wish("store"), found, window, cx);
            assert_eq!(ws.projects.rename_says(&old), Some("Renaming\u{2026}"));
            assert_eq!(ws.cover_text(2).as_deref(), Some("Restarting\u{2026}"));
            ws.open_folder(&crate::workspace::OpenFolder { path: old.clone() }, window, cx);
        })
    });
    is_over(&view, cx);
    let started = shop.started();
    assert!(started.iter().all(|(cwd, _)| !cwd.starts_with(&old)), "{started:?}");
    assert!(started.len() >= 2 && Path::new(&shop.at("store")).is_dir());
    assert!(!Path::new(&old).exists());
}

/// Only the way it is spelled: the folder is the same one to Windows.
#[cfg(windows)]
#[gpui::test]
fn a_name_may_change_in_its_case_alone(cx: &mut TestAppContext) {
    let (view, cx, shop) = open(cx);
    rename(&view, shop.wish("Shop"), cx);
    agree(&view, cx);
    is_over(&view, cx);
    let names = fs::read_dir(&shop.code).unwrap().flatten().map(|it| it.file_name());
    let mut names: Vec<_> = names.map(|name| name.to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, ["Shop", "Shop.worktrees"]);
    is_linked(&shop, "Shop");
    assert_eq!(shop.started(), shop.both_in("Shop"));
    assert_eq!(project(&view, cx).0, "Shop");
    assert!(shop.log("Shop.worktrees/fix").is_file());
}

fn look(shop: &Shop, folder: &str, projects: &[&str], cx: &mut Cx) -> Result<Found, String> {
    let look = Look {
        wish: Wish { folder: shop.at(folder), ..shop.wish("store") },
        projects: projects.iter().map(|project| shop.at(project)).collect(),
        apart: Vec::new(),
        ours: None,
    };
    let git = cx.update(|_, cx| service(cx));
    look.run(&git)
}

/// Whichever of its folders the project is on, the repository's own checkout gets the name; not one that
/// the user knows nothing of, nor a folder the app or the user's home is in.
#[gpui::test]
fn it_is_the_repository_that_is_renamed(cx: &mut TestAppContext) {
    let (_view, cx, shop) = open(cx);
    let own: Vec<(String, String)> = [("shop", "store"), ("shop.worktrees", "store.worktrees")]
        .map(|(old, new)| (shop.at(old), shop.at(new)))
        .into();
    let folders = |found: Found| found.moves.folders().collect::<Vec<_>>();
    assert_eq!(folders(look(&shop, "shop", &["shop"], cx).unwrap()), own);
    assert_eq!(folders(look(&shop, "shop.worktrees/fix", &["shop"], cx).unwrap()), own);
    fs::create_dir(shop.at("shop/api")).unwrap();
    assert_eq!(folders(look(&shop, "shop/api", &["shop/api"], cx).unwrap()), own);
    let why = look(&shop, "shop.worktrees/fix", &["shop.worktrees/fix"], cx).err();
    assert_eq!(why.as_deref(), Some("Its main checkout is not in the list"));
    assert_eq!(look(&shop, "gone", &["gone"], cx).err().as_deref(), Some("It is not there"));
    // A plain folder has no worktrees, and nothing but its own name.
    fs::create_dir(shop.at("notes")).unwrap();
    let notes = folders(look(&shop, "notes", &["notes"], cx).unwrap());
    assert_eq!(notes, [(shop.at("notes"), shop.at("store"))]);
    let git = cx.update(|_, cx| service(cx));
    let inside = Look {
        wish: shop.wish("store"),
        projects: vec![shop.at("shop")],
        apart: vec![PathBuf::from(shop.at("shop/data"))],
        ours: None,
    };
    assert_eq!(inside.run(&git).err().as_deref(), Some("Trunkr itself is in it"));
}

/// The lines of the question, short whatever there is to say.
#[test]
fn the_question_says_what_restarts_and_what_ends() {
    let moves = Moves::rename("/code/shop", "store", true, false);
    let found = Found { moves, at: None, worktrees: 2, held: Vec::new(), packages: false };
    let at = |name: &str| Repository::parse(&format!("https://github.com/jane/{name}")).unwrap();
    let renamed = Renamed { remote: "origin".into(), own: true, from: at("shop"), to: at("store") };
    let wish = Wish {
        folder: "/code/shop".into(),
        name: "store".into(),
        addresses: vec![renamed],
        ..Wish::default()
    };
    let costs = Costs {
        runs: Running { agents: 3, terminals: 1 },
        ends: Ends { working: 1, waiting: 2, commands: 1, unsent: 1, ..Ends::default() },
        again: 1,
    };
    let says = |wish: &Wish, costs: &Costs| -> Vec<(&str, String)> {
        rows(&found, wish, costs).into_iter().skip(1).map(|row| (row.label, row.text)).collect()
    };
    let with = |label, text: &str| (label, text.to_owned());
    let all = [
        with("Address", "github.com/jane/store"),
        with("Along", "2 worktrees"),
        with("Restarts", "3 agents and 1 terminal"),
        with("", "1 at work goes on by itself, 2 ask you again"),
        with("Ends", "1 command and 1 typed prompt"),
    ];
    assert_eq!(says(&wish, &costs), all);
    assert!(costs.loses());
    // The way back, with an agent at work: it goes on, and nothing is lost.
    let costs = Costs { ends: Ends { working: 2, ..Ends::default() }, ..costs };
    let back = Back { went: Vec::new(), addresses: Vec::new() };
    let wish = Wish { back: Some(back), ..wish };
    let all = [
        with("Address", "github.com/jane/shop"),
        with("Along", "2 worktrees"),
        with("Restarts", "3 agents and 1 terminal"),
        with("", "2 at work go on by themselves"),
    ];
    assert_eq!(says(&wish, &costs), all);
    assert!(!costs.loses());
    // Of a repository that gets the name there too its address is a part.
    let there = There { repository: at("store"), name: "shop".into(), done: false };
    let wish = Wish { there: Some(there), ..wish };
    assert_eq!(says(&wish, &costs)[0], with("GitHub", "jane/shop"));
}

/// WHEN what was just started is made a project THEN its folder can be called as that is, and before the
/// user says so nothing is renamed.
#[gpui::test]
fn the_folder_of_a_draft_can_get_the_name_of_its_project(cx: &mut TestAppContext) {
    let (view, cx, shop) = open(cx);
    change(&view, cx, |ws, window, cx| ws.just_start(&JustStart::terminal(), window, cx));
    let draft =
        |ws: &Workspace| ws.draft_of_tab(ws.tabs.active_index()).map(|it| it.folder.clone());
    until(&view, cx, |ws| draft(ws).is_some());
    let (pane, folder) = cx.update(|_, cx| {
        let ws = view.read(cx);
        (ws.active, draft(ws).unwrap())
    });
    change(&view, cx, |ws, window, cx| ws.make_project_of(pane, "Weather", window, cx));
    until(&view, cx, |ws| !ws.messages().is_empty());
    assert_eq!(said(&view, cx), [format!("Weather: Its folder is still {}", last_name(&folder))]);
    assert!(Path::new(&folder).is_dir());
    press_message(&view, cx);
    agree(&view, cx);
    let now = shop.at("Weather");
    until(&view, cx, |ws| {
        Path::new(&now).is_dir() && ws.projects.renaming.is_none() && ws.is_live(pane)
    });
    assert!(!Path::new(&folder).exists());
    cx.update(|_, cx| {
        let project = view.read(cx).projects.built.last().unwrap();
        assert_eq!((project.name.as_str(), project.folder.as_str()), ("Weather", now.as_str()));
    });
}
