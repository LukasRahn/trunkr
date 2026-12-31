//! Folders that get another name, and every path the app keeps that leads into them ([`Moves`]); what a
//! start after a crash finds of such a rename, and what it does about it ([`Journal::plan`]); and the
//! renames of before, for what still has a folder's old name ([`Past`]). UI-free and without a disk.
//!
//! The folders are renamed first, as that is the one step another program can stop. Everything after it
//! is right to do twice, so a rename that was cut off goes on from the beginning, or nothing of it had
//! happened.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::git_names::worktrees_folder;
use crate::projects::{Kept, Place};
use crate::rename::{follow_folders, follow_in};
use crate::tree::Node;

/// Folders that each have another name from some time on, or are somewhere else.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Moves {
    /// The folder as it is called now, and its new name; the whole path of one that went elsewhere.
    all: Vec<(String, String)>,
    /// Paths are read as Windows does: both slashes, and in any case.
    windows: bool,
}

/// The parts of `path`, each with where it stands in it.
fn parts(path: &str, windows: bool) -> impl Iterator<Item = (usize, &str)> {
    let slash = move |c: char| c == '/' || (windows && c == '\\');
    let mut next = 0;
    let parts = path.split(slash).map(move |part| {
        let at = next;
        // A slash is one byte.
        next += part.len() + 1;
        (at, part)
    });
    parts.filter(|(_, part)| !part.is_empty())
}

/// How many slashes `path` begins with: a share is not a folder of the same names here.
fn start(path: &str) -> usize {
    path.bytes().take_while(|b| matches!(b, b'/' | b'\\')).count().min(2)
}

impl Moves {
    /// `folder` is called `name` from now on, and with `beside` the one its worktrees lie in
    /// ([`worktrees_folder`]) goes along.
    pub fn rename(folder: &str, name: &str, beside: bool, windows: bool) -> Moves {
        let folder = folder.trim_end_matches(['/', '\\']);
        let mut all = vec![(folder.to_owned(), name.to_owned())];
        if let Some((at, was)) = parts(folder, windows).last().filter(|_| beside) {
            let worktrees =
                |name: &str| worktrees_folder(Path::new(name)).to_string_lossy().into_owned();
            all.push((format!("{}{}", &folder[..at], worktrees(was)), worktrees(name)));
        }
        Moves { all, windows }
    }

    /// `folder` is `now` from now on, wherever that is, and with `beside` the one its worktrees lie in is
    /// beside it there. The user may have put it there themselves.
    pub fn elsewhere(folder: &str, now: &str, beside: bool, windows: bool) -> Moves {
        let now = now.trim_end_matches(['/', '\\']);
        let parent = |path: &str| Some(path[..parts(path, windows).last()?.0].to_owned());
        let (from, to) = (parent(folder), parent(now));
        // In the same place each path keeps its own spelling.
        let same = |a: &str, b: &str| crate::home::same_path(a, b, windows);
        // A whole drive has no name.
        let Some((at, name)) = parts(now, windows).last().filter(|(at, _)| *at > 0) else {
            return Moves::default();
        };
        let mut moves = Moves::rename(folder, name, beside, windows);
        if !from.zip(to).is_some_and(|(from, to)| same(&from, &to)) {
            moves.all.iter_mut().for_each(|(_, name)| name.insert_str(0, &now[..at]));
        }
        moves
    }

    /// The way back.
    pub fn back(&self) -> Moves {
        let back = |(folder, name): &(String, String)| {
            let now = self.renamed(folder, folder, name).unwrap_or_default();
            if self.is_path(name) {
                return (now, folder.clone());
            }
            let was = parts(folder, self.windows).last().map_or("", |(_, was)| was);
            (now, was.to_owned())
        };
        Moves { all: self.all.iter().map(back).collect(), windows: self.windows }
    }

    /// The first folder alone, and the others: the one its worktrees lie in can keep its name.
    pub fn apart(&self) -> (Moves, Moves) {
        let (own, others) = self.all.split_at(self.all.len().min(1));
        let some = |all: &[_]| Moves { all: all.to_vec(), windows: self.windows };
        (some(own), some(others))
    }

    /// Each folder, before and after.
    pub fn folders(&self) -> impl Iterator<Item = (String, String)> {
        let pair = |(folder, name): &(String, String)| {
            Some((folder.clone(), self.renamed(folder, folder, name)?))
        };
        self.all.iter().filter_map(pair)
    }

    /// Where `path` is after the renames, `None` for one that is in none of the folders. All but the
    /// new name stays as `path` spells it, so it still is what others kept it by.
    pub fn to(&self, path: &str) -> Option<String> {
        self.all.iter().find_map(|(folder, name)| self.renamed(path, folder, name))
    }

    /// [`Self::to`] of a path as something printed it: `~` is `home`.
    pub fn printed(&self, path: &str, home: &str) -> Option<String> {
        match path.strip_prefix('~').filter(|rest| rest.starts_with(['/', '\\'])) {
            Some(rest) => self.to(&format!("{}{rest}", home.trim_end_matches(['/', '\\']))),
            None => self.to(path),
        }
    }

    /// `path`, where it is after the renames if it is in one of the folders.
    pub fn now(&self, path: &str) -> String {
        self.to(path).unwrap_or_else(|| path.to_owned())
    }

    /// [`Self::now`] of a path on the disk.
    pub fn path(&self, path: &Path) -> PathBuf {
        self.to(&path.to_string_lossy()).map_or_else(|| path.to_path_buf(), PathBuf::from)
    }

    /// `place`, as its folders are called after the renames.
    pub fn place(&self, place: &Place) -> Place {
        Place {
            project: self.now(&place.project),
            folder: self.now(&place.folder),
            from: place.from.as_deref().map(|from| self.now(from)),
        }
    }

    /// The panes of the layout `tree` start in the folders as they are called after the renames.
    pub fn follow_tree(&self, tree: &mut Node) {
        follow_in(tree, &|folder| self.now(folder));
    }

    /// Whether `name` is a whole path: no name of a folder has a slash.
    fn is_path(&self, name: &str) -> bool {
        name.contains('/') || (self.windows && name.contains('\\'))
    }

    /// `path` with `name` in place of the last part of `folder`, which it is or is in, or in place of all
    /// of `folder`.
    fn renamed(&self, path: &str, folder: &str, name: &str) -> Option<String> {
        if start(path) != start(folder) {
            return None;
        }
        let same = |a: &str, b: &str| match self.windows {
            true => a.to_lowercase() == b.to_lowercase(),
            false => a == b,
        };
        let mut its = parts(path, self.windows);
        let mut last = None;
        for (_, part) in parts(folder, self.windows) {
            last = Some(its.next().filter(|(_, its)| same(its, part))?);
        }
        let (at, was) = last?;
        let before = if self.is_path(name) { "" } else { &path[..at] };
        Some(format!("{before}{name}{}", &path[at + was.len()..]))
    }

    fn to_json(&self) -> Value {
        json!(self.all)
    }

    /// `None`: none, or something that is no list of them.
    fn from_json(v: &Value, windows: bool) -> Option<Moves> {
        let pair = |pair: &Value| {
            let text = |at: usize| pair[at].as_str().filter(|text| !text.is_empty());
            Some((text(0)?.to_owned(), text(1)?.to_owned()))
        };
        let all: Option<Vec<_>> = v.as_array()?.iter().map(pair).collect();
        all.filter(|all| !all.is_empty()).map(|all| Moves { all, windows })
    }
}

/// Everything in this device's part of the config that names one of the folders names it as it is
/// called now: what [`follow_folders`] finds, and what the list of projects keeps. `true` when there
/// was any. Done again, it changes nothing.
pub fn follow(config: &mut Map<String, Value>, moves: &Moves) -> bool {
    let any = follow_folders(config, &|folder| moves.now(folder));
    let mut kept = Kept::load(config);
    let was = kept.clone();
    kept.move_folders(|folder| moves.now(folder), moves.windows);
    let Some(ui) = config.get_mut("ui").and_then(Value::as_object_mut) else { return any };
    let Some(projects) = ui.get_mut("projects").and_then(Value::as_object_mut) else { return any };
    let chosen = projects.get("chosen").and_then(Place::from_json);
    let chosen = chosen.map(|place| moves.place(&place).to_json());
    let chooses = chosen.is_some() && chosen.as_ref() != projects.get("chosen");
    if let Some(chosen) = chosen {
        projects.insert("chosen".to_owned(), chosen);
    }
    let keeps = kept != was;
    if keeps && let (Value::Object(now), more) = Kept::apart(kept.to_json()) {
        projects.extend(now);
        ui.insert(Kept::MORE.to_owned(), more);
    }
    any | keeps | chooses
}

/// What stands in the data folder from before the first folder is renamed until everything that names
/// it has followed: all a start needs to go on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Journal {
    pub moves: Moves,
    /// Every folder has its new name: what is under an old one again is another's.
    pub renamed: bool,
    /// The user found the folder where it is now, whoever put it there: nothing in it is trusted for that,
    /// and the one its worktrees lie in may not have come along.
    pub picked: bool,
    /// The repository's remotes that get another address with it: the remote, and the names its
    /// repository had and has, never the address, which may hold a sign-in.
    pub addresses: Vec<(String, String, String)>,
    /// The project that gets another name with it, by its id, and that name.
    pub called: Option<(String, String)>,
    /// When it began, in milliseconds.
    pub at_ms: u64,
}

/// What there is of one of the folders at a start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    Old,
    New,
    Both,
    /// Neither: its drive may be away.
    None,
}

/// What a start does about a [`Journal`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Nothing was renamed: the journal goes.
    Drop,
    /// The folders that still have their name of before these get the new one, and all that names one
    /// follows. The journal goes after that.
    Finish(Moves),
    /// None is there. The journal stays for the next start.
    Wait,
    /// Nobody can tell which of two folders is meant: nothing is touched, the user is told, and the
    /// journal goes.
    Leave,
}

impl Journal {
    /// What to do, going by what there is of each folder in [`Journal::moves`], the repository's own
    /// first.
    pub fn plan(&self, seen: &[Seen]) -> Plan {
        // The folder of the worktrees alone says nothing: it may be gone with the last of them.
        let Some((own, others)) = seen.split_first() else { return Plan::Drop };
        match own {
            Seen::None => Plan::Wait,
            Seen::New => Plan::Finish(self.moves.clone()),
            // A program made the old folder again.
            Seen::Both if self.renamed => Plan::Finish(self.moves.clone()),
            Seen::Both => Plan::Leave,
            // Somebody put it back by hand: what followed it goes back too.
            Seen::Old if self.renamed || others.contains(&Seen::New) => {
                Plan::Finish(self.moves.back())
            }
            Seen::Old => Plan::Drop,
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "version": 1,
            "moves": self.moves.to_json(),
            "renamed": self.renamed,
            "picked": self.picked,
            "addresses": self.addresses,
            "called": self.called,
            "at": self.at_ms,
        })
    }

    /// `None`: it is no journal, or one of a later version.
    pub fn from_json(v: &Value, windows: bool) -> Option<Journal> {
        if v["version"] != 1 {
            return None;
        }
        let text = |it: &Value, at: usize| it[at].as_str().map(str::to_owned);
        let address = |it: &Value| Some((text(it, 0)?, text(it, 1)?, text(it, 2)?));
        let called = text(&v["called"], 0).zip(text(&v["called"], 1));
        Some(Journal {
            moves: Moves::from_json(&v["moves"], windows)?,
            renamed: v["renamed"].as_bool()?,
            picked: v["picked"].as_bool().unwrap_or(false),
            addresses: v["addresses"].as_array()?.iter().filter_map(address).collect(),
            called,
            at_ms: v["at"].as_u64()?,
        })
    }
}

/// How many renames are kept.
const PAST_KEPT: usize = 50;
const PAST_KEY: &str = "movedFolders";

/// The renames of before on this device, the newest last (`ui.movedFolders`, which never syncs). What
/// was written before a rename names the old folder for good, as an agent's record of a conversation
/// does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Past(Vec<(u64, Moves)>);

impl Past {
    pub fn load(config: &Map<String, Value>, windows: bool) -> Past {
        let all = config.get("ui").and_then(|ui| ui.get(PAST_KEY)?.as_array());
        let one = |it: &Value| Some((it["at"].as_u64()?, Moves::from_json(&it["moves"], windows)?));
        Past(all.into_iter().flatten().filter_map(one).collect())
    }

    /// Notes `moves`, done at `at_ms`, in `config`.
    pub fn note(config: &mut Map<String, Value>, moves: &Moves, at_ms: u64) {
        let Past(mut all) = Past::load(config, moves.windows);
        // A start that finishes a rename may note it once more.
        all.retain(|it| *it != (at_ms, moves.clone()));
        all.push((at_ms, moves.clone()));
        all.drain(..all.len().saturating_sub(PAST_KEPT));
        let all: Vec<Value> =
            all.iter().map(|(at, moves)| json!({"at": at, "moves": moves.to_json()})).collect();
        let ui = config.entry("ui").or_insert_with(|| json!({}));
        if let Some(ui) = ui.as_object_mut() {
            ui.insert(PAST_KEY.to_owned(), all.into());
        }
    }

    /// What was noted at `at_ms` was none.
    pub fn forget(config: &mut Map<String, Value>, at_ms: u64) {
        let all = config.get_mut("ui").and_then(|ui| ui.get_mut(PAST_KEY)?.as_array_mut());
        if let Some(all) = all {
            all.retain(|it| it["at"] != at_ms);
        }
    }

    /// What `folder`, as something of the time `at_ms` calls it, is called now.
    pub fn now(&self, folder: &str, at_ms: u64) -> String {
        let since = self.0.iter().filter(|(at, _)| *at > at_ms);
        since.fold(folder.to_owned(), |folder, (_, moves)| moves.now(&folder))
    }

    /// Where what is named in `folder` is now, whenever it was named: `folder` by every name it had, then
    /// all the others. A name of its own that another folder has by now means `folder` there.
    pub fn seen_from(&self, folder: &str) -> Moves {
        let Some(windows) = self.0.first().map(|(_, moves)| moves.windows) else {
            return Moves::default();
        };
        let mut names = vec![folder.to_owned()];
        let mut others = Vec::new();
        for (at, moves) in self.0.iter().rev() {
            names.extend(moves.back().to(&names[names.len() - 1]));
            others.extend(moves.folders().map(|(old, new)| (old, self.now(&new, *at))));
        }
        let own = names.into_iter().map(|name| (name, folder.to_owned()));
        Moves { all: own.chain(others).collect(), windows }
    }

    /// What `name` is now, which `made` makes of a folder's path.
    pub fn name_now(&self, name: &str, made: impl Fn(&str) -> String) -> String {
        let folders = self.0.iter().flat_map(|(_, moves)| moves.folders());
        folders.fold(
            name.to_owned(),
            |name, (old, new)| {
                if made(&old) == name { made(&new) } else { name }
            },
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shop(windows: bool) -> Moves {
        let folder = if windows { r"C:\code\shop" } else { "/code/shop" };
        Moves::rename(folder, "store", true, windows)
    }

    #[test]
    fn a_path_follows_its_folder_and_no_neighbour_s() {
        let win = shop(true);
        for (path, now) in [
            (r"C:\code\shop", r"C:\code\store"),
            (r"c:\Code\Shop\src\Shop", r"c:\Code\store\src\Shop"),
            ("C:/code/shop/", "C:/code/store/"),
            ("C:/code//SHOP/a b", "C:/code//store/a b"),
            (r"C:\code\shop.worktrees\login\x", r"C:\code\store.worktrees\login\x"),
        ] {
            assert_eq!(win.to(path).as_deref(), Some(now), "{path}");
        }
        for path in [
            r"C:\code\shop-old",
            r"C:\code\shop.worktrees-old\x",
            r"C:\code",
            r"D:\code\shop",
            r"\\code\shop",
            r"C:\code\my\shop",
            r"C:\code\\",
            "ssh:p:/code/shop",
            "",
        ] {
            assert_eq!(win.to(path), None, "{path}");
            assert_eq!(win.now(path), path);
        }
        // Elsewhere a case is another folder, and a `\` part of a name.
        let linux = shop(false);
        assert_eq!(linux.to("/code/shop/x").as_deref(), Some("/code/store/x"));
        assert_eq!(linux.to("/code/shop.worktrees").as_deref(), Some("/code/store.worktrees"));
        for path in ["/code/Shop", "/code/shop\\x", "code/shop", "//code/shop/x"] {
            assert_eq!(linux.to(path), None, "{path}");
        }
    }

    /// What was named before a rename is found by the folder it was named in, also where its old name is
    /// another's by now; a name that is there again leads to nothing else.
    #[test]
    fn what_was_named_before_a_rename_is_found_after_it() {
        let mut config = Map::new();
        assert_eq!(Past::load(&config, true).seen_from(r"C:\code\shop"), Moves::default());
        let renames = [("shop", "store"), ("store", "mart"), ("mart", "store"), ("till", "shop")];
        for (at, (old, new)) in renames.into_iter().enumerate() {
            let moves = Moves::rename(&format!(r"C:\code\{old}"), new, true, true);
            Past::note(&mut config, &moves, at as u64);
        }
        let past = Past::load(&config, true);
        for (folder, path, now) in [
            (r"C:\code\store", r"C:\code\shop\src\a", Some(r"C:\code\store\src\a")),
            (r"C:\code\store", "c:/Code/Mart/a", Some(r"C:\code\store/a")),
            (r"C:\code\store", "~/shop/a", Some(r"C:\code\store/a")),
            (r"C:\code\store", r"C:\code\store\a", Some(r"C:\code\store\a")),
            // The other project has that name now, and had this one.
            (r"C:\code\shop", r"C:\code\shop\a", Some(r"C:\code\shop\a")),
            (r"C:\code\shop", r"C:\code\till\a", Some(r"C:\code\shop\a")),
            (r"C:\code\store", r"C:\code\till\a", Some(r"C:\code\shop\a")),
            (
                r"C:\code\store.worktrees\fix",
                r"C:\code\shop.worktrees\fix\a",
                Some(r"C:\code\store.worktrees\fix\a"),
            ),
            (r"C:\code\store", r"src\a", None),
            (r"C:\code\store", "~shop/a", None),
            (r"C:\code\store", r"C:\code\else\a", None),
        ] {
            let found = past.seen_from(folder).printed(path, r"C:\code\");
            assert_eq!(found.as_deref(), now, "{path} in {folder}");
        }
        // One that went into its own old place is not looked for deeper.
        let mut config = Map::new();
        let deeper = Moves::elsewhere("/code/shop", "/code/shop/app", false, false);
        Past::note(&mut config, &deeper, 1);
        let seen = Past::load(&config, false).seen_from("/code/shop/app");
        assert_eq!(seen.now("/code/shop/app/a"), "/code/shop/app/a");
        assert_eq!(seen.now("/code/shop/a"), "/code/shop/app/a");
    }

    /// A page of a file goes along, and one of the net does not, whatever its path is called.
    #[test]
    fn a_page_of_a_file_follows_its_folder() {
        let page = |name: &str| {
            let root = if cfg!(windows) { "file:///C:/code/" } else { "file:///code/" };
            let leaf = |url: String| json!({"type": "leaf", "browser": {"url": url}});
            let local = leaf(format!("{root}{name}/mock%20ups/a.html"));
            json!([local, leaf("http://localhost:5173/code/shop/a.html".into())])
        };
        let mut tree = page("shop");
        shop(cfg!(windows)).follow_tree(&mut tree);
        assert_eq!(tree, page("store"));
    }

    #[test]
    fn a_folder_that_went_elsewhere_takes_its_paths_along() {
        let gone = Moves::elsewhere(r"C:\code\shop", r"D:\work\store\", true, true);
        for (path, now) in [
            (r"c:\Code\Shop\src\Shop", r"D:\work\store\src\Shop"),
            ("C:/code/shop/", "D:\\work\\store/"),
            (r"C:\code\shop.worktrees\login", r"D:\work\store.worktrees\login"),
        ] {
            assert_eq!(gone.to(path).as_deref(), Some(now), "{path}");
        }
        assert_eq!(gone.to(r"C:\code\shop-old"), None);
        assert_eq!(gone.back().to(r"D:\Work\store\a").as_deref(), Some(r"C:\code\shop\a"));
        assert_eq!(gone.back().back(), gone);
        assert_eq!(Moves::from_json(&gone.to_json(), true), Some(gone));
        let share = Moves::elsewhere(r"C:\code\shop", r"\\nas\code\shop", false, true);
        assert_eq!(share.to(r"C:\code\shop\a").as_deref(), Some(r"\\nas\code\shop\a"));
        assert_eq!(share.back().to(r"\\nas\code\shop\a").as_deref(), Some(r"C:\code\shop\a"));

        // It never left: only its name is another, and so every path keeps its spelling.
        let here = Moves::elsewhere("C:/code/shop", r"c:\Code\store", true, true);
        assert_eq!(here, Moves::rename("C:/code/shop", "store", true, true));
        let linux = Moves::elsewhere("/code/shop", "/work/shop", true, false);
        assert_eq!(linux.now("/code/shop.worktrees/a"), "/work/shop.worktrees/a");
        assert_eq!(linux.back().now("/work/shop"), "/code/shop");
        for (now, windows) in [("/", false), (r"D:\", true), ("shop", true), ("", true)] {
            assert_eq!(Moves::elsewhere("/code/shop", now, false, windows), Moves::default());
        }
    }

    #[test]
    fn a_rename_goes_back_the_way_it_came() {
        for windows in [true, false] {
            let there = shop(windows);
            assert_eq!(there.back().back(), there);
            for (old, new) in there.folders() {
                assert_eq!(there.to(&old).as_deref(), Some(&*new));
                assert_eq!(there.back().to(&new), Some(old));
            }
            let (own, others) = there.apart();
            assert_eq!(
                own.folders().chain(others.folders()).collect::<Vec<_>>(),
                there.folders().collect::<Vec<_>>()
            );
            assert_eq!(own.folders().count(), 1);
        }
        // Only its case, with letters whose other case has another length.
        let case = Moves::rename("C:/Code/\u{130}stanbul", "\u{130}STANBUL", false, true);
        assert_eq!(case.now("c:\\code\\\u{130}Stanbul\\a"), "c:\\code\\\u{130}STANBUL\\a");
    }

    /// Every step of a rename and of its way back, cut off anywhere: the next start finishes it or finds
    /// nothing done. `others` is the folder of the worktrees, which not every repository has.
    #[test]
    fn a_rename_that_was_cut_off_is_finished_or_never_was() {
        use Seen::{New, None, Old};
        let journal = |renamed| Journal {
            moves: shop(true),
            renamed,
            picked: false,
            addresses: Vec::new(),
            called: Option::None,
            at_ms: 1,
        };
        let on = || Plan::Finish(shop(true));
        for others in [&[Old][..], &[None]] {
            // Before the first folder, after it, after the second, and from then on.
            let seen = |own, others: &[Seen]| [&[own][..], others].concat();
            assert_eq!(journal(false).plan(&seen(Old, others)), Plan::Drop);
            assert_eq!(journal(false).plan(&seen(New, others)), on());
            let done: Vec<Seen> =
                others.iter().map(|o| if *o == Old { New } else { None }).collect();
            assert_eq!(journal(false).plan(&seen(New, &done)), on());
            assert_eq!(journal(true).plan(&seen(New, &done)), on());
            // Its drive is away, whatever had happened.
            for renamed in [false, true] {
                assert_eq!(journal(renamed).plan(&[None, None]), Plan::Wait);
            }
        }
        // A folder that could not follow, and the first one back under its old name already.
        assert_eq!(journal(false).plan(&[Old, New]), Plan::Finish(shop(true).back()));
        // Put back by hand after all that names it had begun to follow.
        assert_eq!(journal(true).plan(&[Old, Old]), Plan::Finish(shop(true).back()));
        // Two folders: after the rename the old one is another's, before it nobody can tell.
        assert_eq!(journal(true).plan(&[Seen::Both, New]), on());
        assert_eq!(journal(false).plan(&[Seen::Both, Old]), Plan::Leave);
    }

    #[test]
    fn what_the_list_of_projects_keeps_goes_along() {
        let config = |name: &str| {
            let code = |rest: &str| format!("/code/{name}{rest}");
            json!({
                "recents": [code("/docs"), "/code/shop-old"],
                "ui": {"sidebarWidth": 200, "projects": {
                    "order": ["shop"],
                    "folded": [],
                    "unfolded": [code("")],
                    "foldedHere": [code(".worktrees/fix")],
                    "names": {code(".worktrees/fix"): "Header", "/code/shop-old": "Old"},
                    "hosts": {code(".worktrees/fix"): code("")},
                    "chosen": {"project": code(""), "folder": code(".worktrees/fix")},
                }, "projectsMore": {"drafts": [{"folder": code("/try")}]}},
            })
        };
        let mut now = config("shop").as_object().unwrap().clone();
        assert!(follow(&mut now, &shop(false)));
        assert_eq!(Value::Object(now.clone()), config("store"));
        assert!(!follow(&mut now, &shop(false)), "again: nothing left to follow");
        assert_eq!(Value::Object(now.clone()), config("store"));
        assert!(follow(&mut now, &shop(false).back()));
        assert_eq!(Value::Object(now), config("shop"));
        assert!(!follow(&mut Map::new(), &shop(false)));
    }

    #[test]
    fn a_journal_reads_back_as_it_was_written() {
        let address = ("origin".into(), "github.com/a/shop".into(), "github.com/a/store".into());
        let journal = Journal {
            moves: shop(true),
            renamed: true,
            picked: true,
            addresses: vec![address],
            called: Some(("w1".into(), "Store".into())),
            at_ms: 17,
        };
        let text = journal.to_json();
        assert_eq!(Journal::from_json(&text, true), Some(journal.clone()));
        let unnamed = Journal { called: None, ..journal };
        assert_eq!(Journal::from_json(&unnamed.to_json(), true), Some(unnamed));
        for (key, bad) in [
            ("version", json!(2)),
            ("moves", json!([])),
            ("moves", json!([["C:\\a", ""]])),
            ("moves", json!([["C:\\a", "b"], 3])),
            ("renamed", json!(null)),
        ] {
            let mut other = text.clone();
            other[key] = bad;
            assert_eq!(Journal::from_json(&other, true), None, "{other}");
        }
    }

    #[test]
    fn what_was_written_before_a_rename_is_read_with_the_names_of_now() {
        let (first, other) = (shop(false), Moves::rename("/code/store", "market", false, false));
        let mut config = Map::new();
        Past::note(&mut config, &first, 100);
        Past::note(&mut config, &other, 200);
        Past::note(&mut config, &other, 200);
        let past = Past::load(&config, false);
        assert_eq!(past.0.len(), 2);
        assert_eq!(past.now("/code/shop/a", 50), "/code/market/a");
        assert_eq!(past.now("/code/store", 150), "/code/market");
        // Another folder that got the name since.
        assert_eq!(past.now("/code/shop", 150), "/code/shop");
        assert_eq!(past.now("/code/other", 50), "/code/other");
        // There and back.
        Past::note(&mut config, &other.back(), 300);
        Past::note(&mut config, &first.back(), 400);
        assert_eq!(Past::load(&config, false).now("/code/shop/a", 50), "/code/shop/a");
        for at in 0..80 {
            Past::note(&mut config, &first, 1000 + at);
        }
        assert_eq!(Past::load(&config, false).0.len(), PAST_KEPT);
    }
}
