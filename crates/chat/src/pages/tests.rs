use super::*;

const DAY: u64 = 24 * 60 * 60 * 1000;

fn claude(talk: &str) -> Writer {
    Writer { agent: "claude".into(), conversation: Some(talk.into()), folder: "/shop".into() }
}

fn told(title: &str, html: &str, at: u64) -> Told {
    Told { title: title.into(), nth: 0, file: page::file_name(title, html), at: Some(at) }
}

fn found(file: &str, used: u64, size: u64) -> Found {
    Found { file: file.into(), used, size }
}

fn files(page: &Page) -> Vec<&str> {
    page.versions().iter().map(|v| v.file.as_str()).collect()
}

/// WHEN an agent writes a page again under its title THEN it is the next version of the same page;
/// another title, another conversation and a second one in the same answer are pages of their own.
#[test]
fn a_title_in_a_conversation_is_one_page() {
    let mut pages = Pages::default();
    let news = pages.note(&claude("a"), &[told("Checkout", "1", 10)], 0);
    assert_eq!((news.pages.len(), news.changed), (1, true));
    let next = told(" checkout  V2", "2", 20);
    assert_eq!(pages.note(&claude("a"), std::slice::from_ref(&next), 0).pages, news.pages);
    let page = pages.page(&news.pages[0]).unwrap();
    assert_eq!((page.versions().len(), page.name(), page.newest().at), (2, "checkout  V2", 20));
    let first = page.versions()[0].file.clone();
    assert_eq!((page.number_of(&first), page.number_of(&next.file)), (Some(1), Some(2)));
    assert_eq!(page.step(&first, 1), Some(page.newest()));
    assert!(page.step(&first, -1).is_none() && page.step(&next.file, 1).is_none());

    let twice = "```html page Plan\na\n```\n```html page plan\nb\n```\n```html page\nc\n```\n\
        ```html page\nd\n```\n```html\ncode\n```\n```html page Broken\nhalf";
    let twice = written_in(twice, Some(30));
    assert_eq!(
        twice.iter().map(|w| (w.block, w.nth)).collect::<Vec<_>>(),
        [(0, 0), (1, 1), (2, 0), (3, 1)]
    );
    let twice: Vec<Told> = twice.iter().map(Written::told).collect();
    assert_eq!(pages.note(&claude("a"), &twice, 0).pages.len(), 4, "those without a title too");
    pages.note(&claude("b"), &[told("Checkout", "1", 40)], 0);
    assert_eq!(pages.all().len(), 6);
    assert_eq!(pages.all()[0].conversation.as_deref(), Some("b"), "the last one first");
    let of = |talk| pages.with_file(&first, talk).unwrap().conversation.as_deref();
    assert_eq!((of(Some("a")), of(Some("b"))), (Some("a"), Some("b")));
    assert!(pages.with_file("x.html", None).is_none());
}

/// WHEN the conversation of an agent in a terminal is known only after its first page THEN the page
/// goes on in it as the same one, with what the user made of it; one from long before does not, nor
/// one of another folder.
#[test]
fn a_page_goes_on_once_its_conversation_is_known() {
    let mut pages = Pages::default();
    let quick = Writer { conversation: None, ..claude("") };
    let first = pages.note(&quick, &[told("Map", "1", 1000)], 1000).pages.remove(0);
    pages.keep(&first, true);
    let news = pages.note(&claude("a"), &[told("Map", "2", 2000)], 2000);
    let [page] = pages.all()[..] else { panic!("{pages:?}") };
    assert_eq!((page.versions().len(), page.kept), (2, true));
    assert_eq!(
        (page.conversation.as_deref(), &news.pages[..]),
        (Some("a"), &[page.id.clone()][..])
    );
    assert_ne!(page.id, first);
    // It is that conversation's now: another one has its own.
    pages.note(&claude("b"), &[told("Map", "3", 3000)], 3000);
    assert_eq!(pages.all().len(), 2);

    let late = 1000 + TALK_KNOWN;
    for (writer, now) in
        [(claude("a"), late), (Writer { folder: "/other".into(), ..claude("a") }, 2000)]
    {
        let mut pages = Pages::default();
        pages.note(&quick, &[told("Map", "1", 1000)], 1000);
        pages.note(&writer, &[told("Map", "2", now)], now);
        assert_eq!(pages.all().len(), 2, "{writer:?} at {now}");
    }
}

/// WHEN an agent writes a version once more, or its oldest ones go, THEN it is told of each by what it
/// wrote itself: the number the user reads is another one's for it. So it stays over a start, and as
/// the conversation is read again.
#[test]
fn a_version_is_named_by_what_its_agent_wrote() {
    let mut pages = Pages::default();
    let all = [told("Shop", "quiet", 1), told("Shop", "loud", 2), told("Shop", "quiet", 3)];
    let [quiet, loud] = [0, 1].map(|at| all[at].file.clone());
    let words = |pages: &Pages| {
        let page = pages.all()[0];
        [&loud, &quiet].map(|file| page.words_for(page.number_of(file).unwrap()).unwrap())
    };
    for one in &all[..2] {
        pages.note(&claude("a"), std::slice::from_ref(one), 0);
    }
    assert_eq!(words(&pages), ["version 2", "version 1"]);
    pages.note(&claude("a"), &all[2..], 0);
    assert_eq!(pages.all()[0].number_of(&loud), Some(1));
    let now = ["the one before your last version", "your last version"];
    assert_eq!(words(&pages), now);
    let (mut again, whole) = Pages::read(&pages.to_json()).unwrap();
    assert!(whole && again == pages);
    assert!(!again.note(&claude("a"), &all, 0).changed);
    let mut new = Pages::default();
    new.note(&claude("a"), &all, 0);
    assert_eq!(words(&new), now, "all at once");

    let many: Vec<Told> =
        (0..VERSIONS + 2).map(|n| told("Map", &n.to_string(), n as u64)).collect();
    many.iter().for_each(|one| _ = pages.note(&claude("b"), std::slice::from_ref(one), 0));
    let page = pages.with_file(&many[2].file, None).unwrap();
    assert_eq!(page.number_of(&many[2].file), Some(1));
    assert_eq!(page.words_for(1).unwrap(), "the one 49 before your last version");
    assert_eq!((page.words_for(0), page.words_for(51)), (None, None));

    // One that was taken out of the list: of the others nobody knows.
    let alone = Page::unlisted(&claude("a"), &all[0]);
    let same = new.all()[0];
    assert_eq!((&alone.id, alone.title(), &alone.folder), (&same.id, "Shop", &same.folder));
    assert_eq!((alone.number_of(&quiet), alone.words_for(1)), (Some(1), None));
}

#[test]
fn a_number_behind_a_title_is_no_title() {
    for same in ["Season", "season (v3)", "Season v12", "SEASON version 2", "Season (Version 2)"] {
        assert_eq!(key_of(same), "season", "{same}");
    }
    for other in ["v2", "version 2", "season 2", "season vx", "season v"] {
        assert_eq!(key_of(other), other);
    }
}

/// WHEN a conversation is read again THEN nothing is new, and a page keeps the times it had,
/// whatever the agent says of them; what was cut off its beginning stays known.
#[test]
fn what_is_read_again_changes_nothing() {
    let mut pages = Pages::default();
    let all: Vec<Told> = (1..=3).map(|n| told("Map", &n.to_string(), n * 10)).collect();
    for one in &all {
        pages.note(&claude("a"), std::slice::from_ref(one), 0);
    }
    let before = pages.clone();
    let late = |told: &[Told]| -> Vec<Told> {
        told.iter().map(|t| Told { at: Some(900), ..t.clone() }).collect()
    };
    assert_eq!(pages.note(&claude("a"), &late(&all), 999), News::default());
    assert_eq!(pages.note(&claude("a"), &late(&all[1..]), 999), News::default());
    assert_eq!(pages, before);
    // The first one written once more is the newest.
    let news = pages.note(&claude("a"), &late(&all[..1]), 999);
    let page = pages.page(&news.pages[0]).unwrap();
    assert_eq!(files(page), [&all[1].file, &all[2].file, &all[0].file]);
    assert_eq!(page.newest().at, 900);
    let again = [&all[..], &all[..1]].concat();
    assert_eq!(pages.note(&claude("a"), &again, 999), News::default());
    // One that tells no time was written now.
    let news = pages.note(&claude("a"), &[Told { at: None, ..told("Map", "4", 0) }], 999);
    assert_eq!(pages.page(&news.pages[0]).unwrap().newest().at, 999);
    // Nor does it of an agent nobody has a name for.
    let nobody = Writer { agent: String::new(), conversation: None, folder: "/x".into() };
    pages.note(&nobody, &all[..1], 0);
    let before = pages.clone();
    assert_eq!(pages.note(&nobody, &all[..1], 999), News::default());
    assert_eq!(pages, before);
}

/// WHEN the user names a page, keeps it or takes it away THEN the agent's next word changes none of
/// that, and what was taken away comes back by the user's hand alone.
#[test]
fn what_the_user_made_of_a_page_stays() {
    let mut pages = Pages::default();
    let id = pages.note(&claude("a"), &[told("Map", "1", 1)], 0).pages.remove(0);
    assert!(pages.keep(&id, true) && !pages.keep(&id, true) && pages.keep(&id, false));
    assert!(pages.rename(&id, " The hall\n") && !pages.rename(&id, "The hall"));
    pages.note(&claude("a"), &[told("Map", "2", 2)], 0);
    let page = pages.page(&id).unwrap();
    assert_eq!((page.name(), page.title(), page.kept), ("The hall", "Map", true));
    assert!(pages.rename(&id, "") && pages.page(&id).unwrap().name() == "Map");

    let page = pages.remove(&id).unwrap();
    assert!(pages.is_empty() && pages.remove(&id).is_none());
    assert_eq!(
        pages.note(&claude("a"), &[told("Map", "1", 1), told("Map", "2", 2)], 0),
        News::default()
    );
    let (read, _) = Pages::read(&pages.to_json()).unwrap();
    assert_eq!(read, pages, "it is known after the next start too");
    assert!(!read.to_json().contains("map"), "and says nothing of the page");
    let news = pages.note(&claude("a"), &[told("Map", "3", 3)], 0);
    assert_eq!((news.pages, pages.page(&id).unwrap().versions().len()), (vec![id.clone()], 1));
    pages.put_back(page);
    let page = pages.page(&id).unwrap();
    assert_eq!((pages.all().len(), page.versions().len(), page.newest().at), (1, 3, 3));
    assert!(page.kept && pages.gone.is_empty());
}

/// WHEN the list is damaged or from another version THEN what reads of it stays, and no name in it
/// leads out of the pages' folder.
#[test]
fn a_damaged_list_gives_what_reads() {
    let mut pages = Pages::default();
    let id = pages.note(&claude("a"), &[told("Map", "1", 1)], 0).pages.remove(0);
    pages.rename(&id, "Hall");
    let text = pages.to_json();
    assert_eq!(Pages::read(&text), Some((pages.clone(), true)));
    for bad in ["", "[]", "{}", "null", "{\"pages\": 3}", &text[..text.len() - 9]] {
        assert_eq!(Pages::read(bad), None, "{bad}");
    }
    let mut all: Value = serde_json::from_str(&text).unwrap();
    (all["version"], all["later"]) = (json!(9), json!({"more": 1}));
    let good = all["pages"][0].clone();
    let list = all["pages"].as_array_mut().unwrap();
    list.extend([json!(7), json!({"id": "x"}), good.clone()]);
    for (key, value) in [
        ("id", json!("../x")),
        ("versions", json!([])),
        ("versions", json!([{"file": "../map-0123456789abcdef.html", "at": 1}])),
    ] {
        let mut bad = good.clone();
        bad[key] = value;
        list.push(bad);
    }
    assert_eq!(Pages::read(&all.to_string()), Some((pages, false)));
}

/// WHEN files are there that no list has THEN they are pages too, and a conversation that is read
/// again takes them in with what the user made of them.
#[test]
fn a_file_nobody_knows_is_a_page_until_it_is_known() {
    let mut pages = Pages::default();
    let map = told("Map", "1", 5);
    let there = [found(&map.file, 70, 1), found("report.html", 70, 1)];
    let unknown = pages.unknown(&there);
    assert_eq!(unknown, [&there[0]]);
    pages.adopt(&there[0], "Map");
    assert!(pages.unknown(&there).is_empty());
    let id = pages.all()[0].id.clone();
    assert_eq!((pages.all()[0].name(), pages.all()[0].agent.as_str()), ("Map", ""));
    pages.keep(&id, true);
    let news = pages.note(&claude("a"), &[map], 0);
    assert!(news.changed && news.pages != [id]);
    let [page] = pages.all()[..] else { panic!() };
    assert!(page.kept && page.newest().at == 5 && page.agent == "claude");
}

/// WHEN a program nobody knows the name of writes a page once more THEN it has that page still.
#[test]
fn a_page_of_an_unknown_writer_stays() {
    let mut pages = Pages::default();
    let writer = Writer { agent: String::new(), conversation: None, folder: "/shop".into() };
    for (html, versions) in [("1", 1), ("1", 1), ("2", 2), ("2", 2)] {
        pages.note(&writer, &[told("Map", html, 5)], 0);
        let [page] = pages.all()[..] else { panic!("{html}: {} pages", pages.all().len()) };
        assert_eq!(page.versions().len(), versions);
    }
}

/// WHEN a page was not seen for 30 days THEN it goes with all its versions, but not one that is
/// kept, nor a file of the user's; and what is too much goes, the oldest first.
#[test]
fn what_nobody_looks_at_goes() {
    let now = 100 * DAY;
    let mut pages = Pages::default();
    let mut note = |title: &str, html: &str| {
        let one = told(title, html, 1);
        (pages.note(&claude("a"), std::slice::from_ref(&one), 0).pages.remove(0), one.file)
    };
    let [old, kept, seen] = ["Old", "Kept", "Seen"].map(|title| note(title, "1"));
    let (_, newer) = note("Seen", "2");
    let (_, lost) = note("Lost", "1");
    pages.keep(&kept.0, true);
    let there = [
        found(&old.1, now - 31 * DAY, 1),
        found(&kept.1, now - 90 * DAY, 1),
        found(&seen.1, now - 60 * DAY, 1),
        found(&newer, now - 29 * DAY, 1),
        found("report.html", 0, 1),
        found("broke-off-0123456789abcdef.html", now - 29 * DAY, 1),
    ];
    let (goes, changed) = pages.sweep(&there, now);
    assert_eq!((goes, changed), (vec![there[0].clone()], true));
    assert!(pages.with_file(&lost, None).is_none(), "its file is not there");
    assert_eq!(pages.page(&seen.0).unwrap().versions().len(), 2, "one that is seen keeps them all");
    assert_eq!(pages.sweep(&there[1..], now), (vec![], false));
    let later = pages.clone().sweep(&there[1..], now + 2 * DAY).0;
    assert!(later.contains(&there[5]), "one in no list goes by its age");
    // What the user took away.
    pages.remove(&seen.0);
    let (goes, _) = pages.sweep(&there[1..], now);
    assert_eq!(goes, there[2..4]);

    let mut pages = Pages::default();
    let mut there = Vec::new();
    for n in 0..MOST as u64 + 5 {
        let one = told(&format!("Page {n} of all"), "1", n);
        there.push(found(&one.file, now - n, 1));
        pages.note(&claude("a"), &[one], 0);
    }
    let (goes, _) = pages.sweep(&there, now);
    assert_eq!((goes.len(), pages.all().len()), (5, MOST));
    assert_eq!(goes, there[MOST..]);
    there.truncate(3);
    there[1].size = BYTES;
    assert_eq!(pages.sweep(&there, now).0, there[1..]);

    let mut pages = Pages::default();
    let many: Vec<Told> =
        (0..VERSIONS as u64 + 2).map(|n| told("Map", &n.to_string(), n)).collect();
    pages.note(&claude("a"), &many, 0);
    let there: Vec<Found> = many.iter().map(|one| found(&one.file, now, 1)).collect();
    assert_eq!(pages.all()[0].versions().len(), VERSIONS);
    assert!(pages.unknown(&there).is_empty(), "the oldest are no pages of their own");
    assert_eq!(pages.note(&claude("a"), &many, 0), News::default());
    assert_eq!(pages.sweep(&there, now).0, there[..2]);
}

/// WHEN somebody goes from a page to its answer THEN it is the last one that has just this version.
#[test]
fn a_page_leads_to_its_answer() {
    let mut thread = Thread::default();
    let mut say = |text: &str| thread.push(None, "", Kind::Text { text: text.into(), open: false });
    let first = say("Here:\n```html page Map\n1\n```");
    say("```html page Map\n2\n```");
    say("The map.");
    let file = |html: &str| page::file_name("Map", html);
    assert_eq!(entry_with(&thread, &file("1")), Some(first));
    assert_eq!(entry_with(&thread, &file("2")), Some(first + 1));
    assert_eq!(entry_with(&thread, &file("3")), None);
}
