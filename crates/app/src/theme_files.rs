//! The themes folder (#815): `<data folder>/themes/`, with the guide for agents (`AGENTS.md`)
//! and what is wrong with its files (`PROBLEMS.txt`), looked at once a second. A file read good
//! is offered in Settings; a newer version of it that is broken leaves its last good one in
//! place. Which file is in use is the device-local `settings.themeFile`; the workspace follows
//! a change of it (`Workspace::follow_theme_files`). Every good save and every delete of a file
//! with a plain name goes into its history (`crate::theme_history`, #943).

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use std::{fs, io};

use gpui::{App, BorrowAppContext, Global};
use serde_json::Value;
use trunkr_config::atomic::write_atomic;
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::palette::ThemeId;
use trunkr_core::theme_file::{self, MAX_BYTES, Palette, Parsed, Problem, ThemeFile};
use trunkr_core::theme_history::{BURST_MS, Kind, is_plain_name};
use trunkr_core::theme_ours;
use trunkr_core::theme_style::{Bytes, MAX_IMAGE_BYTES, MAX_IMAGE_SIDE, Style};
use trunkr_core::theme_system::Pick;

use crate::theme_history::listed;

/// The folder in the data folder.
pub const FOLDER: &str = "themes";
/// The device-local setting: the id of the theme file in use.
pub const SETTING: &str = "themeFile";
/// Device-local too: nobody picked the theme file in use, a new start did ([`start_new`]).
pub const UNPICKED: &str = "themeFileUnpicked";
const GUIDE: &str = "AGENTS.md";
const PROBLEMS: &str = "PROBLEMS.txt";
const WATCH_EVERY: Duration = Duration::from_secs(1);
/// The warning of a file whose name is not plain (#943).
const NOT_PLAIN: &str = "not a plain name (letters, digits, space, - _ .): no history and no sync";

/// A file's size and time: a change of either reads it again.
// shortcut: a save of the same size within one tick of a coarse clock (FAT, exFAT, HFS+) is read
// only with the next save; add the content's hash if a theme on such a disk is seen to stick.
type Stamp = (u64, Option<SystemTime>);
/// Every file's problems by id, as a look found them: refused or not, and the warnings.
type Problems = BTreeMap<String, (Result<(), Problem>, Vec<Problem>)>;

/// The theme files as last read.
#[derive(Clone, Default)]
pub struct Look {
    /// Each file's last good version, by id.
    pub good: BTreeMap<String, ThemeFile>,
    /// Every file in the folder, by id: refused or not, and its warnings.
    pub problems: Problems,
    /// The text of each file this look read good, for its history; never carried to the next.
    pub(crate) fresh: BTreeMap<String, String>,
    stamps: BTreeMap<String, Stamp>,
}

impl Look {
    /// The ids an agent is told of: those read good, but none that is no longer offered, unless it
    /// is the one in use.
    pub fn offered(&self, in_use: Option<&str>) -> Vec<&str> {
        let ids = self.good.keys().map(String::as_str);
        ids.filter(|id| Some(*id) == in_use || !theme_ours::is_retired(id)).collect()
    }
}

/// The themes folder as the app knows it.
pub struct ThemeFiles {
    /// `None` without a data folder: then there are only the built-in themes.
    pub dir: Option<PathBuf>,
    /// `<data>/history/themes` (#943), beside `dir`.
    pub history: Option<PathBuf>,
    pub look: Look,
    /// The ids the last look read again or found gone.
    pub changed: Vec<String>,
}

impl Global for ThemeFiles {}

impl ThemeFiles {
    /// How wide the main lines are in the theme file `id` (`style.borderWidth`, else 1).
    pub fn line(&self, id: Option<&str>) -> f32 {
        let file = id.and_then(|id| self.look.good.get(id));
        file.and_then(|file| file.style.border_width).unwrap_or(1.0)
    }

    /// What to start in: the theme file `in_use` when it is good, else the built-in `builtin`.
    pub fn startup_palette(
        &self,
        in_use: Option<&str>,
        builtin: ThemeId,
    ) -> (Palette, Option<String>) {
        match in_use.and_then(|id| Some((id, self.look.good.get(id)?))) {
            Some((id, file)) => (file.palette, Some(id.to_owned())),
            None => (Palette::builtin(builtin), None),
        }
    }
}

/// `<data folder>/themes`.
pub fn folder(cx: &App) -> Option<PathBuf> {
    cx.try_global::<ThemeFiles>().and_then(|f| f.dir.clone())
}

/// The id of the theme file in use on this device (`settings.themeFile`).
pub fn in_use(cx: &App) -> Option<String> {
    crate::config::setting_value(cx, SETTING).and_then(Value::as_str).map(str::to_owned)
}

/// Makes `id` the theme file in use on this device, or with `None` ends it; saved at once.
pub fn set_in_use(cx: &mut App, id: Option<&str>) {
    crate::config::update(cx, |config| {
        let mut next = config.clone();
        if let Some(settings) = next.get_mut("settings").and_then(Value::as_object_mut) {
            match id {
                Some(id) => settings.insert(SETTING.into(), id.into()),
                None => settings.shift_remove(SETTING),
            };
            settings.shift_remove(UNPICKED);
        }
        next
    });
}

/// A start on a device that has no config yet: the first theme of the collection, its night where
/// the system is dark, saved as the one in use here, and from then on it follows the system. Any
/// other start keeps the theme it had. The synced theme is not touched: other devices keep theirs,
/// and one that a sync brings wins here ([`is_unpicked`]).
pub fn start_new(dark: bool, cx: &mut App) -> Option<(Palette, String)> {
    let id = theme_ours::first(dark);
    let palette = cx.try_global::<ThemeFiles>()?.look.good.get(id)?.palette;
    set_in_use(cx, Some(id));
    crate::config::set_setting(cx, UNPICKED, true.into());
    crate::theme_system::begin(Pick::File(id.to_owned()), dark, false, cx);
    Some((palette, id.to_owned()))
}

/// Whether the theme file in use is a new start's, picked by nobody.
pub fn is_unpicked(cx: &App) -> bool {
    crate::config::setting_value(cx, UNPICKED).and_then(Value::as_bool) == Some(true)
}

/// The id `settings.themeFile` names in `settings`, before the app runs.
pub fn in_use_of(settings: Option<&Value>) -> Option<&str> {
    settings?.get(SETTING)?.as_str()
}

/// Makes the folder and writes its guide when it differs from this version's.
pub fn ensure(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let guide = theme_file::guide();
    let path = dir.join(GUIDE);
    if fs::read_to_string(&path).ok().as_deref() != Some(&guide) {
        // A new file in place: agents write in this folder, so never through a link of theirs.
        write_atomic(&path, guide.as_bytes())?;
    }
    Ok(())
}

/// The folder at the start: made with its guide, read whole, `PROBLEMS.txt` written. Every file
/// counts as changed, so the workspace says at once what is wrong with the one in use.
pub fn open(dir: Option<PathBuf>) -> ThemeFiles {
    let history = dir.as_deref().and_then(crate::theme_history::root);
    let look = dir.as_deref().map_or_else(Look::default, |dir| {
        if let Err(e) = ensure(dir) {
            log::error!("themes folder {}: {e}", dir.display());
        }
        let look = look(dir, &Look::default()).unwrap_or_default();
        write_problems(dir, &look.problems);
        if let Some(root) = &history {
            let now = epoch_now_ms();
            // What is there now was saved before this run: no save of this run replaces it.
            remember(root, &Look::default(), &look, now.saturating_sub(BURST_MS));
            crate::theme_history::sweep(root, &look.stamps.keys().cloned().collect(), now);
        }
        look
    });
    let look = with_bundled(look);
    let changed = look.problems.keys().cloned().collect();
    ThemeFiles { dir, history, look, changed }
}

/// `look` with the themes the app ships (#757) among the good ones: they are in no folder.
fn with_bundled(mut look: Look) -> Look {
    look.good.extend(theme_file::bundled().iter().cloned());
    look
}

/// The folder read again where it changed since `last`; `None` when nothing did.
pub fn look(dir: &Path, last: &Look) -> Option<Look> {
    let stamps = stamps(dir);
    if stamps == last.stamps {
        return None;
    }
    let mut next = Look { stamps: stamps.clone(), ..Look::default() };
    for (id, stamp) in &stamps {
        if last.stamps.get(id) == Some(stamp) {
            if let Some(good) = last.good.get(id) {
                next.good.insert(id.clone(), good.clone());
            }
            if let Some(problems) = last.problems.get(id) {
                next.problems.insert(id.clone(), problems.clone());
            }
            continue;
        }
        let (mut parsed, text) = read(&dir.join(format!("{id}.json")), id, stamp.0);
        if !is_plain_name(id) {
            parsed.warnings.push(Problem(NOT_PLAIN.into()));
        }
        match parsed.theme {
            Ok(mut file) => {
                let has = |font: &str| trunkr_ui::has_font(font) != Some(false);
                check_style(dir, &mut file.style, has, &mut parsed.warnings);
                next.good.insert(id.clone(), file);
                next.fresh.extend(text.map(|text| (id.clone(), text)));
                next.problems.insert(id.clone(), (Ok(()), parsed.warnings));
            }
            Err(problem) => {
                if let Some(good) = last.good.get(id) {
                    next.good.insert(id.clone(), good.clone());
                }
                next.problems.insert(id.clone(), (Err(problem), parsed.warnings));
            }
        }
    }
    Some(with_bundled(next))
}

/// What a theme whose image does not read says after why (#1181).
const WITHOUT_IMAGE: &str = "the theme applies without it";

/// What only this computer can tell of a theme's `style` (#997), each a line in `PROBLEMS.txt`:
/// a font `has_font` does not know shows the default one; an image that is no file of `dir` (a
/// link, a folder, missing), larger than the cap, wider or taller than [`MAX_IMAGE_SIDE`] or not
/// an image is dropped. A good image keeps its bytes as read here, and its size.
// shortcut: an image is checked when its theme is read; one put in after shows once the theme is
// saved again (the guide says to put it in first). Watch the named image's stamp if that bites.
fn check_style(
    dir: &Path,
    style: &mut Style,
    has_font: impl Fn(&str) -> bool,
    warnings: &mut Vec<Problem>,
) {
    if let Some(line) = no_font(style, has_font) {
        warnings.push(line);
    }
    let Some(bg) = style.background.as_mut() else { return };
    match read_image(&dir.join(&bg.file), &bg.file) {
        Ok((bytes, size)) => {
            bg.bytes = Some(Bytes(bytes.into()));
            bg.size = size;
        }
        Err(problem) => {
            let line = format!("style.background.file: {problem}: {WITHOUT_IMAGE}");
            warnings.push(Problem(line));
            style.background = None;
        }
    }
}

/// What is said of a theme none of whose fonts this computer has.
fn no_font(style: &Style, has_font: impl Fn(&str) -> bool) -> Option<Problem> {
    let missing = !style.font.is_empty() && !style.font.iter().any(|font| has_font(font));
    missing.then(|| {
        let fonts = style.font.join("\", \"");
        let is = if style.font.len() > 1 { "none is" } else { "is not" };
        Problem(format!("style.font: \"{fonts}\" {is} installed: the default shows"))
    })
}

/// An image as read once: its bytes and its size.
type ImageRead = (Vec<u8>, Option<(u32, u32)>);

/// The image `name` at `path`, read once: a PNG or a JPEG, whatever the name says (an SVG could
/// name and draw a file outside the folder, a GIF would animate and redraw the window). Opened
/// without following a link and without waiting, then checked on the open file, so a link
/// swapped in after a check is never read.
fn read_image(path: &Path, name: &str) -> Result<ImageRead, String> {
    let mut open = fs::OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: a link itself, refused below.
        open.custom_flags(0x0020_0000);
    }
    let link = || format!("\"{name}\" is a link or a folder, not a file");
    let file = match open.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(format!("no file \"{name}\" in this folder"));
        }
        // ELOOP: the name is a link; Windows opens no folder without asking for one.
        Err(_) if fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink() || m.is_dir()) => {
            return Err(link());
        }
        Err(e) => return Err(format!("cannot be read: {e}")),
    };
    let meta = file.metadata().map_err(|e| format!("cannot be read: {e}"))?;
    if !meta.is_file() || linked(&meta) {
        return Err(link());
    }
    let large = || format!("larger than {} MB", MAX_IMAGE_BYTES / 1024 / 1024);
    if meta.len() > MAX_IMAGE_BYTES {
        return Err(large());
    }
    let mut bytes = Vec::new();
    match file.take(MAX_IMAGE_BYTES + 1).read_to_end(&mut bytes) {
        Err(e) => return Err(format!("cannot be read: {e}")),
        Ok(_) if bytes.len() as u64 > MAX_IMAGE_BYTES => return Err(large()),
        Ok(_) => {}
    }
    let format = image::guess_format(&bytes).ok();
    let not = || "not a PNG or JPEG this app can read".to_owned();
    if !matches!(format, Some(image::ImageFormat::Png | image::ImageFormat::Jpeg)) {
        return Err(not());
    }
    let size = image::ImageReader::new(io::Cursor::new(&bytes))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok())
        .ok_or_else(not)?;
    if size.0 > MAX_IMAGE_SIDE || size.1 > MAX_IMAGE_SIDE {
        return Err(format!("wider or taller than {MAX_IMAGE_SIDE} pixels"));
    }
    Ok((bytes, Some(size)))
}

/// A file that is a link after all: a reparse point (Windows), or one with a second name (a
/// hard link on Unix), which could be a file of another folder.
#[cfg(windows)]
fn linked(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(unix)]
fn linked(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.nlink() > 1
}

#[cfg(not(any(unix, windows)))]
fn linked(_: &fs::Metadata) -> bool {
    false
}

/// Says in `PROBLEMS.txt` which theme's font this computer lacks, once the fonts are known: the
/// first look runs before the app can list them (#997).
pub(crate) fn check_fonts(cx: &mut App) {
    let Some(files) = cx.try_global::<ThemeFiles>() else { return };
    let Some(dir) = files.dir.clone() else { return };
    let mut problems = files.look.problems.clone();
    let mut added = false;
    for (id, file) in &files.look.good {
        let has = |font: &str| trunkr_ui::has_font(font) != Some(false);
        let Some(line) = no_font(&file.style, has) else { continue };
        if let Some((_, warnings)) = problems.get_mut(id)
            && !warnings.contains(&line)
        {
            warnings.push(line);
            added = true;
        }
    }
    if added {
        write_problems(&dir, &problems);
        cx.update_global::<ThemeFiles, _>(|files, _| files.look.problems = problems);
    }
}

/// One look at `dir` at `now`: read again where it changed, `PROBLEMS.txt` written, and each good
/// change and delete recorded in the history beside it; `None` when nothing changed.
fn step(dir: &Path, last: &Look, now: u64) -> Option<Look> {
    let next = look(dir, last)?;
    write_problems(dir, &next.problems);
    if let Some(root) = crate::theme_history::root(dir) {
        remember(&root, last, &next, now);
    }
    Some(next)
}

/// Records in the history at `root` what `next` read good and what it lost, against `last`.
fn remember(root: &Path, last: &Look, next: &Look, now: u64) {
    for (id, text) in &next.fresh {
        if let Err(e) = crate::theme_history::record(root, id, text, Kind::Save, now) {
            log::warn!("theme history {id}: {e}");
        }
    }
    let gone = last.stamps.keys().filter(|id| !listed(next.stamps.keys(), id));
    for id in gone {
        if let Err(e) = crate::theme_history::mark_deleted(root, id, now) {
            log::warn!("theme history {id}: {e}");
        }
    }
}

/// The ids `next` read again or lost, against `last`.
fn changed(last: &Look, next: &Look) -> Vec<String> {
    let (last, next) = (&last.stamps, &next.stamps);
    let mut ids: Vec<String> = last.keys().chain(next.keys()).cloned().collect();
    ids.sort();
    ids.dedup();
    ids.retain(|id| last.get(id) != next.get(id));
    ids
}

/// Every `*.json` file in `dir`, by id, with its stamp.
pub(crate) fn stamps(dir: &Path) -> BTreeMap<String, Stamp> {
    let Ok(entries) = fs::read_dir(dir) else { return BTreeMap::new() };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                return None;
            }
            let meta = entry.metadata().ok().filter(fs::Metadata::is_file)?;
            let id = path.file_stem()?.to_str()?.to_owned();
            // A name with a line break would forge a line of `PROBLEMS.txt`; a bundled theme's
            // id (#757) is no file's.
            if id.chars().any(char::is_control) || theme_file::is_bundled(&id) {
                return None;
            }
            Some((id, (meta.len(), meta.modified().ok())))
        })
        .collect()
}

/// The theme file `<id>.json` at `path`, of `size` bytes, and its text where it was read: one over
/// the cap is not read at all.
pub(crate) fn read(path: &Path, id: &str, size: u64) -> (Parsed, Option<String>) {
    match read_text(path, size) {
        Ok(text) => (theme_file::parse(id, &text), Some(text)),
        Err(problem) => (Parsed { theme: Err(problem), warnings: Vec::new() }, None),
    }
}

/// The text of the file at `path`, `size` bytes as its stamp says, if it is at most [`MAX_BYTES`]:
/// a larger one is not read at all.
fn read_text(path: &Path, size: u64) -> Result<String, Problem> {
    let large = || Problem(format!("larger than {} KB", MAX_BYTES / 1024));
    if size > MAX_BYTES {
        return Err(large());
    }
    // A file that grew since its stamp is read no further than the cap either.
    let mut bytes = Vec::new();
    match fs::File::open(path).and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut bytes)) {
        Ok(_) if bytes.len() as u64 > MAX_BYTES => Err(large()),
        Ok(_) => String::from_utf8(bytes).map_err(|_| Problem("not UTF-8 text".into())),
        Err(e) => Err(Problem(format!("cannot be read: {e}"))),
    }
}

/// Writes `dir`'s `PROBLEMS.txt`: the time of the look, then the `problems` a line each.
fn write_problems(dir: &Path, problems: &Problems) {
    let checked = chrono::Local::now().format("%H:%M:%S").to_string();
    let files: Vec<_> = problems
        .iter()
        .map(|(id, (result, warnings))| (id.clone(), result.clone(), warnings.clone()))
        .collect();
    let path = dir.join(PROBLEMS);
    if let Err(e) = write_atomic(&path, theme_file::problems_text(&checked, &files).as_bytes()) {
        log::error!("{}: {e}", path.display());
    }
}

/// Takes a look's result in: the workspace hears of it as a change of the global.
pub(crate) fn take(next: Look, cx: &mut App) {
    cx.update_global::<ThemeFiles, _>(|files, _| {
        files.changed = changed(&files.look, &next);
        files.look = next;
    });
}

/// Looks at the folder once a second, off the UI thread, for as long as the app runs.
pub fn watch(cx: &mut App) {
    check_fonts(cx);
    let Some(dir) = folder(cx) else { return };
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(WATCH_EVERY).await;
            if look_once(&dir, cx).await.is_none() {
                break;
            }
        }
    })
    .detach();
}

/// One look now, as the watch's next one would take it: after a restore (#943), so the window
/// shows it at once.
pub(crate) fn refresh(cx: &mut App) {
    let Some(dir) = folder(cx) else { return };
    cx.spawn(async move |cx| look_once(&dir, cx).await).detach();
}

/// One look at `dir` off the UI thread, taken in; `None` once there are no theme files.
async fn look_once(dir: &Path, cx: &mut gpui::AsyncApp) -> Option<()> {
    let last = cx.update(|cx| cx.try_global::<ThemeFiles>().map(|f| f.look.clone()))?;
    let at = dir.to_path_buf();
    let work = async move { step(&at, &last, epoch_now_ms()) };
    let next = cx.background_executor().spawn(work).await;
    if let Some(next) = next {
        cx.update(|cx| take(next, cx));
    }
    Some(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, text: &str) {
        fs::write(dir.join(name), text).unwrap();
    }

    fn accent(look: &Look, id: &str) -> trunkr_core::chrome::Rgba {
        look.good[id].palette.chrome.accent
    }

    #[test]
    fn the_folder_gets_its_guide_and_problems() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(FOLDER);
        let files = open(Some(dir.clone()));
        assert_eq!(files.dir.as_deref(), Some(dir.as_path()));
        assert_eq!(fs::read_to_string(dir.join(GUIDE)).unwrap(), theme_file::guide());
        assert!(fs::read_to_string(dir.join(PROBLEMS)).unwrap().starts_with("Checked "));
        write(&dir, GUIDE, "edited");
        ensure(&dir).unwrap();
        assert_eq!(fs::read_to_string(dir.join(GUIDE)).unwrap(), theme_file::guide());
    }

    #[test]
    fn the_guide_and_problems_never_write_through_a_link() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(FOLDER);
        fs::create_dir_all(&dir).unwrap();
        for name in [GUIDE, PROBLEMS] {
            let outside = tmp.path().join(format!("outside-{name}"));
            fs::write(&outside, "mine").unwrap();
            fs::hard_link(&outside, dir.join(name)).unwrap();
        }
        open(Some(dir.clone()));
        for name in [GUIDE, PROBLEMS] {
            assert_eq!(
                fs::read_to_string(tmp.path().join(format!("outside-{name}"))).unwrap(),
                "mine"
            );
        }
        assert_eq!(fs::read_to_string(dir.join(GUIDE)).unwrap(), theme_file::guide());
        assert!(fs::read_to_string(dir.join(PROBLEMS)).unwrap().starts_with("Checked "));
    }

    /// Windows has no such names.
    #[cfg(unix)]
    #[test]
    fn a_file_name_with_a_line_break_is_no_theme() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "bad\nforest: ok.json", "{}");
        write(tmp.path(), "good.json", "{}");
        assert_eq!(stamps(tmp.path()).into_keys().collect::<Vec<_>>(), ["good"]);
    }

    #[test]
    fn a_look_reads_only_what_changed_and_keeps_the_last_good() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write(dir, "forest.json", r##"{"chrome":{"accent":"#eeeeee"}}"##);
        write(dir, "notes.txt", "not a theme");
        let first = look(dir, &Look::default()).unwrap();
        assert_eq!(first.problems.keys().collect::<Vec<_>>(), ["forest"]);
        assert_eq!(accent(&first, "forest"), trunkr_core::chrome::Rgba::hex(0xeeeeee));
        assert!(look(dir, &first).is_none(), "nothing changed");
        write(dir, "forest.json", r##"{"chrome":{"accent":"#12"}}"##);
        let broken = look(dir, &first).unwrap();
        assert_eq!(changed(&first, &broken), ["forest"]);
        assert_eq!(accent(&broken, "forest"), trunkr_core::chrome::Rgba::hex(0xeeeeee));
        let (result, _) = &broken.problems["forest"];
        assert!(result.as_ref().unwrap_err().0.contains("chrome.accent"), "{result:?}");
        write(dir, "forest.json", r##"{"name":"F","chrome":{"accent":"#dddddd"}}"##);
        let fixed = look(dir, &broken).unwrap();
        assert_eq!(accent(&fixed, "forest"), trunkr_core::chrome::Rgba::hex(0xdddddd));
        assert_eq!(fixed.problems["forest"].0, Ok(()));
    }

    #[test]
    fn a_file_over_the_cap_is_refused_unread() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "big.json", &"x".repeat(300 * 1024));
        let look = look(tmp.path(), &Look::default()).unwrap();
        assert!(!look.good.contains_key("big"));
        let (result, _) = &look.problems["big"];
        assert!(result.as_ref().unwrap_err().0.contains("256 KB"), "{result:?}");
    }

    #[test]
    fn a_deleted_file_leaves_the_look() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "forest.json", "{}");
        let first = look(tmp.path(), &Look::default()).unwrap();
        fs::remove_file(tmp.path().join("forest.json")).unwrap();
        let gone = look(tmp.path(), &first).unwrap();
        assert!(!gone.good.contains_key("forest") && gone.problems.is_empty());
        assert_eq!(changed(&first, &gone), ["forest"]);
    }

    /// #757: the soft theme is offered whether or not there is a folder, and whether or not the
    /// folder has files.
    #[test]
    fn the_bundled_soft_theme_is_offered_with_and_without_a_folder() {
        let soft = |files: &ThemeFiles| files.look.good.get(":soft").map(|f| f.name.clone());
        assert_eq!(soft(&open(None)).as_deref(), Some("Soft (dark)"));
        let tmp = tempfile::tempdir().unwrap();
        let empty = open(Some(tmp.path().join(FOLDER)));
        assert_eq!(soft(&empty).as_deref(), Some("Soft (dark)"), "an empty folder");
        write(&tmp.path().join(FOLDER), "forest.json", "{}");
        let next = look(&tmp.path().join(FOLDER), &empty.look).unwrap();
        assert!(next.good.contains_key("forest") && next.good.contains_key(":soft"));
        assert_eq!(next.problems.keys().collect::<Vec<_>>(), ["forest"], "never in PROBLEMS.txt");
    }

    /// #757: a file named as a bundled theme neither replaces it nor shows. Windows allows no `:`
    /// in a file name, so there no file can be named so.
    #[cfg(not(windows))]
    #[test]
    fn a_file_named_as_a_bundled_theme_is_none() {
        let tmp = tempfile::tempdir().unwrap();
        let first = look(tmp.path(), &Look::default()).unwrap_or_default();
        write(tmp.path(), ":soft.json", r##"{"name":"Mine","chrome":{"accent":"#123456"}}"##);
        let next = look(tmp.path(), &first).unwrap_or_default();
        let next = with_bundled(next);
        assert_eq!(next.good[":soft"].name, "Soft (dark)");
        assert!(next.problems.is_empty());
        // Nor does it count as a change: the soft theme in use would fall back.
        assert!(!changed(&first, &next).contains(&":soft".to_owned()));
    }

    const V1: &str = r##"{"chrome":{"accent":"#eeeeee"}}"##;
    /// Longer than `V1`: a look sees a new size whatever the clock's resolution.
    const V2: &str = r##"{"chrome":{"accent":"#dddddd"}}  "##;

    /// #943: the themes folder `tmp/themes` with `forest.json` as `text`, opened as the start does.
    fn opened(tmp: &Path, text: &str) -> (PathBuf, ThemeFiles) {
        let dir = tmp.join(FOLDER);
        fs::create_dir_all(&dir).unwrap();
        write(&dir, "forest.json", text);
        let files = open(Some(dir.clone()));
        (dir, files)
    }

    /// The history of `id` beside `tmp/themes`, oldest first: each entry's kind and text.
    fn history(tmp: &Path, id: &str) -> Vec<(Kind, String)> {
        let root = crate::theme_history::root(&tmp.join(FOLDER)).unwrap();
        let text = |e| crate::theme_history::text(&root, id, e).unwrap_or_default();
        let entries = crate::theme_history::entries(&root, id);
        entries.into_iter().map(|e| (e.kind, text(e))).collect()
    }

    #[test]
    fn a_saved_change_keeps_the_earlier_version_in_the_history() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, files) = opened(tmp.path(), V1);
        write(&dir, "forest.json", V2);
        step(&dir, &files.look, epoch_now_ms() + 120_000).unwrap();
        let want = [(Kind::Save, V1.to_owned()), (Kind::Save, V2.to_owned())];
        assert_eq!(history(tmp.path(), "forest"), want);
    }

    /// What was there at the start is no save of this run: a save seconds later keeps it.
    #[test]
    fn a_save_right_after_the_start_keeps_what_was_there() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, files) = opened(tmp.path(), V1);
        write(&dir, "forest.json", V2);
        step(&dir, &files.look, epoch_now_ms() + 1_000).unwrap();
        let want = [(Kind::Save, V1.to_owned()), (Kind::Save, V2.to_owned())];
        assert_eq!(history(tmp.path(), "forest"), want);
    }

    /// A rename that changes only the case is the same theme (one history folder on Windows).
    #[test]
    fn a_rename_in_case_marks_no_delete() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, files) = opened(tmp.path(), V1);
        fs::rename(dir.join("forest.json"), dir.join("Forest.json")).unwrap();
        step(&dir, &files.look, epoch_now_ms() + 120_000).unwrap();
        let kinds: Vec<Kind> = history(tmp.path(), "forest").into_iter().map(|(k, _)| k).collect();
        assert!(!kinds.contains(&Kind::Deleted), "{kinds:?}");
    }

    #[test]
    fn a_broken_save_adds_no_version() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, files) = opened(tmp.path(), V1);
        write(&dir, "forest.json", "{");
        step(&dir, &files.look, epoch_now_ms() + 120_000).unwrap();
        assert_eq!(history(tmp.path(), "forest"), [(Kind::Save, V1.to_owned())]);
    }

    #[test]
    fn a_deleted_file_gets_its_delete_marked() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, files) = opened(tmp.path(), V1);
        fs::remove_file(dir.join("forest.json")).unwrap();
        step(&dir, &files.look, epoch_now_ms() + 1).unwrap();
        let kinds: Vec<Kind> = history(tmp.path(), "forest").into_iter().map(|(k, _)| k).collect();
        assert_eq!(kinds, [Kind::Save, Kind::Deleted]);
    }

    #[test]
    fn a_name_that_is_not_plain_works_but_gets_no_history() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(FOLDER);
        fs::create_dir_all(&dir).unwrap();
        write(&dir, "a+b.json", V1);
        let files = open(Some(dir.clone()));
        assert!(files.look.good.contains_key("a+b"));
        let problems = fs::read_to_string(dir.join(PROBLEMS)).unwrap();
        assert!(problems.contains("a+b.json: not a plain name"), "{problems}");
        assert!(!tmp.path().join("history").join("themes").join("a+b").exists());
    }

    #[test]
    fn startup_palette_takes_a_good_theme_file_else_the_built_in() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(FOLDER);
        fs::create_dir_all(&dir).unwrap();
        write(&dir, "forest.json", r##"{"base":"nord","chrome":{"accent":"#eeeeee"}}"##);
        write(&dir, "broken.json", "{");
        let files = open(Some(dir));
        let (palette, file) = files.startup_palette(Some("forest"), ThemeId::Light);
        assert_eq!((palette.base, file.as_deref()), (ThemeId::Nord, Some("forest")));
        for none in [Some("broken"), Some("gone"), None] {
            let (palette, file) = files.startup_palette(none, ThemeId::Light);
            assert_eq!((palette, file), (Palette::builtin(ThemeId::Light), None), "{none:?}");
        }
        let without = open(None);
        assert!(without.look.problems.is_empty() && without.dir.is_none());
    }

    /// A small PNG of `w` × `h` pixels.
    pub(crate) fn png(path: &Path, w: u32, h: u32) {
        image::RgbaImage::new(w, h).save(path).unwrap();
    }

    fn checked(dir: &Path, text: &str) -> (Style, Vec<String>) {
        let mut parsed = theme_file::parse("retro", text);
        let mut style = parsed.theme.as_ref().unwrap().style.clone();
        check_style(dir, &mut style, |f| f == "Tahoma", &mut parsed.warnings);
        (style, parsed.warnings.into_iter().map(|p| p.0).collect())
    }

    /// #997: an image in the folder is kept with its size; one that is missing, a link out of the
    /// folder or too large is dropped with a line; a font this computer lacks gets one too.
    #[test]
    fn a_themes_image_and_font_are_checked_here() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        png(&dir.join("snow.png"), 3, 2);
        let with = |file: &str, font: &str| {
            format!(r#"{{"style": {{"font": "{font}", "background": {{"file": "{file}"}}}}}}"#)
        };
        // #1181: a dropped image says the theme applies without it.
        let w = |why: &str| format!("style.background.file: {why}: {WITHOUT_IMAGE}");
        let (style, lines) = checked(dir, &with("snow.png", "Tahoma"));
        assert!(lines.is_empty(), "{lines:?}");
        let bg = style.background.unwrap();
        assert_eq!(bg.size, Some((3, 2)));
        // What is drawn is what was checked, whatever the file holds later.
        let read = fs::read(dir.join("snow.png")).unwrap();
        assert_eq!(bg.bytes.map(|b| b.0.to_vec()), Some(read));

        let (style, lines) = checked(dir, &with("gone.png", "Comic Neue"));
        assert_eq!(style.background, None);
        assert_eq!(
            lines,
            [
                "style.font: \"Comic Neue\" is not installed: the default shows",
                w("no file \"gone.png\" in this folder").as_str(),
            ]
        );

        let big = fs::File::create(dir.join("big.png")).unwrap();
        big.set_len(MAX_IMAGE_BYTES + 1).unwrap();
        let (style, lines) = checked(dir, &with("big.png", "Tahoma"));
        assert_eq!(style.background, None);
        assert_eq!(lines, [w("larger than 4 MB")]);

        // A few bytes, but wider than the GPU's largest texture.
        png(&dir.join("wide.png"), MAX_IMAGE_SIDE + 1, 1);
        let (style, lines) = checked(dir, &with("wide.png", "Tahoma"));
        assert_eq!(style.background, None);
        assert_eq!(lines, [w("wider or taller than 8192 pixels")]);

        image::RgbaImage::new(2, 2).save(dir.join("moving.gif")).unwrap();
        fs::rename(dir.join("moving.gif"), dir.join("moving.png")).unwrap();
        let (style, lines) = checked(dir, &with("moving.png", "Tahoma"));
        assert_eq!(style.background, None, "a GIF under a PNG's name");
        assert_eq!(lines, [w("not a PNG or JPEG this app can read")]);

        fs::write(dir.join("text.png"), "not an image").unwrap();
        let (style, lines) = checked(dir, &with("text.png", "Tahoma"));
        assert_eq!(style.background, None);
        assert_eq!(lines, [w("not a PNG or JPEG this app can read")]);

        fs::create_dir(dir.join("folder.png")).unwrap();
        let (_, lines) = checked(dir, &with("folder.png", "Tahoma"));
        assert_eq!(lines, [w("\"folder.png\" is a link or a folder, not a file")]);

        #[cfg(unix)]
        {
            let out = tempfile::tempdir().unwrap();
            png(&out.path().join("away.png"), 1, 1);
            std::os::unix::fs::symlink(out.path().join("away.png"), dir.join("link.png")).unwrap();
            let (style, lines) = checked(dir, &with("link.png", "Tahoma"));
            assert_eq!(style.background, None);
            assert_eq!(lines, [w("\"link.png\" is a link or a folder, not a file")]);
            // A second name of a file elsewhere is no file of the folder either.
            fs::hard_link(out.path().join("away.png"), dir.join("hard.png")).unwrap();
            let (style, lines) = checked(dir, &with("hard.png", "Tahoma"));
            assert_eq!(style.background, None);
            assert_eq!(lines, [w("\"hard.png\" is a link or a folder, not a file")]);
        }
        // A name with a folder in it refuses the whole file.
        let parsed = theme_file::parse("retro", &with("../away.png", "Tahoma"));
        assert_eq!(
            parsed.theme.unwrap_err().0,
            "style.background.file: not a file name in the themes folder"
        );
    }

    /// #997: what the check says reaches `PROBLEMS.txt` through a look.
    #[test]
    fn a_missing_image_is_a_line_in_problems() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, _) = opened(tmp.path(), r#"{"style": {"background": {"file": "gone.png"}}}"#);
        let text = fs::read_to_string(dir.join(PROBLEMS)).unwrap();
        // #1181, Acceptance: one line for the file, which says it applies without the image.
        let gone = "no file \"gone.png\" in this folder";
        let line = format!("forest.json: style.background.file: {gone}: {WITHOUT_IMAGE}");
        assert!(text.contains(&line) && !text.contains("forest.json: ok"), "{text}");
    }

    /// #997: the folder is first read before the app can list the fonts; once it can, a theme's
    /// missing font is a line in `PROBLEMS.txt`, once.
    #[gpui::test]
    fn a_missing_font_is_said_after_a_start(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, files) = opened(tmp.path(), r#"{"style": {"font": "No Such Family 997"}}"#);
        let line =
            "forest.json: style.font: \"No Such Family 997\" is not installed: the default shows";
        cx.update(|cx| {
            cx.set_global(files);
            trunkr_ui::init_fonts(cx.text_system());
            check_fonts(cx);
            check_fonts(cx);
        });
        let text = fs::read_to_string(dir.join(PROBLEMS)).unwrap();
        assert_eq!(text.matches(line).count(), 1, "{text}");
    }
}
