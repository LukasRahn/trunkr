//! What the two pages of WebKit share, macOS's ([`super::page`] there) and Linux's: their questions
//! ([`ask_permissions`]), the rows their menus keep ([`in_groups`]), the names of their keys, the
//! part of a page a picture has, the file a download goes into, and what is heard of a page's
//! console. Nothing here calls an engine, so its tests run on Windows too.

// Windows' page has its own of all this: here is only what a test there runs.
#![cfg_attr(windows, allow(dead_code))]

use std::path::PathBuf;
use std::rc::Rc;

use trunkr_core::browser_pane::is_here;
use trunkr_core::page_asks::{Answer, Ask, Permission, clean_line, origin_of};
use trunkr_core::page_downloads::download_name;

use super::guard::{Guard, PageAct};
use super::page_menu;

/// The app's own world in a page: it shares the page's elements, not its variables.
pub const WORLD: &str = "trunkr";
/// Hears what goes wrong in a page, from its start.
pub const HEARD: &str = include_str!("heard.js");
/// What [`HEARD`] has, as [`heard`] reads it.
pub const READ_HEARD: &str = "JSON.stringify(globalThis.trunkrHeard ?? [])";
/// What of a page's console that is.
pub const CONSOLE: &str = "only uncaught errors and files that did not load";
/// Selects nothing: a search begins at the page's top then.
pub const UNSELECT: &str = "getSelection()?.removeAllRanges()";

/// How many lines of the console are read, the last ones, and how much of each, in characters.
const LINES: usize = 100;
const LINE: usize = 2000;
/// The longest side of a picture, in its own pixels.
pub const PICTURE_MAX: f64 = 1600.0;
/// What a picture has around an element, in CSS pixels.
const AROUND: f64 = 16.0;

/// The expression `js` as the body of an async function that returns its value, or what its promise
/// ends with: WebKit calls one in a world of the app's. Only a text is one, else the call fails.
pub fn body(js: &str) -> String {
    format!(
        "const trunkrSaid = await (\n{js}\n);\n\
         if (typeof trunkrSaid !== \"string\") throw new Error(\"no text\");\n\
         return trunkrSaid;"
    )
}

/// The console's lines in the answer to [`READ_HEARD`].
pub fn heard(answer: Option<String>) -> Vec<String> {
    let lines: Vec<String> =
        answer.and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default();
    let last = lines.len().saturating_sub(LINES);
    lines.into_iter().skip(last).map(|line| line.chars().take(LINE).collect()).collect()
}

/// The origin an engine names in parts, as [`origin_of`] writes one; `port` is 0 for the scheme's
/// own.
pub fn origin_in_parts(scheme: &str, host: &str, port: i64) -> String {
    let bare_v6 = host.contains(':') && !host.starts_with('[');
    let host = if bare_v6 { format!("[{host}]") } else { host.to_owned() };
    let port = if port > 0 { format!(":{port}") } else { String::new() };
    origin_of(&format!("{scheme}://{host}{port}/"))
}

/// The server at `origin` wants a user and a password. The question for it, where that is the
/// page's own server: a picture's or a frame's could pass for it.
pub fn login(guard: &Guard, origin: String, realm: Option<&str>, again: bool) -> Option<Ask> {
    let own = !origin.is_empty() && origin == origin_of(&guard.under_way());
    own.then(|| Ask::Login { origin, realm: clean_line(realm.unwrap_or_default()), again })
}

/// Asks for `kinds`, one after the other, over a connection nobody reads along on; `told` hears
/// whether the user allowed them all. None is a no.
pub fn ask_permissions(
    guard: &Rc<Guard>,
    origin: String,
    kinds: &'static [Permission],
    told: impl FnOnce(bool) + 'static,
) {
    let safe = origin.starts_with("https:") || is_here(&origin);
    if kinds.is_empty() || !safe {
        return told(false);
    }
    ask_rest(guard.clone(), origin, kinds, Box::new(told));
}

fn ask_rest(
    guard: Rc<Guard>,
    origin: String,
    kinds: &'static [Permission],
    told: Box<dyn FnOnce(bool)>,
) {
    let Some((kind, rest)) = kinds.split_first() else { return told(true) };
    let page = origin_of(&guard.page());
    let ask = Ask::Permission { origin: origin.clone(), page, kind: *kind };
    let next = guard.clone();
    guard.ask_user(ask, false, move |answer| match answer == Answer::Yes {
        true => ask_rest(next, origin, rest, told),
        false => told(false),
    });
}

/// Whether a server sends its file to be kept and not shown, by its `Content-Disposition`.
pub fn is_attachment(disposition: Option<&str>) -> bool {
    let kind = disposition.and_then(|d| d.split(';').next()).unwrap_or_default();
    kind.trim().eq_ignore_ascii_case("attachment")
}

/// The file a download goes into, by the name the page suggests: a new one in the user's folder.
pub fn file_for(suggested: &str) -> Option<PathBuf> {
    let folder = trunkr_config::paths::download_dir()?;
    if let Err(e) = std::fs::create_dir_all(&folder) {
        log::warn!("browser pane: no folder for downloads: {e}");
        return None;
    }
    let name = download_name(suggested, |name| folder.join(name).exists());
    Some(folder.join(name))
}

/// A row of the menu of a right-click. The engine shows it: one of the app's would hide the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    /// The link under the mouse, in a tab of the pane's place.
    Tab,
    /// The link, in the system's browser.
    Browser,
    CopyLink,
    CopyPictureAddress,
    Engine(PageAct),
}

/// The rows in their order; a line stands between two groups.
const GROUPS: [&[Row]; 6] = [
    &[Row::Tab, Row::Browser, Row::CopyLink],
    &[Row::Engine(PageAct::CopyPicture), Row::CopyPictureAddress],
    &[Row::Engine(PageAct::Undo), Row::Engine(PageAct::Redo)],
    &[
        Row::Engine(PageAct::Cut),
        Row::Engine(PageAct::Copy),
        Row::Engine(PageAct::Paste),
        Row::Engine(PageAct::SelectAll),
    ],
    &[Row::Engine(PageAct::Back), Row::Engine(PageAct::Forward), Row::Engine(PageAct::Reload)],
    &[Row::Engine(PageAct::Inspect)],
];

impl Row {
    /// What it says, in the app's language: the engine's words are in the system's.
    pub fn label(self) -> &'static str {
        match self {
            Row::Tab => "Open link in new tab",
            Row::Browser => "Open link in your browser",
            Row::CopyLink => "Copy link",
            Row::CopyPictureAddress => "Copy image address",
            Row::Engine(act) => page_menu::label(act).0,
        }
    }
}

/// What the engine offers of the rows, in their order and without a group that has none.
pub fn in_groups<T>(offers: Vec<(Row, T)>) -> Vec<Vec<T>> {
    let mut offers: Vec<(Row, Option<T>)> =
        offers.into_iter().map(|(row, item)| (row, Some(item))).collect();
    let mut of = |row: &Row| offers.iter_mut().find(|(r, _)| r == row).and_then(|o| o.1.take());
    let groups = GROUPS.iter().map(|rows| rows.iter().filter_map(&mut of).collect::<Vec<T>>());
    groups.filter(|group| !group.is_empty()).collect()
}

/// Where the search in a page stands: WebKitGTK says how many matches there are, not which one it
/// selected.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Default)]
pub struct Matches {
    text: String,
    /// Steps from the first, back below 0.
    steps: i64,
}

#[cfg(any(target_os = "linux", test))]
impl Matches {
    /// `text` is looked for. Whether it is a new one, which begins at the page's top; else it goes
    /// on to the next one, or the one before.
    pub fn look(&mut self, text: &str, forward: bool) -> bool {
        let new = self.text != text;
        if new {
            *self = Matches { text: text.to_owned(), steps: 0 };
        } else {
            self.steps += if forward { 1 } else { -1 };
        }
        new
    }

    /// Which one of `of` is selected, from 1.
    pub fn at(&self, of: usize) -> usize {
        self.steps.rem_euclid(of.max(1) as i64) as usize + 1
    }
}

/// The part of a view (`view` wide and high, in CSS pixels) that a picture has: `at` (left, top,
/// width, height) with a little around it, or all. `None` where the view shows nothing of it.
pub fn region(at: Option<[f64; 4]>, view: [f64; 2]) -> Option<[f64; 4]> {
    let [x, y, w, h] = at.unwrap_or([0.0, 0.0, view[0], view[1]]);
    let around = if at.is_some() { AROUND } else { 0.0 };
    let (left, top) = ((x - around).max(0.0), (y - around).max(0.0));
    let (right, bottom) = ((x + w + around).min(view[0]), (y + h + around).min(view[1]));
    (right - left >= 1.0 && bottom - top >= 1.0).then_some([left, top, right - left, bottom - top])
}

/// The PNG of [`region`] in what cairo drew of the view: 32 bits a pixel, `stride` bytes a row,
/// `size` in its own pixels.
#[cfg(any(target_os = "linux", test))]
pub fn png(
    pixels: &[u8],
    stride: usize,
    size: [u32; 2],
    view: [f64; 2],
    at: Option<[f64; 4]>,
) -> Option<Vec<u8>> {
    use image::{ImageFormat, Rgb, RgbImage, imageops};

    let [x, y, w, h] = region(at, view)?;
    let scale = f64::from(size[0]) / view[0];
    let edge = |n: f64, most: u32| ((n * scale).round() as u32).min(most);
    let (left, top) = (edge(x, size[0]), edge(y, size[1]));
    let (right, bottom) = (edge(x + w, size[0]), edge(y + h, size[1]));
    let (width, height) = (right.checked_sub(left)?, bottom.checked_sub(top)?);
    if width == 0 || height == 0 {
        return None;
    }
    let mut picture = RgbImage::from_fn(width, height, |x, y| {
        let from = (top + y) as usize * stride + (left + x) as usize * 4;
        let pixel = pixels.get(from..from + 4).and_then(|p| p.try_into().ok()).unwrap_or_default();
        let [_, r, g, b] = u32::from_ne_bytes(pixel).to_be_bytes();
        Rgb([r, g, b])
    });
    let longest = f64::from(width.max(height));
    if longest > PICTURE_MAX {
        let fits = |n: u32| ((f64::from(n) * PICTURE_MAX / longest).round() as u32).max(1);
        picture = imageops::thumbnail(&picture, fits(width), fits(height));
    }
    let mut out = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// A key's name as gpui has it on X11: `keysym` is the key's in X, `typed` the character it is with
/// what is held. A Shift that is in the character is none any more.
#[cfg(any(target_os = "linux", test))]
pub fn x_key(keysym: &str, typed: Option<char>, shift: &mut bool) -> String {
    let (name, pad) = match keysym.strip_prefix("KP_") {
        Some(name) => (name, true),
        None => (keysym, false),
    };
    match name {
        "Return" => return "enter".into(),
        "Prior" | "Page_Up" => return "pageup".into(),
        "Next" | "Page_Down" => return "pagedown".into(),
        "ISO_Left_Tab" => return "tab".into(),
        "space" => return "space".into(),
        _ => {}
    }
    match typed.filter(|c| c.is_ascii_graphic() && !pad) {
        Some(c) => {
            *shift &= c.is_ascii_alphabetic();
            c.to_ascii_lowercase().into()
        }
        None => name.to_lowercase(),
    }
}

/// A key's name as gpui has it on macOS, by the character AppKit gives it, for one that types none.
#[cfg(any(target_os = "macos", test))]
pub fn mac_key(character: char) -> Option<String> {
    let name = match u32::from(character) {
        0x20 => "space",
        0x09 | 0x19 => "tab",
        0x0d | 0x03 => "enter",
        0x7f => "backspace",
        0x1b => "escape",
        0xf700 => "up",
        0xf701 => "down",
        0xf702 => "left",
        0xf703 => "right",
        n @ 0xf704..=0xf726 => return Some(format!("f{}", n - 0xf703)),
        0xf728 => "delete",
        0xf729 => "home",
        0xf72b => "end",
        0xf72c => "pageup",
        0xf72d => "pagedown",
        // The key is Insert on a PC's keyboard.
        0xf746 => "insert",
        _ => return None,
    };
    Some(name.into())
}

/// The key that types `plain`, and `shifted` with Shift, as gpui names it on macOS: Shift stays one
/// beside a letter, and is in any other character.
#[cfg(any(target_os = "macos", test))]
pub fn with_shift(plain: char, shifted: char, shift: &mut bool) -> char {
    if !*shift || plain.is_ascii_lowercase() {
        return plain;
    }
    *shift = false;
    shifted
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::super::guard::{Known, Loads, PageEvent, Redirect};
    use super::*;
    use trunkr_core::browser_pane::Zone;
    use trunkr_core::page_asks::AskId;

    fn on(url: &str) -> (Rc<Guard>, async_channel::Receiver<PageEvent>) {
        let (tx, events) = async_channel::unbounded();
        let guard = Guard::new(Known::default(), &Loads::new().0, tx);
        guard.ask(url, Zone::Web);
        assert!(guard.top(url, Redirect::No, false));
        guard.committed(true);
        (guard, events)
    }

    fn asked(events: &async_channel::Receiver<PageEvent>) -> Option<(AskId, String)> {
        std::iter::from_fn(|| events.try_recv().ok()).find_map(|event| match event {
            PageEvent::Ask(id, ask, _) => Some((id, ask.line())),
            _ => None,
        })
    }

    /// Camera and microphone are two questions, and the second one is not asked after a no.
    #[test]
    fn two_permissions_are_asked_one_after_the_other() {
        const BOTH: &[Permission] = &[Permission::Camera, Permission::Microphone];
        let (guard, events) = on("https://meet.example/a");
        let heard: Rc<RefCell<Vec<bool>>> = Rc::default();
        let ask = |origin: &str, kinds| {
            let heard = heard.clone();
            ask_permissions(&guard, origin.into(), kinds, move |yes| heard.borrow_mut().push(yes));
        };
        ask("https://meet.example", BOTH);
        let (id, line) = asked(&events).expect("the camera");
        assert_eq!(line, "meet.example wants to use your camera");
        guard.answer(id, Answer::Yes);
        assert!(heard.borrow().is_empty());
        let (id, line) = asked(&events).expect("the microphone");
        assert_eq!(line, "meet.example wants to use your microphone");
        guard.answer(id, Answer::Yes);
        assert_eq!(*heard.borrow(), [true]);

        ask("https://meet.example", BOTH);
        let (id, _) = asked(&events).expect("the camera");
        guard.answer(id, Answer::No);
        assert_eq!(*heard.borrow(), [true, false]);
        // Over plain http, or of a kind nobody is asked about.
        ask("http://meet.example", BOTH);
        ask("https://meet.example", &[]);
        assert!(asked(&events).is_none());
        assert_eq!(*heard.borrow(), [true, false, false, false]);
        // The page goes: a no, and no further question.
        ask("https://meet.example", BOTH);
        asked(&events).expect("the camera");
        guard.no_more();
        assert!(asked(&events).is_none());
        assert_eq!(heard.borrow().len(), 5);
    }

    #[test]
    fn only_the_pages_own_server_asks_for_a_password() {
        let (guard, _events) = on("https://intra.example:8443/a");
        let origin = origin_in_parts("https", "intra.example", 8443);
        let ask = login(&guard, origin, Some("Staging \u{202e}"), true).expect("a question");
        assert_eq!(ask.line(), "Sign in to intra.example:8443");
        assert!(matches!(ask, Ask::Login { realm, again: true, .. } if realm == "Staging"));
        assert!(login(&guard, origin_in_parts("https", "ads.example", 0), None, false).is_none());
        assert!(login(&guard, origin_in_parts("", "", 0), None, false).is_none());
        assert_eq!(origin_in_parts("https", "a.example", 443), "https://a.example");
        assert_eq!(origin_in_parts("http", "::1", 3000), "http://[::1]:3000");
    }

    #[test]
    fn a_menu_keeps_the_known_rows_in_the_apps_order() {
        let (copy, back) = (Row::Engine(PageAct::Copy), Row::Engine(PageAct::Back));
        let offers = vec![(back, 1), (copy, 2), (Row::CopyLink, 3), (Row::Tab, 4)];
        assert_eq!(in_groups(offers), [vec![4, 3], vec![2], vec![1]]);
        assert!(in_groups(Vec::<(Row, u8)>::new()).is_empty());
        assert_eq!((copy.label(), Row::CopyLink.label()), ("Copy", "Copy link"));
    }

    #[test]
    fn the_matches_are_counted_from_the_first() {
        let mut matches = Matches::default();
        assert!(matches.look("a", true));
        assert_eq!(matches.at(3), 1);
        assert!(!matches.look("a", true) && !matches.look("a", true));
        assert_eq!(matches.at(3), 3);
        assert!(!matches.look("a", true));
        assert_eq!(matches.at(3), 1, "round the page's end");
        assert!(!matches.look("a", false));
        assert_eq!(matches.at(3), 3);
        assert!(matches.look("ab", false));
        assert_eq!(matches.at(2), 1);
    }

    #[test]
    fn a_picture_has_what_the_view_shows_of_an_element() {
        assert_eq!(region(None, [800.0, 600.0]), Some([0.0, 0.0, 800.0, 600.0]));
        let part = region(Some([10.0, 100.0, 50.0, 20.0]), [800.0, 600.0]);
        assert_eq!(part, Some([0.0, 84.0, 76.0, 52.0]));
        assert_eq!(region(Some([0.0, 700.0, 50.0, 20.0]), [800.0, 600.0]), None);

        // A view of 40 x 20 on a screen with two pixels for each of the page's, blue with one red
        // pixel, a row longer than it shows.
        let (size, stride) = ([80u32, 40u32], 84 * 4);
        let mut pixels: Vec<u8> = 0xff00_00ffu32.to_ne_bytes().repeat(84 * 40);
        pixels[stride + 4..stride + 8].copy_from_slice(&0xffff_0000u32.to_ne_bytes());
        let read = |png: Vec<u8>| image::load_from_memory(&png).expect("a PNG").into_rgb8();
        let all = read(png(&pixels, stride, size, [40.0, 20.0], None).expect("a picture"));
        assert_eq!(all.dimensions(), (80, 40));
        assert_eq!(all.get_pixel(1, 1).0, [255, 0, 0]);
        assert_eq!(all.get_pixel(2, 1).0, [0, 0, 255]);
        let part = png(&pixels, stride, size, [40.0, 20.0], Some([30.0, 18.0, 2.0, 2.0]));
        assert_eq!(read(part.expect("a picture")).dimensions(), (52, 36));

        // One wider than a picture may be keeps its shape.
        let wide = 0xffff_ffffu32.to_ne_bytes().repeat(3200 * 10);
        let wide = png(&wide, 3200 * 4, [3200, 10], [3200.0, 10.0], None).expect("a picture");
        assert_eq!(read(wide).dimensions(), (1600, 5));
    }

    #[test]
    fn a_key_is_named_as_gpui_names_it() {
        let x = |keysym: &str, typed, mut shift: bool| (x_key(keysym, typed, &mut shift), shift);
        assert_eq!(x("K", Some('K'), true), ("k".into(), true));
        assert_eq!(x("plus", Some('+'), true), ("+".into(), false));
        assert_eq!(x("Page_Up", None, true), ("pageup".into(), true));
        assert_eq!(x("ISO_Left_Tab", None, true), ("tab".into(), true));
        assert_eq!(x("Return", Some('\r'), false), ("enter".into(), false));
        assert_eq!(x("KP_Add", Some('+'), false), ("add".into(), false));
        assert_eq!(x("F5", None, true), ("f5".into(), true));
        assert_eq!(x("Left", None, false), ("left".into(), false));

        assert_eq!(mac_key('\u{f708}').as_deref(), Some("f5"));
        assert_eq!(mac_key('\u{f702}').as_deref(), Some("left"));
        assert_eq!(mac_key('k'), None);
        let mac = |plain, shifted, mut shift: bool| (with_shift(plain, shifted, &mut shift), shift);
        assert_eq!(mac('x', 'X', true), ('x', true));
        assert_eq!(mac('=', '+', true), ('+', false));
        assert_eq!(mac('[', '{', false), ('[', false));
    }

    #[test]
    fn a_file_and_a_console_are_read_from_a_hostile_word() {
        assert!(is_attachment(Some("Attachment; filename=\"a.pdf\"")));
        assert!(!is_attachment(Some("inline; filename=attachment")) && !is_attachment(None));
        assert_eq!(heard(Some("[\"error: a\",\"error: b\"]".into())), ["error: a", "error: b"]);
        assert!(heard(Some("{\"a\":1}".into())).is_empty() && heard(None).is_empty());
        let many: Vec<String> = (0..150).map(|n| format!("{n}{}", "x".repeat(3000))).collect();
        let lines = heard(serde_json::to_string(&many).ok());
        assert_eq!((lines.len(), lines[0].chars().count()), (100, LINE));
        assert!(lines[99].starts_with("149x"));
        // A comment before the expression, as `pick.js` has one, does not cut it off.
        assert!(body("// a\n(1)").starts_with("const trunkrSaid = await (\n// a\n(1)\n);\n"));
    }
}
