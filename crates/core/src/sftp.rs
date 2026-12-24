//! The SFTP browser's UI-free half (Electron's `src/shared/sftp-paths.ts`,
//! `sftp-location-paths.ts`, `sftp-selection.ts` and `sftp-hosts.ts` at 1d9af70f): path
//! arithmetic, the guards a server-chosen name passes before it becomes a path segment, the table's
//! sorting and labels, its selection, and the host list. Nothing here asks a disk or a server.
//!
//! Remote paths are POSIX and handled lexically. A local path is joined, and checked to stay inside
//! its folder, by the caller; what this owns for the local side is whether a remote-chosen string
//! may become one local segment at all.

use crate::js::{js_space, js_to_fixed};
use crate::ssh::{SshRef, profile_destination, resolve_group};
use icu_normalizer::DecomposingNormalizerBorrowed;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashSet};
use std::iter::Peekable;

/// What an entry is, lstat-style: a symlink is a `Link`, and [`Entry::link_to`] says where to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
    Link,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkTo {
    Dir,
    File,
    Broken,
}

/// One row of a listing.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Exactly what the server sent, so untrusted: shown through [`visible_name`], and checked with
    /// [`safe_local_name`] before it becomes a local path segment.
    pub name: String,
    pub kind: Kind,
    /// `None` for a link nobody resolved.
    pub link_to: Option<LinkTo>,
    pub size: u64,
    /// Milliseconds since the epoch; `None` when the backend reports none.
    pub mtime_ms: Option<f64>,
    /// Permission bits (`& 0o7777`); `None` when unknown (a Windows local entry).
    pub mode: Option<u32>,
}

// ---- POSIX paths --------------------------------------------------------------------------------

/// `dir` + `/` + `name` without doubling the separator; an empty `dir` is the root. `name` is not
/// checked here: one from a server goes through [`safe_remote_name`] first.
pub fn posix_join(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

/// The containing folder. The root is its own parent, as `cd /..` is in a shell.
pub fn posix_parent(p: &str) -> String {
    let n = posix_normalize(p);
    match n.rfind('/') {
        Some(i) if i > 0 => n[..i].to_string(),
        _ => "/".into(),
    }
}

/// An absolute path with `.` and `..` resolved, runs of `/` collapsed and no trailing `/`. `..`
/// never climbs above the root, and a relative path is read from the root: a pure function has no
/// working directory, and the root is the one answer that cannot mean something else next time.
/// Lexical on purpose (`/a/link/..` is `/a` even for a symlink): that is what the path bar shows,
/// and nothing security-relevant rests on it.
pub fn posix_normalize(p: &str) -> String {
    let mut out = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            _ => out.push(seg),
        }
    }
    format!("/{}", out.join("/"))
}

// ---- name guards --------------------------------------------------------------------------------
//
// A name that fails a guard is skipped by the caller and counted, never repaired: a repaired name
// (colon stripped, dot trimmed) can alias a different file already in the target folder, so a
// download would overwrite something the user never chose. Skipping loses one file, loudly.

/// What Win32 refuses in a name, besides the control characters and `/`.
const WIN_FORBIDDEN: [char; 8] = ['\\', ':', '*', '?', '"', '<', '>', '|'];
/// NTFS's limit for one path component, in UTF-16 units.
const WIN_MAX_NAME: usize = 255;

/// May `name`, usually chosen by a remote server, become exactly one path segment on this device?
/// - Everywhere: not empty, `.` or `..`, no `/`, no C0 control character and no DEL.
/// - On Windows also: none of `\ : * ? " < > |`, no trailing `.` or space (Win32 strips them, so
///   `a.` would be `a`), no device name, no 8.3 short name, at most 255 UTF-16 units. macOS and
///   Linux take `\` and `:` as ordinary characters.
///
/// One of two guards on a download: the caller still checks the joined path stays in its folder.
pub fn safe_local_name(name: &str, windows: bool) -> bool {
    if matches!(name, "" | "." | "..") || name.contains('/') {
        return false;
    }
    if name.chars().any(|c| c.is_ascii_control()) {
        return false;
    }
    if !windows {
        return true;
    }
    if name.encode_utf16().count() > WIN_MAX_NAME || name.contains(WIN_FORBIDDEN) {
        return false;
    }
    if name.ends_with(['.', ' ']) {
        return false;
    }
    let base = name.split_once('.').map_or(name, |(base, _)| base);
    !is_device_name(base.trim_end_matches(' ')) && !is_short_name(name)
}

/// The shape of an NTFS 8.3 short name (`PROGRA~1`, `REPORT~1.PDF`, `RE5F2B~1.TXT`): at most 8
/// characters ending in `~` and digits, then at most one dot and 3 more. Windows opens a file or a
/// folder by its short name too, so a server's `REPORT~1.PDF` can be the user's
/// `report-final-2024.pdf`: a Replace would overwrite that one, a folder would be merged into an
/// unrelated one. A real long name of this shape is refused with them: rare, and skipped loudly.
fn is_short_name(name: &str) -> bool {
    let (base, ext) = name.split_once('.').unwrap_or((name, ""));
    let Some((_, digits)) = base.rsplit_once('~') else { return false };
    base.chars().count() <= 8
        && ext.chars().count() <= 3
        && !ext.contains('.')
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
}

/// A Win32 device name. Windows opens the device whatever the folder and extension (`C:\dl\nul.txt`
/// is NUL), so [`safe_local_name`] matches the part before the first dot, trailing spaces removed
/// (`CON .txt` is CON). The superscripts ¹²³ count as digits in Windows' own check. What this
/// refuses that is real (`aux.c`, `con.h` in a Linux tree) cannot exist on Windows either.
fn is_device_name(base: &str) -> bool {
    let upper = base.to_ascii_uppercase();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&upper.as_str()) {
        return true;
    }
    let one_digit = |rest: &str| {
        let mut chars = rest.chars();
        let digit =
            chars.next().is_some_and(|c| matches!(c, '0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'));
        digit && chars.next().is_none()
    };
    ["COM", "LPT"].iter().any(|device| upper.strip_prefix(device).is_some_and(one_digit))
}

/// May `name` become one segment of a remote POSIX path (an upload, or host to host)? Only what
/// stops a segment from being one is refused: empty, `.`, `..`, a `/`, or a NUL (which ends the
/// name inside the server). A colon or a trailing dot is the server's call, reported as an error.
pub fn safe_remote_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\0'])
}

/// How many "Keep both" candidates [`keep_both_name`] tries.
const KEEP_BOTH_MAX: u32 = 10_000;

/// The "Keep both" name: `report.pdf` becomes `report (1).pdf`, then `(2)`, until `taken` says no.
/// A folder's name is never split, nor a file's whose only dot is first (`.bashrc (1)`) or last
/// (`notes. (1)`); otherwise the last dot splits (`archive.tar (1).gz`), which keeps the extension
/// an OS dispatches on. A counter already there is not parsed (`a (1) (1).txt`): `a (2).txt` can be
/// an unrelated file the user has. The result is not checked again, so the caller runs
/// [`safe_local_name`] on it (255 units plus ` (1)` is too long for Windows). `None` after 10000
/// taken candidates, instead of spinning on a `taken` that always says yes.
pub fn keep_both_name(
    name: &str,
    is_dir: bool,
    mut taken: impl FnMut(&str) -> bool,
) -> Option<String> {
    let dot = name.rfind('.').filter(|&dot| !is_dir && dot > 0 && dot < name.len() - 1);
    let (stem, ext) = dot.map_or((name, ""), |dot| name.split_at(dot));
    (1..=KEEP_BOTH_MAX).map(|n| format!("{stem} ({n}){ext}")).find(|candidate| !taken(candidate))
}

// ---- permissions --------------------------------------------------------------------------------

/// `ls -l`'s mode column: the type (`d`, `l`, `-`, `?`), then owner, group and other, with setuid
/// and setgid as `s` (with x) or `S` (without) and sticky as `t`/`T`. Empty for an unknown mode: a
/// column of `----------` would claim a file is unreadable when nobody asked.
pub fn mode_string(mode: Option<u32>, kind: Kind) -> String {
    let Some(mode) = mode else { return String::new() };
    let mut out = String::from(match kind {
        Kind::Dir => 'd',
        Kind::Link => 'l',
        Kind::File => '-',
        Kind::Other => '?',
    });
    for (shift, special, mark) in [(6, 0o4000, 's'), (3, 0o2000, 's'), (0, 0o1000, 't')] {
        let bit = |b: u32| mode & (b << shift) != 0;
        out.push(if bit(4) { 'r' } else { '-' });
        out.push(if bit(2) { 'w' } else { '-' });
        out.push(match (mode & special != 0, bit(1)) {
            (true, true) => mark,
            (true, false) => mark.to_ascii_uppercase(),
            (false, true) => 'x',
            (false, false) => '-',
        });
    }
    out
}

/// The Permissions dialog's input: exactly 3 or 4 octal digits (`755`, `0644`, `1777`), no space,
/// prefix or symbolic form. Strict on purpose: a chmod from a half-read `75x` is a permission
/// change the user did not type.
pub fn parse_octal_mode(s: &str) -> Option<u32> {
    let octal = s.bytes().all(|b| (b'0'..=b'7').contains(&b));
    if !octal || !(3..=4).contains(&s.len()) {
        return None;
    }
    u32::from_str_radix(s, 8).ok()
}

// ---- entries: kind, visibility, sorting ---------------------------------------------------------

/// Whether Permissions… is offered for `e`: its mode is known, and it is no link. A link's mode is
/// lstat's 0777, and SFTP's SETSTAT and the disk's chmod both follow the link: Set would make the
/// link's target world-writable.
pub fn can_chmod(e: &Entry) -> bool {
    e.mode.is_some() && e.kind != Kind::Link
}

/// A folder for navigation: a directory, or a link to one.
pub fn is_dir_like(e: &Entry) -> bool {
    e.kind == Kind::Dir || (e.kind == Kind::Link && e.link_to == Some(LinkTo::Dir))
}

/// The Unix convention, on both sides alike (Windows' hidden attribute is not read).
pub fn is_hidden(name: &str) -> bool {
    name.starts_with('.')
}

/// The Kind column. A file shows its extension (`PDF file`); one without, or whose only dot leads
/// (`.bashrc`), is `File`. The extension is server-chosen, so it goes through [`visible_name`],
/// after uppercasing, which would otherwise turn the `\u{202E}` marker into `\U{202E}`. A link
/// nobody resolved is `Link`: calling it broken would be a guess.
pub fn kind_label(e: &Entry) -> String {
    let label = match (e.kind, e.link_to) {
        (Kind::Dir, _) => "Folder",
        (Kind::Other, _) => "Other",
        (Kind::Link, Some(LinkTo::Dir)) => "Link → folder",
        (Kind::Link, Some(LinkTo::File)) => "Link → file",
        (Kind::Link, Some(LinkTo::Broken)) => "Broken link",
        (Kind::Link, None) => "Link",
        (Kind::File, _) => match e.name.rfind('.') {
            Some(dot) if dot > 0 && dot < e.name.len() - 1 => {
                return format!("{} file", visible_name(&e.name[dot + 1..].to_uppercase()));
            }
            _ => "File",
        },
    };
    label.into()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Mtime,
    Size,
    Kind,
}

/// A sorted copy. Folders ([`is_dir_like`]) always come first: `desc` reverses the order within
/// each group, never the groups.
/// - `Name`: natural and case-insensitive (`file2` before `file10`), the exact name breaks a tie.
/// - `Mtime`: an entry without a time is last in both directions; it is not "the oldest". A NaN
///   time counts as none: JavaScript's comparison goes inconsistent there, and Rust's sort may
///   panic on an inconsistent order.
/// - `Size`: by size; folders have none worth showing and go by name.
/// - `Kind`: by [`kind_label`], then by name.
pub fn sort_entries(entries: &[Entry], key: SortKey, desc: bool) -> Vec<Entry> {
    let flip = |o: Ordering| if desc { o.reverse() } else { o };
    let time = |e: &Entry| e.mtime_ms.filter(|t| !t.is_nan());
    let mut out = entries.to_vec();
    out.sort_by(|a, b| {
        let a_dir = is_dir_like(a);
        if a_dir != is_dir_like(b) {
            return if a_dir { Ordering::Less } else { Ordering::Greater };
        }
        match key {
            SortKey::Name => flip(by_name(a, b)),
            SortKey::Mtime => match (time(a), time(b)) {
                (Some(x), Some(y)) => {
                    flip(x.partial_cmp(&y).unwrap_or(Ordering::Equal).then_with(|| by_name(a, b)))
                }
                (None, None) => flip(by_name(a, b)),
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
            },
            SortKey::Size if a_dir => flip(by_name(a, b)),
            SortKey::Size => flip(a.size.cmp(&b.size).then_with(|| by_name(a, b))),
            SortKey::Kind => {
                let labels = collate(&kind_label(a), &kind_label(b), false);
                flip(labels.then_with(|| by_name(a, b)))
            }
        }
    });
    out
}

/// `localeCompare(b, undefined, { numeric: true, sensitivity: 'base' })`, then the exact name in
/// UTF-16 order, as JavaScript's `<` compares: case-insensitive collation calls `README` and
/// `readme` equal, a POSIX folder holds both, and their order would follow the server's listing.
fn by_name(a: &Entry, b: &Entry) -> Ordering {
    let exact = || a.name.encode_utf16().cmp(b.name.encode_utf16());
    collate(&a.name, &b.name, true).then_with(exact)
}

/// ICU's root order of the ASCII punctuation and symbols, all of which sort before the digits.
const PUNCT_ORDER: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

/// `localeCompare` at base strength where file names meet it: case and accents do not count
/// (`Übersicht` is among the U, a decomposed macOS `é` is `e`, `ß` is `ss`), whitespace and
/// punctuation sort before digits and digits before letters, and with `numeric` a run of digits
/// counts by its value (`file2` before `file10`, `01` equal to `1`).
// shortcut: no collation tables, so letters NFD does not split (`ø`, `ł`, `æ`) and other scripts
// go by code point; take icu_collator if a listing ever needs ICU's order exactly.
pub fn collate(a: &str, b: &str, numeric: bool) -> Ordering {
    let (a, b) = (base_chars(a), base_chars(b));
    let (mut a, mut b) = (a.into_iter().peekable(), b.into_iter().peekable());
    loop {
        let (x, y) = match (a.peek(), b.peek()) {
            (Some(&x), Some(&y)) => (x, y),
            (x, y) => return x.is_some().cmp(&y.is_some()),
        };
        let order = if numeric && x.is_ascii_digit() && y.is_ascii_digit() {
            let (m, n) = (digit_run(&mut a), digit_run(&mut b));
            m.len().cmp(&n.len()).then(m.cmp(&n))
        } else {
            a.next();
            b.next();
            weight(x).cmp(&weight(y))
        };
        if order.is_ne() {
            return order;
        }
    }
}

/// A name as base strength sees its letters: decomposed (NFD) with the combining marks dropped, and
/// `ß` as `ss`.
fn base_chars(s: &str) -> Vec<char> {
    let mut out = Vec::with_capacity(s.len());
    for c in DecomposingNormalizerBorrowed::new_nfd().normalize_iter(s.chars()) {
        match c {
            '\u{df}' | '\u{1e9e}' => out.extend(['s', 's']),
            '\u{300}'..='\u{36f}'
            | '\u{1ab0}'..='\u{1aff}'
            | '\u{1dc0}'..='\u{1dff}'
            | '\u{20d0}'..='\u{20ff}'
            | '\u{fe20}'..='\u{fe2f}' => {}
            c => out.push(c),
        }
    }
    out
}

/// Where a character sorts at base strength: whitespace (and controls), punctuation and symbols
/// (the ASCII ones in ICU's order, the others after them: `–`, `’`, `€`, `→`), digits, then
/// letters by their lowercase form.
fn weight(c: char) -> (u8, u32) {
    if js_space(c) || c.is_control() {
        (0, c.into())
    } else if let Some(i) = PUNCT_ORDER.find(c) {
        (1, i as u32)
    } else if !c.is_alphanumeric() {
        (1, c.into())
    } else if c.is_ascii_digit() {
        (2, c.into())
    } else {
        (3, c.to_lowercase().next().unwrap_or(c).into())
    }
}

/// A run of digits without its leading zeros: compared by length, then text, it compares by value
/// however long it is.
fn digit_run(chars: &mut Peekable<impl Iterator<Item = char>>) -> String {
    let mut run = String::new();
    while let Some(d) = chars.next_if(char::is_ascii_digit) {
        if !(run.is_empty() && d == '0') {
            run.push(d);
        }
    }
    run
}

// ---- display ------------------------------------------------------------------------------------

const SIZE_UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];

/// 1024-based, as file managers show it: `0 B`, `999 B`, `1.0 KB`, `9.9 KB`, `12 KB`, `1.5 MB`. One
/// decimal below 10, a whole number from 10 up, and a value that would round to 1024 of a unit is
/// `1.0` of the next. Negative or not finite is `0 B`: this labels a stat or a rate average.
pub fn format_size(bytes: f64) -> String {
    let n = if bytes.is_finite() && bytes > 0.0 { bytes } else { 0.0 };
    if n.round() < 1024.0 {
        return format!("{} B", n.round());
    }
    for (i, unit) in SIZE_UNITS.iter().enumerate().skip(1) {
        let v = n / 1024f64.powi(i as i32);
        // Below 9.95 one decimal cannot round up to "10.0"; from there the whole number applies.
        if v < 9.95 {
            return format!("{} {unit}", js_to_fixed(v, 1));
        }
        if v.round() < 1024.0 || i == SIZE_UNITS.len() - 1 {
            return format!("{} {unit}", v.round());
        }
    }
    format!("{n} B") // unreachable: the last unit always returns
}

pub fn format_rate(bytes_per_sec: f64) -> String {
    format!("{}/s", format_size(bytes_per_sec))
}

/// The title bar's SFTP tip (Electron's `sftpLabel`): it carries the count of transfers still
/// queued or running.
pub fn menu_label(running: usize) -> String {
    match running {
        0 => "SFTP browser".into(),
        n => format!("SFTP browser \u{b7} {n} running"),
    }
}

/// A server-chosen name made safe to look at, so it cannot lie: a control character becomes its
/// Control Pictures glyph (NUL ␀, ESC ␛, DEL ␡); a bidi control, a C1 control, a line or
/// paragraph separator (a text system may break the line there) and an invisible one (zero width
/// space, word joiner, BOM) the literal text `\u{202E}`, and `invoice<RLO>fdp.exe` cannot show as
/// `invoiceexe.pdf`. Display only: every operation uses the real name. Left alone on purpose:
/// ZWNJ and ZWJ (scripts and many emoji need them) and homoglyphs, none of which can reorder or
/// hide what is drawn.
pub fn visible_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            '\u{7f}' => out.push('\u{2421}'),
            c if c.is_ascii_control() => {
                out.push(char::from_u32(0x2400 + u32::from(c)).unwrap_or(c))
            }
            '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{61c}'
            | '\u{80}'..='\u{9f}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{200b}'
            | '\u{2060}'
            | '\u{feff}' => {
                out.push_str(&format!("\\u{{{:04X}}}", u32::from(c)));
            }
            c => out.push(c),
        }
    }
    out
}

// ---- one column's paths -------------------------------------------------------------------------
//
// Pure string work on paths the backend handed out (a listing's path, an entry's name). The backend
// checks every path it gets again, so this is no security boundary; it only has to agree with the
// backend on what "the folder above" and "this name in that folder" are.

/// A remote column is always POSIX; the local one is Windows-style on Windows, where `""` is the
/// virtual "This PC" folder that lists the drives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathStyle {
    Posix,
    Windows,
}

pub fn path_style(local: bool, windows: bool) -> PathStyle {
    if local && windows { PathStyle::Windows } else { PathStyle::Posix }
}

pub fn join_path(style: PathStyle, dir: &str, name: &str) -> String {
    match style {
        PathStyle::Posix => posix_join(dir, name),
        // A drive in the drive list is its own path (`C:\`).
        PathStyle::Windows if dir.is_empty() => name.into(),
        PathStyle::Windows if dir.ends_with('\\') => format!("{dir}{name}"),
        PathStyle::Windows => format!("{dir}\\{name}"),
    }
}

pub fn parent_path(style: PathStyle, p: &str) -> String {
    if style == PathStyle::Posix {
        return posix_parent(p);
    }
    if p.is_empty() || is_drive_root(p) {
        return String::new();
    }
    let trimmed = p.trim_end_matches('\\');
    let Some(i) = trimmed.rfind('\\') else { return String::new() };
    if i == 2 && has_drive(trimmed) {
        return trimmed[..3].into(); // C:\a is in C:\
    }
    let up = &trimmed[..i];
    // A UNC share root (`\\server\share`) has nothing above it that can be listed.
    let server = up.strip_prefix(r"\\").is_some_and(|s| !s.is_empty() && !s.contains('\\'));
    if server || up == "\\" || up.is_empty() { String::new() } else { up.into() }
}

pub fn base_name(style: PathStyle, p: &str) -> &str {
    if style == PathStyle::Windows && is_drive_root(p) {
        return p;
    }
    let sep = if style == PathStyle::Posix { '/' } else { '\\' };
    let trimmed = if p.len() > 1 { p.trim_end_matches(sep) } else { p };
    trimmed.rsplit(sep).next().unwrap_or(trimmed)
}

/// What the path bar shows: the Windows drive list has no path of its own.
pub fn display_path(style: PathStyle, p: &str) -> &str {
    if style == PathStyle::Windows && p.is_empty() { "This PC" } else { p }
}

/// `C:` or `C:\` and nothing more.
fn is_drive_root(p: &str) -> bool {
    has_drive(p) && (p.len() == 2 || &p[2..] == "\\")
}

/// Starts with a drive letter and a colon.
fn has_drive(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

// ---- selection ----------------------------------------------------------------------------------

/// Explorer-style multi-select over the table's rows, by name: a refresh or a re-sort reorders the
/// rows, and an index taken before that would select a different file. `order` is the table's row
/// order now, handed in on every call.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub selected: BTreeSet<String>,
    /// Where a Shift range starts: set by a plain or toggle click, kept by a range click.
    pub anchor: Option<String>,
    /// The row the keyboard is on.
    pub focus: Option<String>,
}

fn index(order: &[String], name: &str) -> Option<usize> {
    order.iter().position(|n| n == name)
}

/// The rows from `a` to `b`, inclusive, either way round.
fn run(order: &[String], a: usize, b: usize) -> impl Iterator<Item = String> + '_ {
    order[a.min(b)..=a.max(b)].iter().cloned()
}

/// A mouse click on `name`:
/// - plain: only `name` is selected, and becomes anchor and focus;
/// - `toggle` (Ctrl/Cmd): `name` flips in or out, and becomes anchor and focus;
/// - `range` (Shift): the rows from the anchor to `name` replace the selection, or join it with
///   `toggle` held too. The anchor stays, so a second Shift-click re-ranges from the same start;
///   without a usable one `name` becomes it, recorded, or every later Shift-click would again find
///   none and never select more than one row.
///
/// A `name` not in `order` (a click that raced a refresh) changes nothing.
pub fn click_select(
    order: &[String],
    sel: &Selection,
    name: &str,
    toggle: bool,
    range: bool,
) -> Selection {
    if order.is_empty() {
        return Selection::default();
    }
    let Some(at) = index(order, name) else { return sel.clone() };
    let mut selected = if toggle { sel.selected.clone() } else { BTreeSet::new() };
    let focus = Some(name.to_string());
    if range {
        let from = sel.anchor.as_deref().and_then(|a| index(order, a)).unwrap_or(at);
        selected.extend(run(order, from, at));
        return Selection { selected, anchor: Some(order[from].clone()), focus };
    }
    if !selected.remove(name) {
        selected.insert(name.to_string());
    }
    Selection { selected, anchor: focus.clone(), focus }
}

/// Arrow keys: the focus moves `delta` rows, clamped to the list; with none yet, down lands on the
/// first row and up on the last. Without `range` the focused row becomes the selection and the
/// anchor; with it the selection is the run from the anchor to the new focus, where the row the
/// focus started on stands in for a missing anchor.
pub fn move_focus(order: &[String], sel: &Selection, delta: isize, range: bool) -> Selection {
    let Some(last) = order.len().checked_sub(1) else { return Selection::default() };
    let from = sel.focus.as_deref().and_then(|f| index(order, f));
    let to = match from {
        Some(f) => f.saturating_add_signed(delta).min(last),
        None if delta < 0 => last,
        None => 0,
    };
    let focus = Some(order[to].clone());
    if !range {
        return Selection {
            selected: BTreeSet::from([order[to].clone()]),
            anchor: focus.clone(),
            focus,
        };
    }
    let anchor = sel.anchor.as_deref().and_then(|a| index(order, a)).or(from).unwrap_or(to);
    Selection {
        selected: run(order, anchor, to).collect(),
        anchor: Some(order[anchor].clone()),
        focus,
    }
}

/// Ctrl/Cmd+A, anchored on the first row with the focus on the last, so it reads as the range it
/// is: Shift+Up then shrinks it from the bottom, as with a range built by hand.
pub fn select_all(order: &[String]) -> Selection {
    match (order.first(), order.last()) {
        (Some(first), Some(last)) => Selection {
            selected: order.iter().cloned().collect(),
            anchor: Some(first.clone()),
            focus: Some(last.clone()),
        },
        _ => Selection::default(),
    }
}

/// After a refresh: only the names still there, and no anchor or focus whose row is gone (a later
/// Shift-click then starts afresh instead of ranging from a file that no longer exists).
pub fn prune_selection(order: &[String], sel: &Selection) -> Selection {
    let present: HashSet<&str> = order.iter().map(String::as_str).collect();
    let keep = |n: &Option<String>| n.clone().filter(|n| present.contains(n.as_str()));
    Selection {
        selected: sel.selected.iter().filter(|n| present.contains(n.as_str())).cloned().collect(),
        anchor: keep(&sel.anchor),
        focus: keep(&sel.focus),
    }
}

// ---- the host list ------------------------------------------------------------------------------

/// A row of the host list a column shows before it is connected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostItem {
    /// Unique across the whole list: a profile in two groups has two keys.
    pub key: String,
    pub reference: SshRef,
    pub name: String,
    /// `user@host:port` for a profile, parts left out when unset; empty for a config alias.
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostSection {
    pub title: String,
    pub items: Vec<HostItem>,
}

const CONFIG_SECTION: &str = "~/.ssh/config";

/// The host list, built from what the SSH picker offers, so a host a pane reaches is here under the
/// same name. The user's own structure first: a section per group in group order, members in member
/// order (the order a group opens its panes in; a profile in two groups is under both), then every
/// profile in no group, then the `~/.ssh/config` aliases. A profile without a text id is left out,
/// as in [`crate::ssh::target_list`]: a pick could not name it.
///
/// `query` (trimmed, any case) keeps what is a substring of a profile's name, host or user, or of an
/// alias. A section left empty is dropped, as is one empty to begin with: a heading with nothing
/// under it is nothing to pick. The ungrouped section is `Other profiles` beside a group section and
/// `Profiles` without one, decided on the unfiltered data, so typing never renames a heading.
///
/// Keys are `g:<group>:<profile>`, `p:<profile>` and `c:<alias>`. Hand-edited or synced data can
/// repeat a member, a group id or an alias, so a member repeated within one section is listed once
/// and any other collision gets a `#<n>` suffix.
pub fn host_sections(
    profiles: &[Value],
    groups: &[Value],
    config_hosts: &[String],
    query: &str,
) -> Vec<HostSection> {
    let q = query.trim_matches(js_space).to_lowercase();
    let hit = |fields: &[Option<&str>]| {
        q.is_empty() || fields.iter().flatten().any(|f| f.to_lowercase().contains(&q))
    };
    fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
        v.get(key).and_then(Value::as_str)
    }
    let profile_hit = |p: &Value| hit(&[text(p, "name"), text(p, "host"), text(p, "user")]);
    let mut used = HashSet::new();
    let mut unique = |base: String| {
        let mut key = base.clone();
        for n in 2.. {
            if used.insert(key.clone()) {
                break;
            }
            key = format!("{base}#{n}");
        }
        key
    };
    let item = |key: String, id: &str, p: &Value| HostItem {
        key,
        reference: SshRef::Profile { id: id.into() },
        name: text(p, "name").unwrap_or_default().into(),
        detail: profile_destination(p),
    };

    let mut sections = Vec::new();
    let mut grouped = HashSet::new();
    let mut any_group = false;
    for group in groups {
        let (members, _) = resolve_group(group, profiles);
        any_group |= !members.is_empty();
        let group_id = text(group, "id").unwrap_or_default();
        let mut seen = HashSet::new();
        let mut items = Vec::new();
        for p in members {
            let Some(id) = text(p, "id") else { continue };
            grouped.insert(id);
            if seen.insert(id) && profile_hit(p) {
                items.push(item(unique(format!("g:{group_id}:{id}")), id, p));
            }
        }
        if !items.is_empty() {
            let title = text(group, "name").unwrap_or_default().into();
            sections.push(HostSection { title, items });
        }
    }

    let mut items = Vec::new();
    for p in profiles {
        let Some(id) = text(p, "id") else { continue };
        if !grouped.contains(id) && profile_hit(p) {
            items.push(item(unique(format!("p:{id}")), id, p));
        }
    }
    if !items.is_empty() {
        let title = if any_group { "Other profiles" } else { "Profiles" };
        sections.push(HostSection { title: title.into(), items });
    }

    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for host in config_hosts {
        if seen.insert(host) && hit(&[Some(host.as_str())]) {
            items.push(HostItem {
                key: unique(format!("c:{host}")),
                reference: SshRef::ConfigHost { host: host.clone() },
                name: host.clone(),
                detail: String::new(),
            });
        }
    }
    if !items.is_empty() {
        sections.push(HostSection { title: CONFIG_SECTION.into(), items });
    }
    sections
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(name: &str) -> Entry {
        Entry {
            name: name.into(),
            kind: Kind::File,
            link_to: None,
            size: 0,
            mtime_ms: Some(0.0),
            mode: Some(0o644),
        }
    }

    fn dir(name: &str) -> Entry {
        Entry { kind: Kind::Dir, ..entry(name) }
    }

    fn link(name: &str, to: Option<LinkTo>) -> Entry {
        Entry { kind: Kind::Link, link_to: to, ..entry(name) }
    }

    fn names(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn posix_paths_join_climb_and_normalize() {
        for (dir, want) in
            [("/", "/a"), ("/x", "/x/a"), ("/x/", "/x/a"), ("/x//", "/x/a"), ("", "/a")]
        {
            assert_eq!(posix_join(dir, "a"), want, "{dir}");
        }
        for (p, want) in
            [("/a/b", "/a"), ("/a", "/"), ("/", "/"), ("/a/b/", "/a"), ("/a/b/..", "/")]
        {
            assert_eq!(posix_parent(p), want, "{p}");
        }
        let normalized = [
            ("/a/./b/../c//d/", "/a/c/d"),
            ("//", "/"),
            ("/", "/"),
            // Never above the root.
            ("/../../etc", "/etc"),
            ("/a/../../..", "/"),
            // Relative or empty reads from the root.
            ("", "/"),
            ("a/b", "/a/b"),
            ("../x", "/x"),
        ];
        for (p, want) in normalized {
            assert_eq!(posix_normalize(p), want, "{p}");
        }
    }

    #[test]
    fn local_names_everywhere() {
        let long = "x".repeat(255);
        for windows in [true, false] {
            for n in ["report.pdf", ".bashrc", "My Documents", "ümlaut ✓", "...a", "a..b", &long]
            {
                assert!(safe_local_name(n, windows), "{n}");
            }
            for n in ["", ".", "..", "../evil", "a/b", "/", "trailing/", "a\u{7f}b"] {
                assert!(!safe_local_name(n, windows), "{n:?}");
            }
            for code in 0..=0x1f_u8 {
                let n = format!("a{}b", char::from(code));
                assert!(!safe_local_name(&n, windows), "{n:?}");
            }
            // The character after the C0 range is an ordinary space.
            assert!(safe_local_name("a b", windows));
        }
    }

    #[test]
    fn windows_refuses_its_characters_trailing_dots_and_devices() {
        for c in WIN_FORBIDDEN {
            assert!(!safe_local_name(&format!("a{c}b"), true), "{c}");
        }
        for n in ["a\\..\\..\\evil", "file.txt:stream", "name.", "name ", "...", " "] {
            assert!(!safe_local_name(n, true), "{n:?}");
        }
        // A leading dot or space is fine.
        assert!(safe_local_name(" name", true));
        assert!(safe_local_name(".name", true));
        let devices = [
            "CON",
            "con",
            "Prn",
            "AUX",
            "NUL",
            "NUL.txt",
            "nul.tar.gz",
            "COM0",
            "com1",
            "COM9",
            "com1.tar.gz",
            "LPT0",
            "lpt5",
            "LPT9.log",
            "CONIN$",
            "conout$",
            "CONIN$.txt",
            "CON .txt",
            "COM\u{b9}",
            "com\u{b2}",
            "COM\u{b3}.txt",
            "LPT\u{b9}",
            "lpt\u{b2}",
            "LPT\u{b3}",
        ];
        for n in devices {
            assert!(!safe_local_name(n, true), "{n}");
        }
        let near = [
            "CONSOLE",
            "console.log",
            "con1",
            "COM10",
            "LPT10",
            "nul_",
            "auxiliary.c",
            "a.con",
            "my-nul",
            "COM\u{b4}",
        ];
        for n in near {
            assert!(safe_local_name(n, true), "{n}");
        }
    }

    #[test]
    fn windows_refuses_a_short_name_that_can_open_another_file() {
        let short = ["REPORT~1.PDF", "report~1.pdf", "PROGRA~1", "RE5F2B~1.TXT", "A~10.C", "~1"];
        for n in short {
            assert!(!safe_local_name(n, true), "{n}");
            assert!(safe_local_name(n, false), "{n}");
        }
        let long = [
            "report~1.pdfx",
            "REPORTXX~1.PDF",
            "a~1.tar.gz",
            "a~.txt",
            "a~b.txt",
            "a~1b.txt",
            "file.txt~",
            "~$doc.docx",
            "foo.txt.~1~",
        ];
        for n in long {
            assert!(safe_local_name(n, true), "{n}");
        }
    }

    #[test]
    fn windows_counts_the_length_in_utf16_units() {
        assert!(safe_local_name(&"x".repeat(255), true));
        assert!(!safe_local_name(&"x".repeat(256), true));
        // An astral character is two units: 127 of them are 254, 128 are 256.
        assert!(safe_local_name(&"\u{1f600}".repeat(127), true));
        assert!(!safe_local_name(&"\u{1f600}".repeat(128), true));
    }

    #[test]
    fn macos_and_linux_take_what_only_windows_refuses() {
        let long = "x".repeat(300);
        let names = [
            "a\\b", "a:b", "what?", "a*b", "a\"b", "<x>", "a|b", "name.", "name ", "CON",
            "nul.txt", "com1", &long,
        ];
        for n in names {
            assert!(safe_local_name(n, false), "{n}");
        }
    }

    #[test]
    fn remote_names_refuse_only_what_splits_a_segment() {
        for n in ["", ".", "..", "a/b", "a\0b"] {
            assert!(!safe_remote_name(n), "{n:?}");
        }
        for n in ["a\\b", "a:b", "CON", "name.", "a\u{1b}b", "...", ".hidden"] {
            assert!(safe_remote_name(n), "{n:?}");
        }
    }

    #[test]
    fn keep_both_counts_before_the_last_extension() {
        let taken = ["report (1).pdf", "report (2).pdf"];
        let got = keep_both_name("report.pdf", false, |c| taken.contains(&c));
        assert_eq!(got.as_deref(), Some("report (3).pdf"));
        let free = [
            ("report.pdf", false, "report (1).pdf"),
            ("my.dir", true, "my.dir (1)"),
            (".bashrc", false, ".bashrc (1)"),
            (".config.json", false, ".config (1).json"),
            ("archive.tar.gz", false, "archive.tar (1).gz"),
            ("notes.", false, "notes. (1)"),
            ("Makefile", false, "Makefile (1)"),
            ("a (1).txt", false, "a (1) (1).txt"),
        ];
        for (name, is_dir, want) in free {
            assert_eq!(keep_both_name(name, is_dir, |_| false).as_deref(), Some(want), "{name}");
        }
    }

    #[test]
    fn keep_both_probes_candidates_only_and_gives_up() {
        let mut probed = Vec::new();
        keep_both_name("a.txt", false, |c| {
            probed.push(c.to_string());
            probed.len() < 3
        });
        assert_eq!(probed, ["a (1).txt", "a (2).txt", "a (3).txt"]);
        let mut calls = 0;
        let none = keep_both_name("a.txt", false, |_| {
            calls += 1;
            true
        });
        assert_eq!((none, calls), (None, 10_000));
        // The 10000th candidate is still offered.
        let last = keep_both_name("a.txt", false, |c| c != "a (10000).txt");
        assert_eq!(last.as_deref(), Some("a (10000).txt"));
    }

    #[test]
    fn mode_column_like_ls() {
        let cases = [
            (0o755, Kind::Dir, "drwxr-xr-x"),
            (0o644, Kind::File, "-rw-r--r--"),
            (0o777, Kind::Link, "lrwxrwxrwx"),
            (0o600, Kind::Other, "?rw-------"),
            (0, Kind::File, "----------"),
            // setuid, setgid and sticky in the x position.
            (0o4755, Kind::File, "-rwsr-xr-x"),
            (0o4644, Kind::File, "-rwSr--r--"),
            (0o2755, Kind::Dir, "drwxr-sr-x"),
            (0o2745, Kind::Dir, "drwxr-Sr-x"),
            (0o1777, Kind::Dir, "drwxrwxrwt"),
            (0o1776, Kind::Dir, "drwxrwxrwT"),
            (0o7000, Kind::File, "---S--S--T"),
        ];
        for (mode, kind, want) in cases {
            assert_eq!(mode_string(Some(mode), kind), want, "{mode:o}");
        }
        assert_eq!(mode_string(None, Kind::File), "");
    }

    #[test]
    fn octal_mode_takes_three_or_four_digits_only() {
        for (s, want) in [("755", 0o755), ("0644", 0o644), ("1777", 0o1777), ("000", 0)] {
            assert_eq!(parse_octal_mode(s), Some(want), "{s}");
        }
        let bad =
            ["8", "", "12", " 755", "755 ", "789", "07555", "0o755", "75x", "-755", "+755", "rwx"];
        for s in bad {
            assert_eq!(parse_octal_mode(s), None, "{s:?}");
        }
    }

    #[test]
    fn sorts_names_naturally_without_case_and_ties_on_the_exact_name() {
        let entries = ["file10", "File2", "file1", "readme", "README"].map(entry);
        let want = ["file1", "File2", "file10", "README", "readme"];
        assert_eq!(names(&sort_entries(&entries, SortKey::Name, false)), want);
        // The input order flipped, the same output.
        let reversed: Vec<Entry> = entries.iter().rev().cloned().collect();
        assert_eq!(names(&sort_entries(&reversed, SortKey::Name, false)), want);
    }

    #[test]
    fn collates_like_icu_where_file_names_meet_it() {
        // Punctuation before digits before letters (byte order puts `_` after the digits and `Z`
        // before `a`), and digit runs by value, however long.
        let entries =
            ["alpha", "a1", "a_b", "Zeta", "v100000000000000000000", "v99999999999999999999"]
                .map(entry);
        let want =
            ["a_b", "a1", "alpha", "v99999999999999999999", "v100000000000000000000", "Zeta"];
        assert_eq!(names(&sort_entries(&entries, SortKey::Name, false)), want);
        // A leading zero counts by value; the exact name breaks the tie.
        let entries = ["file2", "file02", "file1"].map(entry);
        assert_eq!(
            names(&sort_entries(&entries, SortKey::Name, false)),
            ["file1", "file02", "file2"]
        );
        // ICU's order of the ASCII punctuation.
        let entries = ["ab", "a1", "a.b", "a-b", "a_b", "a b"].map(entry);
        let want = ["a b", "a_b", "a-b", "a.b", "a1", "ab"];
        assert_eq!(names(&sort_entries(&entries, SortKey::Name, false)), want);
        // Accents do not count, precomposed or decomposed, `ß` is `ss`, and other punctuation and
        // symbols come before the digits.
        let entries = [
            "Zeta.pdf",
            "\u{dc}bersicht.pdf",
            "ezra",
            "e\u{301}lan",
            "Strasze",
            "Stra\u{df}e",
            "Dons.txt",
            "Don\u{2019}t.txt",
            "1",
            "\u{2013}notes",
        ];
        let want = [
            "\u{2013}notes",
            "1",
            "Don\u{2019}t.txt",
            "Dons.txt",
            "e\u{301}lan",
            "ezra",
            "Stra\u{df}e",
            "Strasze",
            "\u{dc}bersicht.pdf",
            "Zeta.pdf",
        ];
        assert_eq!(names(&sort_entries(&entries.map(entry), SortKey::Name, false)), want);
    }

    #[test]
    fn folders_come_first_in_both_directions() {
        let entries = [
            entry("a.txt"),
            dir("zdir"),
            link("link", Some(LinkTo::Dir)),
            dir("adir"),
            entry("z.txt"),
        ];
        let asc = sort_entries(&entries, SortKey::Name, false);
        assert_eq!(names(&asc), ["adir", "link", "zdir", "a.txt", "z.txt"]);
        let desc = sort_entries(&entries, SortKey::Name, true);
        assert_eq!(names(&desc), ["zdir", "link", "adir", "z.txt", "a.txt"]);
        // A link to a file is among the files.
        let entries = [entry("b"), link("a-link", Some(LinkTo::File)), dir("d")];
        assert_eq!(names(&sort_entries(&entries, SortKey::Name, false)), ["d", "a-link", "b"]);
    }

    #[test]
    fn sorts_by_time_size_and_kind() {
        let at = |name: &str, t: Option<f64>| Entry { mtime_ms: t, ..entry(name) };
        let entries = [
            at("new", Some(300.0)),
            at("none", None),
            at("old", Some(100.0)),
            at("mid", Some(200.0)),
        ];
        // No time is last both ways.
        let asc = sort_entries(&entries, SortKey::Mtime, false);
        assert_eq!(names(&asc), ["old", "mid", "new", "none"]);
        let desc = sort_entries(&entries, SortKey::Mtime, true);
        assert_eq!(names(&desc), ["new", "mid", "old", "none"]);
        // A tie in time, and no time on both sides, go by name, reversed with the rest.
        let entries = [at("b", Some(100.0)), at("d", None), at("a", Some(100.0)), at("c", None)];
        let asc = sort_entries(&entries, SortKey::Mtime, false);
        assert_eq!(names(&asc), ["a", "b", "c", "d"]);
        let desc = sort_entries(&entries, SortKey::Mtime, true);
        assert_eq!(names(&desc), ["b", "a", "d", "c"]);
        // NaN counts as no time.
        let entries = [at("x", Some(f64::NAN)), at("z", None), at("y", Some(1.0))];
        assert_eq!(names(&sort_entries(&entries, SortKey::Mtime, false)), ["y", "x", "z"]);

        let sized = |e: Entry, size| Entry { size, ..e };
        let entries = [
            sized(entry("big"), 1000),
            sized(dir("b-dir"), 4096),
            sized(entry("small"), 2),
            sized(dir("a-dir"), 1),
            sized(entry("mid"), 30),
        ];
        let asc = sort_entries(&entries, SortKey::Size, false);
        assert_eq!(names(&asc), ["a-dir", "b-dir", "small", "mid", "big"]);
        let desc = sort_entries(&entries, SortKey::Size, true);
        assert_eq!(names(&desc), ["b-dir", "a-dir", "big", "mid", "small"]);

        let other = Entry { kind: Kind::Other, ..entry("x") };
        let entries = [entry("b.txt"), entry("a.pdf"), entry("c.pdf"), entry("noext"), other];
        let by_kind = sort_entries(&entries, SortKey::Kind, false);
        assert_eq!(names(&by_kind), ["noext", "x", "a.pdf", "c.pdf", "b.txt"]);
        // `→` is a symbol: "Link → file" before "LINK file".
        let entries = [entry("x.link"), link("l", Some(LinkTo::File))];
        assert_eq!(names(&sort_entries(&entries, SortKey::Kind, false)), ["l", "x.link"]);
    }

    #[test]
    fn sizes_are_1024_based_with_one_decimal_below_ten() {
        let cases = [
            (0.0, "0 B"),
            (999.0, "999 B"),
            (1023.0, "1023 B"),
            (1024.0, "1.0 KB"),
            (1536.0, "1.5 KB"),
            (12.0 * 1024.0, "12 KB"),
            (1.5 * 1024f64.powi(2), "1.5 MB"),
            (3.2 * 1024f64.powi(3), "3.2 GB"),
            (2.0 * 1024f64.powi(4), "2.0 TB"),
            (5000.0 * 1024f64.powi(4), "5000 TB"),
            // Never 10.0 or 1024 of a unit at a rounding boundary.
            (9.97 * 1024.0, "10 KB"),
            (1024.0 * 1024.0 - 1.0, "1.0 MB"),
            (1023.6, "1.0 KB"),
            // An exact tie rounds up, as toFixed does (Rust's formatter would print 1.2).
            (1280.0, "1.3 KB"),
            (1792.0, "1.8 KB"),
            // Garbage is 0 B.
            (-5.0, "0 B"),
            (f64::NAN, "0 B"),
        ];
        for (bytes, want) in cases {
            assert_eq!(format_size(bytes), want, "{bytes}");
        }
        assert_eq!(format_rate(1.5 * 1024f64.powi(2)), "1.5 MB/s");
        assert_eq!(format_rate(512.4), "512 B/s");
    }

    #[test]
    fn the_menu_row_counts_the_unfinished_transfers() {
        assert_eq!(menu_label(0), "SFTP browser");
        assert_eq!(menu_label(3), "SFTP browser \u{b7} 3 running");
    }

    #[test]
    fn visible_names_show_controls_and_spell_out_bidi() {
        assert_eq!(visible_name("a\0b"), "a\u{2400}b");
        assert_eq!(visible_name("\u{1b}[31mred"), "\u{241b}[31mred");
        assert_eq!(visible_name("tab\there\nnl"), "tab\u{2409}here\u{240a}nl");
        assert_eq!(visible_name("del\u{7f}"), "del\u{2421}");
        assert_eq!(visible_name("invoice\u{202e}fdp.exe"), r"invoice\u{202E}fdp.exe");
        // Bidi controls; C1 controls; line and paragraph separators, which may break the line
        // (#500); and invisible ones: zero width space, word joiner, BOM.
        let spelled = [
            0x202a, 0x202b, 0x202c, 0x202d, 0x202e, 0x2066, 0x2067, 0x2068, 0x2069, 0x200e, 0x200f,
            0x061c, 0x0080, 0x0085, 0x009b, 0x009f, 0x2028, 0x2029, 0x200b, 0x2060, 0xfeff,
        ];
        for code in spelled {
            let c = char::from_u32(code).unwrap();
            assert_eq!(visible_name(&format!("x{c}y")), format!(r"x\u{{{code:04X}}}y"));
        }
        // ZWJ and ZWNJ stay: emoji and scripts need them.
        let family = "family \u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        let persian = "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}";
        for n in ["report.pdf", "ümlaut ✓", "日本語.txt", family, persian] {
            assert_eq!(visible_name(n), n);
        }
    }

    #[test]
    fn a_link_is_never_offered_a_chmod() {
        // A link's lstat mode is 0777, and a chmod through it lands on the target.
        for to in [Some(LinkTo::Dir), Some(LinkTo::File), Some(LinkTo::Broken), None] {
            let l = Entry { mode: Some(0o777), ..link("www", to) };
            assert!(!can_chmod(&l), "{l:?}");
        }
        assert!(can_chmod(&entry("f")) && can_chmod(&dir("d")));
        assert!(!can_chmod(&Entry { mode: None, ..entry("f") }), "a mode nobody knows");
    }

    #[test]
    fn hidden_folders_and_kind_labels() {
        assert!(is_hidden(".git"));
        assert!(!is_hidden("a.git"));
        assert!(is_dir_like(&dir("d")));
        assert!(is_dir_like(&link("l", Some(LinkTo::Dir))));
        for e in [link("l", Some(LinkTo::File)), link("l", Some(LinkTo::Broken)), entry("f")] {
            assert!(!is_dir_like(&e), "{e:?}");
        }
        assert!(!is_dir_like(&Entry { kind: Kind::Other, ..entry("o") }));

        let labels = [
            (dir("d"), "Folder"),
            (link("l", Some(LinkTo::Dir)), "Link → folder"),
            (link("l", Some(LinkTo::File)), "Link → file"),
            (link("l", Some(LinkTo::Broken)), "Broken link"),
            (link("l", None), "Link"),
            (Entry { kind: Kind::Other, ..entry("o") }, "Other"),
            (entry("report.pdf"), "PDF file"),
            (entry("archive.tar.gz"), "GZ file"),
            (entry("Makefile"), "File"),
            (entry(".bashrc"), "File"),
            (entry("notes."), "File"),
            // A hostile extension is made visible, after uppercasing.
            (entry("a.\u{202e}exe"), r"\u{202E}EXE file"),
            (entry("a.b\u{1b}c"), "B\u{241b}C file"),
        ];
        for (e, want) in labels {
            assert_eq!(kind_label(&e), want, "{}", e.name);
        }
    }

    #[test]
    fn column_paths_posix() {
        assert_eq!(path_style(true, true), PathStyle::Windows);
        assert_eq!(path_style(true, false), PathStyle::Posix);
        assert_eq!(path_style(false, true), PathStyle::Posix);
        let s = PathStyle::Posix;
        assert_eq!(join_path(s, "/", "etc"), "/etc");
        assert_eq!(join_path(s, "/srv/app", "a b"), "/srv/app/a b");
        assert_eq!(parent_path(s, "/srv/app"), "/srv");
        assert_eq!(parent_path(s, "/srv"), "/");
        assert_eq!(parent_path(s, "/"), "/");
        assert_eq!(base_name(s, "/srv/app/"), "app");
        assert_eq!(display_path(s, "/"), "/");
    }

    #[test]
    fn column_paths_windows_walk_up_to_the_drive_list() {
        let s = PathStyle::Windows;
        assert_eq!(join_path(s, "", r"C:\"), r"C:\");
        assert_eq!(join_path(s, r"C:\", "Users"), r"C:\Users");
        assert_eq!(join_path(s, r"C:\Users", "x"), r"C:\Users\x");
        assert_eq!(parent_path(s, r"C:\Users\x"), r"C:\Users");
        assert_eq!(parent_path(s, r"C:\Users"), r"C:\");
        assert_eq!(parent_path(s, r"C:\"), "");
        assert_eq!(parent_path(s, ""), "");
        assert_eq!(parent_path(s, r"\\srv\share\dir"), r"\\srv\share");
        assert_eq!(parent_path(s, r"\\srv\share"), "");
        assert_eq!(base_name(s, r"C:\Users\x"), "x");
        assert_eq!(base_name(s, r"C:\"), r"C:\");
        assert_eq!(display_path(s, ""), "This PC");
    }

    fn order() -> Vec<String> {
        ["a", "b", "c", "d", "e"].map(String::from).to_vec()
    }

    fn sel(selected: &[&str], anchor: Option<&str>, focus: Option<&str>) -> Selection {
        Selection {
            selected: selected.iter().map(|s| s.to_string()).collect(),
            anchor: anchor.map(Into::into),
            focus: focus.map(Into::into),
        }
    }

    #[test]
    fn plain_and_toggle_clicks() {
        let o = order();
        let plain = click_select(&o, &sel(&["a", "b"], Some("a"), Some("b")), "d", false, false);
        assert_eq!(plain, sel(&["d"], Some("d"), Some("d")));
        let added = click_select(&o, &sel(&["a"], Some("a"), Some("a")), "c", true, false);
        assert_eq!(added, sel(&["a", "c"], Some("c"), Some("c")));
        let removed = click_select(&o, &added, "a", true, false);
        assert_eq!(removed, sel(&["c"], Some("a"), Some("a")));
    }

    #[test]
    fn range_clicks_run_from_the_anchor() {
        let o = order();
        let down = click_select(&o, &sel(&["e"], Some("b"), Some("b")), "d", false, true);
        assert_eq!(down, sel(&["b", "c", "d"], Some("b"), Some("d")));
        let up = click_select(&o, &sel(&["e"], Some("d"), Some("d")), "a", false, true);
        assert_eq!(up, sel(&["a", "b", "c", "d"], Some("d"), Some("a")));
        // The anchor stays, so a second range click re-ranges from the same start.
        let first = click_select(&o, &sel(&["b"], Some("b"), Some("b")), "e", false, true);
        assert_eq!(
            click_select(&o, &first, "c", false, true),
            sel(&["b", "c"], Some("b"), Some("c"))
        );
        // With toggle held the run joins the selection.
        let added = click_select(&o, &sel(&["a"], Some("c"), Some("c")), "e", true, true);
        assert_eq!(added, sel(&["a", "c", "d", "e"], Some("c"), Some("e")));
    }

    #[test]
    fn range_click_without_an_anchor_records_one() {
        let o = order();
        let first = click_select(&o, &Selection::default(), "b", false, true);
        assert_eq!(first, sel(&["b"], Some("b"), Some("b")));
        let next = click_select(&o, &first, "d", false, true);
        assert_eq!(next, sel(&["b", "c", "d"], Some("b"), Some("d")));
        // An anchor whose row is gone starts from the clicked row.
        let stale = click_select(&o, &sel(&["zz"], Some("zz"), Some("zz")), "c", false, true);
        assert_eq!(stale, sel(&["c"], Some("c"), Some("c")));
    }

    #[test]
    fn clicks_off_the_list_change_nothing() {
        let before = sel(&["a"], Some("a"), Some("a"));
        assert_eq!(click_select(&order(), &before, "nope", false, false), before);
        assert_eq!(click_select(&[], &before, "a", false, false), Selection::default());
    }

    #[test]
    fn arrow_keys_move_and_clamp() {
        let o = order();
        let down = move_focus(&o, &sel(&["b"], Some("b"), Some("b")), 1, false);
        assert_eq!(down, sel(&["c"], Some("c"), Some("c")));
        let up = move_focus(&o, &sel(&["a", "b", "c"], Some("a"), Some("c")), -2, false);
        assert_eq!(up, sel(&["a"], Some("a"), Some("a")));
        let focus = |s: Selection| s.focus.unwrap();
        assert_eq!(focus(move_focus(&o, &sel(&["d"], Some("d"), Some("d")), 10, false)), "e");
        assert_eq!(focus(move_focus(&o, &sel(&["b"], Some("b"), Some("b")), -10, false)), "a");
        // No focus yet: down lands on the first row, up on the last; a vanished one counts as none.
        let none = Selection::default();
        assert_eq!(move_focus(&o, &none, 1, false), sel(&["a"], Some("a"), Some("a")));
        assert_eq!(move_focus(&o, &none, -1, false), sel(&["e"], Some("e"), Some("e")));
        assert_eq!(focus(move_focus(&o, &sel(&[], None, Some("gone")), 1, false)), "a");
        assert_eq!(move_focus(&[], &sel(&["a"], Some("a"), Some("a")), 1, true), none);
    }

    #[test]
    fn shift_arrows_range_from_the_anchor() {
        let o = order();
        let one = move_focus(&o, &sel(&["b"], Some("b"), Some("b")), 1, true);
        assert_eq!(one, sel(&["b", "c"], Some("b"), Some("c")));
        let two = move_focus(&o, &one, 1, true);
        assert_eq!(two, sel(&["b", "c", "d"], Some("b"), Some("d")));
        let back = move_focus(&o, &two, -3, true);
        assert_eq!(back, sel(&["a", "b"], Some("b"), Some("a")));
        // No anchor: from where the focus started.
        let started = move_focus(&o, &sel(&["c"], None, Some("c")), 2, true);
        assert_eq!(started, sel(&["c", "d", "e"], Some("c"), Some("e")));
        let fresh = move_focus(&o, &Selection::default(), 1, true);
        assert_eq!(fresh, sel(&["a"], Some("a"), Some("a")));
    }

    #[test]
    fn select_all_reads_as_a_range() {
        let o = order();
        let all = select_all(&o);
        assert_eq!(all, sel(&["a", "b", "c", "d", "e"], Some("a"), Some("e")));
        // Shift+Up shrinks it from the bottom.
        assert_eq!(
            move_focus(&o, &all, -1, true),
            sel(&["a", "b", "c", "d"], Some("a"), Some("d"))
        );
        assert_eq!(select_all(&[]), Selection::default());
    }

    #[test]
    fn prune_drops_what_a_refresh_removed() {
        let left = ["a", "c"].map(String::from);
        let pruned = prune_selection(&left, &sel(&["a", "b", "c"], Some("b"), Some("c")));
        assert_eq!(pruned, sel(&["a", "c"], None, Some("c")));
        let before = sel(&["b", "d"], Some("b"), Some("d"));
        assert_eq!(prune_selection(&order(), &before), before);
        assert_eq!(prune_selection(&[], &before), Selection::default());
    }

    fn profile(id: &str, name: &str, extra: Value) -> Value {
        let mut p = json!({"id": id, "name": name, "host": format!("{name}.lan")});
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        p
    }

    fn profiles() -> Vec<Value> {
        vec![
            profile("p1", "core-sw", json!({"user": "admin", "port": 2222})),
            profile("p2", "edge-fw", json!({"user": "root"})),
            profile("p3", "wan-rtr", json!({})),
            profile("p4", "nas", json!({"host": "10.0.0.5", "port": 22})),
        ]
    }

    fn group(id: &str, name: &str, members: &[&str]) -> Value {
        json!({"id": id, "name": name, "memberIds": members})
    }

    fn hosts(list: &[&str]) -> Vec<String> {
        list.iter().map(|h| h.to_string()).collect()
    }

    fn shape(sections: &[HostSection]) -> Vec<(&str, Vec<&str>)> {
        sections
            .iter()
            .map(|s| (s.title.as_str(), s.items.iter().map(|i| i.name.as_str()).collect()))
            .collect()
    }

    fn keys(sections: &[HostSection]) -> Vec<&str> {
        sections.iter().flat_map(|s| s.items.iter().map(|i| i.key.as_str())).collect()
    }

    #[test]
    fn hosts_list_groups_then_ungrouped_then_aliases() {
        let groups = [group("g2", "Site B", &["p3", "p1"]), group("g1", "Site A", &["p2"])];
        let sections = host_sections(&profiles(), &groups, &hosts(&["bastion", "build"]), "");
        assert_eq!(
            shape(&sections),
            [
                ("Site B", vec!["wan-rtr", "core-sw"]),
                ("Site A", vec!["edge-fw"]),
                ("Other profiles", vec!["nas"]),
                ("~/.ssh/config", vec!["bastion", "build"]),
            ]
        );
        let all = vec!["core-sw", "edge-fw", "wan-rtr", "nas"];
        // "Profiles" without groups, or when no group has a member that resolves.
        assert_eq!(shape(&host_sections(&profiles(), &[], &[], "")), [("Profiles", all.clone())]);
        let stale = [group("g1", "Empty", &[]), group("g2", "Stale", &["gone"])];
        assert_eq!(
            shape(&host_sections(&profiles(), &stale, &[], "")),
            [("Profiles", all.clone())]
        );
        // Sections empty to begin with are dropped.
        let full = [group("g1", "All", &["p1", "p2", "p3", "p4"]), group("g2", "Nothing", &[])];
        assert_eq!(shape(&host_sections(&profiles(), &full, &[], "")), [("All", all)]);
        assert!(host_sections(&[], &[], &[], "").is_empty());
        let aliases = host_sections(&[], &[], &hosts(&["bastion"]), "");
        assert_eq!(shape(&aliases), [("~/.ssh/config", vec!["bastion"])]);
    }

    #[test]
    fn hosts_list_a_profile_under_every_group_it_is_in() {
        let groups = [group("g1", "Site A", &["p1", "p2"]), group("g2", "Core", &["p1"])];
        let sections = host_sections(&profiles(), &groups, &[], "");
        assert_eq!(
            shape(&sections),
            [
                ("Site A", vec!["core-sw", "edge-fw"]),
                ("Core", vec!["core-sw"]),
                ("Other profiles", vec!["wan-rtr", "nas"]),
            ]
        );
        assert_ne!(sections[0].items[0].key, sections[1].items[0].key);
        // A member that names no profile is skipped, the rest of the group stays.
        let gap = [group("g1", "Site A", &["p2", "deleted-profile", "p3"])];
        assert_eq!(
            shape(&host_sections(&profiles(), &gap, &[], "")),
            [("Site A", vec!["edge-fw", "wan-rtr"]), ("Other profiles", vec!["core-sw", "nas"])]
        );
    }

    #[test]
    fn host_items_carry_refs_and_details() {
        let groups = [group("g1", "Site A", &["p1"])];
        let sections = host_sections(&profiles(), &groups, &hosts(&["bastion"]), "");
        let items: Vec<HostItem> = sections.into_iter().flat_map(|s| s.items).collect();
        let item = |key: &str, reference: SshRef, name: &str, detail: &str| HostItem {
            key: key.into(),
            reference,
            name: name.into(),
            detail: detail.into(),
        };
        let p = |id: &str| SshRef::Profile { id: id.into() };
        assert_eq!(
            items,
            [
                item("g:g1:p1", p("p1"), "core-sw", "admin@core-sw.lan:2222"),
                item("p:p2", p("p2"), "edge-fw", "root@edge-fw.lan"),
                item("p:p3", p("p3"), "wan-rtr", "wan-rtr.lan"),
                item("p:p4", p("p4"), "nas", "10.0.0.5:22"),
                item("c:bastion", SshRef::ConfigHost { host: "bastion".into() }, "bastion", ""),
            ]
        );
        // An IPv6 host is bracketed only when a port follows it.
        let v6 = [
            profile("p9", "v6", json!({"host": "::1", "port": 2222, "user": "u"})),
            profile("p8", "v6b", json!({"host": "fe80::1"})),
        ];
        let details: Vec<String> =
            host_sections(&v6, &[], &[], "")[0].items.iter().map(|i| i.detail.clone()).collect();
        assert_eq!(details, ["u@[::1]:2222", "fe80::1"]);
        // A profile without a text id is left out: a pick could not name it.
        let no_id =
            [json!({"name": "loose", "host": "h"}), json!({"id": 7, "name": "n", "host": "h"})];
        assert!(host_sections(&no_id, &[], &[], "").is_empty());
    }

    #[test]
    fn host_keys_stay_unique_for_malformed_data() {
        let groups = [group("g1", "A", &["p1", "p1"]), group("g1", "A again", &["p1"])];
        let sections = host_sections(&profiles(), &groups, &hosts(&["bastion", "bastion"]), "");
        assert_eq!(
            shape(&sections),
            [
                ("A", vec!["core-sw"]),
                ("A again", vec!["core-sw"]),
                ("Other profiles", vec!["edge-fw", "wan-rtr", "nas"]),
                ("~/.ssh/config", vec!["bastion"]),
            ]
        );
        let keys = keys(&sections);
        assert_eq!(keys[..2], ["g:g1:p1", "g:g1:p1#2"]);
        assert_eq!(keys.iter().collect::<HashSet<_>>().len(), keys.len());
    }

    #[test]
    fn host_query_searches_items_only() {
        let groups = [group("g1", "Site A", &["p1", "p2"])];
        let find =
            |aliases: &[&str], q: &str| host_sections(&profiles(), &groups, &hosts(aliases), q);
        assert_eq!(shape(&find(&[], "  CORE ")), [("Site A", vec!["core-sw"])]);
        assert_eq!(shape(&find(&[], "10.0.0")), [("Other profiles", vec!["nas"])]);
        assert_eq!(shape(&find(&[], "ROOT")), [("Site A", vec!["edge-fw"])]);
        assert_eq!(
            shape(&find(&["bastion", "build"], "bas")),
            [("~/.ssh/config", vec!["bastion"])]
        );
        // The query empties sections but never renames "Other profiles" to "Profiles".
        assert_eq!(shape(&find(&["bastion"], "wan")), [("Other profiles", vec!["wan-rtr"])]);
        // A group's name is not searched.
        assert!(find(&[], "site").is_empty());
        // Blank is everything.
        let full = find(&["bastion"], "");
        assert_eq!(keys(&full).len(), 5);
        assert_eq!(find(&["bastion"], "   "), full);
        // A match stays under every group it is in, and out of "Other profiles".
        let two = [group("g1", "Site A", &["p2", "p1"]), group("g2", "Core", &["p1"])];
        assert_eq!(
            shape(&host_sections(&profiles(), &two, &[], "core")),
            [("Site A", vec!["core-sw"]), ("Core", vec!["core-sw"])]
        );
    }
}
