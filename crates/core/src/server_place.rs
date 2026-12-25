//! A folder on a server: the SSH profile that reaches it and the path there. And how a command
//! line for a server is written, so that no login shell and no file name can misread it.

use serde_json::{Map, Value};

/// The longest path a server's folder may have, in bytes.
const MAX_FOLDER: usize = 4096;

/// A folder on a server, as a project's entry names it: `profile` is an SSH profile's id. It may
/// have arrived by a sync, so it is only ever made by a check of the folder ([`folder_ok`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ServerPlace {
    pub profile: String,
    pub folder: String,
}

impl ServerPlace {
    /// `folder` on the server of `profile`. `None`: no profile, or a folder that cannot be one.
    pub fn new(profile: &str, folder: &str) -> Option<ServerPlace> {
        (!profile.is_empty() && folder_ok(folder))
            .then(|| ServerPlace { profile: profile.into(), folder: folder.into() })
    }

    /// The `server` of a project's entry.
    pub fn from_json(v: &Value) -> Option<ServerPlace> {
        let text = |key: &str| v.get(key).and_then(Value::as_str);
        ServerPlace::new(text("profile")?, text("folder")?)
    }

    pub fn to_json(&self) -> Value {
        let text = |s: &str| Value::from(s);
        Value::Object(Map::from_iter([
            ("profile".to_owned(), text(&self.profile)),
            ("folder".to_owned(), text(&self.folder)),
        ]))
    }

    /// Another folder of the same server: a worktree of this one.
    pub fn at(&self, folder: &str) -> Option<ServerPlace> {
        ServerPlace::new(&self.profile, folder)
    }
}

/// Whether `folder` can be a folder of a server: an absolute path of at most 4096 bytes with no
/// `..` in it and no control character, a line break among them. Never looked at on this disk.
pub fn folder_ok(folder: &str) -> bool {
    folder.starts_with('/')
        && folder.len() <= MAX_FOLDER
        && !folder.chars().any(char::is_control)
        && !folder.split('/').any(|part| part == "..")
}

/// `arg` as one word that is the same text in every shell and that `printf %b` turns back into its
/// bytes: every byte but a letter, a digit and `_./-` as `\0` and three octal digits. A NUL is the
/// one byte no shell can hold.
pub fn word(arg: &[u8]) -> String {
    let mut out = String::with_capacity(arg.len());
    for &b in arg {
        if b.is_ascii_alphanumeric() || b"_./-".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("\\0{b:03o}"));
        }
    }
    out
}

/// What ssh gets as its last argument to run the POSIX shell script `script` there. ssh hands that
/// argument to the user's login shell, which may be bash, zsh, fish or csh: this text means the
/// same in all of them, and `script` has no quoting rules to keep.
pub fn sh_command(script: &str) -> String {
    format!(r#"exec sh -c 'eval "$(printf %b "$1")"' sh '{}'"#, word(script.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_servers_folder_is_an_absolute_plain_path() {
        let read =
            |folder: &str| ServerPlace::from_json(&json!({"profile": "p1", "folder": folder}));
        for good in ["/", "/srv/api", "/home/me/a b/it's $HOME", "/srv/..a/b..", "/srv/caf\u{e9}"] {
            let place = read(good).unwrap_or_else(|| panic!("{good}"));
            assert_eq!(place.folder, good);
            assert_eq!(ServerPlace::from_json(&place.to_json()), Some(place));
        }
        let long = format!("/{}", "a".repeat(MAX_FOLDER));
        for bad in
            ["", "srv", "~/x", "C:\\x", "/a/../b", "/..", "/a\n", "/a\u{1b}[2J", "/a\u{85}", &long]
        {
            assert_eq!(read(bad), None, "{bad:?}");
        }
        assert_eq!(ServerPlace::from_json(&json!({"profile": "", "folder": "/a"})), None);
        assert_eq!(ServerPlace::from_json(&json!({"folder": "/a"})), None);
        assert_eq!(ServerPlace::from_json(&json!("/a")), None);
        let place = read("/srv/api").unwrap();
        let tree = place.at("/srv/api.worktrees/x").unwrap();
        assert_eq!((tree.profile.as_str(), tree.folder.as_str()), ("p1", "/srv/api.worktrees/x"));
        assert_eq!(place.at("../x"), None);
    }

    /// The text ssh gets holds only what every login shell reads the same way, and nothing of the
    /// script but in the word.
    #[test]
    fn a_script_travels_as_one_word_no_shell_can_misread() {
        assert_eq!(word(b"/srv/a-b_c.d9"), "/srv/a-b_c.d9");
        assert_eq!(
            word("a b'\"$\\\n\u{e9}".as_bytes()),
            r"a\0040b\0047\0042\0044\0134\0012\0303\0251"
        );
        assert_eq!(word(b""), "");
        let text = sh_command("echo \"$HOME\"; printf '%s' '!x' | `id`");
        let script = text
            .strip_prefix(r#"exec sh -c 'eval "$(printf %b "$1")"' sh '"#)
            .and_then(|rest| rest.strip_suffix('\''))
            .expect("the wrapper");
        assert!(
            script.bytes().all(|b| b.is_ascii_alphanumeric() || b"_./-\\".contains(&b)),
            "{script}"
        );
    }
}
