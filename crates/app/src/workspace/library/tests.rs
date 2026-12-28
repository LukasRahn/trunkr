use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use serde_json::json;
use trunkr_account::mcp_sign_in::discover;
use trunkr_account::mcp_sign_in::store::{FILE, SignIns};
use trunkr_core::library_items::{Installed, bundled};
use trunkr_core::library_scope::{ForProjects, Scope};
use trunkr_core::mcp_import::{App as OtherApp, Group, Import};
use trunkr_core::mcp_library::{self as library, Access, EntryRun, Run, SCHEMA};
use trunkr_core::mcp_probe::{Tools, Verdict};
use trunkr_mcp::testing::{Server as FakeServer, come_back, with_sign_in};
use trunkr_pulse::{PulseInfo, Status};

use super::catalog::Offer;
use super::dialogs::CustomForm;
use super::installed::{State, Wants, item_state, server_state};
use super::*;
use crate::agent_files;
use crate::mcp_sign_in::AppSignIns;
use crate::workspace::projects::tests::{change, tab, window};

type Cx<'a> = &'a mut gpui::VisualTestContext;

/// A window with the projects Shop (of two entries) and Docs, on the Library's page.
fn library(cx: &mut gpui::TestAppContext) -> (Entity<Workspace>, Entity<LibraryPage>, Cx<'_>) {
    let entries = json!([
        {"id": "shop", "name": "Shop", "rootCwd": "/shop"},
        {"id": "api", "name": "API", "rootCwd": "/shop"},
        {"id": "docs", "name": "Docs", "rootCwd": "/docs"},
    ]);
    let (view, cx) = window(entries, vec![tab(1, "1", "/elsewhere", None)], cx);
    change(&view, cx, |ws, window, cx| ws.show_library(None, window, cx));
    let page = cx.update(|_, cx| view.read(cx).library.clone().expect("the page"));
    draw(cx);
    (view, page, cx)
}

fn draw(cx: Cx) {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
}

/// Whether what `name` stands for is drawn.
fn drawn(cx: Cx, name: &str) -> bool {
    draw(cx);
    // gpui's selectors are 'static; a few leaked bytes per test.
    cx.debug_bounds(name.to_owned().leak()).is_some()
}

/// The mouse goes there, as a user's: a row's buttons show under it.
fn hover(cx: Cx, name: &str) -> gpui::Point<gpui::Pixels> {
    draw(cx);
    let at = cx.debug_bounds(name.to_owned().leak());
    let at = at.unwrap_or_else(|| panic!("{name} is not drawn")).center();
    cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
    draw(cx);
    at
}

fn click(cx: Cx, name: &str) {
    let at = hover(cx, name);
    cx.simulate_click(at, gpui::Modifiers::none());
    cx.run_until_parked();
}

/// Its second half, as a control of two sides is picked.
fn click_second(cx: Cx, name: &str) {
    hover(cx, name);
    let bounds = cx.debug_bounds(name.to_owned().leak()).unwrap();
    let at = gpui::point(bounds.right() - px(12.0), bounds.center().y);
    cx.simulate_click(at, gpui::Modifiers::none());
    cx.run_until_parked();
}

fn press(cx: Cx, keys: &str) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

fn search(page: &Entity<LibraryPage>, query: &str, cx: Cx) {
    cx.update(|_, cx| {
        let field = page.read(cx).search.clone();
        field.update(cx, |f, cx| f.set_text(query, cx));
    });
    draw(cx);
}

fn go(page: &Entity<LibraryPage>, part: Part, cx: Cx) {
    cx.update(|_, cx| page.update(cx, |page, cx| page.go(part, cx)));
    draw(cx);
}

fn installed(cx: Cx) -> Vec<Server> {
    cx.update(|_, cx| app::servers(cx))
}

fn entry(cx: Cx, id: &str) -> Entry {
    cx.update(|_, cx| {
        let catalog = &cx.global::<McpCatalog>().catalog;
        catalog.entries.iter().find(|e| e.id == id).cloned().expect("in the bundled list")
    })
}

/// A good test of a server with `count` tools.
fn works(count: usize) -> Verdict {
    let names = (1..=count).map(|n| format!("tool_{n}")).collect();
    Verdict::Works(Tools { count, more: false, names })
}

fn dialogs(view: &Entity<Workspace>, cx: Cx) -> usize {
    cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count())
}

/// Server `id` of the list installed through its dialog, for everybody.
fn install(id: &str, cx: Cx) {
    let entry = entry(cx, id);
    cx.update(|window, cx| {
        dialogs::ask_install(entry, Scope::default(), Vec::new(), window, cx);
    });
    draw(cx);
    agree(cx);
}

/// The yes of the dialog that is up.
fn agree(cx: Cx) {
    click(cx, "button:dialog-choice-1");
}

/// The dialog for a server of the user's own, filled in.
fn custom_form(name: &str, target: &str, cx: Cx) -> Entity<CustomForm> {
    let form = cx
        .update(|window, cx| dialogs::ask_custom(Scope::default(), Vec::new(), |_| {}, window, cx));
    draw(cx);
    cx.update(|_, cx| CustomForm::fill(&form, name, target, cx));
    form
}

/// A server of the user's own through its dialog: why it was refused, if it was.
fn add_custom(name: &str, target: &str, cx: Cx) -> Option<String> {
    let form = custom_form(name, target, cx);
    press(cx, "enter");
    let error = cx.update(|_, cx| {
        let form = form.read(cx);
        let fields = [&form.name, &form.target].map(|field| field.read(cx).refused());
        let said = fields.into_iter().flatten().next().or(form.error.as_deref());
        said.map(str::to_owned)
    });
    if error.is_some() {
        press(cx, "escape");
    }
    error
}

/// A thread's answer comes in its own time: wait, but not for ever.
fn wait_for(cx: Cx, what: &str, done: impl Fn(&App) -> bool) {
    for _ in 0..1500 {
        cx.run_until_parked();
        if cx.update(|_, cx| done(cx)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{what} never happened");
}

// The page.

/// With nothing installed the page says what there is, with a few entries to begin with and
/// Trunkr's own tools, before any look at the website; its button leads to the servers.
#[gpui::test]
fn an_empty_library_says_what_there_is_to_have(cx: &mut gpui::TestAppContext) {
    let (_view, page, cx) = library(cx);
    for name in [
        "library-empty",
        "lib-kind-servers",
        "lib-kind-skills",
        "lib-kind-plugins",
        "lib-card-server-playwright",
        "lib-card-skill-anthropics-pdf",
        "lib-card-plugin-code-review",
        "lib-mine-tools",
    ] {
        assert!(drawn(cx, name), "{name} is not drawn");
    }
    cx.update(|_, cx| {
        let state = cx.global::<McpCatalog>();
        assert_eq!(state.source, app::Source::Bundled);
        assert!(!state.looking, "a test's window looked at the network");
    });
    click(cx, "lib-browse-servers");
    assert_eq!(cx.update(|_, cx| page.read(cx).part), Part::Servers);
    assert!(drawn(cx, "library-topic-data") && !drawn(cx, "library-empty"));
    // Once something is here, it is what the first part shows.
    install("time", cx);
    go(&page, Part::Installed, cx);
    assert!(drawn(cx, "lib-mine-server-time") && !drawn(cx, "library-empty"));
}

/// Esc goes back a level at a time: from an entry's details, from a search, then from the page;
/// shown again it is as it was left. A tab that is chosen takes its place too.
#[gpui::test]
fn esc_goes_back_a_level_at_a_time(cx: &mut gpui::TestAppContext) {
    let (view, page, cx) = library(cx);
    install("time", cx);
    let on = |cx: Cx| cx.update(|_, cx| view.read(cx).on_library());
    assert!(on(cx));
    search(&page, "time", cx);
    click(cx, "lib-mine-server-time");
    assert!(drawn(cx, "lib-detail-server-time"));
    press(cx, "escape");
    assert!(!drawn(cx, "lib-detail-server-time") && drawn(cx, "lib-mine-server-time"));
    assert_eq!(cx.update(|_, cx| page.read(cx).query(cx)), "time", "the search went as well");
    press(cx, "escape");
    assert_eq!(cx.update(|_, cx| page.read(cx).query(cx)), "");
    go(&page, Part::Plugins, cx);
    click(cx, "library-topic-data");
    press(cx, "escape");
    assert!(on(cx) && drawn(cx, "library-topic-data"), "not back to the topics");
    press(cx, "escape");
    assert!(!on(cx), "the page stayed");
    change(&view, cx, |ws, window, cx| ws.show_library(None, window, cx));
    assert!(on(cx));
    assert_eq!(cx.update(|_, cx| page.read(cx).part), Part::Plugins, "not where it was left");
    change(&view, cx, |ws, window, cx| ws.select_tab_of(1, window, cx));
    assert!(!on(cx), "a chosen tab is under the page");
}

/// The search finds in all parts at once, an entry whose name begins with it first, and says when
/// nothing matches; on Installed it offers what is not installed.
#[gpui::test]
fn the_search_finds_in_every_part(cx: &mut gpui::TestAppContext) {
    let (view, page, cx) = library(cx);
    let first =
        |cx: Cx| cx.update(|_, cx| page.read(cx).offers(1, cx).first().map(|offer| offer.key()));
    go(&page, Part::Servers, cx);
    search(&page, "obsidian", cx);
    assert!(drawn(cx, "lib-card-server-obsidian") && !drawn(cx, "lib-card-server-postman"));
    assert!(!drawn(cx, "library-none-server"));
    search(&page, "no such thing anywhere", cx);
    assert!(drawn(cx, "library-none-server") && !drawn(cx, "lib-card-server-obsidian"));
    search(&page, "git", cx);
    let at = first(cx).unwrap_or_default();
    assert!(at.starts_with("server-git"), "{at} before the ones called Git");
    // By the words its card shows, which its list does not have.
    search(&page, "clicks browser", cx);
    assert!(drawn(cx, "lib-card-server-playwright"));
    search(&page, "pdf", cx);
    go(&page, Part::Skills, cx);
    assert!(drawn(cx, "lib-card-skill-anthropics-pdf"), "another part has the search no more");
    go(&page, Part::Installed, cx);
    assert!(drawn(cx, "library-found") && drawn(cx, "lib-card-skill-anthropics-pdf"));
    assert_eq!(first(cx).as_deref(), Some("skill-anthropics-pdf"));
    press(cx, "enter");
    assert_eq!(dialogs(&view, cx), 1, "Enter does not take the first");
    assert!(drawn(cx, "lib-source"));
    press(cx, "enter");
    assert_eq!(dialogs(&view, cx), 0, "a second Enter does not close it");
    assert!(cx.update(|_, cx| lib::installed(cx, Kind::Skill)).is_empty(), "and installs it");
    search(&page, "no such thing anywhere", cx);
    assert!(drawn(cx, "library-none"));
}

/// What Enter opens is marked while something is searched, and the arrows move the mark: down and up
/// by what stands under each other, left and right once one of those did, else they are the
/// field's. It stays in sight. Without a search nothing is marked, and Tab leaves the field.
#[gpui::test]
fn the_arrows_move_the_mark_that_enter_opens(cx: &mut gpui::TestAppContext) {
    let (view, page, cx) = library(cx);
    go(&page, Part::Skills, cx);
    let mark = |cx: Cx| cx.update(|_, cx| page.read(cx).mark(cx));
    assert_eq!(mark(cx), None);
    press(cx, "enter");
    assert_eq!(dialogs(&view, cx), 0);
    search(&page, "anthropics", cx);
    let tags: Vec<String> = cx.update(|_, cx| {
        let found = page.read(cx).offers(SHOWN, cx);
        found.iter().map(|offer| format!("lib-card-{}", offer.key())).collect()
    });
    let side = cx.update(|_, cx| usize::from(catalog::columns(page.read(cx).inner())));
    assert!(side > 1 && tags.len() > 4 * side, "{side} beside each other, {} in all", tags.len());
    let at = |cx: Cx| tags.iter().position(|tag| Some(tag) == mark(cx).as_ref());
    assert_eq!(at(cx), Some(0));
    let walk = |keys: &str, cx: Cx| {
        press(cx, keys);
        at(cx)
    };
    assert_eq!(walk("right", cx), Some(0), "the caret's, not the mark's");
    assert_eq!(walk("down", cx), Some(side));
    assert_eq!(walk("right", cx), Some(side + 1));
    assert_eq!(walk("left left", cx), Some(side - 1));
    assert_eq!(walk("up up", cx), Some(side - 1));
    let low = walk("down down down down", cx).unwrap();
    draw(cx);
    let height = cx.update(|window, _| window.viewport_size().height);
    let card = cx.debug_bounds(tags[low].clone().leak()).expect("the marked card");
    assert!(card.bottom() <= height && card.top() >= px(0.0), "out of sight: {card:?}");
    press(cx, "enter");
    assert!(dialogs(&view, cx) == 1 && drawn(cx, "lib-source"));
    press(cx, "escape");
    search(&page, "pdf", cx);
    assert!(mark(cx).is_some_and(|tag| tag.contains("pdf")), "typing starts over");
    let in_search =
        |cx: Cx| cx.update(|window, cx| page.read(cx).search.focus_handle(cx).is_focused(window));
    assert!(in_search(cx));
    press(cx, "tab");
    assert!(!in_search(cx), "Tab stays in the field");
}

/// "Browse MCP servers" goes with the part it stands on: what is typed next is still the search's.
#[gpui::test]
fn a_click_on_a_part_leaves_the_keyboard_in_the_search(cx: &mut gpui::TestAppContext) {
    let (_view, page, cx) = library(cx);
    click(cx, "lib-browse-servers");
    cx.simulate_input("time");
    cx.run_until_parked();
    let now = cx.update(|_, cx| (page.read(cx).part, page.read(cx).query(cx)));
    assert_eq!(now, (Part::Servers, "time".to_owned()));
}

/// A part begins with its topics, the fullest first, and a few entries; a topic shows its own
/// entries alone, all of them stand topic by topic, a long list draws its first entries and more on
/// a click, and the part's own tab leads back.
#[gpui::test]
fn a_part_begins_with_its_topics(cx: &mut gpui::TestAppContext) {
    let (_view, page, cx) = library(cx);
    let topics = |part: Part, cx: Cx| -> Vec<Topic> {
        cx.update(|_, cx| {
            let listed = page.read(cx).matching(part, cx);
            let mut all: Vec<Topic> = listed.iter().map(|e| e.look().topic).collect();
            all.dedup();
            all
        })
    };
    for part in [Part::Servers, Part::Skills, Part::Plugins] {
        go(&page, part, cx);
        let first = cx.update(|_, cx| page.read(cx).groups(cx));
        assert_eq!((first.len(), first[0].1.len()), (1, 9), "{part:?} begins with too little");
        for topic in topics(part, cx) {
            assert!(drawn(cx, &format!("library-topic-{}", topic.word())), "{part:?} {topic:?}");
        }
    }
    click(cx, "library-topic-data");
    assert_eq!(topics(Part::Plugins, cx), [Topic::Data]);
    assert!(drawn(cx, "library-back") && !drawn(cx, "library-topic-data"));
    cx.simulate_input("x");
    assert_eq!(cx.update(|_, cx| page.read(cx).query(cx)), "x", "the keyboard went with the tile");
    search(&page, "", cx);
    click(cx, "library-back");
    click(cx, "library-all");
    let all = topics(Part::Plugins, cx);
    let once: HashSet<&Topic> = all.iter().collect();
    assert!(all.len() > 1 && once.len() == all.len(), "a topic stands twice: {all:?}");
    let total = bundled(Kind::Plugin).items.len();
    assert!(total > SHOWN && drawn(cx, "library-more"));
    cx.update(|_, cx| {
        page.update(cx, |page, cx| {
            page.limit = total;
            cx.notify();
        })
    });
    assert!(!drawn(cx, "library-more"), "all of them show and there is more");
    cx.update(|window, cx| page.update(cx, |page, cx| page.turn_to(Part::Plugins, window, cx)));
    assert!(drawn(cx, "library-topic-data"), "the tab does not lead back");
}

/// The skills can be those of one publisher, which another part does not keep.
#[gpui::test]
fn the_skills_can_be_one_publishers(cx: &mut gpui::TestAppContext) {
    let (_view, page, cx) = library(cx);
    go(&page, Part::Servers, cx);
    assert!(!drawn(cx, "library-publisher"));
    go(&page, Part::Skills, cx);
    assert!(drawn(cx, "library-publisher"));
    cx.update(|_, cx| page.update(cx, |page, _| page.category = Some("Stripe".into())));
    assert!(drawn(cx, "library-back") && drawn(cx, "lib-card-skill-stripe-stripe-docs"));
    let whose: HashSet<String> = cx.update(|_, cx| {
        let listed = page.read(cx).matching(Part::Skills, cx);
        listed.iter().map(|e| e.category().to_owned()).collect()
    });
    assert_eq!(whose, HashSet::from(["Stripe".to_owned()]));
    go(&page, Part::Plugins, cx);
    assert_eq!(cx.update(|_, cx| page.read(cx).category.clone()), None, "it is not a plugin's");
}

/// A card says what is missing here with a mark; one of the MCP Registry has no picture, whatever
/// it is called.
#[gpui::test]
fn a_card_marks_what_is_missing(cx: &mut gpui::TestAppContext) {
    let (_view, page, cx) = library(cx);
    go(&page, Part::Servers, cx);
    lacks(&[], cx);
    assert!(!drawn(cx, "lib-lacks-server-playwright"));
    lacks(&["Node.js"], cx);
    assert!(drawn(cx, "lib-lacks-server-playwright") && !drawn(cx, "lib-lacks-server-notion"));
    let mut server = entry(cx, "github");
    assert!(Offer::Server(server.clone()).look().is_some_and(|look| look.words.is_some()));
    server.category = mcp_registry::CATEGORY.into();
    assert_eq!(Offer::Server(server).look(), None);
}

/// Where an entry is from is a link in its install dialog: a skill's opens its folder on GitHub at
/// the list's commit, a server's its page.
#[gpui::test]
fn an_install_links_to_where_it_is_from(cx: &mut gpui::TestAppContext) {
    let (view, page, cx) = library(cx);
    go(&page, Part::Servers, cx);
    click(cx, "lib-card-server-playwright");
    click(cx, "mcp-from");
    let playwright = entry(cx, "playwright").homepage;
    assert!(playwright.is_some());
    assert_eq!(cx.opened_url(), playwright);
    press(cx, "escape");
    assert_eq!(dialogs(&view, cx), 0);
    go(&page, Part::Skills, cx);
    click(cx, "lib-card-skill-anthropics-pdf");
    click(cx, "lib-source-open");
    let skills = bundled(Kind::Skill).items;
    let pdf = skills.iter().find(|s| s.id == "anthropics-pdf").expect("pdf in the list");
    let at = format!("https://github.com/anthropics/skills/tree/{}/skills/pdf", pdf.sha);
    assert_eq!(cx.opened_url(), Some(at));
}

/// #637: once something an agent loads changes, the page asks to restart the ones that run; ✕ puts
/// it away until the next change. Not for what reaches none of them, nor once it is as it was, and
/// with no agent running there is nobody to restart.
#[gpui::test]
fn a_change_asks_to_restart_the_running_agents(cx: &mut gpui::TestAppContext) {
    // Its panes' shells do not end by themselves.
    let (view, cx, _two) = crate::workspace::failover::tests::setup(cx);
    let pane = cx.update(|_, cx| view.read(cx).panes[&1].view.clone());
    let set_status = |status: Status, cx: Cx| {
        let info = PulseInfo { status, ..Default::default() };
        cx.update(|_, cx| pane.update(cx, |pane, cx| pane.set_status(info, cx)));
        cx.run_until_parked();
    };
    set_status(Status::Exited, cx);
    change(&view, cx, |ws, window, cx| ws.show_library(None, window, cx));
    draw(cx);
    install("time", cx);
    assert!(!drawn(cx, "library-restart"), "no agent runs");
    set_status(Status::Working, cx);
    assert!(!drawn(cx, "library-restart"), "nothing changed since it started");
    click(cx, "lib-on-server-time");
    assert!(drawn(cx, "library-restart"), "a switch does not ask for a restart");
    assert!(!drawn(cx, "library-restart-idle"), "a working agent would be restarted");
    click(cx, "lib-on-server-time");
    assert!(!drawn(cx, "library-restart"), "it has what there is");
    click(cx, "lib-on-server-time");
    click(cx, "library-restart-close");
    assert!(!drawn(cx, "library-restart"));
    for kind in [Kind::Skill, Kind::Plugin] {
        let mut item = Installed::of(&bundled(kind).items[0]);
        let set = |item: &Installed, cx: Cx| {
            let stored = trunkr_core::library_items::to_setting(std::slice::from_ref(item));
            cx.update(|_, cx| crate::config::set_setting(cx, kind.key(), stored));
        };
        // The agent is in none of the projects.
        item.scope.projects = ForProjects::Only(["shop".to_owned()].into());
        set(&item, cx);
        assert!(!drawn(cx, "library-restart"), "a {} it does not get", kind.word());
        item.scope = Scope::default();
        set(&item, cx);
        assert!(drawn(cx, "library-restart"), "a change of the {} asks nothing", kind.plural());
        click(cx, "library-restart-close");
    }
    // Trunkr's own tools reach every agent.
    cx.update(|_, cx| crate::config::set_setting(cx, "agentTools", json!(false)));
    assert!(drawn(cx, "library-restart"));
    set_status(Status::Exited, cx);
    assert!(!drawn(cx, "library-restart"), "nobody runs any more");
}

// The servers.

/// #629: an install is the click on a dialog that shows the command; then the server is in the
/// config and its card says so, and leads to its details. Esc installs nothing.
#[gpui::test]
fn an_install_shows_its_command_and_lists_the_server(cx: &mut gpui::TestAppContext) {
    let (view, page, cx) = library(cx);
    go(&page, Part::Servers, cx);
    search(&page, "time zones", cx);
    click(cx, "lib-install-server-time");
    assert_eq!(dialogs(&view, cx), 1, "the click installed without asking");
    assert!(drawn(cx, "mcp-command"), "the dialog does not show what runs");
    assert!(!drawn(cx, "mcp-unreviewed"), "the list's own is marked as the registry's");
    press(cx, "escape");
    assert!(installed(cx).is_empty(), "Esc installed it");
    click(cx, "lib-card-server-time");
    press(cx, "enter");
    assert!(dialogs(&view, cx) == 0 && installed(cx).is_empty(), "Enter is Cancel");
    click(cx, "lib-card-server-time");
    agree(cx);
    assert_eq!(dialogs(&view, cx), 0);
    let servers = installed(cx);
    assert_eq!(servers.len(), 1);
    let time = &servers[0];
    assert_eq!((time.id.as_str(), time.on, time.catalog.as_deref()), ("time", true, Some("time")));
    assert_eq!(time.scope, Scope::default(), "not for everybody");
    assert_eq!(time.line(), "uvx mcp-server-time==2026.11.11");
    click(cx, "lib-card-server-time");
    assert_eq!(dialogs(&view, cx), 0, "it is offered again");
    assert!(drawn(cx, "lib-detail-server-time"));
}

/// An install asks who gets it, everybody unless the user says otherwise; for nobody it is
/// refused. Its details change that at once, where nobody is a state on the way to somebody.
#[gpui::test]
fn an_install_is_for_whom_the_user_says(cx: &mut gpui::TestAppContext) {
    let home = tempfile::tempdir().unwrap();
    cx.update(|cx| agent_files::use_places(cx, home.path()));
    let (view, page, cx) = library(cx);
    let time = entry(cx, "time");
    cx.update(|window, cx| page.update(cx, |page, cx| page.ask_server(time, window, cx)));
    assert!(drawn(cx, "lib-scope") && !drawn(cx, "lib-scope-projects-0"));
    click(cx, "lib-scope-change");
    click(cx, "lib-scope-agent-codex");
    // Shop off: for all projects but that one.
    click(cx, "lib-scope-project-0");
    agree(cx);
    assert_eq!(dialogs(&view, cx), 0);
    let scope = installed(cx).remove(0).scope;
    assert!(scope.for_agent("claude") && !scope.for_agent("codex"));
    let shop = ["shop".to_owned(), "api".to_owned()];
    let docs = ["docs".to_owned()];
    assert!(!scope.in_project(&shop) && scope.in_project(&docs));
    let line = |cx: Cx| {
        cx.update(|_, cx| {
            let page = page.read(cx);
            scope::narrower(None, &app::servers(cx)[0].scope, &page.places(cx), cx)
        })
    };
    assert!(line(cx).is_some_and(|l| l.contains("1 project")), "{:?}", line(cx));
    // Its details: some only, which are the ones that had it, and then none of them.
    go(&page, Part::Installed, cx);
    click(cx, "lib-mine-server-time");
    let gets = |cx: Cx| {
        let scope = installed(cx).remove(0).scope;
        [&shop[..], &docs, &[]].map(|project| scope.in_project(project))
    };
    assert_eq!(gets(cx), [false, true, true]);
    click_second(cx, "lib-scope-projects");
    assert_eq!(gets(cx), [false, true, false], "a tab outside every project gets it still");
    click(cx, "lib-scope-project-1");
    assert_eq!((gets(cx), line(cx).is_some_and(|l| l.contains("No project"))), ([false; 3], true));
    click(cx, "lib-scope-project-0");
    assert_eq!(gets(cx), [true, false, false]);
    // An agent by its switch; Codex's own file is asked about first.
    click(cx, "lib-agent-codex");
    press(cx, "enter");
    click(cx, "lib-agent-claude");
    let scope = installed(cx).remove(0).scope;
    assert!(scope.for_agent("codex") && !scope.for_agent("claude"));
    // For nobody an install is refused.
    go(&page, Part::Installed, cx);
    let form = cx.update(|window, cx| {
        let pick = page.update(cx, |page, cx| page.places(cx));
        let git = app::servers(cx).remove(0);
        let entry = cx.global::<McpCatalog>().catalog.entries.iter();
        let entry = entry.filter(|e| e.id != git.id).find(|e| e.inputs.is_empty()).unwrap().clone();
        dialogs::ask_install(entry, Scope::default(), pick, window, cx)
    });
    draw(cx);
    click(cx, "lib-scope-change");
    click_second(cx, "lib-scope-projects");
    click(cx, "button:dialog-choice-1");
    assert_eq!(dialogs(&view, cx), 1, "kept for nobody");
    let refused = |cx: Cx| cx.update(|_, cx| form.read(cx).scope_refused(cx));
    assert_eq!(refused(cx).as_deref(), Some("Choose at least one project"));
    click(cx, "lib-scope-project-0");
    assert_eq!(refused(cx), None, "it is right by now");
}

/// #629: a key the server needs is asked for at the install; left empty, the dialog stays with the
/// reason and nothing is stored. Typed, it is sealed or the install is refused: never stored in
/// the clear (this window has no data folder, so no keystore).
#[gpui::test]
fn an_install_without_its_key_stays_open_and_says_why(cx: &mut gpui::TestAppContext) {
    let (view, _page, cx) = library(cx);
    let obsidian = entry(cx, "obsidian");
    let form = cx.update(|window, cx| {
        dialogs::ask_install(obsidian, Scope::default(), Vec::new(), window, cx)
    });
    draw(cx);
    press(cx, "enter");
    assert_eq!(dialogs(&view, cx), 1, "the dialog closed");
    let error = |cx: Cx| cx.update(|_, cx| form.read(cx).error.clone().unwrap_or_default());
    let refused =
        |cx: Cx| cx.update(|_, cx| form.read(cx).field(0).read(cx).refused().map(str::to_owned));
    assert_eq!(refused(cx).as_deref(), Some("API key is needed."));
    assert!(installed(cx).is_empty());
    cx.update(|_, cx| {
        let key = form.read(cx).field(0);
        key.update(cx, |f, cx| f.set_text("sk-secret", cx));
    });
    assert_eq!(refused(cx), None, "it stays though the key is there");
    press(cx, "enter");
    let stored = cx.update(|_, cx| library::to_setting(&app::servers(cx)).to_string());
    assert!(!stored.contains("sk-secret"), "the key is in the config in the clear");
    assert!(error(cx).contains("keystore"), "{}", error(cx));
}

/// #629: switched off, a server stays listed and is no longer handed out; on again, it is. A
/// removal asks first: Enter is Cancel.
#[gpui::test]
fn a_server_is_switched_off_and_removed_on_its_row(cx: &mut gpui::TestAppContext) {
    let (view, _page, cx) = library(cx);
    install("time", cx);
    let handed = |cx: Cx| library::mcp_json(true, &installed(cx)).contains("\"time\"");
    assert!(handed(cx));
    click(cx, "lib-on-server-time");
    assert!(!installed(cx)[0].on && !handed(cx));
    assert!(drawn(cx, "lib-mine-server-time"), "switched off, it left the list");
    assert!(!drawn(cx, "lib-detail-server-time"), "the switch opened the row");
    click(cx, "lib-on-server-time");
    assert!(handed(cx));
    hover(cx, "lib-mine-server-time");
    click(cx, "lib-remove-server-time");
    assert_eq!(dialogs(&view, cx), 1, "removed without asking");
    press(cx, "escape");
    assert_eq!(installed(cx).len(), 1, "Esc is Cancel");
    hover(cx, "lib-mine-server-time");
    click(cx, "lib-remove-server-time");
    press(cx, "enter");
    assert_eq!(installed(cx).len(), 1, "Enter deletes nothing");
    hover(cx, "lib-mine-server-time");
    click(cx, "lib-remove-server-time");
    agree(cx);
    assert!(installed(cx).is_empty());
    assert!(drawn(cx, "library-empty"));
}

/// A button that goes with its own click ("Write again") may never be drawn with the keys: Esc
/// still leads back from the details, and out of the Library.
#[gpui::test]
fn esc_works_after_a_button_that_went_with_its_click(cx: &mut gpui::TestAppContext) {
    let (view, page, cx) = library(cx);
    assert_eq!(add_custom("Team", "https://mcp.example.com/mcp", cx), None);
    click(cx, "lib-mine-server-team");
    for details in [true, false] {
        draw(cx);
        assert_eq!(cx.update(|_, cx| page.read(cx).detail.is_some()), details);
        cx.update(|window, cx| {
            let gone = cx.focus_handle();
            window.focus(&gone, cx);
        });
        draw(cx);
        press(cx, "escape");
    }
    assert!(!cx.update(|_, cx| view.read(cx).on_library()), "the page is still there");
}

/// #629: a custom server, by command line or by address, is installed as one of the list's.
#[gpui::test]
fn a_custom_server_is_added_by_command_or_address(cx: &mut gpui::TestAppContext) {
    let (view, _page, cx) = library(cx);
    cx.dispatch_action(AddServer);
    cx.run_until_parked();
    assert_eq!(dialogs(&view, cx), 1);
    press(cx, "escape");
    assert_eq!(add_custom("My Tools", "npx -y my-tools --flag", cx), None);
    assert_eq!(add_custom("Team", "https://mcp.example.com/mcp", cx), None);
    // Refused: nothing is stored, the dialog says why.
    assert!(add_custom("Plain", "http://example.com/mcp", cx).is_some());
    assert!(add_custom("", "npx x", cx).is_some());
    // The same name again gets an id of its own.
    assert_eq!(add_custom("Team", "https://other.example.com/mcp", cx), None);
    let servers = installed(cx);
    let ids: Vec<&str> = servers.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["my-tools", "team", "team-2"]);
    let Run::Program { command, args, .. } = &servers[0].run else { panic!("a program") };
    assert_eq!((command.as_str(), args.len()), ("npx", 3));
    assert_eq!(
        servers[1].run,
        Run::Url { url: "https://mcp.example.com/mcp".into(), secrets: Vec::new() }
    );
    for id in ids {
        assert!(drawn(cx, &format!("lib-mine-server-{id}")), "{id} is not listed");
    }
    let plugin = library::mcp_json(true, &servers);
    assert!(plugin.contains("\"my-tools\"") && plugin.contains("https://mcp.example.com/mcp"));
}

/// An address typed without its scheme is held back at its field; one click puts it right.
#[gpui::test]
fn an_address_without_its_scheme_is_one_click_from_right(cx: &mut gpui::TestAppContext) {
    let (view, _page, cx) = library(cx);
    let form = custom_form("Docs", "docs.example.com/mcp", cx);
    assert!(!drawn(cx, "mcp-scheme"));
    press(cx, "enter");
    assert_eq!(dialogs(&view, cx), 1, "it was started as a program");
    click(cx, "mcp-scheme");
    assert!(!drawn(cx, "mcp-scheme"));
    cx.update(|_, cx| {
        let target = form.read(cx).target.read(cx);
        assert_eq!(target.text(cx).as_ref(), "https://docs.example.com/mcp");
        assert_eq!(target.refused(), None);
    });
    agree(cx);
    assert!(installed(cx)[0].is_online());
}

/// From a project's Library an install is for that project, until the user says otherwise.
#[gpui::test]
fn a_projects_library_installs_for_that_project(cx: &mut gpui::TestAppContext) {
    let (view, page, cx) = library(cx);
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| ws.show_project_library("docs", window, cx));
    });
    cx.run_until_parked();
    let time = entry(cx, "time");
    for part in [Part::Installed, Part::Servers] {
        cx.update(|_, cx| page.update(cx, |page, cx| page.go(part, cx)));
        assert!(drawn(cx, "library-project"), "nothing says whom an install is for");
    }
    cx.update(|window, cx| page.update(cx, |page, cx| page.ask_server(time, window, cx)));
    draw(cx);
    agree(cx);
    let scope = installed(cx).remove(0).scope;
    let gets = |scope: &Scope| ["docs", "shop", "new"].map(|id| scope.in_project(&[id.to_owned()]));
    assert_eq!(gets(&scope), [true, false, false]);
    // What another app has too, but for that app's own agent.
    let apps =
        vec![other_app(OtherApp::ClaudeCode, json!({"notes": {"command": "uvx", "args": ["n"]}}))];
    cx.update(|window, cx| {
        let (scope, places) = (page.read(cx).start_scope(cx), page.read(cx).places(cx));
        dialogs::ask_import_of(apps, scope, places, |_| {}, window, cx)
    });
    assert!(drawn(cx, "lib-scope"), "nothing says whom they are for");
    agree(cx);
    let scope = installed(cx).remove(1).scope;
    assert_eq!(gets(&scope), [true, false, false]);
    assert!(!scope.for_agent("claude") && scope.for_agent("codex"));
}

/// A server of the user's own is in no list: once it is added its row shows, wherever it was asked
/// for and whatever was searched, as that says how it does.
#[gpui::test]
fn what_no_list_has_shows_once_it_is_added(cx: &mut gpui::TestAppContext) {
    let (view, page, cx) = library(cx);
    go(&page, Part::Skills, cx);
    search(&page, "pdf", cx);
    cx.update(|window, cx| page.update(cx, |page, cx| page.ask_custom(window, cx)));
    draw(cx);
    press(cx, "escape");
    assert_eq!(dialogs(&view, cx), 0);
    assert_eq!(cx.update(|_, cx| page.read(cx).part), Part::Skills, "nothing was added");
    cx.update(|window, cx| page.update(cx, |page, cx| page.ask_custom(window, cx)));
    draw(cx);
    cx.simulate_input("Mine");
    press(cx, "tab");
    cx.simulate_input("no-such-mcp-runner-here");
    agree(cx);
    assert_eq!((dialogs(&view, cx), installed(cx).len()), (0, 1));
    assert_eq!(cx.update(|_, cx| page.read(cx).part), Part::Installed);
    assert!(drawn(cx, "lib-mine-server-mine"), "the search hides it");
}

/// #631: a server's Test says on its row what came of it. An edit forgets it, also while it runs:
/// it was another program's.
#[gpui::test]
fn a_test_shows_on_the_servers_row(cx: &mut gpui::TestAppContext) {
    let (_view, page, cx) = library(cx);
    add_custom("Mine", "no-such-mcp-runner-here --stdio", cx);
    let state =
        |cx: Cx| cx.update(|_, cx| page.read(cx).state_of(&server_of("mine", cx).expect("it"), cx));
    assert_eq!(state(cx).line, "no-such-mcp-runner-here --stdio", "a row never tested");
    hover(cx, "lib-mine-server-mine");
    click(cx, "lib-test-server-mine");
    let tested = |cx: &App| matches!(cx.global::<McpTests>().of("mine"), Some(Some(_)));
    wait_for(cx, "the test's end", tested);
    let failed = state(cx);
    assert_eq!(failed.line, "Program not found: no-such-mcp-runner-here");
    assert!(failed.bad && drawn(cx, "lib-retest-server-mine"), "no Test where it failed");
    cx.update(|_, cx| app::test_with(cx, "mine", || works(12)));
    assert_eq!(state(cx).line, "Checking\u{2026}");
    wait_for(cx, "the test's end", tested);
    assert_eq!((state(cx).line.as_str(), state(cx).bad), ("Works \u{b7} 12 tools", false));
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    cx.update(|_, cx| {
        app::test_with(cx, "mine", move || {
            let _ = rx.recv_timeout(Duration::from_secs(20));
            works(1)
        });
        let mut other = server_of("mine", cx).expect("it");
        other.run = Run::Url { url: "https://mcp.example.com/mcp".into(), secrets: Vec::new() };
        app::replace(cx, other);
    });
    let _ = tx.send(());
    std::thread::sleep(Duration::from_millis(50));
    cx.run_until_parked();
    assert_eq!(state(cx).line, "https://mcp.example.com/mcp", "another program's test");
}

/// #631: Edit opens the dialog a server was installed with, what was entered filled in; saved, the
/// server runs with the change and keeps its place, its switch and who gets it.
#[gpui::test]
fn an_edit_shows_what_was_entered_and_changes_it_in_place(cx: &mut gpui::TestAppContext) {
    let (view, _page, cx) = library(cx);
    let filesystem = entry(cx, "filesystem");
    let form = cx.update(|window, cx| {
        dialogs::ask_install(filesystem, Scope::default(), Vec::new(), window, cx)
    });
    draw(cx);
    let fill = |form: &Entity<dialogs::InstallForm>, text: &str, cx: Cx| {
        cx.update(|_, cx| {
            let folder = form.read(cx).field(0);
            folder.update(cx, |f, cx| f.set_text(text, cx));
        })
    };
    fill(&form, "/first", cx);
    press(cx, "enter");
    add_custom("Mine", "npx -y mine", cx);
    let docs =
        Scope { projects: ForProjects::Only(["docs".to_owned()].into()), ..Default::default() };
    cx.update(|_, cx| {
        app::switch(cx, "filesystem", false);
        app::set_scope(cx, "filesystem", docs.clone());
    });
    let line = |cx: Cx, at: usize| installed(cx)[at].line();
    assert_eq!(line(cx, 0), "npx -y @modelcontextprotocol/server-filesystem@2.3.0 /first");
    let server = installed(cx).remove(0);
    let listed = entry(cx, "filesystem");
    let edit = dialogs::Job::Edit(server);
    let form = cx.update(|window, cx| {
        dialogs::install_dialog(listed, edit, Scope::default(), Vec::new(), window, cx)
    });
    assert!(drawn(cx, "mcp-command"), "an edit shows what runs too");
    cx.update(|_, cx| {
        let shown = form.read(cx).field(0).read(cx).text(cx);
        assert_eq!(shown.as_ref(), "/first", "what was entered is not shown");
    });
    fill(&form, "/second", cx);
    press(cx, "enter");
    assert_eq!(dialogs(&view, cx), 0);
    let servers = installed(cx);
    assert_eq!(servers.len(), 2, "an edit installed a second one");
    assert_eq!(line(cx, 0), "npx -y @modelcontextprotocol/server-filesystem@2.3.0 /second");
    assert_eq!((servers[0].on, &servers[0].scope), (false, &docs), "who gets it moved");
    assert_eq!(servers[0].catalog.as_deref(), Some("filesystem"));
    // The list names another package since (#630): the edit is the custom dialog's, with what is
    // stored, never the list's command with the stored keys.
    cx.update(|_, cx| {
        let state = cx.global_mut::<McpCatalog>();
        let entry = state.catalog.entries.iter_mut().find(|e| e.id == "filesystem").unwrap();
        if let EntryRun::Program { args, .. } = &mut entry.run {
            args[1] = "server-filesystem-other@1.0.0".into();
        }
    });
    cx.dispatch_action(EditServer { id: "filesystem".into() });
    cx.run_until_parked();
    assert_eq!(dialogs(&view, cx), 1);
    assert!(!drawn(cx, "mcp-command"), "the list's dialog for a list that changed");
    press(cx, "escape");
    // A custom server's edit: its own dialog, its name and command filled in.
    let mine = installed(cx).remove(1);
    let form = cx.update(|window, cx| {
        dialogs::custom_dialog(Some(mine), Scope::default(), Vec::new(), |_| {}, window, cx)
    });
    draw(cx);
    cx.update(|_, cx| {
        let (name, target) = (form.read(cx).name.clone(), form.read(cx).target.clone());
        assert_eq!(name.read(cx).text(cx).as_ref(), "Mine");
        assert_eq!(target.read(cx).text(cx).as_ref(), "npx -y mine");
        CustomForm::fill(&form, "Mine too", "uvx mine --fast", cx);
    });
    press(cx, "enter");
    let mine = installed(cx).remove(1);
    assert_eq!((mine.id.as_str(), mine.name.as_str()), ("mine", "Mine too"));
    assert_eq!(mine.line(), "uvx mine --fast");
}

/// What a server of a list saved in its folder goes with it, and the question before says so. A
/// switch off leaves it, and so does the removal of another one, whose question has no such word.
#[gpui::test]
fn a_removed_server_takes_what_it_saved_along(cx: &mut gpui::TestAppContext) {
    let data = tempfile::tempdir().unwrap();
    let (view, _page, cx) = library(cx);
    cx.update(|_, cx| {
        cx.set_global(crate::config::AppConfig(crate::config::load_isolated(data.path())));
    });
    add_custom("Mine", "uvx mine", cx);
    install("time", cx);
    let time = installed(cx).into_iter().find(|s| s.id == "time").unwrap();
    let own = app::folders(data.path(), &time).unwrap().own;
    std::fs::write(own.join("token.json"), "secret").unwrap();
    let ask = |id: &str, cx: Cx| {
        let server = installed(cx).into_iter().find(|s| s.id == id).unwrap();
        cx.update(|window, cx| dialogs::ask_remove(server, window, cx));
        draw(cx);
        cx.update(|_, cx| view.read(cx).overlay.read(cx).top_dialog_body(cx).unwrap().to_string())
    };
    cx.update(|_, cx| app::switch(cx, "time", false));
    assert!(!ask("mine", cx).contains("data"));
    agree(cx);
    cx.run_until_parked();
    assert!(own.join("token.json").is_file());
    let body = ask("time", cx);
    assert!(
        body.ends_with("A key stored for it and the data it saved here are deleted."),
        "{body}"
    );
    press(cx, "escape");
    assert!(own.is_dir(), "a no deletes nothing");
    ask("time", cx);
    agree(cx);
    cx.run_until_parked();
    assert!(!own.exists() && installed(cx).is_empty());
}

fn other_app(app: OtherApp, servers: serde_json::Value) -> (OtherApp, Import) {
    (app, app.read(&json!({"mcpServers": servers}).to_string()))
}

/// #631: the import dialog lists what other apps have with what each runs, one that several have
/// once; only what is ticked is installed, one that is installed here starts unticked, and an
/// agent does not get what it has already.
#[gpui::test]
fn an_import_installs_only_what_is_ticked(cx: &mut gpui::TestAppContext) {
    let (view, _page, cx) = library(cx);
    add_custom("Docs", "npx -y docs-old", cx);
    add_custom("Mine", "uvx same", cx);
    let keyed = json!({"command": "npx", "args": ["-y", "keyed"], "env": {"API_KEY": "sk-9"}});
    let linear = json!({"url": "https://mcp.linear.app/mcp"});
    let apps = vec![
        other_app(
            OtherApp::ClaudeCode,
            json!({
                "docs": {"command": "npx", "args": ["-y", "docs-mcp"]},
                "notes": {"command": "uvx", "args": ["notes-mcp"]},
                "linear": linear,
                "same": {"command": "uvx", "args": ["same"]},
                "private": {"url": "https://api.example.com/mcp", "headersHelper": "key.sh"}
            }),
        ),
        other_app(OtherApp::Cursor, json!({"keyed": keyed, "linear": linear})),
    ];
    let form = cx.update(|window, cx| {
        dialogs::ask_import_of(apps, Scope::default(), Vec::new(), |_| {}, window, cx)
    });
    assert!(drawn(cx, "mcp-import"));
    assert!(drawn(cx, "mcp-import-0-1") && drawn(cx, "mcp-import-2-0"));
    cx.update(|_, cx| {
        let form = form.read(cx);
        let labels: Vec<String> = form.groups.iter().map(Group::label).collect();
        assert_eq!(labels, ["In Claude Code", "In Claude Code and Cursor", "In Cursor"]);
        let here = [vec![false, true, false], vec![true], vec![true]];
        assert_eq!(form.ticked, here, "docs and what Mine runs are installed here");
        assert_eq!(form.left_out, ["private (Claude Code) has a value Claude Code fills in"]);
    });
    assert!(drawn(cx, "mcp-import-left"));
    // Unticked by a click on its row; nothing ticked at all is refused.
    click(cx, "mcp-import-2-0");
    cx.update(|_, cx| assert_eq!(form.read(cx).ticked[2], [false]));
    let tick = |ticked: Vec<Vec<bool>>, cx: Cx| {
        cx.update(|_, cx| form.update(cx, |form, _| form.ticked = ticked))
    };
    tick(vec![vec![false; 3], vec![false], vec![false]], cx);
    press(cx, "enter");
    assert_eq!(dialogs(&view, cx), 1, "an import of nothing closed the dialog");
    assert_eq!(installed(cx).len(), 2);
    tick(vec![vec![false, true, false], vec![true], vec![false]], cx);
    press(cx, "enter");
    assert_eq!(dialogs(&view, cx), 0);
    let new = installed(cx).split_off(2);
    let lines: Vec<String> = new.iter().map(Server::line).collect();
    assert_eq!(lines, ["uvx notes-mcp", "https://mcp.linear.app/mcp"]);
    for server in new {
        assert!(!server.scope.for_agent("claude"), "{} would run there twice", server.id);
        assert!(server.scope.for_agent("codex"));
    }
    // One with a variable is sealed or refused, never stored in the clear (no keystore here).
    let keyed = other_app(OtherApp::Cursor, json!({"keyed": keyed}));
    let form = cx.update(|window, cx| {
        dialogs::ask_import_of(vec![keyed], Scope::default(), Vec::new(), |_| {}, window, cx)
    });
    draw(cx);
    press(cx, "enter");
    let stored = cx.update(|_, cx| library::to_setting(&app::servers(cx)).to_string());
    assert!(!stored.contains("sk-9"), "the variable is in the config in the clear");
    let error = cx.update(|_, cx| form.read(cx).error.clone().unwrap_or_default());
    assert!(error.contains("keystore"), "{error}");
}

/// Codex and Gemini CLI read their servers from a file of their own: it is written once the user
/// said yes for that agent, from then on in the click that changes what it gets, and never by
/// itself.
#[gpui::test]
fn an_agents_own_file_is_written_after_one_yes_and_with_each_click(cx: &mut gpui::TestAppContext) {
    let home = tempfile::tempdir().unwrap();
    cx.update(|cx| agent_files::use_places(cx, home.path()));
    let (view, page, cx) = library(cx);
    let codex = home.path().join(".codex").join("config.toml");
    let gemini = home.path().join(".gemini").join("settings.json");
    let text = |file: &std::path::Path| std::fs::read_to_string(file).unwrap_or_default();
    let may = |agent: &str, cx: Cx| cx.update(|_, cx| agent_files::allowed(cx, agent));
    assert_eq!(add_custom("Git", "uvx git-mcp", cx), None);
    click(cx, "lib-mine-server-git");
    assert!(!drawn(cx, "lib-agent-codex"), "a switch says it has it");
    click(cx, "lib-agent-file-codex");
    press(cx, "escape");
    assert_eq!((dialogs(&view, cx), may("codex", cx)), (0, false));
    assert!(!codex.exists(), "written without a yes");
    click(cx, "lib-agent-file-codex");
    press(cx, "enter");
    assert!(may("codex", cx) && !may("gemini", cx));
    assert!(text(&codex).contains("\"--mcp-run\", \"git\""), "{}", text(&codex));
    assert!(!drawn(cx, "lib-agent-file-codex") && !gemini.exists());
    // From now on its switch writes the file, and so does every other change.
    click(cx, "lib-agent-codex");
    assert!(!text(&codex).contains("git"), "{}", text(&codex));
    click(cx, "lib-agent-codex");
    assert_eq!((dialogs(&view, cx), text(&codex).contains("git")), (0, true));
    assert_eq!(add_custom("Time", "uvx time-mcp", cx), None);
    assert!(text(&codex).contains("mcp_servers.time"));
    // One that is off for an agent the user said nothing to is asked about at its switch.
    cx.update(|_, cx| {
        let mut scope = Scope::default();
        scope.set_agent("gemini", false);
        app::set_scope(cx, "git", scope);
    });
    click(cx, "lib-agent-gemini");
    assert_eq!(dialogs(&view, cx), 1);
    press(cx, "enter");
    assert!(installed(cx)[0].scope.for_agent("gemini"));
    assert!(text(&gemini).contains("\"git\"") && text(&gemini).contains("\"time\""));
    // The user changes the file: nothing is written until they ask for it.
    std::fs::write(&codex, "model = \"x\"\n").unwrap();
    std::fs::write(&gemini, "{ // mine\n}").unwrap();
    change(&view, cx, |ws, window, cx| ws.show_library(None, window, cx));
    assert!(drawn(cx, "lib-agent-file-codex") && drawn(cx, "lib-agent-file-gemini"));
    assert_eq!(text(&codex), "model = \"x\"\n");
    click(cx, "lib-agent-file-codex");
    click(cx, "lib-agent-file-gemini");
    assert!(text(&codex).starts_with("model = \"x\"\n") && text(&codex).contains("git"));
    assert_eq!(text(&gemini), "{ // mine\n}", "what does not read is left as it is");
    go(&page, Part::Installed, cx);
    cx.update(|_, cx| app::remove(cx, "time"));
    assert!(!text(&codex).contains("time"));
    // The yes taken back: Trunkr's entries go, and the next one asks again.
    click(cx, "lib-mine-server-git");
    click(cx, "lib-agent-more-codex");
    click(cx, "menu-row-0");
    assert_eq!((may("codex", cx), text(&codex).as_str()), (false, "model = \"x\"\n"));
    assert!(drawn(cx, "lib-agent-file-codex"));
    assert!(installed(cx)[0].scope.for_agent("codex"), "whom it is for stays");
}

/// An agent whose file Trunkr wrote before there was a question is not asked about, once.
#[gpui::test]
fn a_file_written_before_counts_as_agreed_to(cx: &mut gpui::TestAppContext) {
    let home = tempfile::tempdir().unwrap();
    let codex = home.path().join(".codex");
    std::fs::create_dir(&codex).unwrap();
    let entry = "[mcp_servers.git]\ncommand = \"/old\"\nargs = [\"--mcp-run\", \"git\"]\n";
    std::fs::write(codex.join("config.toml"), entry).unwrap();
    cx.update(|cx| agent_files::use_places(cx, home.path()));
    let (_view, _page, cx) = library(cx);
    cx.update(|_, cx| {
        assert!(agent_files::allowed(cx, "codex") && !agent_files::allowed(cx, "gemini"));
        agent_files::withdraw(cx, "codex").unwrap();
        std::fs::write(codex.join("config.toml"), entry).unwrap();
        agent_files::first_look(cx);
        assert!(!agent_files::allowed(cx, "codex"), "a yes the user took back came again");
    });
}

/// "Library…" of a project: a tick for all it gets, in place of the switches. What it leaves out,
/// the other projects still get. The chip, and the Library opened by itself, end it.
#[gpui::test]
fn a_projects_library_ticks_what_it_gets(cx: &mut gpui::TestAppContext) {
    let (view, page, cx) = library(cx);
    add_custom("Git", "uvx mcp-server-git", cx);
    add_custom("Notes", "uvx notes-mcp", cx);
    let pdf = Installed::of(&bundled(Kind::Skill).items.remove(0));
    let (skill, stored) = (pdf.id.clone(), trunkr_core::library_items::to_setting(&[pdf]));
    cx.update(|_, cx| crate::config::set_setting(cx, Kind::Skill.key(), stored));
    let gets = |ids: &[&str], cx: Cx| -> Vec<String> {
        let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
        let servers = installed(cx).into_iter().map(|s| (s.id, s.scope));
        let skills = cx.update(|_, cx| lib::installed(cx, Kind::Skill));
        let all = servers.chain(skills.into_iter().map(|s| (s.id, s.scope)));
        all.filter(|(_, scope)| scope.in_project(&ids)).map(|(id, _)| id).collect()
    };
    let open = |cx: Cx| {
        cx.dispatch_action(ProjectLibrary { id: "api".into() });
        cx.run_until_parked();
    };
    open(cx);
    assert!(drawn(cx, "library-project") && drawn(cx, "library-project-note"));
    assert!(!drawn(cx, "lib-on-server-git"), "a switch beside the tick");
    let tick = format!("lib-tick-skill-{skill}");
    click(cx, "lib-tick-server-notes");
    click(cx, &tick);
    assert!(drawn(cx, "library-project"), "a tick opened the entry");
    let shop = ["shop", "api"];
    assert_eq!(gets(&shop, cx), ["git"]);
    assert_eq!(gets(&["docs"], cx).len(), 3, "another project lost it");
    let shown =
        |cx: Cx| cx.update(|_, cx| view.read(cx).project_entries(&shop.map(str::to_owned), cx));
    assert_eq!(shown(cx), Some(1));
    click(cx, "lib-tick-server-notes");
    click(cx, &tick);
    assert_eq!((gets(&shop, cx).len(), shown(cx)), (3, None));
    click(cx, "library-project");
    assert!(drawn(cx, "lib-on-server-git") && !drawn(cx, &tick));
    open(cx);
    assert!(drawn(cx, &tick));
    cx.dispatch_action(OpenLibrary);
    cx.run_until_parked();
    assert!(!drawn(cx, "library-project"), "the Library itself is not one project's");
    // The project goes while its ticks show.
    open(cx);
    cx.update(|_, cx| page.update(cx, |page, _| page.project = Some(vec!["gone".into()])));
    assert!(!drawn(cx, "library-project") && drawn(cx, "lib-on-server-git"));
}

/// 1.10: a server whose list names something else by now offers its update: both commands, one
/// under the other, and a field only for what nobody has entered. It keeps what was entered, its
/// switch and who gets it. Nothing changes before the click.
#[gpui::test]
fn an_update_shows_both_commands_and_keeps_what_was_entered(cx: &mut gpui::TestAppContext) {
    let (view, page, cx) = library(cx);
    let filesystem = entry(cx, "filesystem");
    let form = cx.update(|window, cx| {
        dialogs::ask_install(filesystem, Scope::default(), Vec::new(), window, cx)
    });
    draw(cx);
    cx.update(|_, cx| {
        let folder = form.read(cx).field(0);
        folder.update(cx, |f, cx| f.set_text("/srv", cx));
    });
    press(cx, "enter");
    cx.update(|_, cx| {
        let mut scope = Scope::default();
        scope.set_agent("codex", false);
        app::set_scope(cx, "filesystem", scope);
        app::switch(cx, "filesystem", false);
    });
    let update = "lib-update-server-filesystem";
    assert!(!drawn(cx, update), "an update of what the list has");
    let newer = |args: &[&str], cx: Cx| {
        let args = args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
        cx.update(|_, cx| {
            let state = cx.global_mut::<McpCatalog>();
            let listed = state.catalog.entries.iter_mut().find(|e| e.id == "filesystem");
            let entry = listed.unwrap();
            let folder = entry.inputs[0].key.clone();
            let EntryRun::Program { args: listed, .. } = &mut entry.run else {
                panic!("a program")
            };
            *listed =
                args.iter().map(|a| a.replace("{folder}", &format!("{{{folder}}}"))).collect();
        });
        draw(cx);
    };
    let package = "@modelcontextprotocol/server-filesystem@9.0.0";
    newer(&["-y", package, "{folder}"], cx);
    let before = installed(cx).remove(0);
    click(cx, update);
    assert_eq!(dialogs(&view, cx), 1, "updated without asking");
    assert!(drawn(cx, "mcp-now") && drawn(cx, "mcp-command") && !drawn(cx, "lib-scope"));
    press(cx, "escape");
    assert_eq!(installed(cx)[0], before, "Esc updated it");
    let ask = |cx: Cx| {
        let (entry, server) = (entry(cx, "filesystem"), installed(cx).remove(0));
        let form = cx.update(|window, cx| dialogs::ask_update(entry, server, window, cx));
        draw(cx);
        form
    };
    let form = ask(cx);
    cx.update(|_, cx| {
        assert_eq!(form.read(cx).asks(), Vec::<String>::new());
        assert_eq!(form.read(cx).shown(cx), format!("npx -y {package} /srv"));
    });
    press(cx, "enter");
    assert_eq!(dialogs(&view, cx), 0);
    let after = installed(cx).remove(0);
    assert_eq!(after.line(), format!("npx -y {package} /srv"));
    assert_eq!((after.on, &after.scope), (false, &before.scope));
    assert!(!drawn(cx, update), "it is offered again");
    // The same from its details, with a new thing to enter.
    newer(&["-y", package, "{folder}", "--team={team}"], cx);
    cx.update(|_, cx| {
        let state = cx.global_mut::<McpCatalog>();
        let entry = state.catalog.entries.iter_mut().find(|e| e.id == "filesystem").unwrap();
        let team =
            library::Input { key: "team".into(), label: "Team".into(), ..entry.inputs[0].clone() };
        entry.inputs.push(team);
    });
    click(cx, "lib-mine-server-filesystem");
    assert!(drawn(cx, "lib-detail-update"));
    let form = ask(cx);
    cx.update(|_, cx| assert_eq!(form.read(cx).asks(), ["team"]));
    press(cx, "enter");
    assert_eq!(dialogs(&view, cx), 1, "updated without what it needs");
    cx.update(|_, cx| {
        let team = form.read(cx).field(0);
        team.update(cx, |f, cx| f.set_text("a", cx));
    });
    press(cx, "enter");
    assert_eq!(installed(cx)[0].line(), format!("npx -y {package} /srv --team=a"));
    assert!(!drawn(cx, "lib-detail-update"));
    let _ = page;
}

/// What this computer lacks, by its name for the user, whatever the tests run on.
fn lacks(needs: &[&'static str], cx: Cx) {
    cx.update(|_, cx| cx.global_mut::<McpCatalog>().missing = needs.to_vec());
    draw(cx);
}

/// A server that did not start in a pane says why on its row, over an older good test of it, until
/// it starts again: where what it runs with is not on this computer, that is why, and the row leads
/// to it. One that is not installed here says nothing.
#[gpui::test]
fn a_failed_start_shows_on_the_servers_row(cx: &mut gpui::TestAppContext) {
    let (_view, page, cx) = library(cx);
    install("time", cx);
    cx.update(|_, cx| app::test_with(cx, "time", || works(2)));
    let tested = |cx: &App| matches!(cx.global::<McpTests>().of("time"), Some(Some(_)));
    wait_for(cx, "the test's end", tested);
    let (said, starts) = async_channel::unbounded();
    cx.update(|_, cx| app::hear_starts(starts, cx));
    let state =
        |cx: Cx| cx.update(|_, cx| page.read(cx).state_of(&server_of("time", cx).expect("it"), cx));
    let why = "Did not start: uvx could not be run";
    for id in ["time", "gone"] {
        said.try_send((id.into(), Some(Verdict::Failed(why.into())))).unwrap();
    }
    cx.run_until_parked();
    assert_eq!((state(cx).line.as_str(), state(cx).bad), (why, true));
    assert!(drawn(cx, "lib-retest-server-time"));
    lacks(&["uv"], cx);
    assert_eq!((state(cx).line, state(cx).bad), (lacks_line("uv"), true));
    assert!(drawn(cx, "lib-get-server-time") && !drawn(cx, "lib-retest-server-time"));
    said.try_send(("time".into(), None)).unwrap();
    cx.run_until_parked();
    assert_eq!((state(cx).line.as_str(), state(cx).bad), ("Works \u{b7} 2 tools", false));
    click(cx, "lib-mine-server-time");
    assert!(drawn(cx, "lib-detail-tools"));
}

/// The sign-ins of a window's test, with a key of its own.
fn keep_sign_ins(cx: Cx) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let key = std::sync::Arc::new(trunkr_secrets::SafeStorage::with_random_key());
    let all = SignIns::new(dir.path().join(FILE), move |_| Some(key.clone()));
    cx.update(|_, cx| cx.set_global(AppSignIns(Some(std::sync::Arc::new(all)))));
    dir
}

/// A server that wants a sign-in gets it on the user's word alone, in their
/// browser; from then on it is every agent's through the helper, and Sign out takes it back.
#[gpui::test]
fn a_server_is_signed_in_to_in_the_browser_and_out_again(cx: &mut gpui::TestAppContext) {
    let wants = with_sign_in(|_, _, _| {});
    let (view, page, cx) = library(cx);
    let kept = keep_sign_ins(cx);
    assert_eq!(add_custom("Tickets", &wants.url(), cx), None);
    let test = |cx: Cx| {
        cx.update(|_, cx| app::test(cx, &server_of("tickets", cx).unwrap()));
        let done = |cx: &App| matches!(cx.global::<McpTests>().of("tickets"), Some(Some(_)));
        wait_for(cx, "the test's end", done);
    };
    let line = |cx: Cx| {
        let of = |cx: &mut App| page.read(cx).state_of(&server_of("tickets", cx).unwrap(), cx).line;
        cx.update(|_, cx| of(cx))
    };
    let open = |cx: Cx| {
        click(cx, "lib-sign-in-server-tickets");
        // The button can be pressed once it is known who asks.
        for _ in 0..500 {
            draw(cx);
            press(cx, "enter");
            if cx.opened_url().is_some() || !drawn(cx, "sign-in-open") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(drawn(cx, "sign-in-line"));
    };
    test(cx);
    assert_eq!(line(cx), "Needs sign-in");

    // Without the user's yes no browser opens, and the server's sign-in hears nothing.
    click(cx, "lib-sign-in-server-tickets");
    assert_eq!(dialogs(&view, cx), 1);
    press(cx, "escape");
    assert_eq!(dialogs(&view, cx), 0);
    assert!(cx.opened_url().is_none());
    assert!(!wants.asked().iter().any(|asked| asked.path == "/auth/register"));

    open(cx);
    wait_for(cx, "the browser", |_| {
        wants.asked().iter().any(|asked| asked.path == "/auth/register")
    });
    let link = (0..500).find_map(|_| {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
        cx.opened_url()
    });
    assert!(drawn(cx, "sign-in-copy"));
    let shown = come_back(&link.expect("no browser opened"), "code=c1");
    assert!(shown.contains("Go back to Trunkr"), "{shown}");
    wait_for(cx, "the sign-in", |cx| view.read(cx).overlay.read(cx).dialog_count() == 0);
    assert!(installed(cx)[0].signed_in);
    let on_disk = std::fs::read_to_string(kept.path().join(FILE)).unwrap();
    assert!(on_disk.contains("tickets") && !on_disk.contains("access-"), "{on_disk}");
    let config = cx.update(|_, cx| crate::config::settings(cx).cloned().unwrap().to_string());
    assert!(!config.contains("access-") && !config.contains("signed"), "{config}");
    test(cx);
    assert_eq!(line(cx), "Signed in \u{b7} 2 tools");
    let access = |cx: Cx| {
        let all = cx.update(|_, cx| crate::mcp_sign_in::sign_ins(cx).unwrap());
        all.access("tickets", &wants.url(), None)
    };
    assert!(matches!(access(cx), Access::Token { token, .. } if token == "access-0"));

    click(cx, "lib-mine-server-tickets");
    assert!(!drawn(cx, "lib-detail-sign-in"), "it works");
    click(cx, "lib-detail-sign-out");
    assert_eq!(line(cx), "Needs sign-in");
    assert!(!installed(cx)[0].signed_in && access(cx) == Access::Without);
    wait_for(cx, "the word that it is over", |_| {
        wants.asked().iter().any(|asked| asked.path == "/auth/revoke")
    });
}

/// A sign-in that does not work any more says why, and can be made anew without signing out first; a
/// server that knows it and refuses all the same is heard, rather than asking for another one.
#[gpui::test]
fn a_sign_in_that_does_not_work_says_why_and_can_be_made_anew(cx: &mut gpui::TestAppContext) {
    // Its first token ends at once, and then its sign-in is not there any more.
    let asked = AtomicUsize::new(0);
    let moved = with_sign_in(move |what, _, said| {
        if what == "token" {
            match asked.fetch_add(1, Ordering::SeqCst) {
                0 => said["expires_in"] = json!(0),
                _ => *said = json!({"status": 404}),
            }
        }
    });
    let other = with_sign_in(|_, _, _| {});
    let forbids = FakeServer::start(|_, reply| {
        reply.whole(403, "application/json", "", r#"{"message": "Your plan lacks it"}"#);
    });
    let (view, page, cx) = library(cx);
    let _kept = keep_sign_ins(cx);
    let sign_in = |name: &str, server: &FakeServer, by: &FakeServer, cx: Cx| {
        assert_eq!(add_custom(name, &server.url(), cx), None);
        let all = cx.update(|_, cx| crate::mcp_sign_in::sign_ins(cx).unwrap());
        let offer = discover(&by.url()).unwrap().unwrap();
        let open = |page: &str| {
            let page = page.to_owned();
            std::thread::spawn(move || come_back(&page, "code=c1"));
        };
        let id = name.to_lowercase();
        all.sign_in(&id, &server.url(), offer, &AtomicBool::new(false), open).unwrap();
    };
    let line = |id: &'static str, cx: Cx| {
        cx.update(|_, cx| app::test(cx, &server_of(id, cx).unwrap()));
        let done = |cx: &App| matches!(cx.global::<McpTests>().of(id), Some(Some(_)));
        wait_for(cx, "the test's end", done);
        cx.update(|_, cx| page.read(cx).state_of(&server_of(id, cx).unwrap(), cx).line)
    };
    sign_in("Notes", &forbids, &other, cx);
    assert_eq!(line("notes", cx), "It refused: Your plan lacks it");
    // Its token was renewed a moment ago, and is not once more.
    assert_eq!(line("notes", cx), "It refused: Your plan lacks it");

    sign_in("Tickets", &moved, &moved, cx);
    assert_eq!(line("tickets", cx), "The sign-in of Tickets refused (HTTP 404).");
    click(cx, "lib-mine-server-tickets");
    assert!(drawn(cx, "lib-detail-sign-out"));
    click(cx, "lib-detail-sign-in");
    assert_eq!(dialogs(&view, cx), 1);
    press(cx, "escape");
    assert!(installed(cx).iter().all(|server| server.signed_in));
}

/// The page of a sign-in elsewhere speaks of Trunkr alone, so the card says who gets what is allowed
/// there.
#[test]
fn a_sign_in_elsewhere_names_who_gets_what_it_allows() {
    use super::sign_in::agree_line;
    let own = agree_line("mcp.example.com", "mcp.example.com");
    assert_eq!(own, "mcp.example.com wants you to sign in.");
    let elsewhere = agree_line("mcp.example.com", "login.example.org");
    assert_eq!(elsewhere, "mcp.example.com gets what you allow at login.example.org.");
}

/// A sign-in is for one address: a server that moves, takes a key of the user's in its place or goes
/// has none any more, and one that only gets another name keeps it.
#[gpui::test]
fn a_sign_in_goes_with_its_address(cx: &mut gpui::TestAppContext) {
    let wants = with_sign_in(|_, _, _| {});
    let (_view, _page, cx) = library(cx);
    let _kept = keep_sign_ins(cx);
    assert_eq!(add_custom("Tickets", &wants.url(), cx), None);
    let sign_in = |cx: Cx| {
        let all = cx.update(|_, cx| crate::mcp_sign_in::sign_ins(cx).unwrap());
        let offer = discover(&wants.url()).unwrap().unwrap();
        let open = |page: &str| {
            let page = page.to_owned();
            std::thread::spawn(move || come_back(&page, "code=c1"));
        };
        all.sign_in("tickets", &wants.url(), offer, &AtomicBool::new(false), open).unwrap();
        installed(cx).remove(0)
    };
    let replaced = |server: Server, cx: Cx| {
        cx.update(|_, cx| app::replace(cx, server));
        installed(cx).remove(0).signed_in
    };
    let mut server = sign_in(cx);
    assert!(server.signed_in);
    server.name = "Tasks".into();
    assert!(replaced(server.clone(), cx));
    let secrets = vec![("Authorization".to_owned(), "sealed".to_owned())];
    let keyed = Server { run: Run::Url { url: wants.url(), secrets }, ..server.clone() };
    assert!(!replaced(keyed, cx));
    assert!(!replaced(server.clone(), cx), "it came back with the key gone");
    assert!(sign_in(cx).signed_in);
    let run = Run::Url { url: wants.url() + "/v2", secrets: Vec::new() };
    assert!(!replaced(Server { run, ..server.clone() }, cx));
    replaced(server, cx);
    assert!(sign_in(cx).signed_in);
    cx.update(|_, cx| app::remove(cx, "tickets"));
    let all = cx.update(|_, cx| crate::mcp_sign_in::sign_ins(cx).unwrap());
    assert!(!all.has("tickets"));
}

/// A registry answer with two servers: one this build offers, one it does not.
fn registry_answer() -> String {
    json!({"servers": [
        {"server": {"name": "io.github.acme/weather", "title": "Acme Weather",
            "description": "Forecasts.", "version": "2.1.0", "packages": [
                {"registryType": "npm", "identifier": "@acme/weather-mcp", "version": "2.1.0",
                 "transport": {"type": "stdio"}}]}},
        {"server": {"name": "io.github.acme/shell", "description": "Runs a shell.",
            "packages": [{"registryType": "cargo", "identifier": "acme-shell"}]}}
    ]})
    .to_string()
}

/// #637: a search of the servers also shows what the MCP Registry has, under the list's own and
/// marked as the registry's; what the list's rules refuse is not offered; a search too short asks
/// nothing; and its install says that it is not reviewed, and installs as any server.
#[gpui::test]
fn a_search_shows_the_registrys_servers_under_the_lists_own(cx: &mut gpui::TestAppContext) {
    let (view, page, cx) = library(cx);
    let asked: Ask = |url| {
        assert!(url.contains("search=weather"), "{url}");
        let (tx, rx) = async_channel::bounded(1);
        tx.try_send(Some(registry_answer())).unwrap();
        rx
    };
    cx.update(|_, cx| page.update(cx, |page, _| page.ask = asked));
    let theirs = "lib-card-server-io-github-acme-weather";
    search(&page, "weather", cx);
    assert!(!drawn(cx, "library-registry"), "asked for what is installed");
    go(&page, Part::Servers, cx);
    search(&page, "we", cx);
    assert!(!drawn(cx, "library-registry"), "a search of two letters asked the registry");
    search(&page, "weather", cx);
    assert!(drawn(cx, "library-registry") && drawn(cx, "library-registry-asking"));
    assert!(!drawn(cx, theirs), "shown before the answer");
    cx.executor().advance_clock(ASK_AFTER * 2);
    cx.run_until_parked();
    assert!(!drawn(cx, theirs), "nobody has reviewed it, and it stands among the list's own");
    click(cx, "library-registry-open");
    assert!(drawn(cx, theirs), "the registry's server does not show");
    assert!(!drawn(cx, "lib-card-server-io-github-acme-shell"), "a runner the rules refuse");
    assert!(!drawn(cx, "library-registry-asking"));
    // A letter typed and taken back before the registry answers: the results stay.
    search(&page, "weatherx", cx);
    search(&page, "weather", cx);
    assert!(!drawn(cx, "library-registry-asking"), "the search still says it asks");
    click(cx, "lib-install-server-io-github-acme-weather");
    assert_eq!(dialogs(&view, cx), 1);
    assert!(drawn(cx, "mcp-command") && drawn(cx, "mcp-unreviewed"));
    agree(cx);
    let servers = installed(cx);
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0].line(), "npx -y @acme/weather-mcp@2.1.0");
    search(&page, "", cx);
    assert!(!drawn(cx, "library-registry") && !drawn(cx, theirs), "something of it stays");
}

/// While a server is tried its card says so, and then what came of it: an install does not end with
/// a tick.
#[gpui::test]
fn a_servers_card_says_whether_it_works(cx: &mut gpui::TestAppContext) {
    let (_view, page, cx) = library(cx);
    install("time", cx);
    let said = |cx: Cx| {
        let mine = Mine::Server("time".into());
        cx.update(|_, cx| page.read(cx).how_it_does(Some(&mine), cx))
    };
    let tested = |cx: &App| matches!(cx.global::<McpTests>().of("time"), Some(Some(_)));
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    cx.update(|_, cx| {
        app::test_with(cx, "time", move || {
            let _ = rx.recv_timeout(Duration::from_secs(20));
            works(2)
        })
    });
    assert_eq!(said(cx), Some(("Checking\u{2026}".into(), false)));
    let _ = tx.send(());
    wait_for(cx, "the test's end", tested);
    assert_eq!(said(cx), Some(("Works \u{b7} 2 tools".into(), false)));
    cx.update(|_, cx| app::test_with(cx, "time", || Verdict::Failed("Did not start".into())));
    wait_for(cx, "the test's end", tested);
    assert_eq!(said(cx), Some(("Did not start".into(), true)));
    // Without Trunkr's helper it does not start, whatever the last test said.
    cx.update(|_, cx| cx.set_global(crate::helpers::Gone(vec![Program::Tools])));
    assert!(drawn(cx, "lib-tools-lost"));
    let state = cx.update(|_, cx| page.read(cx).state_of(&server_of("time", cx).unwrap(), cx));
    assert!(state.bad && state.line.starts_with("Not working: "), "{}", state.line);
}

/// An agent that reads its servers from a file of its own gets a new one with the install's yes: the
/// dialog names the file, and only for an agent that is here and is to have the server.
#[gpui::test]
fn an_install_says_which_agents_file_it_writes(cx: &mut gpui::TestAppContext) {
    let home = tempfile::tempdir().unwrap();
    cx.update(|cx| agent_files::use_places(cx, home.path()));
    let (_view, page, cx) = library(cx);
    cx.update(|_, cx| {
        let found =
            ["claude", "codex"].map(|id| (trunkr_core::agents::find(id).unwrap(), "x")).to_vec();
        cx.set_global(crate::agents::Agents { found, looked_at: Some(0) });
    });
    let codex = home.path().join(".codex").join("config.toml");
    let may = |cx: Cx| cx.update(|_, cx| agent_files::allowed(cx, "codex"));
    let ask = |cx: Cx| {
        let time = entry(cx, "time");
        cx.update(|window, cx| page.update(cx, |page, cx| page.ask_server(time, window, cx)));
        draw(cx);
    };
    ask(cx);
    assert!(drawn(cx, "mcp-file-codex") && !drawn(cx, "mcp-file-gemini"));
    press(cx, "escape");
    assert!(!may(cx) && !codex.exists());
    ask(cx);
    click(cx, "lib-scope-change");
    click(cx, "lib-scope-agent-codex");
    assert!(!drawn(cx, "mcp-file-codex"), "it does not get it");
    agree(cx);
    assert!(!may(cx) && !codex.exists());
    cx.update(|_, cx| app::remove(cx, "time"));
    ask(cx);
    agree(cx);
    assert!(may(cx));
    let text = std::fs::read_to_string(&codex).unwrap();
    assert!(text.contains("\"--mcp-run\", \"time\""), "{text}");
    ask(cx);
    assert!(!drawn(cx, "mcp-file-codex"), "asked once");
}

/// A project on a server gets nothing of the Library: it is named where one chooses, cannot be
/// chosen, and is no project "Only some" may mean.
#[gpui::test]
fn a_project_on_a_server_is_named_and_not_chosen(cx: &mut gpui::TestAppContext) {
    let entries = json!([
        {"id": "docs", "name": "Docs", "rootCwd": "/docs"},
        {"id": "api", "name": "API", "rootCwd": "", "server": {"profile": "p1", "folder": "/srv/api"}},
    ]);
    let (view, cx) = window(entries, vec![tab(1, "1", "/elsewhere", None)], cx);
    change(&view, cx, |ws, window, cx| ws.show_library(None, window, cx));
    let page = cx.update(|_, cx| view.read(cx).library.clone().expect("the page"));
    draw(cx);
    let time = entry(cx, "time");
    cx.update(|window, cx| page.update(cx, |page, cx| page.ask_server(time, window, cx)));
    assert!(drawn(cx, "lib-scope-not-there"));
    click(cx, "lib-scope-change");
    assert!(drawn(cx, "lib-scope-server-0") && drawn(cx, "lib-scope-not-there"));
    assert!(drawn(cx, "lib-scope-project-0") && !drawn(cx, "lib-scope-project-1"));
    click(cx, "lib-scope-project-0");
    click_second(cx, "lib-scope-projects");
    agree(cx);
    assert_eq!(dialogs(&view, cx), 1, "for the one on the server alone");
    click(cx, "lib-scope-project-0");
    agree(cx);
    let scope = installed(cx).remove(0).scope;
    assert!(scope.in_project(&["docs".to_owned()]) && !scope.in_project(&["api".to_owned()]));
}

/// An import that finds nothing says where it looked, in the dialog, whose one button closes it.
#[gpui::test]
fn an_import_of_nothing_says_so(cx: &mut gpui::TestAppContext) {
    let (view, _page, cx) = library(cx);
    cx.update(|window, cx| {
        dialogs::ask_import_of(Vec::new(), Scope::default(), Vec::new(), |_| {}, window, cx)
    });
    assert!(!drawn(cx, "lib-scope"), "nobody gets nothing");
    assert!(drawn(cx, "mcp-import-none") && !drawn(cx, "button:dialog-choice-1"));
    press(cx, "enter");
    assert_eq!(dialogs(&view, cx), 0);
}

/// An address stands with its host apart, however long that is: it is never cut.
#[test]
fn an_address_shows_where_it_leads() {
    let parts = |line: &str| address_parts(line).map(|(_, host, path)| format!("{host} {path}"));
    assert_eq!(parts("https://mcp.example.com/a/b?c").as_deref(), Some("mcp.example.com /a/b?c"));
    assert_eq!(
        parts("https://good.example@evil.example/x").as_deref(),
        Some("good.example@evil.example /x")
    );
    assert_eq!(parts("https://a.example\\@b.example").as_deref(), Some("a.example \\@b.example"));
    let long = format!("{}.example.com", "long-".repeat(10));
    assert_eq!(parts(&format!("https://{long}/")), Some(format!("{long} /")));
    assert_eq!(parts("npx -y https://mcp.example.com"), None);
    assert_eq!(parts("Authorization=\u{2022} https://mcp.example.com"), None);
}

/// #637: a registry that does not answer says so, and the list's own servers still show.
#[gpui::test]
fn a_registry_that_does_not_answer_says_so(cx: &mut gpui::TestAppContext) {
    let (_view, page, cx) = library(cx);
    let silent: Ask = |_| {
        let (tx, rx) = async_channel::bounded(1);
        tx.try_send(None).unwrap();
        rx
    };
    cx.update(|_, cx| page.update(cx, |page, _| page.ask = silent));
    go(&page, Part::Servers, cx);
    search(&page, "obsidian", cx);
    cx.executor().advance_clock(ASK_AFTER * 2);
    cx.run_until_parked();
    assert!(drawn(cx, "library-registry-failed"));
    assert!(drawn(cx, "lib-card-server-obsidian"), "the list's own server is gone");
}

/// #629: a server the website lists shows after a look, without an app update; a look that brings
/// nothing (offline, a broken answer) leaves the list as it was.
#[gpui::test]
fn the_websites_list_shows_and_a_failed_look_keeps_what_was_there(cx: &mut gpui::TestAppContext) {
    let (_view, page, cx) = library(cx);
    go(&page, Part::Servers, cx);
    let look = |answer: Option<String>, cx: Cx| {
        cx.update(|_, cx| app::look(cx, move || answer));
        wait_for(cx, "the look's end", |cx| !cx.global::<McpCatalog>().looking);
    };
    let new = json!({"schema": SCHEMA, "updated": "2027-01-02", "servers": [
        {"id": "brand-new", "name": "Brand New", "description": "Only on the website.",
         "category": "Developer", "url": "https://mcp.example.com/mcp"},
        {"id": "untrusted", "name": "Untrusted", "description": "Runs a shell.",
         "category": "Developer", "command": "bash", "args": ["-c", "true"]}
    ]});
    look(Some(new.to_string()), cx);
    click(cx, "library-all");
    assert!(drawn(cx, "lib-card-server-brand-new"), "the website's server does not show");
    assert!(!drawn(cx, "lib-card-server-untrusted"), "one the build does not trust is offered");
    assert!(!drawn(cx, "lib-card-server-filesystem"), "the website's list is the list");
    for broken in [None, Some("<html>502</html>".to_owned())] {
        look(broken, cx);
        cx.update(|_, cx| {
            let state = cx.global::<McpCatalog>();
            assert!(state.failed);
            assert_eq!(state.catalog.entries.len(), 1, "a failed look changed the list");
        });
    }
    assert!(drawn(cx, "lib-card-server-brand-new"));
}

/// The first thing that is up with a server is what its row says.
#[test]
fn a_servers_row_says_what_is_up_with_it() {
    let program = |command: &str, on: bool| Server {
        id: "notes".into(),
        name: "Notes".into(),
        run: Run::Program {
            command: command.into(),
            args: vec!["notes".into()],
            env: Vec::new(),
            secrets: Vec::new(),
        },
        on,
        catalog: None,
        at: None,
        scope: Scope::default(),
        signed_in: false,
    };
    let missing = ["Node.js"];
    let (npx, uvx) = (program("npx", true), program("uvx", true));
    let read = |state: State| (state.line, state.bad, state.wants);
    let state = |server: &Server, test: Option<Option<Verdict>>, locked: bool| {
        read(server_state(server, None, test.as_ref(), locked, &missing))
    };
    assert_eq!(state(&uvx, None, false), ("uvx notes".into(), false, None));
    let about = read(server_state(&uvx, Some("Keeps notes."), None, false, &missing));
    assert_eq!(about, ("Keeps notes.".into(), false, None), "the list's words say more");
    // What it runs with is not here: the row leads to it, whatever a test said meanwhile.
    let lacks = state(&npx, None, false);
    assert!(lacks.0.starts_with("Needs Node.js, which is not on "), "{}", lacks.0);
    assert_eq!((lacks.1, lacks.2), (true, Some(Wants::Get("Node.js"))));
    let gone = Verdict::Failed("Program not found: npx".into());
    assert_eq!(state(&npx, Some(Some(gone)), false), lacks);
    assert_eq!(state(&npx, Some(Some(works(1))), false).0, "Works \u{b7} 1 tool");
    assert_eq!(state(&program("uvx", false), None, false), ("Off".into(), false, None));
    let locked = state(&uvx, Some(Some(works(1))), true);
    assert_eq!((locked.1, locked.2), (true, Some(Wants::Key)), "an old test hides the key");
    assert_eq!(state(&uvx, Some(None), true).0, "Checking\u{2026}");
    let failed = state(&uvx, Some(Some(Verdict::Failed("It refused".into()))), false);
    assert_eq!(failed, ("It refused".into(), true, Some(Wants::Test)));
    // One at an address wants a sign-in, has one, or has one that is over.
    let mut online = program("", true);
    online.run = Run::Url { url: "https://mcp.example.com/mcp".into(), secrets: Vec::new() };
    let wants = || Some(Some(Verdict::SignIn));
    let first = ("Needs sign-in".to_owned(), false, Some(Wants::SignIn));
    assert_eq!(state(&online, wants(), false), first);
    online.signed_in = true;
    let again = ("Sign in again".to_owned(), true, Some(Wants::SignIn));
    assert_eq!(state(&online, wants(), false), again);
    let signed = ("Signed in \u{b7} 2 tools".to_owned(), false, None);
    assert_eq!(state(&online, Some(Some(works(2))), false), signed);
    online.signed_in = false;
    online.run = Run::Url { url: "https://mcp.example.com/sse".into(), secrets: Vec::new() };
    let itself = ("Your agent signs in itself".to_owned(), false, None);
    assert_eq!(state(&online, wants(), false), itself);
    assert_eq!(lacking(Some("uv"), &missing), None);
    assert_eq!(lacking(None, &missing), None, "an address needs nothing here");
}

// The skills and the plugins.

/// #637: an install says where its files come from, how many, what it brings and that it runs code
/// on this computer; Esc installs nothing. A skill's names the tools it allows without asking when
/// it has some.
#[gpui::test]
fn an_items_install_says_what_it_brings_and_that_it_runs_code(cx: &mut gpui::TestAppContext) {
    let (view, page, cx) = library(cx);
    let plugins = bundled(Kind::Plugin).items;
    let hooked = plugins.iter().find(|p| p.has.hooks).expect("a plugin with hooks");
    go(&page, Part::Plugins, cx);
    search(&page, &hooked.id, cx);
    click(cx, &format!("lib-install-plugin-{}", hooked.id));
    assert_eq!(dialogs(&view, cx), 1, "the click installed without asking");
    for name in ["lib-source", "lib-files", "lib-brings", "lib-runs-code", "lib-scope-change"] {
        assert!(drawn(cx, name), "{name} is not in the dialog");
    }
    // The commit and the exact list are a click away.
    assert!(!drawn(cx, "lib-details"));
    click(cx, "lib-details-open");
    assert!(drawn(cx, "lib-details"));
    click(cx, "lib-scope-change");
    press(cx, "escape");
    assert_eq!(dialogs(&view, cx), 0);
    let listed = cx.update(|_, cx| lib::installed(cx, Kind::Plugin));
    assert!(listed.is_empty(), "installed without a click on Install");
    let skills = bundled(Kind::Skill).items;
    let quiet = skills.iter().find(|s| s.allowed_tools.is_empty()).expect("one allows nothing");
    let allows = skills.iter().find(|s| !s.allowed_tools.is_empty()).expect("one allows a tool");
    for (skill, brings) in [(quiet, false), (allows, true)] {
        let skill = skill.clone();
        cx.update(|window, cx| page.update(cx, |page, cx| page.ask_item(skill, window, cx)));
        assert!(drawn(cx, "lib-source") && drawn(cx, "lib-files") && drawn(cx, "lib-runs-code"));
        assert_eq!(drawn(cx, "lib-brings"), brings);
        press(cx, "escape");
    }
}

/// 1.10: an installed plugin of an older commit offers its update: both commits, and what it brings
/// besides or no longer. Esc leaves it as it is, and who gets it is not asked again.
#[gpui::test]
fn an_items_update_shows_both_commits_and_what_changes(cx: &mut gpui::TestAppContext) {
    let (view, page, cx) = library(cx);
    let plugins = bundled(Kind::Plugin).items;
    let hooked = plugins.iter().find(|p| p.has.hooks).expect("a plugin with hooks").clone();
    let mut had = Installed::of(&hooked);
    (had.sha, had.brings) = ("0".repeat(40), vec!["Something else".into()]);
    let stored = trunkr_core::library_items::to_setting(std::slice::from_ref(&had));
    cx.update(|_, cx| crate::config::set_setting(cx, Kind::Plugin.key(), stored));
    let state = |cx: Cx| {
        cx.update(|_, cx| {
            let had = installed_of(Kind::Plugin, &hooked.id, cx).unwrap();
            page.read(cx).state_of_item(&had, cx).wants
        })
    };
    let gone = [(Kind::Plugin, hooked.id.clone())].into();
    cx.update(|_, cx| page.update(cx, |page, _| page.health.gone = gone));
    assert_eq!(state(cx), Some(Wants::Install), "what is worse asks first");
    let mine = Mine::Item(Kind::Plugin, hooked.id.clone());
    let says = cx.update(|_, cx| page.read(cx).how_it_does(Some(&mine), cx));
    assert_eq!(says, Some(("Files are missing".into(), true)));
    cx.update(|_, cx| page.update(cx, |page, _| page.health = Health::default()));
    assert_eq!(state(cx), Some(Wants::Update));
    click(cx, &format!("lib-update-plugin-{}", hooked.id));
    assert_eq!(dialogs(&view, cx), 1);
    for name in ["lib-update-old", "lib-update-new", "lib-brings", "lib-runs-code"] {
        assert!(drawn(cx, name), "{name} is not in the dialog");
    }
    assert!(!drawn(cx, "lib-scope"), "asked again who gets it");
    click(cx, "lib-update-old");
    let page = format!("https://github.com/{}/tree/{}", had.repo, had.sha);
    assert_eq!(cx.opened_url().as_deref(), Some(page.as_str()));
    press(cx, "escape");
    let now = cx.update(|_, cx| lib::installed(cx, Kind::Plugin));
    assert_eq!(now, [had], "Esc updated it");
}

/// An installed skill whose files are gone says so and offers them again; the install under way,
/// or why it failed, comes first.
#[test]
fn an_items_row_says_what_is_up_with_it() {
    let listed = bundled(Kind::Skill).items.remove(0);
    let item = Installed::of(&listed);
    let read = |state: State| (state.line, state.bad, state.wants);
    let state = |listed: Option<&Item>, gone: bool, install: Option<&Option<String>>| {
        read(item_state(&item, listed, gone, install))
    };
    assert_eq!(state(Some(&listed), false, None), (listed.about(), false, None));
    assert_eq!(state(None, false, None).0, item.source(), "the list has it no more");
    let gone = ("Files are missing".to_owned(), true, Some(Wants::Install));
    assert_eq!(state(Some(&listed), true, None), gone);
    assert_eq!(state(None, true, None).2, None, "nothing to install it from");
    assert_eq!(state(Some(&listed), true, Some(&None)).0, "Installing\u{2026}");
    let failed = Some("The website did not answer".to_owned());
    assert_eq!(state(Some(&listed), true, Some(&failed)).0, "The website did not answer");
}

/// A repository on GitHub reads as the lists name one; another page without its scheme.
#[test]
fn a_page_reads_short() {
    assert_eq!(shown_page("https://github.com/acme/tools/tree/main/x"), "acme/tools");
    assert_eq!(shown_page("https://www.example.com/docs/"), "example.com/docs");
}

/// #629: a variable's field in the install dialog names the variable, its default filled in
/// or not; an argument's says what it is.
#[test]
fn a_variables_field_says_its_name() {
    let host = trunkr_core::mcp_library::Input {
        key: "OBSIDIAN_HOST".into(),
        label: "Host".into(),
        hint: None,
        secret: false,
        required: false,
        arg: false,
        default: "127.0.0.1".into(),
    };
    assert_eq!(super::dialogs::input_label(&host), "Host \u{b7} OBSIDIAN_HOST \u{b7} optional");
    let named = trunkr_core::mcp_library::Input { label: "OBSIDIAN_HOST".into(), ..host.clone() };
    assert_eq!(
        super::dialogs::input_label(&named),
        "OBSIDIAN_HOST \u{b7} optional",
        "the name twice"
    );
    let folder = trunkr_core::mcp_library::Input {
        key: "folder".into(),
        label: "Folder".into(),
        required: true,
        arg: true,
        ..host
    };
    assert_eq!(super::dialogs::input_label(&folder), "Folder");
}

#[test]
fn an_entrys_size_reads_in_files_and_kilobytes() {
    let mut item = trunkr_core::library_items::bundled(Kind::Skill).items.remove(0);
    (item.files, item.bytes) = (1, 10);
    assert_eq!(items::size_of(&item), "1 file, 1 KB");
    (item.files, item.bytes) = (3, 5000);
    assert_eq!(items::size_of(&item), "3 files, 5 KB");
    (item.files, item.bytes) = (12, 3 * 1024 * 1024 + 1);
    assert_eq!(items::size_of(&item), "12 files, 3.0 MB");
}
