use serde_json::json;
use trunkr_core::library_items::{Installed, bundled};
use trunkr_core::library_scope::{ForProjects, Scope};
use trunkr_core::mcp_library::{EntryRun, Run, SCHEMA};
use trunkr_core::mcp_probe::Verdict;
use trunkr_pulse::{PulseInfo, Status};

use super::dialogs::CustomForm;
use super::installed::{State, Wants, item_state, server_state};
use super::*;
use crate::mcp_library::OtherApp;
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

fn dialogs(view: &Entity<Workspace>, cx: Cx) -> usize {
    cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count())
}

/// Server `id` of the list installed through its dialog, for everybody.
fn install(id: &str, cx: Cx) {
    let entry = entry(cx, id);
    cx.update(|window, cx| dialogs::ask_install(entry, Vec::new(), window, cx));
    draw(cx);
    press(cx, "enter");
}

/// A server of the user's own through its dialog: why it was refused, if it was.
fn add_custom(name: &str, target: &str, cx: Cx) -> Option<String> {
    let form = cx.update(|window, cx| dialogs::ask_custom(Vec::new(), window, cx));
    draw(cx);
    cx.update(|_, cx| CustomForm::fill(&form, name, target, cx));
    press(cx, "enter");
    let error = cx.update(|_, cx| form.read(cx).error.as_ref().map(|e| e.to_string()));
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
    assert!(drawn(cx, "lib-card-server-filesystem") && !drawn(cx, "library-empty"));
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
    press(cx, "escape");
    assert!(!on(cx), "the page stayed");
    change(&view, cx, |ws, window, cx| ws.show_library(None, window, cx));
    assert!(on(cx));
    assert_eq!(cx.update(|_, cx| page.read(cx).part), Part::Plugins, "not where it was left");
    change(&view, cx, |ws, window, cx| ws.select_tab_of(1, window, cx));
    assert!(!on(cx), "a chosen tab is under the page");
}

/// The search finds in all parts at once, an entry whose name begins with it first, and says when
/// nothing matches; on Installed it offers what is not installed. Enter takes the first.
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
    search(&page, "pdf", cx);
    go(&page, Part::Skills, cx);
    assert!(drawn(cx, "lib-card-skill-anthropics-pdf"), "another part has the search no more");
    go(&page, Part::Installed, cx);
    assert!(drawn(cx, "library-found") && drawn(cx, "lib-card-skill-anthropics-pdf"));
    assert_eq!(first(cx).as_deref(), Some("skill-anthropics-pdf"));
    cx.update(|window, cx| page.update(cx, |page, cx| page.take_first(window, cx)));
    cx.run_until_parked();
    assert_eq!(dialogs(&view, cx), 1, "Enter does not take the first");
    assert!(drawn(cx, "lib-source"));
    press(cx, "escape");
    search(&page, "no such thing anywhere", cx);
    assert!(drawn(cx, "library-none"));
}

/// Each category stands in one piece with the rest last, and one alone can be picked; a long list
/// draws its first entries and more on a click.
#[gpui::test]
fn a_list_stands_in_its_categories(cx: &mut gpui::TestAppContext) {
    let (_view, page, cx) = library(cx);
    go(&page, Part::Plugins, cx);
    let categories = |cx: Cx| -> Vec<String> {
        cx.update(|_, cx| {
            let page = page.read(cx);
            let listed = page.matching(Part::Plugins, cx);
            let mut all: Vec<String> = listed.iter().map(|e| e.category().to_owned()).collect();
            all.dedup();
            all
        })
    };
    let all = categories(cx);
    let once: HashSet<&String> = all.iter().collect();
    assert_eq!(once.len(), all.len(), "a category stands twice: {all:?}");
    assert_eq!(all.last().map(String::as_str), Some("other"));
    let total = bundled(Kind::Plugin).items.len();
    assert!(total > SHOWN && drawn(cx, "library-more"));
    cx.update(|_, cx| {
        page.update(cx, |page, cx| {
            page.limit = total;
            cx.notify();
        })
    });
    assert!(!drawn(cx, "library-more"), "all of them show and there is more");
    cx.update(|_, cx| page.update(cx, |page, _| page.category = Some("design".into())));
    assert_eq!(categories(cx), ["design"]);
    go(&page, Part::Skills, cx);
    assert_eq!(cx.update(|_, cx| page.read(cx).category.clone()), None, "it is not a skill's");
}

/// Where an entry is from is a link: a skill's opens its folder on GitHub at the list's commit, a
/// server's its page; the card under it stays closed.
#[gpui::test]
fn a_cards_link_opens_where_it_is_from(cx: &mut gpui::TestAppContext) {
    let (view, page, cx) = library(cx);
    go(&page, Part::Servers, cx);
    click(cx, "lib-from-server-filesystem");
    let filesystem = entry(cx, "filesystem").homepage;
    assert!(filesystem.is_some());
    assert_eq!(cx.opened_url(), filesystem);
    go(&page, Part::Skills, cx);
    search(&page, "anthropics pdf", cx);
    click(cx, "lib-from-skill-anthropics-pdf");
    let skills = bundled(Kind::Skill).items;
    let pdf = skills.iter().find(|s| s.id == "anthropics-pdf").expect("pdf in the list");
    let at = format!("https://github.com/anthropics/skills/tree/{}/skills/pdf", pdf.sha);
    assert_eq!(cx.opened_url(), Some(at));
    assert_eq!(dialogs(&view, cx), 0, "the link opened the card too");
}

/// #637: once something agents load changes, the page asks to restart the ones that run; ✕ puts it
/// away until the next change. With no agent running there is nobody to restart.
#[gpui::test]
fn a_change_asks_to_restart_the_running_agents(cx: &mut gpui::TestAppContext) {
    let (view, _page, cx) = library(cx);
    install("time", cx);
    assert!(!drawn(cx, "library-restart"), "no agent runs");
    let pane = cx.update(|_, cx| view.read(cx).panes[&1].view.clone());
    let works = PulseInfo { status: Status::Working, ..Default::default() };
    cx.update(|_, cx| pane.update(cx, |pane, cx| pane.set_status(works, cx)));
    assert!(!drawn(cx, "library-restart"), "nothing changed since it started");
    click(cx, "lib-on-server-time");
    assert!(drawn(cx, "library-restart"), "a switch does not ask for a restart");
    click(cx, "library-restart-close");
    assert!(!drawn(cx, "library-restart"));
    for kind in [Kind::Skill, Kind::Plugin] {
        cx.update(|_, cx| crate::config::set_setting(cx, kind.key(), json!([])));
        assert!(drawn(cx, "library-restart"), "a change of the {} asks nothing", kind.plural());
        click(cx, "library-restart-close");
    }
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
/// refused. The same choice is asked again from its details.
#[gpui::test]
fn an_install_is_for_whom_the_user_says(cx: &mut gpui::TestAppContext) {
    let (view, page, cx) = library(cx);
    let time = entry(cx, "time");
    cx.update(|window, cx| page.update(cx, |page, cx| page.ask_server(time, window, cx)));
    assert!(drawn(cx, "lib-scope") && !drawn(cx, "lib-scope-projects-0"));
    click(cx, "lib-scope-change");
    click(cx, "lib-scope-agent-codex");
    // Shop off: for all projects but that one.
    click(cx, "lib-scope-project-0");
    press(cx, "enter");
    assert_eq!(dialogs(&view, cx), 0);
    let scope = installed(cx).remove(0).scope;
    assert!(scope.for_agent("claude") && !scope.for_agent("codex"));
    let shop = ["shop".to_owned(), "api".to_owned()];
    let docs = ["docs".to_owned()];
    assert!(!scope.in_project(&shop) && scope.in_project(&docs));
    let line = |cx: Cx| {
        cx.update(|_, cx| {
            let page = page.read(cx);
            scope::narrower(&app::servers(cx)[0].scope, &page.places(cx), cx)
        })
    };
    assert!(line(cx).is_some_and(|l| l.contains("1 project")), "{:?}", line(cx));
    // Only some, and none of them: nobody would get it.
    let mine = Mine::Server("time".into());
    cx.update(|window, cx| page.update(cx, |page, cx| page.ask_scope(&mine, window, cx)));
    draw(cx);
    let only = |cx: Cx| {
        let nobody = Scope { projects: ForProjects::Only(Default::default()), ..scope.clone() };
        let keep = |scope, cx: &mut App| app::set_scope(cx, "time", scope);
        let places = page.update(cx, |page, cx| page.places(cx));
        cx.update(|window, cx| {
            dialogs::ask_scope("Time", None, nobody, places, keep, window, cx);
        });
        draw(cx);
    };
    press(cx, "escape");
    only(cx);
    press(cx, "enter");
    assert_eq!(dialogs(&view, cx), 1, "kept for nobody");
    click(cx, "lib-scope-project-1");
    press(cx, "enter");
    assert_eq!(dialogs(&view, cx), 0);
    let kept = installed(cx).remove(0).scope;
    assert!(!kept.in_project(&shop) && kept.in_project(&docs) && !kept.in_project(&[]));
}

/// #629: a key the server needs is asked for at the install; left empty, the dialog stays with the
/// reason and nothing is stored. Typed, it is sealed or the install is refused: never stored in
/// the clear (this window has no data folder, so no keystore).
#[gpui::test]
fn an_install_without_its_key_stays_open_and_says_why(cx: &mut gpui::TestAppContext) {
    let (view, _page, cx) = library(cx);
    let obsidian = entry(cx, "obsidian");
    let form = cx.update(|window, cx| dialogs::ask_install(obsidian, Vec::new(), window, cx));
    draw(cx);
    press(cx, "enter");
    assert_eq!(dialogs(&view, cx), 1, "the dialog closed");
    let error = |cx: Cx| cx.update(|_, cx| form.read(cx).error.clone().unwrap_or_default());
    assert_eq!(error(cx).as_ref(), "API key is needed.");
    assert!(installed(cx).is_empty());
    cx.update(|_, cx| {
        let key = form.read(cx).field(0);
        key.update(cx, |f, cx| f.set_text("sk-secret", cx));
    });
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
    press(cx, "enter");
    assert_eq!(installed(cx).len(), 1, "Enter is Cancel");
    hover(cx, "lib-mine-server-time");
    click(cx, "lib-remove-server-time");
    press(cx, "tab enter");
    assert!(installed(cx).is_empty());
    assert!(drawn(cx, "library-empty"));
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
    assert_eq!(servers[1].run, Run::Url("https://mcp.example.com/mcp".into()));
    for id in ids {
        assert!(drawn(cx, &format!("lib-mine-server-{id}")), "{id} is not listed");
    }
    let plugin = library::mcp_json(true, &servers);
    assert!(plugin.contains("\"my-tools\"") && plugin.contains("https://mcp.example.com/mcp"));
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
    assert_eq!(failed.line, "no-such-mcp-runner-here was not found");
    assert!(failed.bad && drawn(cx, "lib-retest-server-mine"), "no Test where it failed");
    cx.update(|_, cx| app::test_with(cx, "mine", || Verdict::Works { tools: 12, more: false }));
    assert_eq!(state(cx).line, "Checking\u{2026}");
    wait_for(cx, "the test's end", tested);
    assert_eq!((state(cx).line.as_str(), state(cx).bad), ("Works \u{b7} 12 tools", false));
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    cx.update(|_, cx| {
        app::test_with(cx, "mine", move || {
            let _ = rx.recv_timeout(Duration::from_secs(20));
            Verdict::Works { tools: 1, more: false }
        });
        let mut other = server_of("mine", cx).expect("it");
        other.run = Run::Url("https://mcp.example.com/mcp".into());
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
    let form = cx.update(|window, cx| dialogs::ask_install(filesystem, Vec::new(), window, cx));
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
    let form = cx
        .update(|window, cx| dialogs::install_dialog(listed, Some(server), Vec::new(), window, cx));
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
    let form = cx.update(|window, cx| dialogs::custom_dialog(Some(mine), Vec::new(), window, cx));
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

fn other_app(app: &'static str, config: serde_json::Value) -> OtherApp {
    OtherApp { app, import: trunkr_core::mcp_import::from_json(&config.to_string()) }
}

/// #631: the import dialog lists what other apps have with what each runs; only what is ticked is
/// installed, and a server whose name is installed here starts unticked.
#[gpui::test]
fn an_import_installs_only_what_is_ticked(cx: &mut gpui::TestAppContext) {
    let (view, _page, cx) = library(cx);
    add_custom("Docs", "npx -y docs-old", cx);
    let keyed = json!({"command": "npx", "args": ["-y", "keyed"], "env": {"API_KEY": "sk-9"}});
    let apps = vec![
        other_app(
            "Claude Code",
            json!({"mcpServers": {
                "docs": {"command": "npx", "args": ["-y", "docs-mcp"]},
                "notes": {"command": "uvx", "args": ["notes-mcp"]},
                "private": {"url": "https://api.example.com/mcp", "headers": {"X-Key": "k"}}
            }}),
        ),
        other_app(
            "Cursor",
            json!({"mcpServers": {"linear": {"url": "https://mcp.linear.app/mcp"}, "keyed": keyed}}),
        ),
    ];
    let form = cx.update(|window, cx| dialogs::ask_import_of(apps, window, cx));
    assert!(drawn(cx, "mcp-import"));
    assert!(drawn(cx, "mcp-import-0-1") && drawn(cx, "mcp-import-1-0"));
    cx.update(|_, cx| {
        let form = form.read(cx);
        assert_eq!(form.ticked, [vec![false, true], vec![true, true]], "docs is installed here");
        assert_eq!(form.apps[0].import.left_out, 1, "an address with a header is counted");
    });
    // Unticked by a click on its row; nothing ticked at all is refused.
    click(cx, "mcp-import-1-1");
    cx.update(|_, cx| assert_eq!(form.read(cx).ticked[1], [true, false]));
    let tick = |ticked: Vec<Vec<bool>>, cx: Cx| {
        cx.update(|_, cx| form.update(cx, |form, _| form.ticked = ticked))
    };
    tick(vec![vec![false, false], vec![false, false]], cx);
    press(cx, "enter");
    assert_eq!(dialogs(&view, cx), 1, "an import of nothing closed the dialog");
    assert_eq!(installed(cx).len(), 1);
    tick(vec![vec![false, true], vec![true, false]], cx);
    press(cx, "enter");
    assert_eq!(dialogs(&view, cx), 0);
    let lines: Vec<String> = installed(cx).iter().map(Server::line).collect();
    assert_eq!(lines, ["npx -y docs-old", "uvx notes-mcp", "https://mcp.linear.app/mcp"]);
    // One with a variable is sealed or refused, never stored in the clear (no keystore here).
    let keyed = other_app("Cursor", json!({"mcpServers": {"keyed": keyed}}));
    let form = cx.update(|window, cx| dialogs::ask_import_of(vec![keyed], window, cx));
    draw(cx);
    press(cx, "enter");
    let stored = cx.update(|_, cx| library::to_setting(&app::servers(cx)).to_string());
    assert!(!stored.contains("sk-9"), "the variable is in the config in the clear");
    let error = cx.update(|_, cx| form.read(cx).error.clone().unwrap_or_default());
    assert!(error.contains("keystore"), "{error}");
}

/// #631: a project chooses its servers in a dialog: each ticked that its agents get. What it
/// leaves out, the other projects still get. Esc changes nothing.
#[gpui::test]
fn a_project_chooses_its_servers_in_a_dialog(cx: &mut gpui::TestAppContext) {
    let (view, _page, cx) = library(cx);
    add_custom("Git", "uvx mcp-server-git", cx);
    add_custom("Notes", "uvx notes-mcp", cx);
    let gets = |ids: &[&str], cx: Cx| -> Vec<String> {
        let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
        let servers = installed(cx).into_iter().filter(|s| s.scope.in_project(&ids));
        servers.map(|s| s.id).collect()
    };
    let shop = ["shop", "api"];
    let ask = |cx: Cx| {
        change(&view, cx, |ws, window, cx| ws.ask_project_servers("api", window, cx));
        draw(cx);
    };
    ask(cx);
    assert!(drawn(cx, "mcp-choice-0") && drawn(cx, "mcp-choice-1"));
    click(cx, "mcp-choice-1");
    press(cx, "escape");
    assert_eq!(gets(&shop, cx), ["git", "notes"], "Esc saved");
    ask(cx);
    click(cx, "mcp-choice-1");
    press(cx, "enter");
    assert_eq!(gets(&shop, cx), ["git"]);
    assert_eq!(gets(&["docs"], cx), ["git", "notes"], "another project lost it");
    let shown =
        |cx: Cx| cx.update(|_, cx| view.read(cx).project_servers(&shop.map(str::to_owned), cx));
    assert_eq!(shown(cx), Some(1));
    ask(cx);
    click(cx, "mcp-choice-1");
    press(cx, "enter");
    assert_eq!((gets(&shop, cx).len(), shown(cx)), (2, None));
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
    press(cx, "enter");
    let servers = installed(cx);
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0].line(), "npx -y @acme/weather-mcp@2.1.0");
    search(&page, "", cx);
    assert!(!drawn(cx, "library-registry") && !drawn(cx, theirs), "something of it stays");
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
        scope: Scope::default(),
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
    assert_eq!(state(&npx, None, false).0, "Needs Node.js, not found here");
    assert_eq!(state(&program("uvx", false), None, false), ("Off".into(), false, None));
    let locked = state(&uvx, Some(Some(Verdict::Works { tools: 1, more: false })), true);
    assert_eq!((locked.1, locked.2), (true, Some(Wants::Key)), "an old test hides the key");
    assert_eq!(state(&uvx, Some(None), true).0, "Checking\u{2026}");
    let failed = state(&uvx, Some(Some(Verdict::Failed("It refused".into()))), false);
    assert_eq!(failed, ("It refused".into(), true, Some(Wants::Test)));
    assert_eq!(lacking(Some("uv"), &missing), None);
    assert_eq!(lacking(None, &missing), None, "an address needs nothing here");
}

// The skills and the plugins.

/// #637: an install says where its files come from, how many, what it brings and that it runs code
/// on this computer; Esc installs nothing. A skill's names the tools it allows without asking when
/// it has some, and offers no choice of projects: they are all in one folder.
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
        assert!(!drawn(cx, "lib-scope-change"), "a choice that no skill has");
        press(cx, "escape");
    }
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
