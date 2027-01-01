//! A pane's holder (#765, its design in #780):
//! `trunkr-holder` keeps one pane's program running in a pty of its own while the app is closed,
//! crashed or updated, and an app attaches to it again. This is what both sides share: the
//! [`Spec`] a holder starts with, the [`wire`] and the [`transport`]; and the app's side, which
//! starts one ([`launch`]) and attaches to it ([`client`]).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub mod client;
pub mod journal;
pub mod launch;
#[cfg(windows)]
#[path = "pipe.rs"]
pub mod transport;
#[cfg(unix)]
#[path = "socket.rs"]
pub mod transport;
pub mod wire;

/// What the app starts a holder with, as JSON on its stdin: never on its command line, which
/// every process of the user can read. No `Debug`: it carries the token.
#[derive(Clone, Serialize, Deserialize)]
pub struct Spec {
    /// Where it listens: a pipe name (`transport::is_address`) on Windows, elsewhere a socket's
    /// path in a folder of this user's alone.
    pub address: String,
    /// What an app's hello must carry ([`token_ok`]).
    pub token: String,
    /// The program, as `trunkr_term::SpawnSpec` has it.
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, Option<String>)>,
    pub cols: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
    /// The theme's id (`ThemeId::id`): what colour queries and `COLORFGBG` answer.
    pub theme: String,
    /// A chat's agent: it runs on pipes, without a terminal, and what is said is kept
    /// ([`journal`]). The text is what the next app needs to go on with it, in the app's own
    /// words; the holder only keeps it.
    #[serde(default)]
    pub chat: Option<String>,
}

/// Whether `token` is what a [`Spec`] carries: 32 random bytes as 64 lowercase hex digits.
pub fn token_ok(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `a == b`, in a time that does not tell how much of them matched.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |diff, (x, y)| diff | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::{same, token_ok};

    #[test]
    fn a_token_is_64_lowercase_hex_digits() {
        assert!(token_ok(&"0123456789abcdef".repeat(4)));
        let bad = ["A".repeat(64), "g".repeat(64), "0".repeat(63), "0".repeat(65), String::new()];
        for bad in &bad {
            assert!(!token_ok(bad), "{bad}");
        }
    }

    #[test]
    fn same_is_equality() {
        assert!(same(b"abc", b"abc"));
        assert!(!same(b"abc", b"abd"));
        assert!(!same(b"abc", b"ab"));
        assert!(same(b"", b""));
    }
}
