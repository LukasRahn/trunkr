//! Two escapes a program uses to talk to the terminal, parsed as Electron parses them: OSC 7, a
//! shell reporting its folder (`src/shared/osc7.ts`, the lexical half of `src/main/pty-cwd.ts`),
//! and OSC 52, a program writing to the clipboard (`src/shared/osc52.ts`). Terminal output is
//! untrusted text: this is parsing only, whether a folder is real is the caller's question.

use std::path::{Path, PathBuf};

/// A longer OSC 7 payload is never a real report.
const MAX_OSC7_LEN: usize = 4096;

/// What an OSC 7 report names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Osc7Cwd {
    /// The host, `""` when the report named none (`file:///home/x`).
    pub host: String,
    /// The decoded path, `/`-separated; a Windows drive path without the URL's leading slash
    /// (`C:/Users/x`).
    pub path: String,
}

/// The payload of `ESC ] 7 ; file://HOST/PATH` (everything after `7;`), or `None` when it is not
/// a well-formed `file://` URL: no `/` after the host, a line break in the path, a broken
/// %-escape, or a control character once decoded.
pub fn parse_osc7_cwd(raw: &str) -> Option<Osc7Cwd> {
    if raw.is_empty() || utf16_len(raw) > MAX_OSC7_LEN {
        return None;
    }
    let rest = raw.strip_prefix("file://")?;
    let slash = rest.find('/')?;
    let (host, encoded) = rest.split_at(slash);
    // JavaScript's `.` stops at these, so `(\/.*)$` does not match across them.
    if encoded.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return None;
    }
    let mut path = decode_uri_component(encoded)?;
    if path.chars().any(|c| c <= '\u{1f}') {
        return None;
    }
    let b = path.as_bytes();
    if b.len() >= 4
        && b[0] == b'/'
        && b[1].is_ascii_alphabetic()
        && b[2] == b':'
        && matches!(b[3], b'/' | b'\\')
    {
        path.remove(0);
    }
    Some(Osc7Cwd { host: host.into(), path })
}

/// Whether an OSC 7 `host` is this machine (or none at all), ignoring case — so a shell over SSH
/// reporting its own folder is never taken for a local one.
pub fn is_local_osc7_host(host: &str, hostname: &str) -> bool {
    if host.is_empty() {
        return true;
    }
    let h = host.to_lowercase();
    h == hostname.to_lowercase() || h == "localhost"
}

/// Folders where a mere look connects to a host the path names: autofs's and macOS's `/net`
/// (`-hosts`), macOS's `/Network`, AFS's cells. Matched without case: macOS's disk ignores it.
const AUTOMOUNT_ROOTS: [&str; 3] = ["net", "Network", "afs"];

/// Whether a parsed OSC 7 path may be looked at on disk at all: a plausible absolute path (`/x`,
/// `C:/x`, `C:\x`), and never a UNC or device path (`\\host\share`, `//host/x`) or one below an
/// automounter's root (`/net/host/x`, #506) — checking one would connect to a host the terminal
/// output chose. No `..` either, which could climb into one. A path in the user's home stays
/// fine wherever that is (AFS homes: `/afs/<cell>/user/...`): read from the environment, where a
/// run with a home of its own has that one too; nothing is opened there.
pub fn osc7_path_plausible(path: &str) -> bool {
    let home = std::env::var_os("HOME").filter(|_| cfg!(unix)).map(PathBuf::from);
    plausible_below(path, home.as_deref())
}

/// [`osc7_path_plausible`] with the user's home `home`.
fn plausible_below(path: &str, home: Option<&Path>) -> bool {
    let b = path.as_bytes();
    let unc = b.len() >= 2 && matches!(b[0], b'/' | b'\\') && matches!(b[1], b'/' | b'\\');
    let drive =
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\');
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".").collect();
    let automount = parts
        .first()
        .is_some_and(|first| AUTOMOUNT_ROOTS.iter().any(|root| root.eq_ignore_ascii_case(first)));
    // A home of `/` or `/afs` itself would let every path through.
    let at_home =
        home.is_some_and(|h| h.components().count() > 2 && Path::new(path).starts_with(h));
    let plain = !parts.contains(&"..");
    !unc && (path.starts_with('/') || drive) && (!automount || at_home) && plain
}

/// JavaScript's `decodeURIComponent`: every `%XX` run decoded as UTF-8, `None` where it throws
/// (a bad escape, or bytes that are not UTF-8).
pub(crate) fn decode_uri_component(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let hex = |at: usize| -> Option<u8> {
        if b.get(at) != Some(&b'%') {
            return None;
        }
        let digits = std::str::from_utf8(b.get(at + 1..at + 3)?).ok()?;
        u8::from_str_radix(digits, 16)
            .ok()
            .filter(|_| digits.bytes().all(|d| d.is_ascii_hexdigit()))
    };
    while i < b.len() {
        if b[i] != b'%' {
            let c = s[i..].chars().next()?;
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        let first = hex(i)?;
        let n = match first {
            0x00..=0x7f => 1,
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            _ => return None,
        };
        let mut bytes = vec![first];
        for k in 1..n {
            let next = hex(i + 3 * k)?;
            if next & 0xc0 != 0x80 {
                return None;
            }
            bytes.push(next);
        }
        // Overlong forms, surrogates and anything past U+10FFFF are refused, as the spec does.
        out.push_str(std::str::from_utf8(&bytes).ok()?);
        i += 3 * n;
    }
    Some(out)
}

fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// The text of an OSC 52 clipboard write (`<targets>;<base64>`, everything after `52;`), or `None`
/// when there is nothing to write: a read query (`?`, never answered — it would hand the user's
/// clipboard to a possibly remote program), an empty payload (a clear: not done from afar), or
/// base64 that does not decode. The bytes are UTF-8, decoded as a browser's `TextDecoder` does
/// (broken sequences become U+FFFD, a leading BOM goes).
pub fn decode_osc52_payload(data: &str) -> Option<String> {
    let (_, b64) = data.split_once(';')?;
    if b64.is_empty() || b64 == "?" {
        return None;
    }
    let bytes = forgiving_base64(b64)?;
    let text = String::from_utf8_lossy(&bytes);
    Some(text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned())
}

/// The browser's `atob` (WHATWG "forgiving-base64 decode"): padding optional.
pub fn forgiving_base64(data: &str) -> Option<Vec<u8>> {
    let mut s: Vec<u8> = Vec::with_capacity(data.len());
    for c in data.chars() {
        if matches!(c, '\t' | '\n' | '\u{c}' | '\r' | ' ') {
            continue;
        }
        if !c.is_ascii() {
            return None;
        }
        s.push(c as u8);
    }
    if s.len().is_multiple_of(4) {
        for _ in 0..2 {
            if s.last() == Some(&b'=') {
                s.pop();
            }
        }
    }
    if s.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut buffer, mut bits) = (0u32, 0);
    for c in s {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// How long a burst of OSC 52 writes shows one confirmation (a toast that refreshes, not stacks).
pub const OSC52_TOAST_WINDOW_MS: f64 = 120.0;

/// Whether an OSC 52 write shows its confirmation now. Leading edge: the first write of a burst
/// always does, a burst that goes on once per window — a trailing debounce could be starved to
/// silence by the very burst that is worth seeing. `now` from a monotonic clock.
pub fn should_confirm_osc52(now: f64, last_shown: Option<f64>) -> bool {
    last_shown.is_none_or(|last| now - last >= OSC52_TOAST_WINDOW_MS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cwd(host: &str, path: &str) -> Option<Osc7Cwd> {
        Some(Osc7Cwd { host: host.into(), path: path.into() })
    }

    #[test]
    fn osc7_reads_host_and_decoded_path() {
        assert_eq!(parse_osc7_cwd("file://box/home/u/my%20dir"), cwd("box", "/home/u/my dir"));
        assert_eq!(parse_osc7_cwd("file:///C:/Users/x"), cwd("", "C:/Users/x"));
        assert_eq!(parse_osc7_cwd("file://h/%C3%A4%2F"), cwd("h", "/\u{e4}/"));
        for bad in [
            "",
            "http://h/x",
            "file://host",
            "file://h/a%2",
            "file://h/%ZZ",
            "file://h/%C3",
            "file://h/%ED%A0%80",
            "file://h/a\nb",
            "file://h/%0A",
        ] {
            assert_eq!(parse_osc7_cwd(bad), None, "{bad:?}");
        }
        assert_eq!(parse_osc7_cwd(&format!("file://h/{}", "a".repeat(4096))), None);
    }

    #[test]
    fn osc7_host_and_path_gates() {
        assert!(is_local_osc7_host("", "PC"));
        assert!(is_local_osc7_host("pc", "PC"));
        assert!(is_local_osc7_host("LOCALHOST", "PC"));
        assert!(!is_local_osc7_host("server", "PC"));
        assert!(osc7_path_plausible("/home/u"));
        assert!(osc7_path_plausible("C:/x"));
        assert!(osc7_path_plausible("d:\\x"));
        for bad in ["//host/share", "\\\\?\\C:\\x", "relative", "C:", "C:x", ""] {
            assert!(!osc7_path_plausible(bad), "{bad:?}");
        }
    }

    /// #506: a look below an automounter's root connects to the host the path names.
    #[test]
    fn osc7_never_names_a_folder_an_automounter_would_fetch() {
        let home = Path::new("/home/u");
        for bad in ["/net/evil.example/x", "/net", "/NET/h", "/./net/h", "/Network/Servers/h"] {
            assert!(!plausible_below(bad, Some(home)), "{bad:?}");
        }
        for bad in ["/afs/evil.example", "/home/u/../../net/h", "C:/a/../b"] {
            assert!(!plausible_below(bad, Some(home)), "{bad:?}");
        }
        for good in ["/home/u/net/x", "/netdata", "/srv/afs", "C:/net/x", "/home/u/..x"] {
            assert!(plausible_below(good, Some(home)), "{good:?}");
        }
        // A home on AFS keeps its own folders, and only those; a home of `/afs` is no home there.
        let afs = Path::new("/afs/example.org/user/a/alice");
        assert!(plausible_below("/afs/example.org/user/a/alice/proj", Some(afs)));
        assert!(plausible_below("/afs/example.org/user/a/alice", Some(afs)));
        assert!(!plausible_below("/afs/evil.example/x", Some(afs)));
        assert!(!plausible_below("/afs/example.org/user/a/alice2", Some(afs)));
        assert!(!plausible_below("/afs/evil.example/x", Some(Path::new("/afs"))));
        assert!(!plausible_below("/net/h/x", Some(Path::new("/"))));
        assert!(!plausible_below("/afs/x", None));
    }

    #[test]
    fn osc52_writes_text_and_refuses_reads_and_clears() {
        assert_eq!(decode_osc52_payload("c;aGVsbG8="), Some("hello".into()));
        assert_eq!(decode_osc52_payload("c;w6Rib28"), Some("\u{e4}boo".into()));
        assert_eq!(decode_osc52_payload(";aGk ="), Some("hi".into()));
        for none in ["c;?", "c;", "aGVsbG8=", "c;a", "c;aG=k", "c;\u{e4}"] {
            assert_eq!(decode_osc52_payload(none), None, "{none:?}");
        }
        // A leading BOM goes, a broken sequence becomes U+FFFD.
        assert_eq!(decode_osc52_payload("c;77u/eA=="), Some("x".into()));
        assert_eq!(decode_osc52_payload("c;/w=="), Some("\u{fffd}".into()));
    }

    #[test]
    fn osc52_confirms_on_the_leading_edge() {
        assert!(should_confirm_osc52(5.0, None));
        assert!(!should_confirm_osc52(100.0, Some(0.0)));
        assert!(should_confirm_osc52(120.0, Some(0.0)));
    }
}
