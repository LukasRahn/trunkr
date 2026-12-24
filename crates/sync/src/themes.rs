//! Theme files in Settings Sync (#943), UI-free: what this device offers for the payload's
//! `themes` list, what a round writes back, and the base it keeps. The files themselves are the
//! app's [`ThemeDisk`].
//!
//! Every case where this device cannot or must not offer a file (too big, no room, a name it
//! refuses, a case twin, an unreadable folder, a write that failed) is settled here, before the
//! merge, so a round with nothing new stays idle; a failed write also keeps its base entry
//! ([`next_base`]).

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use manifold_core::theme_history::is_plain_name;
use serde_json::{Value, json};

/// The payload's field.
pub const FIELD: &str = "themes";
/// The most text one theme file may sync with.
pub const MAX_ONE: usize = 64 * 1024;
/// The most theme text the list holds, the vault's entries counted first.
pub const MAX_ALL: usize = 160 * 1024;

/// A file in the themes folder (in id order).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Offer {
    pub id: String,
    /// Its last good text; `None` when it is there with nothing to offer (broken with no good
    /// version, unreadable).
    pub text: Option<String>,
}

/// This device's theme files, as a round reads and writes them.
pub trait ThemeDisk: Send + Sync {
    /// Every theme file in the folder; `None` when the folder cannot be read (missing counts as
    /// unreadable, so no file reads as deleted).
    fn offer(&self) -> Option<Vec<Offer>>;
    /// Writes `text` as theme `id`, or deletes it for `None`.
    fn write(&self, id: &str, text: Option<&str>) -> io::Result<()>;
}

/// The writes that failed here, each with its file as the failure left it (`None`: no file).
pub type Failed = BTreeMap<String, Option<Offer>>;

/// The files that stay on this device this round, by why.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct KeptHere {
    /// Over [`MAX_ONE`].
    pub too_big: usize,
    /// No room left under [`MAX_ALL`].
    pub no_room: usize,
    /// Not a plain name, or a case twin of a name that syncs.
    pub name: usize,
}

impl KeptHere {
    pub fn total(&self) -> usize {
        self.too_big + self.no_room + self.name
    }
}

/// A list entry, its keys in the order every device writes them (`merge_list` compares JSON).
pub fn entry(id: &str, text: &str) -> Value {
    json!({ "id": id, "text": text })
}

/// This device's side of the `themes` list: what `offers` holds, with the `base`'s entry carried
/// for a file that cannot be offered, and the vault's (`theirs`) entries this device refuses passed
/// on as they are. With no `offers` (an unreadable folder) the vault's as they are: no say.
pub fn mine(offers: Option<&[Offer]>, base: &[Value], theirs: &[Value]) -> (Vec<Value>, KeptHere) {
    let mut kept = KeptHere::default();
    let Some(offers) = offers else { return (theirs.to_vec(), kept) };
    let (local, vault) = (local_ids(offers), vault_ids(theirs));
    let mut out = Vec::new();
    // An arriving entry this device refuses is never written here: it passes as the vault has it.
    for t in theirs {
        if id_of(t).is_some_and(|id| refused(id, &vault, &local)) {
            out.push(t.clone());
        }
    }
    let mut room: usize = theirs.iter().filter_map(text_of).map(str::len).sum();
    let mut sorted: Vec<&Offer> = offers.iter().collect();
    sorted.sort();
    for offer in sorted {
        let id = offer.id.as_str();
        if !is_plain_name(id) {
            kept.name += 1;
            continue;
        }
        let carried = find(base, id).cloned();
        if local.iter().chain(&vault).any(|other| twins(other, id) && *other < id) {
            kept.name += 1;
            if find(&out, id).is_none() {
                out.extend(carried);
            }
            continue;
        }
        let Some(text) = offer.text.as_deref() else {
            out.extend(carried);
            continue;
        };
        if text.len() > MAX_ONE {
            kept.too_big += 1;
            out.extend(carried);
            continue;
        }
        let was = find(theirs, id).and_then(text_of);
        // An unchanged text, or one that shrinks, always fits.
        let next = room.saturating_sub(was.map_or(0, str::len)) + text.len();
        if next > MAX_ALL && next > room {
            kept.no_room += 1;
            out.extend(carried);
            continue;
        }
        room = next;
        out.push(entry(id, text));
    }
    (out, kept)
}

/// The vault's (`theirs`) ids [`mine`] passes on as refused here: never written here, so none of
/// them may count as synced in the base ([`next_base`]), or one that stops being refused (its
/// twin here deleted) would read as deleted here and go from every device.
pub fn passed(offers: &[Offer], theirs: &[Value]) -> BTreeSet<String> {
    let (local, vault) = (local_ids(offers), vault_ids(theirs));
    vault.iter().filter(|id| refused(id, &vault, &local)).map(|id| (*id).to_owned()).collect()
}

/// An arriving `id` this device refuses: not a plain name, the twin of a lower vault name, or of
/// a file here, unless the folder holds `id` itself as the lower of the two (Linux keeps both:
/// the lower syncs, the higher stays here, as the offers' rule in [`mine`] has it).
fn refused(id: &str, vault: &[&str], local: &[&str]) -> bool {
    !is_plain_name(id)
        || vault.iter().any(|other| twins(other, id) && *other < id)
        || local.iter().any(|other| twins(other, id) && (*other < id || !local.contains(&id)))
}

fn local_ids(offers: &[Offer]) -> Vec<&str> {
    offers.iter().map(|o| o.id.as_str()).filter(|id| is_plain_name(id)).collect()
}

fn vault_ids(theirs: &[Value]) -> Vec<&str> {
    theirs.iter().filter_map(id_of).collect()
}

/// `offers` as they would be had each write in `failed` worked, where the file is still as that
/// failure left it: it offers the vault's (`theirs`) entry, so a round that only tries the write
/// again changes nothing and stays idle. A file changed since offers its own text. Also the ids to
/// write again.
pub fn as_written(
    offers: &[Offer],
    theirs: &[Value],
    failed: &Failed,
) -> (Vec<Offer>, Vec<String>) {
    let here = |id: &str| offers.iter().find(|o| o.id == id);
    let left = |id: &str| failed.get(id).is_some_and(|was| was.as_ref() == here(id));
    let mut out: Vec<Offer> = offers.iter().filter(|o| !left(o.id.as_str())).cloned().collect();
    let retry: Vec<String> = failed.keys().filter(|id| left(id.as_str())).cloned().collect();
    for id in &retry {
        if let Some(text) = find(theirs, id).and_then(text_of) {
            out.push(Offer { id: id.clone(), text: Some(text.to_owned()) });
        }
    }
    (out, retry)
}

/// What a round writes here to turn `mine` into `merged`: a text for an added or changed theme,
/// `None` for one to delete; each id of `retry` as `merged` has it, whatever `mine` says. A name
/// that is not plain is never written.
pub fn writes(mine: &[Value], merged: &[Value], retry: &[String]) -> Vec<(String, Option<String>)> {
    let again = |id: &str| retry.iter().any(|r| r == id);
    let mut out = Vec::new();
    for m in merged {
        let (Some(id), Some(text)) = (id_of(m), text_of(m)) else { continue };
        if is_plain_name(id) && (find(mine, id).and_then(text_of) != Some(text) || again(id)) {
            out.push((id.to_owned(), Some(text.to_owned())));
        }
    }
    let gone = mine.iter().filter_map(id_of).chain(retry.iter().map(String::as_str));
    for id in gone {
        let listed = out.iter().any(|(o, _)| o == id);
        if is_plain_name(id) && find(merged, id).is_none() && !listed {
            out.push((id.to_owned(), None));
        }
    }
    out
}

/// The `themes` of the base after a round: `merged`, but each id whose write `failed` keeps its
/// entry of `prev` (or none), so the next round sees the vault's change again and tries again,
/// and never reads this device's older file as an edit of its own.
pub fn next_base(prev: &[Value], merged: &[Value], failed: &BTreeSet<String>) -> Vec<Value> {
    let kept = |m: &&Value| id_of(m).is_none_or(|id| !failed.contains(id));
    let mut out: Vec<Value> = merged.iter().filter(kept).cloned().collect();
    out.extend(failed.iter().filter_map(|id| find(prev, id).cloned()));
    out
}

fn id_of(v: &Value) -> Option<&str> {
    v.get("id")?.as_str()
}

fn text_of(v: &Value) -> Option<&str> {
    v.get("text")?.as_str()
}

fn find<'a>(list: &'a [Value], id: &str) -> Option<&'a Value> {
    list.iter().find(|v| id_of(v) == Some(id))
}

/// Two names of one file on Windows and macOS.
fn twins(a: &str, b: &str) -> bool {
    a != b && a.eq_ignore_ascii_case(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(id: &str, text: &str) -> Value {
        entry(id, text)
    }

    fn offer(id: &str, text: Option<&str>) -> Offer {
        Offer { id: id.to_owned(), text: text.map(str::to_owned) }
    }

    fn ids(list: &[Value]) -> Vec<&str> {
        list.iter().filter_map(id_of).collect()
    }

    #[test]
    fn an_unreadable_folder_takes_the_vaults_list_as_it_is() {
        let (base, theirs) = ([e("a", "1")], [e("b", "2")]);
        assert_eq!(mine(None, &base, &theirs), (theirs.to_vec(), KeptHere::default()));
    }

    #[test]
    fn a_good_file_is_offered_by_its_text() {
        let offers = [offer("forest", Some("A"))];
        assert_eq!(mine(Some(&offers), &[], &[]).0, [e("forest", "A")]);
    }

    #[test]
    fn a_file_with_nothing_to_offer_carries_its_base_entry() {
        let offers = [offer("forest", None)];
        let base = [e("forest", "old")];
        assert_eq!(mine(Some(&offers), &base, &[e("forest", "new")]).0, base);
        assert!(mine(Some(&offers), &[], &[]).0.is_empty(), "no base entry: nothing, no delete");
    }

    #[test]
    fn a_text_over_64_kb_stays_here_and_carries_its_base_entry() {
        let big = "x".repeat(MAX_ONE + 1);
        let offers = [offer("forest", Some(&big))];
        let base = [e("forest", "old")];
        let (list, kept) = mine(Some(&offers), &base, &[]);
        assert_eq!(list, base);
        assert_eq!(kept, KeptHere { too_big: 1, ..KeptHere::default() });
        let fits = "x".repeat(MAX_ONE);
        let offers = [offer("forest", Some(&fits))];
        assert_eq!(mine(Some(&offers), &base, &[]).0, [e("forest", &fits)]);
    }

    #[test]
    fn the_vaults_entries_count_first_and_what_has_no_room_stays_here() {
        // 150 KB in the vault, in entries under 64 KB each.
        let vault = "v".repeat(50 * 1024);
        let new = "n".repeat(8 * 1024);
        let theirs = [e("v1", &vault), e("v2", &vault), e("v3", &vault)];
        let offers = [
            offer("v1", Some(&vault)),
            offer("v2", Some(&vault)),
            offer("v3", Some(&vault)),
            offer("a", Some(&new)),
            offer("b", Some(&new)),
        ];
        let (list, kept) = mine(Some(&offers), &[], &theirs);
        assert_eq!(ids(&list), ["a", "v1", "v2", "v3"]);
        assert_eq!(kept, KeptHere { no_room: 1, ..KeptHere::default() });
        // A full vault: an edit that makes an entry smaller always goes.
        let full = "f".repeat(MAX_ALL + 10);
        let offers = [offer("big", Some("small"))];
        assert_eq!(mine(Some(&offers), &[], &[e("big", &full)]).0, [e("big", "small")]);
    }

    #[test]
    fn a_name_refused_here_passes_as_the_vault_has_it() {
        let theirs = [e("..", "x"), e("CON", "y"), e("ok", "z")];
        let (list, kept) = mine(Some(&[]), &[], &theirs);
        assert_eq!(list, [e("..", "x"), e("CON", "y")]);
        assert_eq!(kept, KeptHere::default(), "an arriving name is not this device's");
        assert_eq!(writes(&list, &theirs, &[]), [("ok".to_owned(), Some("z".to_owned()))]);
        let offers = [offer("a+b", Some("t"))];
        assert_eq!(mine(Some(&offers), &[], &[]).1.name, 1);
    }

    #[test]
    fn of_two_names_that_differ_in_case_the_first_syncs() {
        // Two files here (Linux): `Forest` syncs, `forest` keeps its base entry.
        let offers = [offer("Forest", Some("A")), offer("forest", Some("B"))];
        let (list, kept) = mine(Some(&offers), &[e("forest", "old")], &[]);
        assert_eq!(list, [e("Forest", "A"), e("forest", "old")]);
        assert_eq!(kept.name, 1);
        // `Forest` here, `forest` in the vault: both stay as they are, nothing is written.
        let theirs = [e("forest", "T")];
        let (list, _) = mine(Some(&[offer("Forest", Some("A"))]), &[], &theirs);
        assert_eq!(list, [e("forest", "T"), e("Forest", "A")]);
        assert!(writes(&list, &list, &[]).is_empty());
        // `forest` here, `Forest` in the vault: `forest` is not offered, `Forest` passes.
        let theirs = [e("Forest", "T")];
        let (list, kept) = mine(Some(&[offer("forest", Some("B"))]), &[], &theirs);
        assert_eq!(list, theirs);
        assert_eq!(kept.name, 1);
        assert!(writes(&list, &theirs, &[]).is_empty());
        assert_eq!(
            passed(&[offer("forest", Some("B"))], &theirs),
            BTreeSet::from(["Forest".to_owned()])
        );
    }

    /// The round after both of Linux's twins reached the vault: each once, never a copy more.
    #[test]
    fn two_twins_here_and_in_the_vault_are_each_listed_once() {
        let offers = [offer("Forest", Some("A")), offer("forest", Some("B"))];
        let both = [e("Forest", "A"), e("forest", "old")];
        let (list, kept) = mine(Some(&offers), &both, &both);
        assert_eq!(list, [e("forest", "old"), e("Forest", "A")]);
        assert_eq!(kept.name, 1);
        assert_eq!(passed(&offers, &both), BTreeSet::from(["forest".to_owned()]));
        assert!(writes(&list, &list, &[]).is_empty());
        // Only the higher one in the vault: it passes, and the file kept here is not written.
        let theirs = [e("forest", "T")];
        let (list, _) = mine(Some(&offers), &[], &theirs);
        assert_eq!(list, [e("forest", "T"), e("Forest", "A")]);
        assert_eq!(passed(&offers, &theirs), BTreeSet::from(["forest".to_owned()]));
    }

    #[test]
    fn writes_add_change_and_delete_only_plain_ids() {
        let mine = [e("a", "1"), e("b", "2"), e("c", "3")];
        let merged = [e("a", "1"), e("b", "9"), e("d", "4"), e("..", "x")];
        let want = [
            ("b".to_owned(), Some("9".to_owned())),
            ("d".to_owned(), Some("4".to_owned())),
            ("c".to_owned(), None),
        ];
        assert_eq!(writes(&mine, &merged, &[]), want);
    }

    #[test]
    fn a_failed_write_is_offered_as_written_and_tried_again() {
        let theirs = [e("a", "new"), e("b", "kept")];
        let failed = Failed::from([
            ("a".to_owned(), Some(offer("a", Some("old")))),
            ("b".to_owned(), Some(offer("b", Some("was")))),
            ("c".to_owned(), Some(offer("c", Some("del")))),
        ]);
        // `a` and `c` are as their failures left them; `b` was edited here since.
        let offers = [offer("a", Some("old")), offer("b", Some("edit")), offer("c", Some("del"))];
        let (shown, retry) = as_written(&offers, &theirs, &failed);
        assert_eq!(shown, [offer("b", Some("edit")), offer("a", Some("new"))]);
        assert_eq!(retry, ["a", "c"]);
        let (list, _) = mine(Some(&shown), &[], &theirs);
        let merged = [e("a", "new"), e("b", "edit")];
        let want = [("a".to_owned(), Some("new".to_owned())), ("c".to_owned(), None)];
        assert_eq!(writes(&list, &merged, &retry), want, "the change and the delete again");
        // A write of a new file that failed: no file then, none now.
        let failed = Failed::from([("d".to_owned(), None)]);
        let (shown, retry) = as_written(&[], &[e("d", "t")], &failed);
        assert_eq!((shown, retry), (vec![offer("d", Some("t"))], vec!["d".to_owned()]));
    }

    #[test]
    fn a_failed_write_keeps_its_old_base_entry() {
        let prev = [e("a", "1"), e("b", "2")];
        let merged = [e("a", "5"), e("b", "6"), e("c", "7")];
        let failed = BTreeSet::from(["a".to_owned(), "c".to_owned()]);
        assert_eq!(next_base(&prev, &merged, &failed), [e("b", "6"), e("a", "1")]);
    }
}
