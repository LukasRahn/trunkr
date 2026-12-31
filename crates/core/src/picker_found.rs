//! What Ctrl+K finds beside its own list ([`crate::picker`]) once something is typed: files of the
//! folder in front, and earlier conversations. The best few of each stand in the list; what leads to
//! the others, and to what stands in them, is a row like any other.

use crate::file_find::{Hit, Query};
use crate::picker::{Entry, Row, Scope, Target, parse_query};
use crate::sftp::visible_name;
use crate::text_find::Needle;

/// How many of each stand in the list of everything, and of files where only they are looked for.
pub const FILES: usize = 6;
pub const TALKS: usize = 4;
pub const FILES_ALONE: usize = 100;
/// From how many letters on a conversation is looked for by its title.
const TALK_LETTERS: usize = 3;
/// What of a longer text a row says.
const SAID: usize = 32;

/// How many files the list has room for; none before enough is typed.
pub fn files_for(raw_query: &str) -> usize {
    match parse_query(raw_query) {
        (Scope::File, _) => FILES_ALONE,
        (Scope::All, text) if text.chars().count() >= Needle::LEAST => FILES,
        _ => 0,
    }
}

/// Whether conversations are looked for.
pub fn wants_talks(raw_query: &str) -> bool {
    let (scope, text) = parse_query(raw_query);
    scope == Scope::All && text.chars().count() >= TALK_LETTERS
}

/// The file `hit` of the folder with the Files key `folder`, found by `query`.
pub fn file(folder: &str, hit: &Hit, query: Option<&Query>) -> Entry {
    let (below, name) = hit.path.rsplit_once('/').unwrap_or(("", &hit.path));
    let (line, col) = query.map_or((None, None), |query| (query.line, query.col));
    let (folder, path, fit) = (folder.to_owned(), hit.path.clone(), hit.fit);
    Entry {
        key: file_key(&folder, &path),
        label: visible_name(name),
        detail: visible_name(below),
        target: Target::File { folder, path, line, col, fit },
    }
}

pub fn file_key(folder: &str, path: &str) -> String {
    format!("file:{folder}:{path}")
}

/// What the list does not have: how many more files there are, and whether what is typed can be looked
/// for in the files and in what was said.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rest {
    pub files: usize,
    pub in_files: bool,
    pub in_talks: bool,
}

/// Adds the rows that lead to the rest.
pub fn add_rest(rows: &mut Vec<Row>, raw_query: &str, rest: Rest) {
    let (scope, text) = parse_query(raw_query);
    if text.is_empty() || !matches!(scope, Scope::All | Scope::File) {
        return;
    }
    let is_file =
        |row: &Row| row.entry().is_some_and(|entry| matches!(entry.target, Target::File { .. }));
    if rest.files > 0
        && let Some(at) = rows.iter().rposition(is_file)
    {
        let label = match rest.files {
            1 => "1 more file".to_owned(),
            files => format!("{files} more files"),
        };
        rows.insert(at + 1, Row::Entry(own("all-files", label, Target::AllFiles)));
    }
    let said = match text.char_indices().nth(SAID) {
        Some((end, _)) => format!("{}\u{2026}", &text[..end]),
        None => text.to_owned(),
    };
    let said = visible_name(&said);
    if rest.in_files && Needle::new(text, false).is_some() {
        let label = format!("Search \u{201c}{said}\u{201d} in files");
        rows.push(Row::Last(own("in-files", label, Target::InFiles)));
    }
    if rest.in_talks && wants_talks(raw_query) {
        let label = format!("Search \u{201c}{said}\u{201d} in conversations");
        rows.push(Row::Last(own("in-talks", label, Target::InTalks)));
    }
}

fn own(key: &str, label: String, target: Target) -> Entry {
    Entry { key: key.to_owned(), label, detail: String::new(), target }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_tabs::DocKind;
    use crate::file_find::Names;
    use crate::picker::{ACTIONS, rows, start_selection};

    const HERE: &str = "pane-folder:/code/shop";

    fn entry(key: &str, label: &str, target: Target) -> Entry {
        Entry { key: key.into(), label: label.into(), detail: String::new(), target }
    }

    fn list(query: &str, files: &[&str], rest: Rest) -> (Vec<String>, Option<usize>) {
        let mut all: Vec<Entry> = Vec::new();
        let folder = |path: &str| Target::Folder { path: path.into(), fav: false };
        all.push(entry("folder", "scratch", folder("/home/u/scratch")));
        let git = ACTIONS.iter().find(|action| action.id == "git").unwrap();
        all.push(entry("git", git.name, Target::Action { id: git.id, keywords: git.keywords }));
        let place = "Shop \u{b7} fix/holds".to_owned();
        all.push(entry("doc", "hold.md", Target::Document { kind: DocKind::Note, place }));
        all.push(entry("page", "Holds \u{2013} Shop", Target::WebPage { id: 9 }));
        let beside = "why does the hold end".to_owned();
        let talk = Target::Talk { agent: "claude".into(), beside };
        all.push(entry("talk", "Seats time out", talk));
        let names = Names::new(files, false);
        let typed = Query::read(parse_query(query).1, "/code/shop");
        let hits = match &typed {
            Some(typed) => names.find(typed, 9, &[]),
            None => names.nearest(9),
        };
        all.extend(hits.best.iter().map(|hit| file(HERE, hit, typed.as_ref())));
        let mut rows = rows(&all, query, &[file_key(HERE, "src/recent.ts")]);
        add_rest(&mut rows, query, rest);
        let line = |row: &Row| match row {
            Row::Heading(title) => format!("# {title}"),
            Row::Entry(entry) => entry.label.clone(),
            Row::Last(entry) => format!("+ {}", entry.label),
        };
        (rows.iter().map(line).collect(), start_selection(&rows, query))
    }

    #[test]
    fn what_is_open_stands_before_the_files_and_the_conversations_after_them() {
        let rest = Rest { files: 3, in_files: true, in_talks: true };
        let (rows, start) = list("hold", &["src/hold.ts", "src/hold.test.ts"], rest);
        let want = [
            "# Web pages",
            "Holds \u{2013} Shop",
            "# Documents",
            "hold.md",
            "# Files",
            // In the order they were found in.
            "hold.ts",
            "hold.test.ts",
            "3 more files",
            "# Conversations",
            "Seats time out",
            "+ Search \u{201c}hold\u{201d} in files",
            "+ Search \u{201c}hold\u{201d} in conversations",
        ];
        assert_eq!((rows, start), (want.map(String::from).to_vec(), Some(1)));
    }

    /// A file that is called just so goes first, and an action before one that only begins so.
    #[test]
    fn a_files_whole_name_goes_first() {
        let (rows, _) = list("hold.ts", &["src/hold.ts"], Rest::default());
        assert_eq!(rows[..2], ["# Files", "hold.ts"]);
        let (rows, _) = list("git", &[".gitignore"], Rest::default());
        assert_eq!(rows[..3], ["# Actions", "Git panel", "# Files"]);
        // By its path, as it was copied.
        for query in ["src/hold.ts", "/code/shop/src/hold.ts", "src\\hold.ts:12"] {
            let (rows, _) = list(query, &["src/hold.ts"], Rest::default());
            assert_eq!(rows, ["# Files", "hold.ts"], "{query}");
        }
    }

    #[test]
    fn a_slash_lists_files_alone_and_a_whole_path_still_its_folder() {
        let files = ["README.md", "src/recent.ts"];
        assert_eq!(
            list("/", &files, Rest::default()).0,
            ["# Recent", "recent.ts", "# Files", "README.md"]
        );
        let rest = Rest { files: 0, in_files: true, in_talks: true };
        let (rows, _) = list("/readme", &files, rest);
        assert_eq!(rows, ["# Files", "README.md", "+ Search \u{201c}readme\u{201d} in files"]);
        let (rows, _) = list("/home/u/scratch", &files, Rest::default());
        assert_eq!(rows, ["# Folders", "scratch"]);
        assert_eq!((files_for("/"), files_for("h"), files_for("ho")), (FILES_ALONE, 0, FILES));
        assert_eq!((files_for(">ho"), files_for("@ho")), (0, 0));
    }

    /// With nothing else there, Enter looks for it in the files.
    #[test]
    fn what_nothing_is_called_is_looked_for_in_the_files() {
        let rest = Rest { files: 0, in_files: true, in_talks: true };
        let (rows, start) = list("nothing has it", &[], rest);
        assert_eq!(rows[0], "+ Search \u{201c}nothing has it\u{201d} in files");
        assert_eq!((rows.len(), start), (2, Some(0)));
        let long = "a".repeat(80);
        let (rows, _) = list(&long, &[], rest);
        let cut = format!("+ Search \u{201c}{}\u{2026}\u{201d} in files", "a".repeat(SAID));
        assert_eq!(rows[0], cut);
        // Of servers and actions there is nothing to look for in files.
        assert_eq!(list(">nothing", &[], rest), (Vec::new(), None));
    }
}
