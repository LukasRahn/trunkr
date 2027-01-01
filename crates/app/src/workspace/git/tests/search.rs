//! The search in the tab Files, as the user has it: what is typed, what shows, and what opens. On a
//! server the real `sftp-server` on this disk stands for it, as for the rest of Files.

use super::files::{
    ALL, from_menu, hand_out, hides, is, link, open, painted, press, save, sftp, shows, ssh_tab,
    type_in,
};
use super::*;
use crate::file_lists::ONLY_TRUSTED;
use crate::workspace::found::SearchFiles;

const CART: &str =
    "// the cart\nlet total = 0;\n\nfunction addToCart(item) {\n  cart.push(item);\n}\n";

fn write(folder: &str, files: &[(&str, &str)]) {
    for (rel, text) in files {
        let file = PathBuf::from(folder).join(rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
}

/// A window on a project in each folder, the first in front, and the app's own git, which nobody
/// told to trust anything.
fn projects<'a>(
    folders: &[&String],
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let store = TrustStore::open(None, Platform::current());
    cx.update(|cx| use_git(Git::new(Box::new(trunkr_git::run::run_git), store), cx));
    let (view, cx) = tabs_in(folders, cx);
    cx.update(|window, _| {
        window.activate_window();
        window.record_painted_text(true);
    });
    (view, cx)
}

fn search(view: &Entity<Workspace>, text: &str, cx: &mut VisualTestContext) {
    let action = SearchFiles { text: text.into() };
    change(view, cx, |ws, window, cx| ws.search_files(&action, window, cx));
    look(cx);
}

/// Until what is typed was looked for: the files are read on threads of their own.
fn look(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.executor().advance_clock(std::time::Duration::from_millis(500));
        cx.run_until_parked();
        draw(cx);
    }
}

fn types(text: &str, cx: &mut VisualTestContext) {
    cx.simulate_input(text);
    look(cx);
}

/// The caret's or the mark's place in the open file.
fn marked(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| {
        let doc = view.read(cx).files.clone().unwrap().read(cx).doc_for_test();
        let doc = doc.read(cx);
        let text = doc.text(cx);
        let at = doc.caret(cx);
        let line = text[..at.start].matches('\n').count() + 1;
        format!("{line}:{}", &text[at])
    })
}

/// WHEN something is typed into the search THEN the files called so and the lines that have it show,
/// by their files, and a click opens the file at that line with it marked.
#[gpui::test]
fn a_line_that_is_found_opens_where_it_is(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    write(
        shop,
        &[
            ("src/cart.ts", CART),
            ("src/pages/checkout.ts", "import { cart } from \"../cart\";\n"),
            ("README.md", "A shop\n"),
            ("logo.png", "\u{0}cart\n"),
        ],
    );
    let (view, cx) = projects(&[shop], cx);
    search(&view, "", cx);
    // The tree stays under the field until something is typed, and the arrows go into it and back.
    shows(&["Search in files\u{2026}", "README.md"], cx);
    hides(&["Nothing found", "cart.ts"], cx);
    cx.simulate_keystrokes("down enter");
    look(cx);
    shows(&["cart.ts"], cx);
    cx.simulate_keystrokes("up");
    types("cart", cx);
    shows(&["Files", "cart.ts", "Text", "4 in 2 files", "checkout.ts", "src/pages"], cx);
    shows(&["// the cart", "function addToCart(item) {"], cx);
    hides(&["README.md", "logo.png", "Searching\u{2026}"], cx);
    press("cart.push(item);", MouseButton::Left, cx);
    assert_eq!(open(&view, cx), is("src/cart.ts", CART, false));
    assert_eq!(marked(&view, cx), "5:cart");
    // The next letter is typed into the find bar, not over what is marked.
    cx.simulate_input("s");
    assert_eq!(open(&view, cx), is("src/cart.ts", CART, false));
    // The search stands as it was, and its key brings the keyboard back to it.
    shows(&["4 in 2 files"], cx);
    search(&view, "nowhere at all", cx);
    shows(&["Nothing found"], cx);
    hides(&["Text", "checkout.ts"], cx);
}

/// All of it by keyboard: the arrows go over what was found, Enter opens it, Esc ends the search and
/// the keyboard is in the tree.
#[gpui::test]
fn the_search_goes_by_keyboard(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    let many: String = (1..=30).map(|n| format!("price {n}\n")).collect();
    write(shop, &[("price.txt", "one\n"), ("src/list.txt", &many), ("z.txt", "Price\n")]);
    let (view, cx) = projects(&[shop], cx);
    search(&view, "price", cx);
    shows(&["31 in 2 files", "price 8", "22 more"], cx);
    hides(&["price 9"], cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(open(&view, cx), is("price.txt", "one\n", false));
    // Down over the file's own row to its first line.
    search(&view, "price", cx);
    cx.simulate_keystrokes("down down enter");
    assert_eq!(open(&view, cx).map(|open| open.0).as_deref(), Some("src/list.txt"));
    assert_eq!(marked(&view, cx), "1:price");
    shows(&["31 in 2 files"], cx);
    // The mark is where it was: on to the row that has the others.
    search(&view, "price", cx);
    cx.simulate_keystrokes("down down down down down down down down enter");
    shows(&["price 9"], cx);
    hides(&["22 more"], cx);
    cx.simulate_keystrokes("escape");
    draw(cx);
    shows(&["src", "z.txt"], cx);
    hides(&["31 in 2 files"], cx);
    cx.simulate_keystrokes("end enter");
    assert_eq!(open(&view, cx).map(|open| open.0).as_deref(), Some("z.txt"));
    // As it was left.
    search(&view, "", cx);
    shows(&["31 in 2 files"], cx);
    // A file's row folds what is under it.
    press("list.txt", MouseButton::Left, cx);
    hides(&["price 1"], cx);
    shows(&["Price"], cx);
}

/// Many names are cut, with a row that shows the others: never for one alone.
#[gpui::test]
fn many_names_are_cut_but_never_for_one(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    let names: Vec<String> = (1..=7).map(|n| format!("price-{n}.txt")).collect();
    write(shop, &names.iter().map(|name| (name.as_str(), "\n")).collect::<Vec<_>>());
    write(shop, &[("price-1-old.txt", "\n"), (".git", "gitdir: ../price\n")]);
    let (view, cx) = projects(&[shop], cx);
    search(&view, "price-", cx);
    shows(&["8", "3 more"], cx);
    hides(&["Text", ".git"], cx);
    press("3 more", MouseButton::Left, cx);
    look(cx);
    shows(&names.iter().map(String::as_str).collect::<Vec<_>>(), cx);
    hides(&["3 more"], cx);
    for gone in ["price-7.txt", "price-1-old.txt"] {
        std::fs::remove_file(PathBuf::from(shop).join(gone)).unwrap();
    }
    // Read a minute ago: read again.
    cx.executor().advance_clock(std::time::Duration::from_secs(61));
    search(&view, "price", cx);
    shows(&["6", "price-6.txt"], cx);
    hides(&["1 more"], cx);
}

/// WHEN a folder without git gets a file THEN the search has its name and its words: at once where the
/// user made it in Files, and soon where somebody else did.
#[gpui::test]
fn a_new_file_is_found_without_git(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [notes] = &folders(&dir, ["notes"]);
    write(notes, &[("a.txt", "the hold\n")]);
    let (view, cx) = projects(&[notes], cx);
    search(&view, "okapi", cx);
    shows(&["Nothing found"], cx);
    cx.simulate_keystrokes("escape");
    draw(cx);
    from_menu("a.txt", "New file\u{2026}", cx);
    cx.simulate_input("okapi.md");
    cx.simulate_keystrokes("enter");
    look(cx);
    search(&view, "okapi", cx);
    shows(&["Files", "okapi.md"], cx);
    hides(&["Nothing found"], cx);
    // From outside, and it reads the folder again by itself once that is a few seconds old.
    search(&view, "quagga", cx);
    shows(&["Nothing found"], cx);
    write(notes, &[("list.md", "a quagga\n")]);
    cx.executor().advance_clock(std::time::Duration::from_secs(4));
    search(&view, "quagg", cx);
    shows(&["Text", "a quagga", "1 in 1 file"], cx);
    // Gone by the user's own doing, it is no longer called a file.
    let bin = tempfile::tempdir().unwrap();
    crate::recycle::TEST_BIN.set(Some(bin.path().to_owned()));
    search(&view, "list", cx);
    from_menu("list.md", "Delete", cx);
    look(cx);
    shows(&["Nothing found"], cx);
}

/// WHEN the folder is one that the repository around it ignores THEN the search finds its files all the
/// same: the user is in it.
#[gpui::test]
fn a_folder_that_is_ignored_around_it_is_searched(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    real_repository(shop, &[(".gitignore", "scratch/\n*.log\n"), ("a.txt", "a zebra\n")], cx);
    write(shop, &[("scratch/draft.md", "my zebra\n"), ("b.log", "zebra\n")]);
    let scratch = PathBuf::from(shop).join("scratch").to_string_lossy().into_owned();
    let (view, cx) = projects(&[&scratch, shop], cx);
    let mut store = TrustStore::open(None, Platform::current());
    store.trust(shop);
    let git = Git::new(Box::new(trunkr_git::run::run_git), store);
    cx.update(|_, cx| use_git(git, cx));
    search(&view, "zebra", cx);
    shows(&["Text", "my zebra", "1 in 1 file"], cx);
    search(&view, "draft", cx);
    shows(&["Files", "draft.md"], cx);
    // What it ignores in its own folder stays out.
    change(&view, cx, |ws, window, cx| ws.select_tab_of(2, window, cx));
    search(&view, "zebra", cx);
    shows(&["a zebra", "1 in 1 file"], cx);
}

/// The search goes with the folder in front, and with what the user does to its files.
#[gpui::test]
fn the_search_follows_the_folder(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop, docs] = &folders(&dir, ["shop", "docs"]);
    write(shop, &[("a.txt", "the hold\n"), ("b.txt", "a hold\n")]);
    write(docs, &[("guide.md", "No hold here\n")]);
    let (view, cx) = projects(&[shop, docs], cx);
    search(&view, "hold", cx);
    shows(&["2 in 2 files", "the hold"], cx);
    let bin = tempfile::tempdir().unwrap();
    crate::recycle::TEST_BIN.set(Some(bin.path().to_owned()));
    from_menu("a.txt", "Delete", cx);
    look(cx);
    shows(&["1 in 1 file", "a hold"], cx);
    hides(&["the hold"], cx);
    press("Undo", MouseButton::Left, cx);
    look(cx);
    shows(&["2 in 2 files", "the hold"], cx);
    change(&view, cx, |ws, window, cx| ws.select_tab_of(2, window, cx));
    look(cx);
    shows(&["No hold here"], cx);
    hides(&["a hold"], cx);
}

/// WHEN the file a line was found in is saved THEN what was found is as the file is now, and the mark
/// is next to where it was.
#[gpui::test]
fn what_is_found_goes_with_a_save(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    write(shop, &[("a.txt", "hold on\n"), ("b.txt", "one\ntwo\nto hold\nhousehold\n")]);
    let (view, cx) = projects(&[shop], cx);
    search(&view, "hold", cx);
    shows(&["3 in 2 files"], cx);
    press("to hold", MouseButton::Left, cx);
    assert_eq!(marked(&view, cx), "3:hold");
    // The word goes, and what stands under it is a line further up.
    type_in(&view, "keep\n", cx);
    shows(&["3 in 2 files"], cx);
    save(cx);
    look(cx);
    shows(&["2 in 2 files", "household"], cx);
    hides(&["to hold"], cx);
    // Not back at the first file.
    search(&view, "", cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(open(&view, cx).map(|open| open.0).as_deref(), Some("b.txt"));
}

/// WHEN a few words are marked in the terminal the user is in THEN the search is on them, and what
/// was typed there stays where nothing is marked.
#[gpui::test]
fn what_is_marked_in_a_terminal_is_looked_for(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    write(shop, &[("src/cart.ts", CART), ("a.txt", "a hold\n")]);
    let (view, cx) = projects(&[shop], cx);
    let prints = |view: &Entity<Workspace>, text: &str, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let pane = view.read(cx).panes[&1].view.clone();
            window.focus(&pane.read(cx).focus_handle().clone(), cx);
            pane.update(cx, |pane, cx| {
                pane.feed_output(format!("\x1b[2J\x1b[3J\x1b[H{text}").as_bytes());
                pane.select_all(cx);
            });
        });
        draw(cx);
    };
    prints(&view, "addToCart", cx);
    search(&view, "", cx);
    shows(&["addToCart", "1 in 1 file", "function addToCart(item) {"], cx);
    // From the field itself what stands in it stays.
    cx.simulate_keystrokes(ALL);
    types("hold", cx);
    search(&view, "", cx);
    shows(&["a hold"], cx);
    // More than a line is nothing to look for.
    prints(&view, "addToCart\r\nfailed", cx);
    search(&view, "", cx);
    shows(&["a hold"], cx);
}

/// In a repository the user did not say they trust git is not asked for it: a walk finds it.
#[gpui::test]
fn a_repository_nobody_trusts_is_searched_without_git(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    real_repository(shop, &[("a.txt", "the hold\n")], cx);
    let (view, cx) = projects(&[shop], cx);
    let asked: Calls = Arc::default();
    let calls = asked.clone();
    let run = move |call: &Call| {
        calls.lock().unwrap().push(call.args.join(" "));
        trunkr_git::run::run_git(call)
    };
    let store = TrustStore::open(None, Platform::current());
    cx.update(|_, cx| use_git(Git::new(Box::new(run), store), cx));
    search(&view, "hold", cx);
    shows(&["1 in 1 file", "the hold"], cx);
    let asked = asked.lock().unwrap();
    let looks = asked.iter().any(|args| args.contains("grep") || args.contains("ls-files"));
    assert!(!looks, "{asked:?}");
}

/// On a server the names are read over its files, and what stands in them only by git, in a
/// repository the user trusts.
#[gpui::test]
fn a_server_is_searched_by_names_and_says_why_not_by_text(cx: &mut TestAppContext) {
    let Some(fs) = sftp() else { return };
    let dir = tempfile::tempdir().unwrap();
    let [app] = &folders(&dir, ["app"]);
    write(app, &[("src/hold.ts", "let hold;\n"), ("notes.md", "hold\n")]);
    let (view, cx) = ssh_tab(app, cx);
    let nobody = |_: &Call| Ok(Output { code: 128, ..Output::default() });
    let git = Git::on_server(Box::new(nobody), ServerTrust::open(None).on("build.example"), "p1");
    hand_out(Ok(fs), cx);
    cx.update(|_, cx| Servers::fake("p1", Link::On, Some(git), cx));
    draw(cx);
    search(&view, "hold", cx);
    shows(&["Files", "hold.ts", ONLY_TRUSTED], cx);
    hides(&["Text", "Nothing found"], cx);
    press("hold.ts", MouseButton::Left, cx);
    assert_eq!(open(&view, cx), is("src/hold.ts", "let hold;\n", false));
    // Gone meanwhile: Files says so, and the search is there again with the server.
    link(Link::Held, cx);
    shows(&["Not connected to build-box"], cx);
    hides(&[ONLY_TRUSTED], cx);
    assert!(!painted(cx).is_empty());
}
