//! A scripted run's scenario (#1005, the app's `--script <file>`): plain steps the app runs inside
//! itself, so the same file works under CI's virtual display and on a desktop. What it
//! finds on screen is what the window painted (gpui's `Window::painted_text`, Trunkr's patch), so
//! a step can click on a text, hover a cut name, or wait for a line to show.
//!
//! One step per line; `#` starts a comment, blank lines are skipped. A text is in double quotes
//! (`\"` and `\\` inside), a point is `x,y` in the window's pixels, a time is `500ms` or `20s`.
//! A step on a text waits up to 5 s for it to show, as a hand would.
//!
//! ```text
//! action workspace::ToggleSidebar         # by its name, once something takes it (within 2 s)
//! keys ctrl-shift-a, escape               # as --keys: wait:500 and mods:ctrl too
//! type "max@example.test"                 # each character as its key, into what has the focus
//! type "{reset-code}"                     # a value the run's driver wrote to <out>/values/reset-code
//! click "Settings"                        # on a text: the middle of it
//! click 120,40                            # at a point
//! right-click "Tab 1"
//! double-click "notes.md"
//! hover "a long workspace name"           # a cut name is found by its start
//! drag "Tab 1" to "Tab 2"
//! drag "Tab 1" to 300,200 picture held     # and a picture before it is let go
//! wait "Done" 20s                         # until all of it shows (10 s when no time is given)
//! see "Done"                              # it shows, within 1 s
//! gone "Loading" 5s                       # until it no longer shows
//! pause 500ms
//! picture settings                        # <out>/settings.png
//! ```

use std::time::Duration;

/// How long a `wait` or `gone` looks when the step names no time.
pub const DEFAULT_LIMIT: Duration = Duration::from_secs(10);
/// The longest time a step may name: a run never waits longer on one step.
pub const MAX_LIMIT: Duration = Duration::from_secs(300);
/// How long a step on a text waits for it to show before it fails: a hand waits for it too.
pub const FIND_LIMIT: Duration = Duration::from_secs(5);
/// How long `action` waits for something in the window to take it: a dialog that is closing has the
/// keys a moment longer.
pub const ACTION_LIMIT: Duration = Duration::from_secs(2);
/// How long `see` gives the window to paint what the step before it did.
pub const SEE_LIMIT: Duration = Duration::from_secs(1);
/// How long a picture may take.
pub const PICTURE_LIMIT: Duration = Duration::from_secs(10);
/// What one entry of `keys` takes: the pause after a key, as `--keys` makes it.
pub const KEY_PAUSE: Duration = Duration::from_millis(150);
/// The pause after each character `type` types.
pub const TYPE_PAUSE: Duration = Duration::from_millis(20);
/// How long `type` waits for a value it names to be written, as a hand waits for a mail.
pub const VALUE_LIMIT: Duration = Duration::from_secs(10);
/// The longest value `type` takes from a file.
pub const VALUE_MAX: usize = 256;

/// Where a pointer step acts.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// On the painted text that matches ([`find`]).
    Text(String),
    /// At a point in the window's pixels.
    Point(f32, f32),
}

/// Which button a click presses, and how often.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    Left,
    Right,
    Double,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Action(String),
    Keys(Vec<String>),
    /// Each character of the text as a key press; `{name}` is a value ([`fill`]).
    Type(String),
    Click(Click, Target),
    Hover(Target),
    Drag(Target, Target, Option<String>),
    Wait(String, Duration),
    See(String),
    Gone(String, Duration),
    Pause(Duration),
    Picture(String),
}

/// One step of a scenario: its line in the file (from 1), its text there, and what it does.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub number: usize,
    pub source: String,
    pub step: Step,
}

/// The scenario's steps, or the first line that does not read as one (`line 3: …`).
pub fn parse(script: &str) -> Result<Vec<Line>, String> {
    let mut lines = Vec::new();
    for (i, raw) in script.lines().enumerate() {
        let source = strip_comment(raw).trim();
        if source.is_empty() {
            continue;
        }
        let step = parse_step(source).map_err(|why| format!("line {}: {why}", i + 1))?;
        lines.push(Line { number: i + 1, source: source.to_owned(), step });
    }
    if lines.is_empty() {
        return Err("no steps".into());
    }
    Ok(lines)
}

/// The line without its `#` comment; a `#` inside a quoted text stays.
fn strip_comment(line: &str) -> &str {
    let (mut quoted, mut escaped) = (false, false);
    for (i, c) in line.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '#' if !quoted => return &line[..i],
            _ => {}
        }
    }
    line
}

fn parse_step(source: &str) -> Result<Step, String> {
    let (verb, rest) = source.split_once(char::is_whitespace).unwrap_or((source, ""));
    let rest = rest.trim();
    let needs = |what: &str| -> Result<(), String> {
        if rest.is_empty() { Err(format!("{verb} needs {what}")) } else { Ok(()) }
    };
    Ok(match verb {
        "action" => {
            needs("an action's name")?;
            Step::Action(rest.to_owned())
        }
        "keys" => {
            needs("keys")?;
            let keys: Vec<String> =
                rest.split(',').map(|k| k.trim().to_owned()).filter(|k| !k.is_empty()).collect();
            for key in &keys {
                key_wait(key)?;
            }
            Step::Keys(keys)
        }
        "type" => {
            let (text, left) = quoted(rest)?;
            nothing_left(left)?;
            Step::Type(text)
        }
        "click" | "right-click" | "double-click" => {
            let click = match verb {
                "click" => Click::Left,
                "right-click" => Click::Right,
                _ => Click::Double,
            };
            let (target, left) = target(rest)?;
            nothing_left(left)?;
            Step::Click(click, target)
        }
        "hover" => {
            let (target, left) = target(rest)?;
            nothing_left(left)?;
            Step::Hover(target)
        }
        "drag" => {
            let (from, left) = target(rest)?;
            let left = left.trim_start().strip_prefix("to").ok_or("drag needs `to`")?;
            let (to, left) = target(left)?;
            let held = match left.trim().strip_prefix("picture ") {
                Some(name) => Some(picture_name(name)?),
                None => nothing_left(left).map(|()| None)?,
            };
            Step::Drag(from, to, held)
        }
        "wait" | "gone" => {
            let (text, left) = quoted(rest)?;
            let limit = match left.trim() {
                "" => DEFAULT_LIMIT,
                time => duration(time)?,
            };
            if verb == "wait" { Step::Wait(text, limit) } else { Step::Gone(text, limit) }
        }
        "see" => {
            let (text, left) = quoted(rest)?;
            nothing_left(left)?;
            Step::See(text)
        }
        "pause" => Step::Pause(duration(rest)?),
        "picture" => Step::Picture(picture_name(rest)?),
        _ => return Err(format!("unknown step `{verb}`")),
    })
}

fn picture_name(name: &str) -> Result<String, String> {
    let ok = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if name.is_empty() || !name.chars().all(ok) {
        return Err("picture needs a name of letters, digits, - and _".into());
    }
    Ok(name.to_owned())
}

fn nothing_left(left: &str) -> Result<(), String> {
    match left.trim() {
        "" => Ok(()),
        extra => Err(format!("unexpected `{extra}`")),
    }
}

/// A quoted text or a point at the start of `s`, and what follows it.
fn target(s: &str) -> Result<(Target, &str), String> {
    let s = s.trim_start();
    if s.starts_with('"') {
        let (text, left) = quoted(s)?;
        return Ok((Target::Text(text), left));
    }
    let end = s.find(char::is_whitespace).unwrap_or(s.len());
    let (point, left) = s.split_at(end);
    let (x, y) =
        point.split_once(',').ok_or_else(|| format!("expected \"text\" or x,y: `{point}`"))?;
    let number = |v: &str| v.trim().parse::<f32>().ok().filter(|v| v.is_finite() && *v >= 0.0);
    match (number(x), number(y)) {
        (Some(x), Some(y)) => Ok((Target::Point(x, y), left)),
        _ => Err(format!("not a point: `{point}`")),
    }
}

/// The quoted text at the start of `s` (`\"` and `\\` inside), and what follows it.
fn quoted(s: &str) -> Result<(String, &str), String> {
    let s = s.trim_start();
    let body = s.strip_prefix('"').ok_or("expected a \"text\"")?;
    let mut text = String::new();
    let mut escaped = false;
    for (i, c) in body.char_indices() {
        match c {
            _ if escaped => {
                text.push(c);
                escaped = false;
            }
            '\\' => escaped = true,
            '"' if text.is_empty() => return Err("an empty text".into()),
            '"' => return Ok((text, &body[i + 1..])),
            _ => text.push(c),
        }
    }
    Err("a text without its closing \"".into())
}

/// The names of the values `text` asks for: each `{name}` whose name is `a-z`, `0-9` and `-`
/// (any other brace is typed as it is).
pub fn value_names(text: &str) -> Vec<&str> {
    pieces(text).into_iter().filter_map(|p| p.err()).collect()
}

/// `text` with each `{name}` replaced by `value(name)`, a value the run's driver wrote while the
/// run went on (a code from a mail); the name of the first one that is not there yet.
pub fn fill(text: &str, value: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut filled = String::new();
    for piece in pieces(text) {
        match piece {
            Ok(literal) => filled.push_str(literal),
            Err(name) => filled.push_str(&value(name).ok_or_else(|| name.to_owned())?),
        }
    }
    Ok(filled)
}

/// `text` as literal pieces (`Ok`) and value names (`Err`), in order.
fn pieces(text: &str) -> Vec<Result<&str, &str>> {
    let mut pieces = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let name = rest[open + 1..].split_once('}').map(|(name, _)| name).filter(|name| {
            !name.is_empty()
                && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        });
        match name {
            Some(name) => {
                pieces.push(Ok(&rest[..open]));
                pieces.push(Err(name));
                rest = &rest[open + name.len() + 2..];
            }
            None => {
                pieces.push(Ok(&rest[..=open]));
                rest = &rest[open + 1..];
            }
        }
    }
    pieces.push(Ok(rest));
    pieces.retain(|p| p != &Ok(""));
    pieces
}

/// What a `keys` entry takes: `wait:<ms>` (at most [`MAX_LIMIT`]) or [`KEY_PAUSE`].
pub fn key_wait(key: &str) -> Result<Duration, String> {
    let Some(ms) = key.strip_prefix("wait:") else { return Ok(KEY_PAUSE) };
    let ms: u64 = ms.trim().parse().map_err(|_| format!("`{key}`: wait:<ms>"))?;
    let wait = Duration::from_millis(ms);
    if wait > MAX_LIMIT {
        return Err(format!("`{key}`: at most {} s", MAX_LIMIT.as_secs()));
    }
    Ok(wait)
}

/// `500ms` or `20s` (`1.5s` too), at most [`MAX_LIMIT`].
fn duration(s: &str) -> Result<Duration, String> {
    let s = s.trim();
    let (number, unit) = if let Some(ms) = s.strip_suffix("ms") {
        (ms, 0.001)
    } else if let Some(secs) = s.strip_suffix('s') {
        (secs, 1.0)
    } else {
        return Err(format!("a time needs ms or s: `{s}`"));
    };
    let value: f64 = number.trim().parse().map_err(|_| format!("not a time: `{s}`"))?;
    let secs = value * unit;
    if !secs.is_finite() || secs < 0.0 || secs > MAX_LIMIT.as_secs_f64() {
        return Err(format!("a time from 0 to {} s: `{s}`", MAX_LIMIT.as_secs()));
    }
    Ok(Duration::from_secs_f64(secs))
}

/// A box in the window's pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }
}

/// A line of text as the window painted it: the whole line, the part of it that can show (inside
/// what clips it), and the height of one row (a wrapped line is higher).
#[derive(Clone, Debug, PartialEq)]
pub struct Painted {
    pub text: String,
    pub bounds: Rect,
    pub visible: Rect,
    pub line_height: f32,
}

impl Painted {
    fn wrapped(&self) -> bool {
        self.bounds.height > self.line_height * 1.5
    }
}

/// The ellipsis a cut text ends in (`trunkr_ui::cut_text`).
const CUT: char = '…';

/// Where a pointer step on `wanted` acts among `painted` (paint order: the last on top): the
/// middle of where it shows in the topmost line that holds it, or in a row of lines painted side
/// by side (a terminal row painted in pieces by colour), or else of a cut line whose shown start
/// is the start of `wanted` (a cut name, which shows whole only on hover).
pub fn find(painted: &[Painted], wanted: &str) -> Option<(f32, f32)> {
    place(painted, wanted, false).or_else(|| place(painted, wanted, true))
}

/// Whether all of `wanted` shows: in one line or a row of them, inside what clips it, never as a
/// cut name's start (so a step can wait for a cut name's tooltip).
pub fn shows(painted: &[Painted], wanted: &str) -> bool {
    place(painted, wanted, false).is_some()
}

fn place(painted: &[Painted], wanted: &str, cut: bool) -> Option<(f32, f32)> {
    let wanted = wanted.trim();
    if wanted.is_empty() {
        return None;
    }
    let lines = painted.iter().rev().map(|p| (p.text.clone(), vec![p.clone()]));
    let rows = rows(painted).into_iter().rev();
    for (text, parts) in lines.chain(rows) {
        if let Some(at) = locate(&text, &parts, wanted, cut) {
            return Some(at);
        }
    }
    None
}

/// The middle of `wanted` within `text`, which `parts` painted from left to right, if all of it
/// can show; with `cut`, of a cut `text` whose shown start starts `wanted`.
fn locate(text: &str, parts: &[Painted], wanted: &str, cut: bool) -> Option<(f32, f32)> {
    let (start, len) = match text.find(wanted) {
        Some(at) if !cut => (text[..at].chars().count(), wanted.chars().count()),
        Some(_) => return None,
        None if !cut => return None,
        None => {
            // A cut text: what shows before the ellipsis starts `wanted`, a few letters at least.
            let shown = text.trim_end().strip_suffix(CUT)?.trim_end();
            let ok = shown.chars().count() >= 3 && wanted.starts_with(shown);
            if !ok {
                return None;
            }
            (0, text.chars().count())
        }
    };
    let first = parts.first()?;
    let last = parts.last()?;
    // Clipped to less than half its height, a row does not show.
    let shown = |p: &Painted| p.visible.height * 2.0 >= p.bounds.height.min(p.line_height);
    if !parts.iter().all(shown) {
        return None;
    }
    if first.wrapped() {
        // Rows of one line: where a word wraps to is not known, so its middle and all of it.
        let (b, v) = (first.bounds, first.visible);
        let whole = v.width * 2.0 >= b.width && v.height * 2.0 >= b.height;
        return whole.then(|| (v.x + v.width / 2.0, v.y + v.height / 2.0));
    }
    // Letters taken as evenly wide: close enough for the middle of a word.
    let total = text.chars().count().max(1) as f32;
    let (left, right) = (first.bounds.x, last.bounds.right());
    let x0 = left + (right - left) * start as f32 / total;
    let x1 = left + (right - left) * (start + len) as f32 / total;
    let (seen_left, seen_right) = (first.visible.x, last.visible.right());
    // Half a letter's slack: the even letters are a guess.
    let slack = (right - left) / total / 2.0;
    if x0 + slack < seen_left || x1 - slack > seen_right {
        return None;
    }
    let y = first.visible.y + first.visible.height / 2.0;
    Some(((x0.max(seen_left) + x1.min(seen_right)) / 2.0, y))
}

/// Lines painted side by side on one row, joined: a terminal row comes in pieces, one per colour.
fn rows(painted: &[Painted]) -> Vec<(String, Vec<Painted>)> {
    let mut sorted: Vec<&Painted> = painted.iter().filter(|p| !p.wrapped()).collect();
    // By row first (a fraction of a pixel apart is the same row), then from the left.
    let row = |p: &Painted| (p.bounds.y * 2.0).round() as i64;
    sorted.sort_by(|a, b| row(a).cmp(&row(b)).then(a.bounds.x.total_cmp(&b.bounds.x)));
    let mut rows: Vec<(String, Vec<Painted>)> = Vec::new();
    for p in sorted {
        let b = p.bounds;
        let joins = rows.last().and_then(|(_, parts)| parts.last()).is_some_and(|last| {
            let gap = b.x - last.bounds.right();
            row(p) == row(last)
                && (b.height - last.bounds.height).abs() < 0.5
                && gap > -0.5
                && gap < b.height
        });
        if joins {
            let (text, parts) = rows.last_mut().expect("joins needs a row");
            let last = parts.last().expect("a row has a part");
            // A gap of about a letter or more is a blank between the pieces.
            if b.x - last.bounds.right() > b.height * 0.3 {
                text.push(' ');
            }
            text.push_str(&p.text);
            parts.push(p.clone());
        } else {
            rows.push((p.text.clone(), vec![p.clone()]));
        }
    }
    rows.retain(|(_, parts)| parts.len() > 1);
    rows
}

/// A step's result line: `ok   3 click "Settings"` or `FAIL 4 wait "Done" 20s: not within 20 s`.
pub fn result_line(line: &Line, outcome: &Result<(), String>) -> String {
    match outcome {
        Ok(()) => format!("ok   {} {}", line.number, line.source),
        Err(why) => format!("FAIL {} {}: {why}", line.number, line.source),
    }
}

/// How long a whole run may take at most: what every step may take (its limits, a text's
/// [`FIND_LIMIT`], its keys) and a margin per step and for the start, so a run that hangs anyway
/// is ended.
pub fn run_limit(lines: &[Line]) -> Duration {
    let finds = |targets: &[&Target]| {
        FIND_LIMIT * targets.iter().filter(|t| matches!(t, Target::Text(_))).count() as u32
    };
    let step = |step: &Step| match step {
        Step::Wait(_, limit) | Step::Gone(_, limit) | Step::Pause(limit) => *limit,
        Step::See(_) => SEE_LIMIT,
        Step::Keys(keys) => keys.iter().filter_map(|k| key_wait(k).ok()).sum(),
        Step::Type(text) => {
            let chars = text.chars().count() + VALUE_MAX * value_names(text).len();
            VALUE_LIMIT + TYPE_PAUSE * chars as u32
        }
        Step::Click(_, target) | Step::Hover(target) => finds(&[target]),
        Step::Drag(from, to, held) => {
            let picture = held.as_ref().map_or(Duration::ZERO, |_| PICTURE_LIMIT);
            finds(&[from, to]) + Duration::from_secs(1) + picture
        }
        Step::Picture(_) => PICTURE_LIMIT,
        Step::Action(_) => ACTION_LIMIT,
    };
    let margin = Duration::from_secs(5);
    lines.iter().map(|l| step(&l.step) + margin).sum::<Duration>() + Duration::from_secs(60)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row of text, all of it showing.
    fn painted(text: &str, x: f32, y: f32, width: f32) -> Painted {
        let bounds = Rect { x, y, width, height: 16.0 };
        Painted { text: text.into(), bounds, visible: bounds, line_height: 16.0 }
    }

    /// `p` with only `visible` of it inside what clips it.
    fn clipped(mut p: Painted, visible: Rect) -> Painted {
        p.visible = visible;
        p
    }

    #[test]
    fn every_step_reads_with_its_line() {
        let script = r#"
            # a comment
            action workspace::SetTheme={"id":"light"}
            keys ctrl-shift-a, wait:200 ,escape
            type "max@example.test {code}"
            click "Set # tings"   # the # inside quotes stays
            right-click 12,34.5
            double-click "a \"quoted\" name"
            hover "long name"
            drag "Tab 1" to 300,10 picture held
            wait "Done" 20s
            wait "Ready"
            see "Done"
            gone "Loading" 500ms
            pause 1.5s
            picture after-settings
        "#;
        let lines = parse(script).unwrap();
        let steps: Vec<Step> = lines.iter().map(|l| l.step.clone()).collect();
        let text = |s: &str| Target::Text(s.into());
        assert_eq!(
            steps,
            vec![
                Step::Action(r#"workspace::SetTheme={"id":"light"}"#.into()),
                Step::Keys(vec!["ctrl-shift-a".into(), "wait:200".into(), "escape".into()]),
                Step::Type("max@example.test {code}".into()),
                Step::Click(Click::Left, text("Set # tings")),
                Step::Click(Click::Right, Target::Point(12.0, 34.5)),
                Step::Click(Click::Double, text(r#"a "quoted" name"#)),
                Step::Hover(text("long name")),
                Step::Drag(text("Tab 1"), Target::Point(300.0, 10.0), Some("held".into())),
                Step::Wait("Done".into(), Duration::from_secs(20)),
                Step::Wait("Ready".into(), DEFAULT_LIMIT),
                Step::See("Done".into()),
                Step::Gone("Loading".into(), Duration::from_millis(500)),
                Step::Pause(Duration::from_millis(1500)),
                Step::Picture("after-settings".into()),
            ]
        );
        assert_eq!(lines[0].number, 3);
        assert_eq!(lines[3].source, r#"click "Set # tings""#);
    }

    #[test]
    fn a_typed_text_takes_the_values_it_names() {
        let value = |name: &str| (name == "reset-code").then(|| "123456".to_owned());
        assert_eq!(fill("code {reset-code}.", value), Ok("code 123456.".into()));
        assert_eq!(value_names("{a} and {reset-code}"), vec!["a", "reset-code"]);
        // Any other brace is typed as it is.
        assert_eq!(fill("{} {X} {a b} {", value), Ok("{} {X} {a b} {".into()));
        assert_eq!(fill("{reset-code}{later}", value), Err("later".into()));
        assert!(parse("type \"x\" y").unwrap_err().contains("unexpected"));
    }

    #[test]
    fn a_line_that_is_no_step_names_its_line() {
        let fails = |script: &str| parse(script).unwrap_err();
        assert_eq!(fails("click \"x\"\nfly away"), "line 2: unknown step `fly`");
        assert!(fails("wait \"Done\" forever").starts_with("line 1: a time needs ms or s"));
        assert!(fails("wait \"Done\" 3600s").starts_with("line 1: a time from 0 to 300 s"));
        assert!(fails("click \"open").contains("closing"));
        assert!(fails("click").contains("expected"));
        assert!(fails("drag \"a\" \"b\"").contains("`to`"));
        assert!(fails("picture ../x").contains("picture needs"));
        assert!(fails("see \"a\" extra").contains("unexpected"));
        assert!(fails("keys a, wait:soon").contains("wait:<ms>"));
        assert!(fails("keys wait:3600000").contains("at most 300 s"));
        assert_eq!(fails("# only a comment\n\n"), "no steps");
    }

    #[test]
    fn a_text_is_found_in_the_middle_of_its_line_and_the_topmost_wins() {
        let lines =
            [painted("Settings", 100.0, 10.0, 80.0), painted("Settings", 400.0, 300.0, 80.0)];
        // The later one was painted over the first: a dialog over the window.
        assert_eq!(find(&lines, "Settings"), Some((440.0, 308.0)));
        // A word inside a longer line: its own middle, letters taken as evenly wide.
        let line = [painted("Open Settings", 0.0, 0.0, 130.0)];
        let (x, _) = find(&line, "Settings").unwrap();
        assert!((x - 90.0).abs() < 0.01, "{x}");
        assert_eq!(find(&line, "Gone"), None);
        assert!(!shows(&line, "  "));
    }

    #[test]
    fn what_is_clipped_does_not_show() {
        // A line in a list scrolled half out of its box: the part that is out does not show.
        let line = clipped(
            painted("first second", 0.0, 0.0, 120.0),
            Rect { x: 0.0, y: 0.0, width: 60.0, height: 16.0 },
        );
        assert!(shows(std::slice::from_ref(&line), "first"));
        assert!(!shows(std::slice::from_ref(&line), "second"));
        assert!(!shows(std::slice::from_ref(&line), "first second"));
        // A word is clicked where it is in the whole line, not in the part that shows.
        let (x, _) = find(&[line], "first").unwrap();
        assert!((x - 25.0).abs() < 0.01, "{x}");
        // Clipped to a sliver of its height: not shown.
        let sliver = clipped(
            painted("bottom", 0.0, 100.0, 60.0),
            Rect { x: 0.0, y: 100.0, width: 60.0, height: 3.0 },
        );
        assert!(!shows(&[sliver], "bottom"));
    }

    #[test]
    fn a_wrapped_line_is_found_whole_at_its_middle() {
        // A tooltip's text wrapped onto two rows of 16 px.
        let bounds = Rect { x: 50.0, y: 170.0, width: 260.0, height: 32.0 };
        let tip = Painted {
            text: "A workspace whose name is far too long".into(),
            bounds,
            visible: bounds,
            line_height: 16.0,
        };
        assert_eq!(find(std::slice::from_ref(&tip), "far too long"), Some((180.0, 186.0)));
        // Wrapped rows never join with others into a row.
        let beside = painted("x", 310.0, 170.0, 10.0);
        assert!(!shows(&[tip, beside], "long x"));
    }

    #[test]
    fn a_terminal_row_painted_in_pieces_is_found_whole() {
        // `helper: 3 files` with `3` in another colour: three pieces side by side.
        let row = [
            painted("helper:", 0.0, 40.0, 70.0),
            painted("3", 80.0, 40.0, 10.0),
            painted("files", 100.0, 40.0, 50.0),
            painted("other row", 0.0, 60.0, 90.0),
        ];
        let (x, y) = find(&row, "helper: 3 files").unwrap();
        assert_eq!(y, 48.0);
        assert!(x > 60.0 && x < 90.0, "{x}");
        // Pieces of different rows never join, and a fraction of a pixel is the same row.
        assert!(!shows(&row, "files other"));
        let uneven = [painted("ab", 0.0, 40.2, 20.0), painted("cd", 20.0, 39.9, 20.0)];
        assert!(shows(&uneven, "abcd"));
    }

    #[test]
    fn a_cut_name_is_found_by_its_start_but_shows_only_whole() {
        let cut = [painted("my-very-long-work…", 10.0, 10.0, 120.0)];
        assert_eq!(find(&cut, "my-very-long-workspace-name"), Some((70.0, 18.0)));
        assert_eq!(find(&cut, "your-very-long-workspace"), None);
        // Too little left to tell names apart.
        assert_eq!(find(&[painted("my…", 0.0, 0.0, 20.0)], "my-workspace"), None);
        // A wait for the whole name waits for its tooltip.
        assert!(!shows(&cut, "my-very-long-workspace-name"));
        let hovered = [cut[0].clone(), painted("my-very-long-workspace-name", 10.0, 40.0, 200.0)];
        assert!(shows(&hovered, "my-very-long-workspace-name"));
        // A whole match wins over a cut one wherever it was painted.
        assert_eq!(find(&hovered, "my-very-long-workspace-name"), Some((110.0, 48.0)));
    }

    #[test]
    fn a_result_line_names_the_step_and_why_it_failed() {
        let line = parse("wait \"Done\" 2s").unwrap().remove(0);
        assert_eq!(result_line(&line, &Ok(())), "ok   1 wait \"Done\" 2s");
        assert_eq!(
            result_line(&line, &Err("not within 2 s".into())),
            "FAIL 1 wait \"Done\" 2s: not within 2 s"
        );
    }

    #[test]
    fn a_run_is_bounded_by_what_its_steps_may_take() {
        let lines = parse(
            "wait \"a\" 20s\nclick 1,1\npause 1s\nkeys a, wait:30000\nhover \"b\"\ndrag \"c\" to 3,4\n\
             picture p\naction workspace::NewTab",
        )
        .unwrap();
        let steps = 20.0 + 0.0 + 1.0 + (0.15 + 30.0) + 5.0 + (5.0 + 1.0) + 10.0 + 2.0;
        let want = Duration::from_secs_f64(steps + 5.0 * 8.0 + 60.0);
        assert_eq!(run_limit(&lines), want);
    }
}
