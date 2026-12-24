use super::*;

const NOW: i64 = 1_800_000_000_000;
const DAY: i64 = 24 * 60 * 60 * 1000;

fn row(name: &str) -> Row {
    Row::Line(format!("- [{}]({name}) — a hook", &name[..name.len() - 3]))
}

fn note(name: &str, text: &str, at: i64) -> Note {
    Note { name: name.into(), text: text.into(), row: row(name), at }
}

fn base(notes: &[&Note]) -> Base {
    Base {
        notes: notes.iter().map(|n| (note_key(&n.name), (*n).clone())).collect(),
        meant: BTreeSet::new(),
    }
}

fn mine(notes: &[&Note]) -> Mine {
    Mine { notes: notes.iter().map(|n| (*n).clone()).collect(), unseen: BTreeSet::new() }
}

fn theirs(entries: &[Entry]) -> Map<String, Value> {
    entries.iter().map(|e| (e.name().to_owned(), e.to_json())).collect()
}

fn marker(n: &Note, deleted: i64) -> Entry {
    Entry::Deleted(Marker { name: n.name.clone(), deleted, sha256: text_sha256(&n.text) })
}

fn entry(m: &Merged, name: &str) -> Option<Entry> {
    m.notes.get(name).and_then(|v| Entry::from_json(name, v))
}

fn text(m: &Merged, name: &str) -> String {
    match entry(m, name) {
        Some(Entry::Note(n)) => n.text,
        other => panic!("{name}: no note but {other:?}"),
    }
}

fn deleted(m: &Merged, name: &str) -> bool {
    matches!(entry(m, name), Some(Entry::Deleted(_)))
}

/// WHEN Claude Code writes a note on one device THEN the other gets it, with a row.
#[test]
fn a_new_note_reaches_the_other_device_with_its_row() {
    let n = note("user_role.md", "---\nname: Role\n---\nbody\n", NOW - DAY);
    // The writing device pushes it: theirs has nothing yet.
    let up = merge_bucket(Some(&Base::default()), &mine(&[&n]), &Map::new(), Join::Theirs, NOW);
    assert_eq!(entry(&up, "user_role.md"), Some(Entry::Note(n.clone())));
    assert!(!up.same_as(&Map::new()));
    // The other device takes it, row and all.
    let down = merge_bucket(Some(&Base::default()), &Mine::default(), &up.notes, Join::Theirs, NOW);
    assert_eq!(entry(&down, "user_role.md"), Some(Entry::Note(n)));
    assert!(down.same_as(&up.notes));
}

/// WHEN a note is changed on one device THEN the other device gets the change.
#[test]
fn a_change_on_one_side_wins_over_the_unchanged_side() {
    let old = note("a.md", "one\n", NOW - 2 * DAY);
    let new = note("a.md", "two\n", NOW - DAY);
    let b = base(&[&old]);
    let theirs_new = theirs(&[Entry::Note(new.clone())]);
    let down = merge_bucket(Some(&b), &mine(&[&old]), &theirs_new, Join::Theirs, NOW);
    assert_eq!(text(&down, "a.md"), "two\n");
    assert!(down.same_as(&theirs_new));
    let up =
        merge_bucket(Some(&b), &mine(&[&new]), &theirs(&[Entry::Note(old)]), Join::Theirs, NOW);
    assert_eq!(text(&up, "a.md"), "two\n");
}

/// WHEN a note is deleted on one device THEN it goes on the other too, and does not come back
/// from a device that synced within the last year.
#[test]
fn a_delete_goes_everywhere_and_stays_for_a_year() {
    let n = note("a.md", "x\n", NOW - DAY);
    let b = base(&[&n]);
    // Deleted here: a marker with the text's hash.
    let up = merge_bucket(
        Some(&b),
        &Mine::default(),
        &theirs(&[Entry::Note(n.clone())]),
        Join::Theirs,
        NOW,
    );
    assert_eq!(entry(&up, "a.md"), Some(marker(&n, NOW)));
    // The other device, unchanged since, deletes it.
    let down = merge_bucket(Some(&b), &mine(&[&n]), &up.notes, Join::Theirs, NOW + DAY);
    assert!(deleted(&down, "a.md"));
    // A device that still has it with no base (a join) does not bring it back.
    let join = merge_bucket(None, &mine(&[&n]), &up.notes, Join::Theirs, NOW + DAY);
    assert!(deleted(&join, "a.md"));
    // After the marker's year it may come back.
    let late = NOW + MARKER_LIFE_MS + DAY;
    let back = merge_bucket(Some(&b), &mine(&[&n]), &up.notes, Join::Theirs, late);
    assert_eq!(text(&back, "a.md"), "x\n");
}

/// WHEN a device switches memory sync on for a workspace whose notes differ from the vault's THEN
/// both sides' notes are joined and none is deleted on either side.
#[test]
fn a_join_keeps_every_note_of_both_sides() {
    let only_mine = note("mine.md", "m\n", NOW);
    let only_theirs = note("theirs.md", "t\n", NOW);
    let both_mine = note("both.md", "here\n", NOW);
    let both_theirs = note("both.md", "there\n", NOW - DAY);
    let other = Note { text: "y\n".into(), ..note("gone.md", "y\n", NOW) };
    // A marker whose hash is of another text deletes nothing.
    let stale =
        Entry::Deleted(Marker { name: "gone.md".into(), deleted: NOW, sha256: text_sha256("z\n") });
    let t = theirs(&[Entry::Note(only_theirs.clone()), Entry::Note(both_theirs.clone()), stale]);
    let m = merge_bucket(None, &mine(&[&only_mine, &both_mine, &other]), &t, Join::Theirs, NOW);
    assert_eq!(text(&m, "mine.md"), "m\n");
    assert_eq!(text(&m, "theirs.md"), "t\n");
    assert_eq!(text(&m, "gone.md"), "y\n");
    // Two texts with nothing to merge from: theirs keeps the name, mine is the copy.
    assert_eq!(text(&m, "both.md"), "there\n");
    let copy = conflict_name("both.md", "here\n");
    assert_eq!(m.copies, std::slice::from_ref(&copy));
    assert!(text(&m, &copy).ends_with("here\n"));
    // "Use this device's notes": mine keeps the name.
    let m = merge_bucket(None, &mine(&[&both_mine]), &t, Join::Mine, NOW);
    assert_eq!(text(&m, "both.md"), "here\n");
    assert!(text(&m, &conflict_name("both.md", "there\n")).ends_with("there\n"));
    // Equal texts are one note, whatever their rows: the row that is not none is kept.
    let bare = Note { row: Row::None, ..only_theirs.clone() };
    let m = merge_bucket(
        None,
        &mine(&[&only_theirs]),
        &theirs(&[Entry::Note(bare)]),
        Join::Theirs,
        NOW,
    );
    assert_eq!(entry(&m, "theirs.md"), Some(Entry::Note(only_theirs)));
    assert!(m.copies.is_empty());
}

/// A marker for the very text this device holds deletes it in the server's join, but never in
/// the user's "Use this device's notes": that keeps this device's notes and deletes nothing.
#[test]
fn this_devices_join_deletes_nothing_even_for_a_marker_of_its_text() {
    let n = note("x.md", "body\n", NOW - DAY);
    let t = theirs(&[marker(&n, NOW)]);
    assert!(deleted(&merge_bucket(None, &mine(&[&n]), &t, Join::Theirs, NOW), "x.md"));
    let m = merge_bucket(None, &mine(&[&n]), &t, Join::Mine, NOW);
    assert_eq!(text(&m, "x.md"), "body\n");
}

/// WHEN the same note was changed in different places on two devices THEN it holds both changes.
#[test]
fn changes_in_different_places_merge_into_one_note() {
    let b = note("a.md", "one\ntwo\nthree\n", NOW - 3 * DAY);
    let m = note("a.md", "ONE\ntwo\nthree\n", NOW - DAY);
    let t = note("a.md", "one\ntwo\nTHREE\n", NOW - 2 * DAY);
    let out = merge_bucket(
        Some(&base(&[&b])),
        &mine(&[&m]),
        &theirs(&[Entry::Note(t)]),
        Join::Theirs,
        NOW,
    );
    let Some(Entry::Note(n)) = entry(&out, "a.md") else { panic!() };
    assert_eq!((n.text.as_str(), n.at), ("ONE\ntwo\nTHREE\n", NOW - DAY));
    assert!(out.copies.is_empty());
}

/// WHEN the same lines were changed differently THEN both versions are kept, the other as a copy
/// whose description and row tell Claude to merge the two; and repeated rounds make no second.
#[test]
fn a_clash_keeps_both_and_tells_claude_once() {
    let b = note("a.md", "---\nname: A\ndescription: old\n---\nline\n", NOW - 3 * DAY);
    let m = note("a.md", "---\nname: A\ndescription: old\n---\nmine\n", NOW - DAY);
    let t = note("a.md", "---\nname: A\ndescription: old\n---\ntheirs\n", NOW - 2 * DAY);
    let out = merge_bucket(
        Some(&base(&[&b])),
        &mine(&[&m]),
        &theirs(&[Entry::Note(t.clone())]),
        Join::Theirs,
        NOW,
    );
    // The newer keeps the name.
    assert!(text(&out, "a.md").ends_with("mine\n"));
    let copy = conflict_name("a.md", &t.text);
    assert_eq!(out.copies, std::slice::from_ref(&copy));
    let Some(Entry::Note(c)) = entry(&out, &copy) else { panic!() };
    let hint = "Another version of a.md: merge it there, then delete this file";
    assert_eq!(c.text, format!("---\nname: A\ndescription: \"{hint}\"\n---\ntheirs\n"));
    let Row::Line(r) = &c.row else { panic!("{:?}", c.row) };
    assert!(r.contains("merge it there") && index_line_matches(r, &copy));
    // The next rounds, on either device, find the copy there and make no other.
    let again = merge_bucket(Some(&base(&[&m])), &mine(&[&m]), &out.notes, Join::Theirs, NOW + 1);
    assert!(again.copies.is_empty() && again.same_as(&out.notes));
    let other = merge_bucket(Some(&base(&[&b])), &mine(&[&m]), &out.notes, Join::Theirs, NOW + 1);
    assert!(other.copies.is_empty());
    // Claude merged and deleted the copy: its marker keeps it from coming back.
    let merged = note("a.md", "---\nname: A\ndescription: old\n---\nmine\ntheirs\n", NOW + 2);
    let b2 = base(&[&m, &c]);
    let gone = merge_bucket(Some(&b2), &mine(&[&merged]), &out.notes, Join::Theirs, NOW + 3);
    assert!(deleted(&gone, &copy) && gone.held.is_empty());
    let after = merge_bucket(Some(&base(&[&m])), &mine(&[&m]), &gone.notes, Join::Theirs, NOW + 4);
    assert!(after.copies.is_empty() && deleted(&after, &copy));
}

/// WHEN a note was changed on one device and deleted on the other THEN the changed note stays.
#[test]
fn an_edit_beats_a_delete_both_ways() {
    let b = note("a.md", "x\n", NOW - 2 * DAY);
    let edited = note("a.md", "y\n", NOW - DAY);
    let kept = merge_bucket(
        Some(&base(&[&b])),
        &mine(&[&edited]),
        &theirs(&[marker(&b, NOW - DAY)]),
        Join::Theirs,
        NOW,
    );
    assert_eq!(text(&kept, "a.md"), "y\n");
    let back = merge_bucket(
        Some(&base(&[&b])),
        &Mine::default(),
        &theirs(&[Entry::Note(edited)]),
        Join::Theirs,
        NOW,
    );
    assert_eq!(text(&back, "a.md"), "y\n");
}

/// WHEN more than three notes, or all of a bucket that had more than one, were deleted at once
/// THEN the deletes wait for the user; a delete in Manifold's panel does not.
#[test]
fn many_deletes_at_once_are_held_but_the_users_own_are_not() {
    let notes: Vec<Note> =
        (0..5).map(|i| note(&format!("n{i}.md"), &format!("{i}\n"), NOW - DAY)).collect();
    let refs: Vec<&Note> = notes.iter().collect();
    let t = theirs(&notes.iter().cloned().map(Entry::Note).collect::<Vec<_>>());
    // Four of five gone: held, nothing deleted.
    let out = merge_bucket(Some(&base(&refs)), &mine(&[&notes[4]]), &t, Join::Theirs, NOW);
    assert_eq!(out.held, ["n0.md", "n1.md", "n2.md", "n3.md"]);
    assert!(out.same_as(&t));
    // Three of five: they go.
    let out =
        merge_bucket(Some(&base(&refs)), &mine(&[&notes[3], &notes[4]]), &t, Join::Theirs, NOW);
    assert!(out.held.is_empty() && deleted(&out, "n0.md") && deleted(&out, "n2.md"));
    // Both of two: held.
    let two = theirs(&[Entry::Note(notes[0].clone()), Entry::Note(notes[1].clone())]);
    let out = merge_bucket(Some(&base(&refs[..2])), &Mine::default(), &two, Join::Theirs, NOW);
    assert_eq!(out.held.len(), 2);
    // The one of one: it goes.
    let one = theirs(&[Entry::Note(notes[0].clone())]);
    let out = merge_bucket(Some(&base(&refs[..1])), &Mine::default(), &one, Join::Theirs, NOW);
    assert!(out.held.is_empty() && deleted(&out, "n0.md"));
    // Deleted in the panel: never held.
    let mut b = base(&refs);
    b.meant = (0..4).map(|i| format!("n{i}.md")).collect();
    let out = merge_bucket(Some(&b), &mine(&[&notes[4]]), &t, Join::Theirs, NOW);
    assert!(out.held.is_empty() && deleted(&out, "n3.md"));
}

/// WHEN a note is too large, not text, or its name cannot be written on every system THEN it stays
/// on its device; the server's entries this build cannot take pass on as they came.
#[test]
fn what_cannot_sync_stays_and_what_cannot_be_read_passes_on() {
    for bad in [
        "CON.md",
        "a b.md",
        "MEMORY.md",
        "INDEX.md",
        "x.txt",
        "ä.md",
        ".md",
        &format!("{}.md", "a".repeat(126)),
    ] {
        assert!(!is_note_name(bad), "{bad}");
    }
    assert!(is_note_name("Feedback_testing-2.MD"));
    let big = note("big.md", &"x".repeat(MAX_NOTE_BYTES + 1), NOW);
    assert_eq!(Entry::from_json("big.md", &Entry::Note(big).to_json()), None);
    let mut t = Map::new();
    t.insert("weird.md".into(), json!({"text": "t", "at": 1, "color": "red"}));
    t.insert("a b.md".into(), json!({"text": "t", "at": 1}));
    t.insert(
        "long.md".into(),
        json!({"text": "t", "at": 1, "row": "- [L](long.md) — ".to_owned() + &"x".repeat(300)}),
    );
    // Unseen here (too large on disk): neither a marker nor a write.
    let held_back = note("huge.md", "old\n", NOW - DAY);
    t.insert("huge.md".into(), Entry::Note(note("huge.md", "new\n", NOW)).to_json());
    let mine = Mine { notes: vec![], unseen: [note_key("huge.md")].into() };
    let out = merge_bucket(Some(&base(&[&held_back])), &mine, &t, Join::Theirs, NOW);
    assert!(out.same_as(&t), "{:?}", out.notes);
    // Two spellings of one note on one device are both left alone.
    let twins = Mine {
        notes: vec![note("A.md", "1\n", NOW), note("a.md", "2\n", NOW)],
        unseen: BTreeSet::new(),
    };
    assert!(merge_bucket(None, &twins, &Map::new(), Join::Theirs, NOW).notes.is_empty());
}

#[test]
fn a_row_not_taken_here_passes_on_as_the_vault_has_it() {
    let index = format!(
        "# Memory Index\n\n- [Long](long.md) — {}\n- [S](short.md) — s\r\n",
        "x".repeat(400)
    );
    assert_eq!(read_row(&index, "long.md"), Row::NotTaken);
    assert_eq!(read_row(&index, "short.md"), Row::Line("- [S](short.md) — s".into()));
    assert_eq!(read_row(&index, "none.md"), Row::None);
    let t = note("long.md", "x\n", NOW - DAY);
    let here = Note { row: Row::NotTaken, ..t.clone() };
    let out = merge_bucket(
        Some(&base(&[&t])),
        &mine(&[&here]),
        &theirs(&[Entry::Note(t.clone())]),
        Join::Theirs,
        NOW,
    );
    assert_eq!(entry(&out, "long.md"), Some(Entry::Note(t.clone())));
    // Changed here, with a row not taken: the text goes, the row stays the vault's.
    let edited = Note { text: "y\n".into(), at: NOW, ..here };
    let out = merge_bucket(
        Some(&base(&[&t])),
        &mine(&[&edited]),
        &theirs(&[Entry::Note(t.clone())]),
        Join::Theirs,
        NOW,
    );
    assert_eq!(
        entry(&out, "long.md"),
        Some(Entry::Note(Note { text: "y\n".into(), at: NOW, ..t }))
    );
}

#[test]
fn a_description_is_set_added_or_given_a_frontmatter() {
    let line = "Another version of a.md: merge it there, then delete this file";
    let d = format!("description: \"{line}\"");
    assert_eq!(
        with_description("---\nname: A\n---\nbody", line),
        format!("---\nname: A\n{d}\n---\nbody")
    );
    assert_eq!(with_description("plain\n", line), format!("---\n{d}\n---\nplain\n"));
    assert_eq!(
        with_description("---\r\ndescription: x\r\n---\r\nb", line),
        format!("---\r\n{d}\r\n---\r\nb")
    );
    // A frontmatter that never closes is no frontmatter.
    assert_eq!(with_description("---\nopen", line), format!("---\n{d}\n---\n---\nopen"));
}

#[test]
fn a_conflict_name_fits_and_is_known_as_a_copy() {
    let long = format!("{}.md", "a".repeat(125));
    let c = conflict_name(&long, "t");
    assert!(c.len() <= MAX_NAME_BYTES && is_note_name(&c), "{c}");
    assert_eq!(copy_of(&conflict_name("x.md", "t")), Some("x"));
    assert_eq!(copy_of("x.md"), None);
}

#[test]
fn the_payload_stops_above_its_schema_and_keeps_what_it_does_not_know() {
    assert_eq!(Payload::parse(&json!({"schema": 2})), Err(PayloadError::Schema(2)));
    assert_eq!(Payload::parse(&json!([])), Err(PayloadError::Malformed));
    let raw = json!({"schema": 1, "updatedAt": 5, "buckets": {
        "ws:w1": {"p1": {"a.md": {"text": "t", "at": 1}}}, "ws:w2": {"p1": {"b.md": {"x": 1}}}}});
    let mut p = Payload::parse(&raw).unwrap();
    assert_eq!(p.notes("ws:w1", "p1").len(), 1);
    p.set_notes("ws:w1", "p1", Map::new());
    let out = p.to_json(3, p.updated_at);
    assert_eq!(out["updatedAt"], 5);
    assert_eq!(out["buckets"]["ws:w2"], raw["buckets"]["ws:w2"]);
    assert_eq!(out["buckets"]["ws:w1"]["p1"], json!({}));
}

/// WHEN a note's row alone changed on one side and the note was deleted on the other THEN the
/// delete wins: a row is no edit of the note (one made for a note that came without a row would
/// otherwise bring the note back after every delete, #846).
#[test]
fn a_row_alone_is_no_edit_that_beats_a_delete() {
    let n = note("x.md", "body\n", NOW - DAY);
    let rowless = Note { row: Row::None, ..n.clone() };
    let b = base(&[&n]);
    // Deleted here, the vault's copy differs from the base in its row only.
    let gone = merge_bucket(
        Some(&b),
        &Mine::default(),
        &theirs(&[Entry::Note(rowless.clone())]),
        Join::Theirs,
        NOW,
    );
    assert!(deleted(&gone, "x.md"), "{:?}", gone.notes);
    // Deleted there, this device changed the row only.
    let moved = Note { row: Row::Line("- [Other title](x.md) — new hook".into()), ..n.clone() };
    let there = merge_bucket(
        Some(&b),
        &mine(&[&moved]),
        &theirs(&[marker(&n, NOW - DAY)]),
        Join::Theirs,
        NOW,
    );
    assert!(deleted(&there, "x.md"), "{:?}", there.notes);
    // A changed text still beats a delete, either way round.
    let edited = Note { text: "body, edited\n".into(), ..rowless };
    let kept = merge_bucket(
        Some(&b),
        &Mine::default(),
        &theirs(&[Entry::Note(edited.clone())]),
        Join::Theirs,
        NOW,
    );
    assert_eq!(text(&kept, "x.md"), "body, edited\n");
    let kept = merge_bucket(
        Some(&b),
        &mine(&[&edited]),
        &theirs(&[marker(&n, NOW - DAY)]),
        Join::Theirs,
        NOW,
    );
    assert_eq!(text(&kept, "x.md"), "body, edited\n");
}

#[test]
fn the_payload_carries_its_lineage() {
    let raw = json!({"schema": 1, "updatedAt": 5, "lineage": "ab12", "buckets": {}});
    let p = Payload::parse(&raw).unwrap();
    assert_eq!(p.lineage.as_deref(), Some("ab12"));
    assert_eq!(p.to_json(6, 5)["lineage"], "ab12");
    let none = Payload::parse(&json!({"schema": 1})).unwrap();
    assert_eq!(none.lineage, None);
    assert!(none.to_json(1, 0).get("lineage").is_none());
    assert_eq!(Payload::parse(&json!({"schema": 1, "lineage": 7})), Err(PayloadError::Malformed));
    let raw = json!({"schema": 1, "lineage": "l", "devices": {"d1": 4, "d2": 9}, "buckets": {}});
    let p = Payload::parse(&raw).unwrap();
    assert_eq!(p.devices, BTreeMap::from([("d1".to_owned(), 4), ("d2".to_owned(), 9)]));
    assert_eq!(p.to_json(10, 0)["devices"], json!({"d1": 4, "d2": 9}));
    for devices in [json!([1]), json!({"d1": "x"})] {
        let raw = json!({"schema": 1, "devices": devices});
        assert_eq!(Payload::parse(&raw), Err(PayloadError::Malformed), "{raw}");
    }
}

fn with_row(mut n: Note, r: &str) -> Note {
    n.row = Row::Line(r.into());
    n
}

/// WHEN a note's name differs only in case between two devices THEN it keeps syncing: the entry's
/// row always links the name it is kept under.
#[test]
fn a_note_spelt_in_another_case_keeps_syncing() {
    let mine_x = with_row(note("Foo.md", "x\n", NOW - DAY), "- [Foo](Foo.md) — h");
    let theirs_x = Note { row: Row::None, ..note("foo.md", "x\n", NOW - DAY) };
    let joined =
        merge_bucket(None, &mine(&[&mine_x]), &theirs(&[Entry::Note(theirs_x)]), Join::Theirs, NOW);
    let Some(Entry::Note(kept)) = entry(&joined, "foo.md") else { panic!("{:?}", joined.notes) };
    assert_eq!(kept.row, Row::Line("- [Foo](foo.md) — h".into()));
    // An edit on a device that has it as `foo.md` still goes out.
    let y = note("foo.md", "y\n", NOW);
    let edited =
        merge_bucket(Some(&base(&[&kept])), &mine(&[&y]), &joined.notes, Join::Theirs, NOW);
    assert_eq!(text(&edited, "foo.md"), "y\n");
    // Both changed, the row on the side spelt otherwise.
    let b = note("foo.md", "1\n2\n3\n", NOW - 2 * DAY);
    let m = with_row(note("Foo.md", "one\n2\n3\n", NOW - DAY), "- [Foo](Foo.md) — new");
    let t = note("foo.md", "1\n2\nthree\n", NOW - DAY);
    let out = merge_bucket(
        Some(&base(&[&b])),
        &mine(&[&m]),
        &theirs(&[Entry::Note(t)]),
        Join::Theirs,
        NOW,
    );
    let Some(Entry::Note(merged)) = entry(&out, "foo.md") else { panic!("{:?}", out.notes) };
    assert_eq!(merged.text, "one\n2\nthree\n");
    assert_eq!(merged.row, Row::Line("- [Foo](foo.md) — new".into()));
}

/// WHEN this device and its base spell a note `Foo.md` and the vault `foo.md` THEN a change of its
/// row alone here goes out, and so does its delete: the two spellings' rows are one row.
#[test]
fn a_row_change_and_a_delete_go_out_from_a_device_that_spells_the_note_otherwise() {
    let b = with_row(note("Foo.md", "x\n", NOW - DAY), "- [Foo](Foo.md) — h");
    let t = with_row(note("foo.md", "x\n", NOW - DAY), "- [Foo](foo.md) — h");
    let t = theirs(&[Entry::Note(t)]);
    // Nothing changed here: nothing to push.
    let idle = merge_bucket(Some(&base(&[&b])), &mine(&[&b]), &t, Join::Theirs, NOW);
    assert!(idle.same_as(&t), "{:?}", idle.notes);
    // Claude rewrote the row alone: the file's time is as it was.
    let m = with_row(b.clone(), "- [Foo](Foo.md) — new hook");
    let out = merge_bucket(Some(&base(&[&b])), &mine(&[&m]), &t, Join::Theirs, NOW);
    assert_eq!(entry(&out, "Foo.md"), Some(Entry::Note(m)));
    assert!(!out.notes.contains_key("foo.md"), "{:?}", out.notes);
    // Deleted here.
    let out = merge_bucket(Some(&base(&[&b])), &Mine::default(), &t, Join::Theirs, NOW);
    assert_eq!(entry(&out, "Foo.md"), Some(marker(&b, NOW)));
    assert!(!out.notes.contains_key("foo.md"), "{:?}", out.notes);
    // Both changed the text, this device the row too, the vault's the newer note: the row changed
    // on one side only, so it wins.
    let b = with_row(note("Foo.md", "1\n2\n3\n", NOW - 3 * DAY), "- [Foo](Foo.md) — h");
    let m = with_row(note("Foo.md", "one\n2\n3\n", NOW - 2 * DAY), "- [Foo](Foo.md) — new hook");
    let t = with_row(note("foo.md", "1\n2\nthree\n", NOW - DAY), "- [Foo](foo.md) — h");
    let t = theirs(&[Entry::Note(t)]);
    let out = merge_bucket(Some(&base(&[&b])), &mine(&[&m]), &t, Join::Theirs, NOW);
    let Some(Entry::Note(n)) = entry(&out, "foo.md") else { panic!("{:?}", out.notes) };
    assert_eq!(n.text, "one\n2\nthree\n");
    assert_eq!(n.row, Row::Line("- [Foo](foo.md) — new hook".into()));
}

/// WHEN two notes whose long names start alike clash in one round with the same other text THEN
/// each keeps a copy of its own, which names it: a cut copy name is not shared.
#[test]
fn two_clashes_under_one_cut_stem_keep_a_copy_each() {
    let names = ["x", "y"].map(|end| format!("{}{end}.md", "a".repeat(107)));
    let here = Mine {
        notes: names.iter().map(|n| note(n, "mine\n", NOW)).collect(),
        unseen: BTreeSet::new(),
    };
    let there: Vec<Entry> =
        names.iter().map(|n| Entry::Note(note(n, "same\n", NOW - DAY))).collect();
    let out = merge_bucket(None, &here, &theirs(&there), Join::Mine, NOW);
    assert_eq!(out.copies.len(), 2, "{:?}", out.copies);
    for (name, copy) in names.iter().zip(&out.copies) {
        assert!(copy.len() <= MAX_NAME_BYTES && is_note_name(copy), "{copy}");
        assert!(text(&out, copy).contains(&format!("Another version of {name}:")), "{copy}");
    }
    // A name that fits keeps the hash of the text alone.
    let hash = text_sha256("same\n");
    assert_eq!(conflict_name("x.md", "same\n"), format!("x-conflict-{}.md", &hash[..8]));
}

/// WHEN all of a bucket's notes were deleted on one device THEN the deletes wait for the user, also
/// where another device had deleted one of them first.
#[test]
fn a_wipe_is_held_also_where_another_device_deleted_a_note_first() {
    let notes: Vec<Note> =
        (0..4).map(|i| note(&format!("n{i}.md"), &format!("{i}\n"), NOW - DAY)).collect();
    let refs: Vec<&Note> = notes.iter().collect();
    for size in [2, 4] {
        let mut t = vec![marker(&notes[0], NOW - DAY)];
        t.extend(notes[1..size].iter().cloned().map(Entry::Note));
        let t = theirs(&t);
        let out = merge_bucket(Some(&base(&refs[..size])), &Mine::default(), &t, Join::Theirs, NOW);
        assert_eq!(out.held.len(), size - 1, "{size}");
        assert!(out.same_as(&t), "{size}");
    }
}

/// WHEN two devices hold the same text for a note with no base text for it THEN it is one note, not
/// a clash: a write cut short before its base was saved makes no copy.
#[test]
fn equal_texts_with_no_base_note_are_one_note() {
    let m = note("a.md", "same\n", NOW - DAY);
    let t = Note { row: Row::None, ..note("a.md", "same\n", NOW - 2 * DAY) };
    let out = merge_bucket(
        Some(&Base::default()),
        &mine(&[&m]),
        &theirs(&[Entry::Note(t)]),
        Join::Theirs,
        NOW,
    );
    assert!(out.copies.is_empty(), "{:?}", out.copies);
    let Some(Entry::Note(n)) = entry(&out, "a.md") else { panic!() };
    assert_eq!(n.row, m.row);
}

/// WHEN two versions clash near the size cap THEN the copy still reaches every device.
#[test]
fn a_copy_too_large_for_its_description_stays_as_it_came() {
    let big = |c: &str| format!("{}\n", c.repeat(MAX_NOTE_BYTES - 40));
    let b = Note { row: Row::None, ..note("a.md", &big("b"), NOW - 3 * DAY) };
    let m = Note { text: big("m"), at: NOW - DAY, ..b.clone() };
    let t = Note { text: big("t"), at: NOW - 2 * DAY, ..b.clone() };
    let out = merge_bucket(
        Some(&base(&[&b])),
        &mine(&[&m]),
        &theirs(&[Entry::Note(t.clone())]),
        Join::Theirs,
        NOW,
    );
    assert_eq!(out.copies.len(), 1);
    assert_eq!(text(&out, &out.copies[0]), t.text);
}

/// WHEN both changed a note in different places and the merged text passes the cap THEN it is a
/// clash: both kept, the other as a copy.
#[test]
fn a_merged_text_over_the_cap_is_a_clash() {
    let chunk = |c: &str| format!("{}\n", c.repeat(MAX_NOTE_BYTES / 2 + 1024));
    let b = note("a.md", "mid\n", NOW - 3 * DAY);
    let m = note("a.md", &format!("{}mid\n", chunk("m")), NOW - DAY);
    let t = note("a.md", &format!("mid\n{}", chunk("t")), NOW - 2 * DAY);
    let out = merge_bucket(
        Some(&base(&[&b])),
        &mine(&[&m]),
        &theirs(&[Entry::Note(t.clone())]),
        Join::Theirs,
        NOW,
    );
    assert_eq!(text(&out, "a.md"), m.text);
    assert_eq!(out.copies.len(), 1);
}

/// WHEN both changed a note's text and only one side its row THEN that side's row wins, however
/// new the other.
#[test]
fn the_side_that_changed_the_row_wins_it() {
    let b = note("a.md", "1\n2\n3\n", NOW - 3 * DAY);
    let m = with_row(note("a.md", "one\n2\n3\n", NOW - 2 * DAY), "- [A](a.md) — mine");
    let t = note("a.md", "1\n2\nthree\n", NOW - DAY);
    let out = merge_bucket(
        Some(&base(&[&b])),
        &mine(&[&m]),
        &theirs(&[Entry::Note(t)]),
        Join::Theirs,
        NOW,
    );
    let Some(Entry::Note(n)) = entry(&out, "a.md") else { panic!() };
    assert_eq!((n.text.as_str(), n.row), ("one\n2\nthree\n", m.row));
}

/// WHEN Claude merged a copy into its note and deleted the copy, with other deletes THEN the copy's
/// delete does not count towards the hold, also for a copy whose stem was cut to fit.
#[test]
fn a_copy_claude_merged_does_not_count_towards_the_hold() {
    let a = note("a.md", "a\n", NOW - DAY);
    let copy = note(&conflict_name("a.md", "other\n"), "other\n", NOW - DAY);
    let n: Vec<Note> = (0..3).map(|i| note(&format!("n{i}.md"), &format!("{i}\n"), NOW)).collect();
    let all = [&a, &copy, &n[0], &n[1], &n[2]];
    let t = theirs(&all.iter().map(|n| Entry::Note((*n).clone())).collect::<Vec<_>>());
    let out = merge_bucket(Some(&base(&all)), &mine(&[&a]), &t, Join::Theirs, NOW);
    assert!(out.held.is_empty(), "{:?}", out.held);
    assert!(deleted(&out, &copy.name) && deleted(&out, "n2.md"));
    let long = format!("{}.md", "a".repeat(125));
    assert!(copies_note(&conflict_name(&long, "t"), &long));
    assert!(copies_note(&conflict_name("x.md", "t"), "X.md"));
    assert!(!copies_note(&conflict_name("x.md", "t"), "xy.md"));
}

/// WHEN the merge of two changes is what the server has already THEN nothing is pushed.
#[test]
fn a_merge_that_is_theirs_already_pushes_nothing() {
    let b = note("a.md", "1\n2\n3\n4\n5\n", NOW - 3 * DAY);
    let m = note("a.md", "one\n2\n3\n4\n5\n", NOW - DAY);
    let t = theirs(&[Entry::Note(note("a.md", "one\n2\n3\n4\nfive\n", NOW - 2 * DAY))]);
    let out = merge_bucket(Some(&base(&[&b])), &mine(&[&m]), &t, Join::Theirs, NOW);
    assert!(out.same_as(&t), "{:?}", out.notes);
}

#[test]
fn a_description_is_set_where_the_frontmatter_ends_the_text_or_runs_on_indented_lines() {
    let line = "Another version of a.md: merge it there, then delete this file";
    let d = format!("description: \"{line}\"");
    assert_eq!(with_description("---\nname: A\n---", line), format!("---\nname: A\n{d}\n---"));
    let block = "---\nname: A\ndescription: >-\n  long\n\n  more\nkind: x\n---\nbody";
    assert_eq!(with_description(block, line), format!("---\nname: A\n{d}\nkind: x\n---\nbody"));
}
