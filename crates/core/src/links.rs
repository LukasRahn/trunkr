//! Web links in terminal output, as xterm.js finds them: `@xterm/addon-web-links` 0.12's
//! `strictUrlRegex` and its `isUrl` check (`new URL(text)`, and the text must begin with the parsed
//! scheme, user and host). Only http(s).

use crate::js::js_space;

/// Where a match may not continue (`[^\s"'!*(){}|\\\^<>`]` in the regex).
fn is_inner_stop(c: char) -> bool {
    js_space(c) || "\"'!*(){}|\\^<>`".contains(c)
}

/// What a match may not end on (`[^\s"':,.!?{}|\\\^~\[\]`()<>]`).
fn is_end_stop(c: char) -> bool {
    js_space(c) || "\"':,.!?{}|\\^~[]`()<>".contains(c)
}

/// The links in `line`: each as its start (a byte offset) and its text.
pub fn find_urls(line: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut from = 0;
    while from < line.len() {
        let Some((start, end)) = match_at_or_after(line, from) else { break };
        let text = &line[start..end];
        if is_url(text) {
            out.push((start, text.to_owned()));
        }
        // The regex goes on after the match (`lastIndex`), checked or not.
        from = end;
    }
    out
}

/// Whether a program may name `url` as a link's address (OSC 8): a web page's, as [`is_url`] has
/// it, or a file's, with nothing in it that shows nothing or turns the text around it.
pub fn can_be_named(url: &str) -> bool {
    let plain = |c: char| !js_space(c) && !c.is_control() && !crate::agent_tools::invisible(c);
    let starts =
        |scheme: &str| url.get(..scheme.len()).is_some_and(|s| s.eq_ignore_ascii_case(scheme));
    url.chars().all(plain)
        && match () {
            () if starts("https://") || starts("http://") => is_url(url),
            () => starts("file://") && url.len() > "file://".len(),
        }
}

/// The first match of the regex at or after byte `from`: `(https?|HTTPS?)://`, then the longest
/// run of inner characters that is followed by an allowed last one.
fn match_at_or_after(line: &str, from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i < line.len() {
        if let Some(after_scheme) = scheme_at(&line[i..]) {
            let body = i + after_scheme;
            if let Some(end) = body_end(line, body) {
                return Some((i, end));
            }
        }
        i += line[i..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// The length of `http://`, `https://`, `HTTP://` or `HTTPS://` at the start of `s` (the regex
/// takes these four spellings only).
fn scheme_at(s: &str) -> Option<usize> {
    ["https://", "http://", "HTTPS://", "HTTP://"]
        .into_iter()
        .find(|p| s.starts_with(p))
        .map(str::len)
}

/// Where the match that starts its body at `body` ends: `[^A]*[^B]`, longest first.
fn body_end(line: &str, body: usize) -> Option<usize> {
    let rest = &line[body..];
    // The run of inner characters, and the character right after it.
    let run: Vec<(usize, char)> =
        rest.char_indices().take_while(|&(_, c)| !is_inner_stop(c)).collect();
    let after = rest[run.last().map_or(0, |&(i, c)| i + c.len_utf8())..].chars().next();
    // Longest: the whole run, then one more character that may end it.
    if let Some(c) = after
        && !is_end_stop(c)
    {
        let run_end = run.last().map_or(0, |&(i, c)| i + c.len_utf8());
        return Some(body + run_end + c.len_utf8());
    }
    // Else the run shortened until its own last character may end it.
    run.iter().rev().find(|&&(_, c)| !is_end_stop(c)).map(|&(i, c)| body + i + c.len_utf8())
}

/// The addon's `isUrl`: `new URL(text)` parses, and the text begins (ignoring case) with the
/// URL's scheme, user (and password) and host as the URL writes them.
pub fn is_url(text: &str) -> bool {
    let Some(colon) = text.find("://") else { return false };
    let scheme = text[..colon].to_ascii_lowercase();
    let rest = &text[colon + 3..];
    // The authority ends at the path, the query or the fragment (a backslash too, for http).
    let authority_end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let (userinfo, host_port) = match authority.rfind('@') {
        Some(at) => (Some(&authority[..at]), &authority[at + 1..]),
        None => (None, authority),
    };
    let Some((host, port)) = split_port(host_port) else { return false };
    let Some(mut host) = parse_host(host) else { return false };
    // `url.host` carries the port unless it is the scheme's default (or empty).
    if let Some(port) = port {
        let Some(number) = parse_port(port) else { return false };
        let default = if scheme == "https" { 443 } else { 80 };
        if let Some(n) = number.filter(|&n| n != default) {
            host = format!("{host}:{n}");
        }
    }
    let (user, password) = match userinfo {
        Some(info) => match info.split_once(':') {
            Some((u, p)) => (u, p),
            None => (info, ""),
        },
        None => ("", ""),
    };
    // What the URL writes for the user and password: characters of the userinfo encode set
    // change, so such a text never begins with what the URL writes.
    if [user, password].iter().any(|s| s.chars().any(changed_in_userinfo)) {
        return false;
    }
    let base = if !password.is_empty() && !user.is_empty() {
        format!("{scheme}://{user}:{password}@{host}")
    } else if !user.is_empty() {
        format!("{scheme}://{user}@{host}")
    } else {
        format!("{scheme}://{host}")
    };
    text.to_lowercase().starts_with(&base.to_lowercase())
}

/// `host:port`, an IPv6 address in brackets kept whole; `None` for anything but a port after
/// the bracket (a throw).
fn split_port(host_port: &str) -> Option<(&str, Option<&str>)> {
    if host_port.starts_with('[') {
        let close = host_port.find(']')?;
        let rest = &host_port[close + 1..];
        if rest.is_empty() {
            return Some((&host_port[..=close], None));
        }
        return Some((&host_port[..=close], Some(rest.strip_prefix(':')?)));
    }
    Some(match host_port.rfind(':') {
        Some(i) => (&host_port[..i], Some(&host_port[i + 1..])),
        None => (host_port, None),
    })
}

/// The port's number (`None` inside: an empty port, `http://x:/`), or `None` where `new URL`
/// throws: anything but digits, or past 65535.
fn parse_port(port: &str) -> Option<Option<u32>> {
    if port.is_empty() {
        return Some(None);
    }
    if !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let trimmed = port.trim_start_matches('0');
    if trimmed.len() > 5 {
        return None;
    }
    let n: u32 = if trimmed.is_empty() { 0 } else { trimmed.parse().ok()? };
    (n <= 65535).then_some(Some(n))
}

/// The host as the URL writes it, or `None` where `new URL` throws or where the URL rewrites it
/// (%-escapes, a non-ASCII name in punycode): the text can then never begin with it, and the
/// answer is the same. IPv4 in short or hex form comes back rewritten.
fn parse_host(host: &str) -> Option<String> {
    if let Some(inner) = host.strip_prefix('[') {
        let address: std::net::Ipv6Addr = inner.strip_suffix(']')?.parse().ok()?;
        return Some(format!("[{}]", ipv6(&address.segments())));
    }
    // IDNA leaves out what it ignores (U+200B and the like); anything else non-ASCII becomes
    // punycode, and a %-escape is decoded.
    let host: String = host.chars().filter(|&c| !idna_ignored(c)).collect();
    if host.is_empty() || !host.is_ascii() || host.contains('%') {
        return None;
    }
    if host.chars().any(|c| "\u{0}\t\n\r #/:<>?@[\\]^|".contains(c) || c.is_ascii_control()) {
        return None;
    }
    let lower = host.to_ascii_lowercase();
    if ends_in_number(&lower) {
        return ipv4(&lower);
    }
    Some(lower)
}

/// Code points UTS #46 maps to nothing (soft hyphen, zero-width space, word joiner, variation
/// selectors, …): the URL leaves them out of the host.
fn idna_ignored(c: char) -> bool {
    matches!(
        c,
        '\u{ad}' | '\u{34f}' | '\u{180b}'..='\u{180f}' | '\u{200b}' | '\u{2060}' | '\u{2064}'
            | '\u{fe00}'..='\u{fe0f}' | '\u{1bca0}'..='\u{1bca3}' | '\u{e0100}'..='\u{e01ef}'
    )
}

/// WHATWG's IPv6 serializer: lowercase hex without leading zeros, the first longest run of two
/// or more zero pieces written as `::`.
fn ipv6(pieces: &[u16; 8]) -> String {
    let (mut best, mut best_len, mut run, mut run_len) = (None, 1, 0, 0);
    for (i, &p) in pieces.iter().enumerate() {
        if p == 0 {
            if run_len == 0 {
                run = i;
            }
            run_len += 1;
            if run_len > best_len {
                (best, best_len) = (Some(run), run_len);
            }
        } else {
            run_len = 0;
        }
    }
    let mut out = String::new();
    let mut i = 0;
    while i < 8 {
        if best == Some(i) {
            out.push_str(if i == 0 { "::" } else { ":" });
            i += best_len;
            continue;
        }
        out.push_str(&format!("{:x}", pieces[i]));
        if i < 7 {
            out.push(':');
        }
        i += 1;
    }
    out
}

/// WHATWG's "ends in a number": the last label (a trailing dot aside) is decimal digits or 0x-hex.
fn ends_in_number(host: &str) -> bool {
    let trimmed = host.strip_suffix('.').unwrap_or(host);
    let last = trimmed.rsplit('.').next().unwrap_or("");
    if last.is_empty() {
        return false;
    }
    if last.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    let hex = last.strip_prefix("0x").unwrap_or("x");
    hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The IPv4 parser: up to four parts, each decimal, 0x-hex or 0-octal, the last one filling the
/// remaining bytes; written back as dotted decimal. `None` where it fails (a throw).
fn ipv4(host: &str) -> Option<String> {
    let trimmed = host.strip_suffix('.').unwrap_or(host);
    let parts: Vec<&str> = trimmed.split('.').collect();
    if parts.len() > 4 || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    let numbers: Vec<u64> = parts.iter().map(|p| ipv4_number(p)).collect::<Option<_>>()?;
    let (last, front) = numbers.split_last()?;
    if front.iter().any(|&n| n > 255) || *last >= 256u64.pow(5 - numbers.len() as u32) {
        return None;
    }
    let mut value = *last;
    for (i, &n) in front.iter().enumerate() {
        value += n << (8 * (3 - i));
    }
    let b = value.to_be_bytes();
    Some(format!("{}.{}.{}.{}", b[4], b[5], b[6], b[7]))
}

fn ipv4_number(part: &str) -> Option<u64> {
    let (digits, radix) = if let Some(hex) = part.strip_prefix("0x") {
        (hex, 16)
    } else if part.len() > 1 && part.starts_with('0') {
        (&part[1..], 8)
    } else {
        (part, 10)
    };
    if digits.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(digits, radix).ok()
}

/// A character the URL writes %-escaped in a user name or password.
fn changed_in_userinfo(c: char) -> bool {
    !c.is_ascii() || c.is_ascii_control() || " \"#<>?`{}/:;=@[\\]^|".contains(c)
}

#[cfg(test)]
mod tests {
    use super::find_urls;

    fn urls(line: &str) -> Vec<String> {
        find_urls(line).into_iter().map(|(_, t)| t).collect()
    }

    #[test]
    fn plain_links_end_before_trailing_punctuation() {
        assert_eq!(urls("see https://example.com/a?b=1."), ["https://example.com/a?b=1"]);
        assert_eq!(urls("(http://x.org/p)"), ["http://x.org/p"]);
        assert_eq!(urls("a http://a.b, and HTTPS://C.D!"), ["http://a.b", "HTTPS://C.D"]);
    }

    #[test]
    fn only_the_four_scheme_spellings_and_real_hosts() {
        assert!(urls("Http://x.org ftp://x.org").is_empty());
        assert!(urls("http://").is_empty());
        // The URL rewrites these hosts, so the text does not begin with them.
        assert!(urls("http://127.1/ http://0x7f.0.0.1/ http://m\u{fc}nchen.de").is_empty());
        assert_eq!(urls("http://127.0.0.1:8080/x"), ["http://127.0.0.1:8080/x"]);
    }

    #[test]
    fn the_last_character_may_be_one_the_run_stops_at() {
        // `*` stops the run but may end the match.
        assert_eq!(urls("http://x.org/a* b"), ["http://x.org/a*"]);
    }
}
