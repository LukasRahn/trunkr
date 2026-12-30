//! Changing a prompt of the library ([`crate::prompts`]) in the app, and taking one out of it with
//! a way back.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use trunkr_core::js::js_space;

use crate::notes::{
    Expect, NoteError, Stamp, clean_field, failed, io_failed, note_path_in, parse_note,
    read_note_from_dir, strip_frontmatter, write_note_in_dir,
};
use crate::prompts::fits;

/// A prompt as it was opened to be changed.
#[derive(Clone, Debug)]
pub struct Opened {
    pub title: String,
    pub body: String,
    /// What stands before its text in the file.
    head: String,
    stamp: Stamp,
}

/// The prompt `id`, to change it; `title` is what it is listed as. `None`: it is gone.
pub fn open(dir: &Path, id: &str, title: &str) -> Option<Opened> {
    let (markdown, stamp) = read_note_from_dir(dir, id)?;
    let body = strip_frontmatter(&markdown);
    let head = markdown[..markdown.len() - body.len()].to_owned();
    let title = parse_note(&markdown).title.unwrap_or_else(|| title.to_owned());
    Some(Opened { title, body: body.trim_matches(js_space).to_owned(), head, stamp })
}

/// Writes `title` and `body` over the prompt `id`, unless its file is another one than `opened` by
/// now. It keeps its file, its tags and its place among the recent ones.
pub fn change(
    dir: &Path,
    id: &str,
    opened: &Opened,
    title: &str,
    body: &str,
) -> Result<(), NoteError> {
    let body = fits(title, body)?;
    let title = clean_field(title);
    let head =
        if title == opened.title { opened.head.clone() } else { named(&opened.head, &title) };
    let gap = if head.is_empty() { "" } else { "\n" };
    let head = head.trim_end_matches(['\r', '\n']);
    let line = if head.is_empty() { "" } else { "\n" };
    let text = format!("{head}{line}{gap}{body}\n");
    write_note_in_dir(dir, id, &text, Expect::Version(opened.stamp)).map(|_| ())
}

/// `head`, the lines before a prompt's text, with `title` as its name.
fn named(head: &str, title: &str) -> String {
    let key = |line: &str| line.split_once(':').map(|(key, _)| key.trim().to_ascii_lowercase());
    let at = |name: &str| head.lines().position(|line| key(line).as_deref() == Some(name));
    let line = |key: &str| format!("{key}: \"{title}\"");
    match at("title").map(|at| (at, "title")).or_else(|| at("name").map(|at| (at, "name"))) {
        Some((at, key)) => {
            let lines = head.lines().enumerate();
            lines.map(|(i, l)| if i == at { line(key) } else { l.to_owned() } + "\n").collect()
        }
        // With no lines of its own, or none that names it.
        None => match head.split_once('\n') {
            Some((first, rest)) => format!("{first}\n{}\n{rest}", line("name")),
            None => format!("---\n{}\n---\n", line("name")),
        },
    }
}

/// A prompt that was taken out, whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Taken {
    path: PathBuf,
    bytes: Vec<u8>,
}

/// Takes the prompt `id` out of the library.
pub fn take_out(dir: &Path, id: &str) -> Result<Taken, NoteError> {
    let path = note_path_in(dir, id).ok_or_else(|| failed("It is gone already"))?;
    let bytes = fs::read(&path).map_err(io_failed)?;
    fs::remove_file(&path).map_err(io_failed)?;
    Ok(Taken { path, bytes })
}

/// Puts it back as it was, but not over one that took its place.
pub fn put_back(taken: &Taken) -> Result<(), NoteError> {
    let new = OpenOptions::new().write(true).create_new(true).open(&taken.path);
    let mut file = new.map_err(io_failed)?;
    file.write_all(&taken.bytes).map_err(io_failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prompts::{create, list};
    use tempfile::TempDir;

    /// WHEN a prompt is changed THEN its file, its tags and all else about it stay; one that
    /// changed on the disk meanwhile is not written over.
    #[test]
    fn a_changed_prompt_keeps_what_was_not_changed() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("Fix tests.md");
        fs::write(&file, "---\ntitle: Fix it\ntags: [ci]\nby: me\n---\n\ngo\n").unwrap();
        let opened = open(dir.path(), "fix-tests", "Fix it").unwrap();
        assert_eq!((opened.title.as_str(), opened.body.as_str()), ("Fix it", "go"));
        change(dir.path(), "fix-tests", &opened, "Fix \"all\"", "go\n\non").unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(text, "---\ntitle: \"Fix 'all'\"\ntags: [ci]\nby: me\n---\n\ngo\n\non\n");
        let late = change(dir.path(), "fix-tests", &opened, "Fix it", "late");
        assert_eq!(late, Err(NoteError::Conflict));

        // The one the app writes, and one of nothing but text.
        let id = create(dir.path(), "Plan", "a").unwrap();
        let opened = open(dir.path(), &id, "Plan").unwrap();
        change(dir.path(), &id, &opened, "Plan", "b").unwrap();
        fs::write(dir.path().join("plain.md"), "only text").unwrap();
        let opened = open(dir.path(), "plain", "Plain").unwrap();
        change(dir.path(), "plain", &opened, "Plain", "other").unwrap();
        assert_eq!(fs::read_to_string(dir.path().join("plain.md")).unwrap(), "other\n");
        let opened = open(dir.path(), "plain", "Plain").unwrap();
        change(dir.path(), "plain", &opened, "Named", "other").unwrap();
        let all = list(dir.path());
        let of = |id: &str| all.iter().find(|p| p.id == id).map(|p| (&*p.title, &*p.body));
        assert_eq!(of("plan"), Some(("Plan", "b")));
        assert_eq!(of("plain"), Some(("Named", "other")));
        assert!(change(dir.path(), "plain", &opened, " ", "x").is_err(), "it needs a name");
    }

    /// WHEN a prompt is deleted THEN Undo brings it back byte for byte, but never over another.
    #[test]
    fn a_deleted_prompt_comes_back() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("Fix tests.md");
        let text = "---\r\ntitle: Fix it\r\n---\r\ngo";
        fs::write(&file, text).unwrap();
        let taken = take_out(dir.path(), "fix-tests").unwrap();
        assert!(!file.exists() && take_out(dir.path(), "fix-tests").is_err());
        put_back(&taken).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
        assert!(put_back(&taken).is_err());
    }
}
