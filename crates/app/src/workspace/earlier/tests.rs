use std::time::{Duration, SystemTime};

use gpui::TestAppContext;
use serde_json::{Value, json};
use trunkr_core::own_login::OWN_LOGIN;

use super::super::failover::tests::{Cx, SID, Two, setup, until, write};
use super::super::pulse::tests::draw;
use super::*;
use crate::agents::Agents;
use crate::config::AppConfig;

const CART: &str = "0197a111-0000-7000-8000-000000000001";
const FOOTER: &str = "0197a111-0000-7000-8000-000000000002";
const GONE: &str = "0197a111-0000-7000-8000-000000000003";
const MENU: &str = "0197a111-0000-7000-8000-000000000004";
const DOCS: &str = "0197a111-0000-7000-8000-000000000005";

/// One of Claude Code's under `account` that was in `folder`, `age` seconds old.
pub(in crate::workspace) fn claude(
    ws: &Workspace,
    account: Option<&str>,
    folder: &str,
    id: &str,
    title: &str,
    age: u64,
) {
    let side = ws.launcher.side(Agent::Claude, account).unwrap().folder;
    let dir = side.join("projects").join(trunkr_pulse::memory::mangle_project_dir(folder));
    let rows = [
        json!({"type": "user", "cwd": folder, "gitBranch": "main", "uuid": "a", "sessionId": id,
            "message": {"role": "user", "content": format!("Please: {title}")}}),
        json!({"type": "assistant", "uuid": "b", "parentUuid": "a", "sessionId": id,
            "message": {"content": [{"type": "text", "text": format!("The {id} answer")}]}}),
        json!({"type": "ai-title", "aiTitle": title, "sessionId": id}),
    ];
    said(&dir.join(format!("{id}.jsonl")), &rows, age);
}

fn codex(ws: &Workspace, account: Option<&str>, folder: &str, id: &str, asked: &str, age: u64) {
    let side = ws.launcher.side(Agent::Codex, account).unwrap().folder;
    let row = |kind: &str, payload: Value| {
        json!({"timestamp": "2026-12-29T09:00:00.000Z",
        "type": kind, "payload": payload})
    };
    let rows = [
        row("session_meta", json!({"id": id, "cwd": folder, "source": "cli"})),
        row("event_msg", json!({"type": "user_message", "message": asked})),
        row("event_msg", json!({"type": "agent_message", "message": "Done"})),
    ];
    let name = format!("rollout-2026-12-29T09-00-00-{id}.jsonl");
    said(&side.join("sessions/2026/12/29").join(name), &rows, age);
}

fn said(file: &Path, rows: &[Value], age: u64) {
    write(file, &rows.iter().map(|row| format!("{row}\n")).collect::<String>());
    let at = SystemTime::now() - Duration::from_secs(age);
    std::fs::File::options().write(true).open(file).unwrap().set_modified(at).unwrap();
}

/// A window with the projects "Shop", where both panes are, and "Docs", and five conversations: the
/// cart's and the menu's in Shop, the footer's in a worktree of it that is gone, and one each in Docs
/// and in a folder of no project's.
pub(in crate::workspace) fn window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut Cx, Two) {
    let (view, cx, two) = setup(cx);
    let found = ["claude", "codex"].iter().filter_map(|id| find(id));
    let found = found.map(|def| (def, def.commands[0])).collect();
    let docs = two.tmp.path().join("docs");
    std::fs::create_dir(&docs).unwrap();
    let (shop, docs) = (two.work.to_string_lossy(), docs.to_string_lossy());
    let made = worktrees_folder(&two.work).join("footer");
    let other = two.tmp.path().join("other");
    cx.update(|_, cx| {
        cx.set_global(Agents { found, looked_at: Some(trunkr_ui::mono_ms()) });
        cx.global_mut::<AppConfig>().0.config.insert(
            "workspaces".into(),
            json!([
                {"id": "shop", "name": "Shop", "rootCwd": shop, "grid": {"rows": 1, "cols": 1}},
                {"id": "docs", "name": "Docs", "rootCwd": docs, "grid": {"rows": 1, "cols": 1}},
            ]),
        );
        view.update(cx, |ws, cx| {
            ws.refresh_projects(cx);
            claude(ws, None, &shop, CART, "Fix the cart", 100);
            claude(ws, Some("w"), &made.to_string_lossy(), GONE, "A footer", 200);
            codex(ws, Some("s"), &shop, MENU, "Draw the menu", 300);
            codex(ws, None, &docs, DOCS, "Write the guide", 400);
            claude(ws, None, &other.to_string_lossy(), FOOTER, "Elsewhere", 500);
        });
    });
    cx.run_until_parked();
    (view, cx, two)
}

fn open(view: &Entity<Workspace>, action: &EarlierConversations, cx: &mut Cx) {
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_earlier(action, window, cx)));
    all_read(view, cx);
}

fn list(view: &Entity<Workspace>, cx: &mut Cx) -> Option<Entity<EarlierList>> {
    cx.update(|_, cx| view.read(cx).open.earlier.as_ref().map(|(list, _)| list.clone()))
}

pub(in crate::workspace) fn all_read(view: &Entity<Workspace>, cx: &mut Cx) {
    until(cx, "the list", |cx| {
        let list = list(view, cx).expect("no list");
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.update(|_, cx| !list.read(cx).busy())
    });
}

pub(in crate::workspace) fn lines(view: &Entity<Workspace>, cx: &mut Cx) -> Vec<(String, String)> {
    let list = list(view, cx).expect("no list");
    cx.update(|_, cx| list.read(cx).lines())
}

fn titles(view: &Entity<Workspace>, cx: &mut Cx) -> Vec<String> {
    lines(view, cx).into_iter().map(|(title, _)| title).collect()
}

fn types(view: &Entity<Workspace>, text: &str, cx: &mut Cx) {
    let list = list(view, cx).expect("no list");
    cx.update(|_, cx| list.update(cx, |list, cx| list.type_text(text, cx)));
    cx.run_until_parked();
    all_read(view, cx);
}

/// Picks the one called `title` and waits for what starts.
fn pick(view: &Entity<Workspace>, title: &str, cx: &mut Cx) {
    let at = titles(view, cx).iter().position(|is| is == title).expect("it is not listed");
    let list = list(view, cx).expect("no list");
    cx.update(|_, cx| list.update(cx, |list, cx| list.enter(at, cx)));
    cx.run_until_parked();
}

pub(in crate::workspace) fn started(
    two: &Two,
    cx: &mut Cx,
) -> super::super::failover::tests::Start {
    until(cx, "a start", |_| !two.starts.lock().unwrap().is_empty());
    let mut starts = two.starts.lock().unwrap();
    assert_eq!(starts.len(), 1, "{starts:?}");
    starts.remove(0)
}

fn thread(agent: Agent, id: &str) -> Thread {
    Thread { agent, id: id.into() }
}

/// WHEN a project's earlier conversations are opened THEN they are those that were in its checkouts
/// (a worktree that is gone too), of both agents under every account, the newest first; one switch
/// away stand all of them, each with its project.
#[gpui::test]
fn a_projects_conversations_are_over_all_accounts(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    let shop = EarlierConversations { project: Some("shop".into()), pane: None };
    open(&view, &shop, cx);
    let row = |title: &str, names: &str| (title.to_owned(), names.to_owned());
    let want = [
        row("Fix the cart", &format!("main \u{b7} {OWN_LOGIN}")),
        row("A footer", "footer \u{b7} Work"),
        row("Draw the menu", "Shop"),
    ];
    assert_eq!(lines(&view, cx), want);
    cx.simulate_keystrokes("tab");
    all_read(&view, cx);
    let other = two.tmp.path().join("other");
    let other = cx.update(|_, cx| view.read(cx).shown_folder(&other.to_string_lossy()));
    let want = [
        row("Fix the cart", &format!("Shop \u{b7} main \u{b7} {OWN_LOGIN}")),
        row("A footer", "Shop \u{b7} footer \u{b7} Work"),
        row("Draw the menu", "Shop \u{b7} Shop"),
        row("Write the guide", &format!("Docs \u{b7} {OWN_LOGIN}")),
        row("Elsewhere", &format!("{other} \u{b7} {OWN_LOGIN}")),
    ];
    assert_eq!(lines(&view, cx), want);
    // Esc closes it, and the keys are the pane's again.
    cx.update(|_, cx| cx.bind_keys(crate::picker::bindings(None)));
    draw(cx);
    cx.simulate_keystrokes("escape");
    assert!(list(&view, cx).is_none(), "Esc leaves it open");
}

/// WHEN something is typed THEN the titles that say it are listed at once, and under them those in
/// which it was said, with the words around it.
#[gpui::test]
fn the_search_reads_what_was_said(cx: &mut TestAppContext) {
    let (view, cx, _two) = window(cx);
    open(&view, &EarlierConversations { project: Some("shop".into()), pane: None }, cx);
    types(&view, "foot", cx);
    assert_eq!(titles(&view, cx), ["A footer"]);
    types(&view, "work", cx);
    assert_eq!(titles(&view, cx), ["A footer"], "the account's name");
    types(&view, &format!("{CART} answer"), cx);
    let found = lines(&view, cx);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].0 == "Fix the cart" && found[0].1.contains("answer"), "{found:?}");
    types(&view, "nobody said that", cx);
    assert!(lines(&view, cx).is_empty());
    // Enter on nothing does nothing.
    cx.simulate_keystrokes("enter");
    assert!(list(&view, cx).is_some());
}

/// WHEN a project's conversations do not say what is looked for THEN the list says that it looked in
/// that project alone, and a click looks for the same words in all of them.
#[gpui::test]
fn a_search_of_one_project_leads_to_all_of_them(cx: &mut TestAppContext) {
    let (view, cx, _two) = window(cx);
    open(&view, &EarlierConversations { project: Some("shop".into()), pane: None }, cx);
    types(&view, "Write the guide", cx);
    assert!(titles(&view, cx).is_empty());
    let wider = cx.debug_bounds("button:earlier-look-in-all").expect("no way to the others");
    cx.simulate_click(wider.center(), gpui::Modifiers::none());
    all_read(&view, cx);
    assert_eq!(titles(&view, cx), ["Write the guide"]);
    assert!(cx.debug_bounds("button:earlier-look-in-all").is_none());
}

/// WHEN one is picked THEN its agent goes on with it under the account it was in, in a new tab in
/// its folder; picked again, its pane is gone to and nothing starts twice.
#[gpui::test]
fn a_pick_goes_on_with_it_once(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    let shop = EarlierConversations { project: Some("shop".into()), pane: None };
    open(&view, &shop, cx);
    pick(&view, "Draw the menu", cx);
    let start = started(&two, cx);
    assert_eq!(start.cwd, two.work);
    let line = start.lines.last().unwrap();
    assert!(line.starts_with("codex") && line.contains(&format!("resume {MENU}")), "{line}");
    let pane = cx.update(|_, cx| {
        let ws = view.read(cx);
        let pane = ws.pane_in_talk(&thread(Agent::Codex, MENU)).expect("no pane has it");
        assert_eq!((ws.active, ws.panes[&pane].launch.account.as_deref()), (pane, Some("s")));
        let index = ws.tab_index_of_pane(pane).unwrap();
        assert_eq!(ws.project_of_place(ws.tabs.place(index).unwrap()), Some("shop"));
        pane
    });
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(1, window, cx)));
    open(&view, &shop, cx);
    pick(&view, "Draw the menu", cx);
    assert!(two.starts.lock().unwrap().is_empty(), "a second program on it");
    assert_eq!(cx.update(|_, cx| view.read(cx).active), pane, "its pane is not in front");
}

/// WHEN the folder of a conversation is gone THEN it goes on in its project's own folder, where its
/// agent finds it; one of no project says that its folder is gone.
#[gpui::test]
fn one_whose_folder_is_gone_goes_on_in_the_project(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    open(&view, &EarlierConversations { project: Some("shop".into()), pane: None }, cx);
    pick(&view, "A footer", cx);
    let start = started(&two, cx);
    assert_eq!(start.cwd, two.work);
    let line = start.lines.last().unwrap();
    assert!(line.contains(&format!("--resume {GONE}")), "{line}");
    let side = PathBuf::from(start.profile.expect("not under its account"));
    let of = |folder: &Path| trunkr_pulse::memory::mangle_project_dir(&folder.to_string_lossy());
    let kept = |folder: &Path| side.join("projects").join(of(folder)).join(format!("{GONE}.jsonl"));
    assert!(kept(&two.work).is_file(), "it would not find it");
    assert!(kept(&worktrees_folder(&two.work).join("footer")).is_file(), "the old one went");
    let all = EarlierConversations { project: Some("nobody".into()), pane: None };
    open(&view, &all, cx);
    pick(&view, "Elsewhere", cx);
    assert!(two.starts.lock().unwrap().is_empty(), "it started somewhere");
}

/// WHEN a draft was closed with nothing in its folder, which went, and the app was started anew THEN
/// its conversation is not said to be without a folder, and a pick makes that again and goes on in it:
/// it is a draft as before.
#[gpui::test]
fn one_of_a_draft_that_went_goes_on_in_its_folder(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    let draft = two.tmp.path().join("draft-2026-12-30-2");
    let folder = draft.to_string_lossy().into_owned();
    cx.update(|_, cx| claude(view.read(cx), None, &folder, CART, "Just an idea", 50));
    open(&view, &EarlierConversations { project: Some("nobody".into()), pane: None }, cx);
    let list = list(&view, cx).unwrap();
    cx.update(|_, cx| assert!(!list.read(cx).says_gone("Just an idea"), "its folder is gone"));
    cx.update(|_, cx| assert!(list.read(cx).says_gone("Elsewhere")));
    assert!(!draft.exists(), "it was made before anybody asked");
    pick(&view, "Just an idea", cx);
    let start = started(&two, cx);
    assert_eq!(start.cwd, draft);
    assert!(draft.is_dir(), "its folder was not made");
    let line = start.lines.last().unwrap();
    assert!(line.contains(&format!("--resume {CART}")), "{line}");
    cx.update(|_, cx| {
        let drafts = &view.read(cx).projects.kept.drafts;
        assert!(drafts.of(&folder, cfg!(windows)).is_some(), "it is no draft any more");
    });
}

/// WHEN one is from longer ago than a start of the app takes up by itself THEN a pick goes on with it
/// all the same.
#[gpui::test]
fn one_from_long_ago_goes_on(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    let shop = two.work.to_string_lossy();
    cx.update(|_, cx| claude(view.read(cx), None, &shop, CART, "Fix the cart", 90 * 24 * 3600));
    open(&view, &EarlierConversations { project: Some("shop".into()), pane: None }, cx);
    pick(&view, "Fix the cart", cx);
    let start = started(&two, cx);
    let line = start.lines.last().unwrap();
    assert!(line.contains(&format!("--resume {CART}")), "{line}");
}

/// WHEN one is picked from an empty chat of the same agent in the same folder THEN it goes on in that
/// pane; in any other it has a tab of its own.
#[gpui::test]
fn an_empty_chat_goes_on_with_it(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    let chat = |view: &Entity<Workspace>, id: &str, cx: &mut Cx| {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let def = find(id).unwrap();
                let launch =
                    PaneLaunch { chat: true, ..ws.launcher.agent_launch(def, None, &two.work) };
                let place = ws.tabs.place(0).cloned();
                let pane = ws.tabs.next_pane_id();
                let index = ws.tabs.add_tab(pane, &launch);
                ws.tabs.set_place(index, place);
                ws.start_pane(pane, launch, window, cx);
                pane
            })
        })
    };
    let pane = chat(&view, "claude", cx);
    until(cx, "the chat", |cx| cx.update(|_, cx| view.read(cx).chat_in(pane, cx).is_some()));
    let panes = cx.update(|_, cx| view.read(cx).panes.len());
    // What the empty one was to begin with is nothing for the other conversation.
    let empty = cx.update(|_, cx| view.read(cx).chat_in(pane, cx).unwrap());
    empty.update(cx, |chat, _| chat.hears_first("You take over".into()));
    open(&view, &EarlierConversations { project: None, pane: Some(pane) }, cx);
    pick(&view, "Fix the cart", cx);
    let has = |cx: &mut Cx, thread: Thread| cx.update(|_, cx| view.read(cx).pane_in_talk(&thread));
    until(cx, "the conversation", |cx| has(cx, thread(Agent::Claude, CART)).is_some());
    assert_eq!(has(cx, thread(Agent::Claude, CART)), Some(pane));
    assert_eq!(cx.update(|_, cx| view.read(cx).panes.len()), panes, "a second pane");
    assert_eq!(empty.read_with(cx, |chat, _| chat.first_words()), None);
}

/// WHEN a tab was closed and its conversation goes on from the list THEN Undo of the closed one does
/// not start a second program on it.
#[gpui::test]
fn undo_does_not_start_it_twice(cx: &mut TestAppContext) {
    let (view, cx, _two) = window(cx);
    cx.update(|_, cx| {
        view.update(cx, |ws, _| {
            let talk = Some(thread(Agent::Claude, CART));
            let kept = super::super::Kept { talk, ..Default::default() };
            let key = ws.tabs.tab_key(0).unwrap();
            ws.closed_kept.entry(key).or_default().insert(1, kept);
            ws.closes_no_more(&thread(Agent::Claude, SID));
            assert!(ws.closed_kept[&key][&1].talk.is_some(), "another one's");
            ws.closes_no_more(&thread(Agent::Claude, CART));
            assert!(ws.closed_kept[&key][&1].talk.is_none());
        })
    });
}

/// The rows are where conversations can be: not on a project that is on a server.
#[gpui::test]
fn a_project_on_a_server_has_none_here(cx: &mut TestAppContext) {
    let (view, cx, _two) = window(cx);
    cx.update(|_, cx| {
        view.update(cx, |ws, cx| {
            assert!(ws.earlier_item(Some("shop"), cx).is_some());
            assert!(ws.earlier_item(None, cx).is_some(), "all of them");
            let shop = ws.projects.built.iter_mut().find(|p| p.id == "shop").unwrap();
            shop.folder = "ssh:box:/srv/shop".into();
            assert!(ws.earlier_item(Some("shop"), cx).is_none());
        })
    });
}
