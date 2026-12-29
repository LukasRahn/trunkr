//! What the user had typed into a document and not saved when the system ended the app, which asks
//! nobody then (a log-off, a shutdown): kept for the next start, which offers it again. This is the
//! list and its text; the window seals it with the keystore's key before it is written, as a file
//! somebody edits may hold secrets.

use serde_json::{Map, Value, json};

use crate::file_stamp::FileStamp;
use crate::js::js_space;
use crate::ssh::SshRef;
use crate::text_eol::Eol;

/// How much text is kept, all of it together: the system gives the app little time to write it. An
/// editor opens no file of more than 2 MB.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;

const VERSION: u64 = 1;

/// Where a text was being written.
#[derive(Clone, Debug, PartialEq)]
pub enum At {
    /// A file in Files: the key of the folder shown, the name over it, and the file's path in it.
    File { folder: String, name: Option<String>, path: String },
    /// A file in the SFTP window: its server and what that is called (`None`: this device), and its
    /// path there.
    Sftp { server: Option<(SshRef, String)>, path: String },
    /// A note in Memory.
    Note { profile: String, project: String, slug: String },
    /// A port forward in Settings, as the entry it was opened from (`id` `None`: not added yet). The
    /// text is the forward as JSON.
    Forward { id: Option<String>, stored: Value },
}

/// One text, and what a save of it needs.
#[derive(Clone, Debug, PartialEq)]
pub struct Unsaved {
    pub at: At,
    /// As the editor held it: `\n` between the lines, no byte order mark.
    pub text: String,
    /// The version of the file it was typed over.
    pub seen: FileStamp,
    pub eol: Eol,
    pub bom: bool,
}

impl Unsaved {
    /// What the document is called.
    pub fn name(&self) -> String {
        let last = |path: &str| path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned();
        match &self.at {
            At::File { path, .. } | At::Sftp { path, .. } => last(path),
            At::Note { slug, .. } => slug.clone(),
            At::Forward { .. } => {
                let raw: Option<Value> = serde_json::from_str(&self.text).ok();
                let name = raw.as_ref().and_then(|raw| raw.get("name")?.as_str());
                let name = name.map(|name| name.trim_matches(js_space)).filter(|n| !n.is_empty());
                name.unwrap_or("New forward").to_owned()
            }
        }
    }

    /// Where it is, in words.
    pub fn place(&self) -> String {
        match &self.at {
            At::File { name: Some(name), path, .. } => format!("{name}: {path}"),
            At::File { path, .. } | At::Sftp { server: None, path } => path.clone(),
            At::Sftp { server: Some((_, label)), path } => format!("{label}: {path}"),
            At::Note { .. } => "A note in Memory".into(),
            At::Forward { .. } => "A port forward in Settings".into(),
        }
    }

    fn to_value(&self) -> Value {
        let mut out = match &self.at {
            At::File { folder, name, path } => {
                json!({"in": "files", "folder": folder, "name": name, "path": path})
            }
            At::Sftp { server, path } => {
                let (server, label) =
                    server.as_ref().map(|(at, label)| (at.to_json(), label)).unzip();
                json!({"in": "sftp", "server": server, "label": label, "path": path})
            }
            At::Note { profile, project, slug } => {
                json!({"in": "memory", "profile": profile, "project": project, "slug": slug})
            }
            At::Forward { id, stored } => json!({"in": "forwards", "id": id, "stored": stored}),
        };
        out["text"] = self.text.as_str().into();
        if let FileStamp::Seen { mtime_us, size } = self.seen {
            out["mtimeUs"] = mtime_us.into();
            out["size"] = size.into();
        }
        out["eol"] = self.eol.label().into();
        out["bom"] = self.bom.into();
        out
    }

    /// `None`: not one this version can put back.
    fn of_value(v: &Value) -> Option<Unsaved> {
        let v = v.as_object()?;
        let text = |key: &str| Some(v.get(key)?.as_str()?.to_owned());
        let at = match v.get("in")?.as_str()? {
            "files" => {
                At::File { folder: text("folder")?, name: text("name"), path: text("path")? }
            }
            "sftp" => {
                let server = match v.get("server").filter(|server| !server.is_null()) {
                    Some(server) => Some((SshRef::from_json(server)?, text("label")?)),
                    None => None,
                };
                At::Sftp { server, path: text("path")? }
            }
            "memory" => At::Note {
                profile: text("profile")?,
                project: text("project")?,
                slug: text("slug")?,
            },
            "forwards" => {
                At::Forward { id: text("id"), stored: v.get("stored").cloned().unwrap_or_default() }
            }
            _ => return None,
        };
        let seen = |key: &str| v.get(key);
        let seen = match (seen("mtimeUs"), seen("size")) {
            (Some(mtime), Some(size)) => {
                FileStamp::Seen { mtime_us: mtime.as_i64()?, size: size.as_u64()? }
            }
            _ => FileStamp::Absent,
        };
        let eol = match v.get("eol")?.as_str()? {
            "LF" => Eol::Lf,
            "CRLF" => Eol::Crlf,
            "CR" => Eol::Cr,
            _ => return None,
        };
        let bom = v.get("bom").and_then(Value::as_bool).unwrap_or(false);
        Some(Unsaved { at, text: text("text")?, seen, eol, bom })
    }
}

/// `new` and what is left of `before`, as it is kept: each text once, the new ones first, and of
/// those that go over [`MAX_BYTES`] none. How many that left out.
pub fn together(new: Vec<Unsaved>, before: Vec<Unsaved>) -> (Vec<Unsaved>, usize) {
    let (mut kept, mut left_out, mut bytes): (Vec<Unsaved>, usize, usize) = (Vec::new(), 0, 0);
    for text in new.into_iter().chain(before) {
        if kept.iter().any(|had| had.at == text.at && had.text == text.text) {
            continue;
        }
        if bytes + text.text.len() > MAX_BYTES {
            left_out += 1;
            continue;
        }
        bytes += text.text.len();
        kept.push(text);
    }
    (kept, left_out)
}

/// The list as text, to be sealed.
pub fn to_json<'a>(list: impl IntoIterator<Item = &'a Unsaved>) -> String {
    let texts: Vec<Value> = list.into_iter().map(Unsaved::to_value).collect();
    json!({"version": VERSION, "unsaved": texts}).to_string()
}

/// The list [`to_json`] wrote. `None`: it is none, or a newer version's.
pub fn parse(text: &str) -> Option<Vec<Unsaved>> {
    let all: Map<String, Value> = serde_json::from_str(text).ok()?;
    let ours = all.get("version")?.as_u64()? == VERSION;
    let texts = all.get("unsaved")?.as_array().filter(|_| ours)?;
    Some(texts.iter().filter_map(Unsaved::of_value).collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{At, MAX_BYTES, Unsaved, parse, to_json, together};
    use crate::file_stamp::FileStamp;
    use crate::ssh::{Destination, SshRef};
    use crate::text_eol::Eol;

    fn typed(at: At, text: &str) -> Unsaved {
        let seen = FileStamp::Seen { mtime_us: 1_700_000_000_123_456, size: 12 };
        Unsaved { at, text: text.into(), seen, eol: Eol::Crlf, bom: true }
    }

    fn file(path: &str, text: &str) -> Unsaved {
        typed(At::File { folder: "w1".into(), name: Some("shop".into()), path: path.into() }, text)
    }

    /// Every kind of document comes back as it was, with what its save needs.
    #[test]
    fn a_kept_text_comes_back_as_it_was() {
        let on = |server, path: &str| At::Sftp { server, path: path.into() };
        let profile = SshRef::Profile { id: "p1".into() };
        let typed_in =
            SshRef::Adhoc(Destination { host: "h".into(), user: Some("u".into()), port: Some(22) });
        let note =
            At::Note { profile: "default".into(), project: "C--shop".into(), slug: "todo".into() };
        let stored = json!({"id": "f1", "name": "DB", "port": 8080});
        let mut gone = typed(on(None, "C:\\a\\b.txt"), "x");
        (gone.seen, gone.eol, gone.bom) = (FileStamp::Absent, Eol::Lf, false);
        let all = vec![
            file("src/main.rs", "fn main() {}\n\u{1f600} \"quoted\"\n"),
            typed(on(Some((profile, "api".into())), "/etc/hosts"), ""),
            typed(on(Some((typed_in, "h".into())), "/srv/a"), "a"),
            gone,
            typed(note, "# todo\n"),
            typed(At::Forward { id: Some("f1".into()), stored }, r#"{"name": " Database "}"#),
        ];
        assert_eq!(parse(&to_json(&all)), Some(all.clone()));
        let names: Vec<_> = all.iter().map(Unsaved::name).collect();
        assert_eq!(names, ["main.rs", "hosts", "a", "b.txt", "todo", "Database"]);
        assert_eq!(all[0].place(), "shop: src/main.rs");
        assert_eq!(all[1].place(), "api: /etc/hosts");
    }

    #[test]
    fn what_is_no_such_list_is_none() {
        for text in ["", "secret", "[]", "{}", r#"{"version": 2, "unsaved": []}"#] {
            assert_eq!(parse(text), None, "{text}");
        }
        // One entry this version does not know takes no other with it.
        let mut all: serde_json::Value =
            serde_json::from_str(&to_json(&[file("a", "1"), file("b", "2")])).unwrap();
        all["unsaved"][0]["in"] = "elsewhere".into();
        assert_eq!(parse(&all.to_string()), Some(vec![file("b", "2")]));
    }

    /// The newest texts come first, each once, and all of them within the bound.
    #[test]
    fn what_was_left_from_before_stays_behind_the_new() {
        let (kept, left_out) =
            together(vec![file("a", "new")], vec![file("a", "new"), file("a", "old")]);
        assert_eq!((kept, left_out), (vec![file("a", "new"), file("a", "old")], 0));
        let big = "x".repeat(MAX_BYTES - 2);
        let (kept, left_out) =
            together(vec![file("a", &big)], vec![file("b", "too much"), file("c", "ok")]);
        let names: Vec<_> = kept.iter().map(Unsaved::name).collect();
        assert_eq!((names, left_out), (vec!["a".to_owned(), "c".to_owned()], 1));
    }
}
