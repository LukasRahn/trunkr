//! The gallery's themes in the app (#942, flag `GALLERY`; the rules are
//! `trunkr_core::gallery`'s): the signed list Appearance shows, and a theme's Try,
//! install, update and removal.
//!
//! The list is the one this build ships until a look at the website brings one with a valid
//! signature and a serial no lower than any taken here ([`accept`]). That one is kept in the data
//! folder beside its signature and checked again when its themes first show in a run, so a file put
//! there by hand counts for nothing. A look happens when they show, at most once an hour after
//! that, and on Refresh.
//!
//! A theme's file is fetched by the library's own [`fetch_into`] (its manifest pinned by the list,
//! the file by the manifest) into `<data>/.gallery`, where the themes folder's watcher does not
//! look, read by `theme_file::parse`, and only then written into the themes folder whole. A first
//! install puts it in use; the watcher shows it within a second.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};
use std::{fs, thread};

use gpui::{App, Global};
use serde_json::json;
use trunkr_config::atomic::write_atomic;
use trunkr_core::flags::Flags;
use trunkr_core::gallery::{self, Entry, Gallery, InstalledTheme, Place, Removal};
use trunkr_core::library_items::{Installed, Item, Kind, MAX_CATALOG};
use trunkr_core::theme_file::{self, Palette, ThemeFile};
use trunkr_update::keys::UpdateKeys;
use trunkr_update::updater::{Fetch, HttpFetch};

use crate::library_items::{STILL_GOING, fetch_into, sha256_hex, site};
use crate::theme_files;

/// How long a look's list counts as fresh: the part looks again when it shows after that.
const STALE_AFTER: Duration = Duration::from_secs(60 * 60);

/// The gallery as the library's page shows it, and the installs under way.
pub struct Shelf {
    pub gallery: Gallery,
    pub looking: bool,
    /// The list shown is a fetched one (this run's look, or one an earlier run kept).
    pub fetched: bool,
    /// The last look brought no list this build takes.
    pub failed: bool,
    last_look: Option<Instant>,
    /// An install under way (`None`), or why the last one (or a Try) of an entry failed, by id.
    busy: HashMap<String, Option<String>>,
    /// The themes the user removed while an update of theirs ran on: what it brings goes again.
    dropped: HashSet<String>,
    /// What fetches the list and the themes, and the website the list is from: a test's own.
    pub fetch: Arc<dyn Fetch>,
    pub site: String,
}

impl Global for Shelf {}

impl Shelf {
    /// Entry `id`'s install: `None` none, `Some(None)` under way, else why it failed.
    pub fn install_of(&self, id: &str) -> Option<&Option<String>> {
        self.busy.get(id)
    }

    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.gallery.entries.iter().find(|e| e.item.id == id)
    }

    /// What the row of entry `id` says under it after a Try: why it failed, or nothing. An
    /// install under way says that instead.
    pub fn note(&mut self, id: &str, why: Option<String>) {
        if self.busy.get(id) == Some(&None) {
            return;
        }
        match why {
            Some(why) => self.busy.insert(id.to_owned(), Some(why)),
            None => self.busy.remove(id),
        };
    }

    /// The line beside Refresh, in the library's words: where the list is from, of which day.
    pub fn line(&self) -> String {
        if self.looking {
            return "Looking\u{2026}".into();
        }
        let day = Some(self.gallery.updated.as_str()).filter(|d| !d.is_empty());
        let list = match (self.fetched, day) {
            (false, _) => "Built-in list".to_owned(),
            (true, Some(day)) => format!("List of {day}"),
            (true, None) => "Latest list".to_owned(),
        };
        if self.failed { format!("{list} \u{b7} offline") } else { list }
    }
}

/// `list`, if one of `keys` signed it (`sig`: a `.sig` file's text), it reads, and its serial is
/// not below `floor`. `None`: what is shown stays.
pub fn accept(list: &str, sig: &str, keys: &UpdateKeys, floor: u64) -> Option<Gallery> {
    if !keys.verify_base64(list.as_bytes(), sig) {
        return None;
    }
    gallery::parse_gallery(list).filter(|g| g.serial >= floor)
}

/// The lowest serial a list may have here: the stored floor, or the list shown, which a config
/// without the setting or an end before the floor was saved can leave above it.
fn floor(cx: &App) -> u64 {
    let shown = cx.try_global::<Shelf>().map_or(0, |s| s.gallery.serial);
    gallery::serial_floor(crate::config::settings(cx), gallery::bundled().serial).max(shown)
}

/// Where a taken list and its signature are kept.
fn kept_files(cx: &App) -> Option<(PathBuf, PathBuf)> {
    let data = crate::config::data_dir(cx)?;
    Some((data.join(gallery::CATALOG_FILE), data.join(gallery::SIG_FILE)))
}

/// Whether this build has a gallery to show: the flag, and a key to check its list with. Without
/// one every list is refused, and there would be nothing but an empty part.
pub fn is_open() -> bool {
    Flags::this_build().gallery && (cfg!(test) || !UpdateKeys::gallery().is_empty())
}

/// The gallery's themes showed: the list is there from now on (the kept one while it checks out,
/// else the one this build ships), and the website is looked at when the last look is old.
pub fn open(cx: &mut App) {
    if !cx.has_global::<Shelf>() {
        open_with(cx, &UpdateKeys::gallery());
    }
    // A test's window never asks the network.
    if !cfg!(test) {
        look_if_stale(cx);
    }
}

/// [`open`]'s list, checked against `keys`.
fn open_with(cx: &mut App, keys: &UpdateKeys) {
    let kept = kept_files(cx).and_then(|(list, sig)| {
        let (list, sig) = (fs::read_to_string(list).ok()?, fs::read_to_string(sig).ok()?);
        accept(&list, &sig, keys, floor(cx))
    });
    cx.set_global(Shelf {
        fetched: kept.is_some(),
        gallery: kept.unwrap_or_else(gallery::bundled),
        looking: false,
        failed: false,
        last_look: None,
        busy: HashMap::new(),
        dropped: HashSet::new(),
        fetch: Arc::new(HttpFetch::new()),
        site: site(),
    });
}

/// A look, unless the last one is less than an hour old.
pub fn look_if_stale(cx: &mut App) {
    let old = |at: Instant| at.elapsed() >= STALE_AFTER;
    let stale = cx.try_global::<Shelf>().is_some_and(|s| s.last_look.is_none_or(old));
    if stale {
        refresh(cx);
    }
}

/// The user's Refresh: one look at the website.
pub fn refresh(cx: &mut App) {
    let Some(shelf) = cx.try_global::<Shelf>() else { return };
    let (fetch, site) = (shelf.fetch.clone(), shelf.site.clone());
    look(cx, UpdateKeys::gallery(), fetch, site);
}

/// One look: the list and its signature from `site` through `fetch`, on a thread of its own. A
/// list [`accept`] takes against `keys` is shown, kept in the data folder, and raises this
/// device's floor; anything else leaves what is shown.
pub fn look(cx: &mut App, keys: UpdateKeys, fetch: Arc<dyn Fetch>, site: String) {
    if cx.try_global::<Shelf>().is_none_or(|s| s.looking) {
        return;
    }
    let (min, kept) = (floor(cx), kept_files(cx));
    let shelf = cx.global_mut::<Shelf>();
    shelf.looking = true;
    shelf.last_look = Some(Instant::now());
    let (tx, rx) = async_channel::bounded(1);
    let spawned = thread::Builder::new().name("gallery-list".into()).spawn(move || {
        let taken = (|| {
            let list = fetch.text(&gallery::catalog_url(&site), MAX_CATALOG)?;
            let sig = fetch.text(&gallery::sig_url(&site), gallery::MAX_SIG)?;
            let Some(taken) = accept(&list, &sig, &keys, min) else {
                log::warn!("gallery: list refused (not the gallery's key, or below {min})");
                return None;
            };
            // The list first: a start that finds it beside the old signature refuses the pair
            // and shows the shipped list, never a list the signature does not cover.
            if let Some((list_file, sig_file)) = kept {
                let written = write_atomic(&list_file, list.as_bytes())
                    .and_then(|()| write_atomic(&sig_file, sig.as_bytes()));
                if let Err(e) = written {
                    log::warn!("gallery: the list was not kept: {e}");
                }
            }
            Some(taken)
        })();
        let _ = tx.send_blocking(taken);
    });
    if spawned.is_err() {
        cx.global_mut::<Shelf>().looking = false;
        return;
    }
    cx.spawn(async move |cx| {
        let taken = rx.recv().await.ok().flatten();
        cx.update(|cx| {
            if let Some(taken) = &taken {
                crate::config::set_setting(cx, gallery::SERIAL_KEY, json!(taken.serial));
            }
            let shelf = cx.global_mut::<Shelf>();
            shelf.looking = false;
            shelf.failed = taken.is_none();
            if let Some(taken) = taken {
                shelf.fetched = true;
                shelf.gallery = taken;
            }
        });
    })
    .detach();
}

/// The gallery's themes installed on this device.
pub fn installed(cx: &App) -> Vec<InstalledTheme> {
    gallery::installed_themes(crate::config::settings(cx))
}

fn save(cx: &mut App, list: &[InstalledTheme]) {
    crate::config::set_setting(cx, Kind::Theme.key(), gallery::themes_setting(list));
}

/// What an end mid-install left in the data folder `data`: at the start, before one can run.
pub fn sweep_staging(data: &Path) {
    let staging = data.join(gallery::STAGING_DIR);
    if let Err(e) = fs::remove_dir_all(&staging)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("gallery: {} was not removed: {e}", staging.display());
    }
}

/// The text of `item`'s theme file and the theme it reads as: fetched and checked as any library
/// install is, then read good by `theme_file::parse`. `Err`: why not, in one line. Nothing is
/// left in `data` either way.
pub fn fetch_theme(
    fetch: &dyn Fetch,
    site: &str,
    item: &Item,
    data: &Path,
) -> Result<(String, ThemeFile), String> {
    // A folder of this fetch's own: a Try and an Install of one entry may run at once.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let folder = Installed::of(item).folder(data);
    let staging = folder.with_file_name(format!("{}.{}", item.id, NEXT.fetch_add(1, Relaxed)));
    let text = fetch_into(fetch, site, item, &staging).and_then(|()| {
        fs::read_to_string(staging.join("theme.json")).map_err(|e| {
            log::warn!("gallery: the theme file of {} was not read: {e}", item.id);
            format!("{} could not be read: nothing was installed.", item.name)
        })
    });
    if let Err(e) = fs::remove_dir_all(&staging)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("gallery: {} was not removed: {e}", staging.display());
    }
    let text = text?;
    match theme_file::parse(&item.id, &text).theme {
        Ok(theme) => Ok((text, theme)),
        Err(problem) => Err(format!("{}: {problem}: nothing was installed.", item.name)),
    }
}

/// On the install's thread: the theme fetched and read good, then written whole into the themes
/// folder of `data` where [`gallery::place`] says, with `record` what an earlier install left.
fn put_in_place(
    fetch: &dyn Fetch,
    site: &str,
    item: &Item,
    data: &Path,
    record: Option<&InstalledTheme>,
) -> Result<(InstalledTheme, Palette), String> {
    let (text, theme) = fetch_theme(fetch, site, item, data)?;
    let themes = data.join(theme_files::FOLDER);
    let at = |name: &str| themes.join(format!("{name}.json"));
    // A file that is there but cannot be read is no free name: never written over.
    let on_disk = |name: &str| match fs::read(at(name)) {
        Ok(bytes) => Some(sha256_hex(&bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => Some(String::new()),
    };
    let place = gallery::place(&item.id, record, &on_disk);
    let Some(Place::Replace(file) | Place::Beside(file)) = place else {
        return Err(format!("No free name for {} in themes: nothing was installed.", item.name));
    };
    let written =
        fs::create_dir_all(&themes).and_then(|()| write_atomic(&at(&file), text.as_bytes()));
    written.map_err(|e| {
        log::warn!("gallery: {file}.json was not written: {e}");
        format!("{} could not be written into themes: nothing was installed.", item.name)
    })?;
    let record = InstalledTheme {
        id: item.id.clone(),
        name: item.name.clone(),
        sha: item.sha.clone(),
        file,
        file_sha256: sha256_hex(text.as_bytes()),
    };
    Ok((record, theme.palette))
}

/// The user's Install (or Update) of the gallery's `entry`, as its card showed it, into the data
/// folder `data`. A first install puts the theme in use and hands it to `shown` (its palette and
/// file) to show at once: the themes folder's watcher may have read the file before it was in
/// use. An update leaves what is in use as it is.
pub fn install_in(
    cx: &mut App,
    entry: &Entry,
    data: Option<PathBuf>,
    shown: impl FnOnce(Palette, String, &mut App) + 'static,
) {
    let id = entry.item.id.clone();
    let Some(shelf) = cx.try_global::<Shelf>().filter(|s| s.busy.get(&id) != Some(&None)) else {
        return;
    };
    let (fetch, site) = (shelf.fetch.clone(), shelf.site.clone());
    let going = shelf.dropped.contains(&id);
    let Some(data) = data.filter(|_| !going) else {
        let why = if going { STILL_GOING } else { "No data folder to install into." };
        cx.global_mut::<Shelf>().busy.insert(id, Some(why.to_owned()));
        return;
    };
    cx.global_mut::<Shelf>().busy.insert(id.clone(), None);
    let record = installed(cx).into_iter().find(|t| t.id == id);
    let first = record.is_none();
    let item = entry.item.clone();
    let (tx, rx) = async_channel::bounded(1);
    let spawned = thread::Builder::new().name("gallery-install".into()).spawn(move || {
        let done = put_in_place(fetch.as_ref(), &site, &item, &data, record.as_ref());
        let _ = tx.send_blocking(done);
    });
    cx.spawn(async move |cx| {
        let outcome = match spawned {
            Ok(_) => rx.recv().await.unwrap_or_else(|_| Err("The install ended early.".into())),
            Err(_) => Err("The install could not start.".into()),
        };
        cx.update(|cx| {
            if cx.global_mut::<Shelf>().dropped.remove(&id) {
                if let Ok((done, _)) = outcome {
                    take_file(cx, done);
                }
                return;
            }
            let failed = match outcome {
                Ok((done, palette)) => {
                    let file = done.file.clone();
                    let mut list = installed(cx);
                    list.retain(|t| t.id != done.id);
                    list.push(done);
                    save(cx, &list);
                    if first {
                        theme_files::set_in_use(cx, Some(&file));
                        shown(palette, file, cx);
                    }
                    None
                }
                Err(why) => Some(why),
            };
            let shelf = cx.global_mut::<Shelf>();
            match failed {
                Some(why) => shelf.busy.insert(id, Some(why)),
                None => shelf.busy.remove(&id),
            };
        });
    })
    .detach();
}

/// The user's Remove of the installed theme `id`: off the list at once. Its file goes only while
/// it is the gallery's own, unchanged; the themes folder's watcher then shows the built-in theme
/// if it was in use. An update of it that still runs brings nothing back. `Some(line)`: what the
/// page says, as the file stays as the user's own.
pub fn remove(cx: &mut App, id: &str) -> Option<String> {
    let mut list = installed(cx);
    let gone = list.remove(list.iter().position(|t| t.id == id)?);
    save(cx, &list);
    if cx.has_global::<Shelf>() {
        let shelf = cx.global_mut::<Shelf>();
        if shelf.busy.remove(id) == Some(None) {
            shelf.dropped.insert(id.to_owned());
        }
    }
    take_file(cx, gone)
}

/// The file of `gone`, which is off the list, goes: what [`remove`] says of it.
fn take_file(cx: &mut App, gone: InstalledTheme) -> Option<String> {
    let themes = crate::config::data_dir(cx)?.join(theme_files::FOLDER);
    let file = themes.join(format!("{}.json", gone.file));
    let now = fs::read(&file).ok().map(|bytes| sha256_hex(&bytes));
    match gallery::removal(&gone, now.as_deref()) {
        Removal::Delete(_) => {
            if let Err(e) = fs::remove_file(&file) {
                // Still there (held by another program): it stays in use, as it shows.
                log::warn!("gallery: {} was not removed: {e}", file.display());
            } else if theme_files::in_use(cx).as_deref() == Some(gone.file.as_str()) {
                // A file of that name that comes back is not in use at once.
                theme_files::set_in_use(cx, None);
            }
            None
        }
        Removal::Keep(name) => Some(format!("{name}.json stays in themes as your own.")),
        Removal::Gone => None,
    }
}

/// The user's Try of the gallery's entry `id`: its theme file fetched and read good, nothing
/// written but what the fetch gathers and takes away again; `done` gets it, or why not.
pub fn try_theme(
    cx: &mut App,
    id: &str,
    done: impl FnOnce(Result<ThemeFile, String>, &mut App) + 'static,
) {
    let shelf = cx.try_global::<Shelf>();
    let found = shelf.and_then(|s| s.entry(id).map(|e| (e.item.clone(), s.fetch.clone())));
    let site = shelf.map(|s| s.site.clone()).unwrap_or_default();
    let Some(((item, fetch), data)) = found.zip(crate::config::data_dir(cx)) else {
        done(Err("Nothing to try.".into()), cx);
        return;
    };
    let (tx, rx) = async_channel::bounded(1);
    let spawned = thread::Builder::new().name("gallery-try".into()).spawn(move || {
        let read = fetch_theme(fetch.as_ref(), &site, &item, &data).map(|(_, theme)| theme);
        let _ = tx.send_blocking(read);
    });
    cx.spawn(async move |cx| {
        let read = match spawned {
            Ok(_) => rx.recv().await.unwrap_or_else(|_| Err("The try ended early.".into())),
            Err(_) => Err("The try could not start.".into()),
        };
        cx.update(|cx| done(read, cx));
    })
    .detach();
}

/// A debug build's sample for a screenshot of the gallery: every built-in theme as the
/// gallery shows one (with Settings open, `--actions
/// settings::OpenGalleryThemes,settings::GallerySample`). Its
/// entries pin nothing that exists, so none of them installs.
#[cfg(debug_assertions)]
mod sample {
    use gpui::App;
    use serde_json::json;
    use trunkr_core::gallery::{PREVIEW_CHROME, PREVIEW_STATES, PREVIEW_TERMINAL};
    use trunkr_core::palette::ThemeId;
    use trunkr_core::theme_file::Palette;

    gpui::actions!(settings, [GallerySample]);

    pub fn init(cx: &mut App) {
        cx.on_action(|_: &GallerySample, cx| show(cx));
    }

    fn hex(r: u8, g: u8, b: u8) -> String {
        format!("#{r:02x}{g:02x}{b:02x}")
    }

    fn entry(theme: ThemeId) -> serde_json::Value {
        let p = Palette::builtin(theme);
        let c = p.chrome;
        let chrome = [c.bg, c.ground, c.bg_elev, c.border, c.text, c.text_dim, c.accent];
        let chrome = chrome.map(|c| hex(c.r, c.g, c.b));
        let t = p.terminal;
        let terminal = [t.background, t.foreground, t.ansi[1], t.ansi[2], t.ansi[3], t.ansi[4]];
        let terminal = terminal.map(|c| hex(c.r, c.g, c.b));
        let states = [c.states[0], c.states[1], c.states[2]].map(|c| hex(c.r, c.g, c.b));
        let pick = |keys: &[&str], colours: &[String]| {
            keys.iter().zip(colours).map(|(k, v)| ((*k).to_owned(), json!(v))).collect()
        };
        let preview = json!({
            "chrome": serde_json::Value::Object(pick(&PREVIEW_CHROME, &chrome)),
            "terminal": serde_json::Value::Object(pick(&PREVIEW_TERMINAL, &terminal)),
            "states": serde_json::Value::Object(pick(&PREVIEW_STATES, &states)),
        });
        let id = format!("sample-{}", theme.id());
        json!({"kind": "theme", "id": id, "name": theme.label(),
            "description": "A built-in theme, as the gallery shows one.",
            "category": if theme.is_light() { "Light" } else { "Dark" },
            "author": "Trunkr", "repo": "LukasRahn/trunkr-gallery", "sha": "0".repeat(40),
            "path": format!("themes/{id}"), "files": 1, "bytes": 512,
            "manifestSha256": "00".repeat(32), "added": "2026-12-07", "changed": "2026-12-07",
            "preview": preview})
    }

    fn show(cx: &mut App) {
        let items: Vec<_> = ThemeId::ALL.into_iter().map(entry).collect();
        let list = json!({"schema": 1, "serial": 0, "updated": "2026-12-07", "items": items});
        let sample = super::gallery::parse_gallery(&list.to_string());
        if let Some(sample) = sample
            && cx.has_global::<super::Shelf>()
        {
            cx.global_mut::<super::Shelf>().gallery = sample;
        }
    }
}

/// The debug build's sample action, where there is one.
pub fn init(cx: &mut App) {
    #[cfg(debug_assertions)]
    sample::init(cx);
    let _ = cx;
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::library_items::tests::{SHA, SITE, Web, pin, web};
    use serde_json::Value;
    use std::cell::RefCell;
    use std::rc::Rc;
    use trunkr_core::names;

    /// The signed lists of `testdata/gallery-lists.json`: a key made for these tests, its public
    /// half, and the same list at serial 2000 and 1000 with their signatures.
    fn vectors() -> Value {
        serde_json::from_str(include_str!("../testdata/gallery-lists.json")).unwrap()
    }

    fn test_keys() -> UpdateKeys {
        UpdateKeys::from_pems([vectors()["pem"].as_str().unwrap()])
    }

    fn signed(serial: u64) -> (String, String) {
        let v = vectors();
        let text = |key: String| v[key].as_str().unwrap().to_owned();
        (text(format!("list{serial}")), text(format!("sig{serial}")))
    }

    /// The theme file of the gallery's `nord-night` in the tests.
    pub(crate) const NORD: &str =
        r##"{"name":"Nord Night","base":"nord","chrome":{"accent":"#88c0d0"}}"##;
    const THEME: &str = "theme.json";

    /// A web that serves `entry`'s manifest and its theme file as `text`.
    pub(crate) fn serve(entry: &Entry, text: &str) -> Web {
        web(&entry.item, &[(THEME, text)])
    }

    /// Installs `entry` from a web serving `text`, which must work.
    fn installs(cx: &mut gpui::TestAppContext, data: &Path, entry: &Entry, text: &str) {
        let said = install_from(cx, data, entry, serve(entry, text));
        assert_eq!(said, None, "the install of {} failed", entry.item.id);
    }

    fn in_use(cx: &mut gpui::TestAppContext) -> Option<String> {
        cx.update(|cx| theme_files::in_use(cx))
    }

    fn record(cx: &mut gpui::TestAppContext) -> Vec<InstalledTheme> {
        cx.update(|cx| installed(cx))
    }

    fn kept(data: &Path, file: &str) -> String {
        fs::read_to_string(data.join(file)).unwrap()
    }

    /// Nothing of a fetch is left in the data folder's staging folder.
    fn nothing_staged(data: &Path) -> bool {
        let staging = data.join(gallery::STAGING_DIR);
        fs::read_dir(staging).ok().is_none_or(|mut d| d.next().is_none())
    }

    /// The gallery's entry `nord-night`, pinned to a manifest of its `theme.json` holding `text`.
    pub(crate) fn nord(text: &str) -> Entry {
        let mut list: Value = serde_json::from_str(&signed(2000).0).unwrap();
        list["items"][0]["bytes"] = json!(text.len());
        let mut entry = gallery::parse_gallery(&list.to_string()).unwrap().entries.remove(0);
        entry.item = pin(entry.item, &[("theme.json", text)]);
        entry
    }

    /// An app on a config in `data`, with the gallery's list as the part sets it up.
    pub(crate) fn app_on(cx: &mut gpui::TestAppContext, data: &Path) {
        cx.executor().allow_parking();
        let file = crate::config::load_isolated(data);
        cx.update(|cx| {
            cx.set_global(crate::config::AppConfig(file));
            open_with(cx, &test_keys());
        });
    }

    /// Waits, bounded, until `done` holds (a thread answers on its own time).
    pub(crate) fn until(cx: &mut gpui::TestAppContext, what: &str, done: impl Fn(&App) -> bool) {
        for _ in 0..500 {
            cx.run_until_parked();
            if cx.update(|cx| done(cx)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("{what} never ended");
    }

    /// The gallery shows `entry` alone, and `web` answers what it fetches.
    pub(crate) fn on_shelf(cx: &mut gpui::TestAppContext, entry: &Entry, web: Web) {
        cx.update(|cx| {
            let shelf = cx.global_mut::<Shelf>();
            shelf.gallery.entries = vec![entry.clone()];
            (shelf.fetch, shelf.site) = (Arc::new(web), SITE.into());
        });
    }

    /// Waits, bounded, until the install of `id` is no longer under way: `None` installed, else
    /// why not.
    pub(crate) fn installed_after(cx: &mut gpui::TestAppContext, id: &str) -> Option<String> {
        until(cx, "the install", |cx| cx.global::<Shelf>().install_of(id) != Some(&None));
        cx.update(|cx| cx.global::<Shelf>().install_of(id).cloned().flatten())
    }

    /// Installs `entry` from `web` and waits: `None` installed, else why not.
    fn install_from(
        cx: &mut gpui::TestAppContext,
        data: &Path,
        entry: &Entry,
        web: Web,
    ) -> Option<String> {
        on_shelf(cx, entry, web);
        let into = Some(data.to_path_buf());
        cx.update(|cx| install_in(cx, entry, into, |_, _, _| {}));
        installed_after(cx, &entry.item.id)
    }

    fn theme_file(data: &Path, name: &str) -> Option<String> {
        fs::read_to_string(data.join(theme_files::FOLDER).join(format!("{name}.json"))).ok()
    }

    fn put_theme(data: &Path, name: &str, text: &str) {
        let themes = data.join(theme_files::FOLDER);
        fs::create_dir_all(&themes).unwrap();
        fs::write(themes.join(format!("{name}.json")), text).unwrap();
    }

    #[test]
    fn a_signed_list_is_taken() {
        let (list, sig) = signed(2000);
        let taken = accept(&list, &sig, &test_keys(), 2000).unwrap();
        assert_eq!((taken.serial, taken.entries[0].item.id.as_str()), (2000, "nord-night"));
    }

    #[test]
    fn a_list_signed_by_another_key_is_refused() {
        let (list, sig) = signed(2000);
        assert_eq!(accept(&list, &sig, &UpdateKeys::production(), 0), None);
        assert_eq!(accept(&list, &sig, &UpdateKeys::gallery(), 0), None, "no key built in yet");
    }

    #[test]
    fn a_list_changed_after_signing_is_refused() {
        let (list, sig) = signed(2000);
        assert_eq!(accept(&format!("{list} "), &sig, &test_keys(), 0), None);
        let other = list.replace("Nord Night", "Nord Nights");
        assert_eq!(accept(&other, &sig, &test_keys(), 0), None);
    }

    #[test]
    fn an_older_signed_list_is_refused() {
        let (list, sig) = signed(1000);
        assert!(accept(&list, &sig, &test_keys(), 1000).is_some());
        assert_eq!(accept(&list, &sig, &test_keys(), 2000), None);
    }

    #[test]
    fn a_signature_that_is_no_base64_is_refused() {
        let (list, _) = signed(2000);
        for sig in ["", "not base64!", "AAAA"] {
            assert_eq!(accept(&list, sig, &test_keys(), 0), None, "{sig}");
        }
    }

    /// A look whose answers are `web`, against the test's key; waits until it ends.
    fn look_at(cx: &mut gpui::TestAppContext, web: Web) {
        cx.update(|cx| look(cx, test_keys(), Arc::new(web), SITE.into()));
        until(cx, "the look", |cx| !cx.global::<Shelf>().looking);
    }

    fn serving(serial: u64) -> Web {
        let (list, sig) = signed(serial);
        let mut web = Web::default();
        web.0.insert(gallery::catalog_url(SITE), list.into_bytes());
        web.0.insert(gallery::sig_url(SITE), sig.into_bytes());
        web
    }

    #[gpui::test]
    fn a_taken_list_is_kept_and_raises_the_floor(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        look_at(cx, serving(2000));
        cx.update(|cx| {
            let shelf = cx.global::<Shelf>();
            assert!(shelf.fetched && !shelf.failed);
            assert_eq!(shelf.gallery.serial, 2000);
            assert_eq!(shelf.line(), "List of 2026-12-08");
            assert_eq!(floor(cx), 2000);
            let saved = crate::config::setting_value(cx, gallery::SERIAL_KEY);
            assert_eq!(saved, Some(&json!(2000)), "the floor is not saved");
        });
        let (list, sig) = signed(2000);
        assert_eq!(kept(data.path(), gallery::CATALOG_FILE), list);
        assert_eq!(kept(data.path(), gallery::SIG_FILE), sig);
        // An older list, signed as well, comes back: what is shown and kept stays.
        look_at(cx, serving(1000));
        cx.update(|cx| {
            let shelf = cx.global::<Shelf>();
            assert!(shelf.failed);
            assert_eq!(shelf.gallery.serial, 2000);
        });
        assert_eq!(kept(data.path(), gallery::CATALOG_FILE), list);
    }

    /// The floor holds with the setting gone (a config edited by hand): the kept list counts.
    #[gpui::test]
    fn a_kept_list_keeps_the_floor_without_its_setting(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        let (list, sig) = signed(2000);
        fs::write(data.path().join(gallery::CATALOG_FILE), &list).unwrap();
        fs::write(data.path().join(gallery::SIG_FILE), &sig).unwrap();
        app_on(cx, data.path());
        look_at(cx, serving(1000));
        cx.update(|cx| {
            let shelf = cx.global::<Shelf>();
            assert!(shelf.failed, "an older list was taken");
            assert_eq!(shelf.gallery.serial, 2000);
        });
        assert_eq!(kept(data.path(), gallery::CATALOG_FILE), list);
    }

    #[gpui::test]
    fn a_kept_list_edited_on_disk_counts_for_nothing(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        let (list, sig) = signed(2000);
        let edited = list.replace("Lukas", "Mallory");
        fs::write(data.path().join(gallery::CATALOG_FILE), edited).unwrap();
        fs::write(data.path().join(gallery::SIG_FILE), &sig).unwrap();
        app_on(cx, data.path());
        cx.update(|cx| {
            let shelf = cx.global::<Shelf>();
            assert!(!shelf.fetched);
            assert_eq!(shelf.gallery, gallery::bundled());
        });
    }

    #[gpui::test]
    fn a_kept_list_that_checks_out_shows_at_the_start(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        let (list, sig) = signed(2000);
        fs::write(data.path().join(gallery::CATALOG_FILE), &list).unwrap();
        fs::write(data.path().join(gallery::SIG_FILE), &sig).unwrap();
        app_on(cx, data.path());
        cx.update(|cx| assert!(cx.global::<Shelf>().fetched));
    }

    #[gpui::test]
    fn a_failed_look_keeps_what_is_shown_and_says_offline(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        look_at(cx, Web::default());
        cx.update(|cx| {
            let shelf = cx.global::<Shelf>();
            assert_eq!(shelf.gallery, gallery::bundled());
            assert_eq!(shelf.line(), "Built-in list \u{b7} offline");
        });
        assert!(!data.path().join(gallery::CATALOG_FILE).exists());
    }

    #[gpui::test]
    fn an_install_puts_the_file_in_themes_and_uses_it(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        let entry = nord(NORD);
        installs(cx, data.path(), &entry, NORD);
        assert_eq!(theme_file(data.path(), "nord-night").as_deref(), Some(NORD));
        let record = record(cx);
        assert_eq!(record.len(), 1);
        assert_eq!((record[0].file.as_str(), record[0].sha.as_str()), ("nord-night", SHA));
        assert_eq!(record[0].file_sha256, sha256_hex(NORD.as_bytes()));
        assert_eq!(in_use(cx).as_deref(), Some("nord-night"));
        assert!(nothing_staged(data.path()), "something was left in the staging folder");
    }

    /// A theme removed while its update is fetched stays removed, its file too, and is installed
    /// again only once that ended.
    #[gpui::test]
    fn a_theme_removed_while_it_updates_stays_removed(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        let entry = nord(NORD);
        installs(cx, data.path(), &entry, NORD);
        let (slow, asks, let_go) = crate::library_items::tests::slow(serve(&entry, NORD));
        cx.update(|cx| cx.global_mut::<Shelf>().fetch = slow);
        let into = Some(data.path().to_path_buf());
        let install = |cx: &mut App| install_in(cx, &entry, into.clone(), |_, _, _| {});
        cx.update(install);
        asks.recv_timeout(Duration::from_secs(20)).expect("the fetch began");
        cx.update(|cx| remove(cx, "nord-night"));
        cx.update(install);
        let said = cx.update(|cx| cx.global::<Shelf>().install_of("nord-night").cloned());
        assert_eq!(said, Some(Some(STILL_GOING.to_owned())));
        drop(let_go);
        until(cx, "the update", |cx| cx.global::<Shelf>().dropped.is_empty());
        assert!(record(cx).is_empty(), "it came back");
        assert_eq!(theme_file(data.path(), "nord-night"), None);
    }

    #[gpui::test]
    fn a_file_that_differs_installs_nothing(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        let entry = nord(NORD);
        let mut changed = serve(&entry, NORD);
        let evil = NORD.replace("88c0d0", "ff0000").into_bytes();
        for body in changed.0.values_mut().filter(|b| b.as_slice() == NORD.as_bytes()) {
            *body = evil.clone();
        }
        let said = install_from(cx, data.path(), &entry, changed).expect("refused");
        assert!(said.ends_with("nothing was installed."), "{said}");
        assert_eq!(theme_file(data.path(), "nord-night"), None);
        assert!(record(cx).is_empty());
        assert_eq!(in_use(cx), None);
    }

    #[gpui::test]
    fn a_theme_the_parser_refuses_is_not_installed(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        let bad = r##"{"name": "Nord Night", "chrome": {"accent": "blue"}}"##;
        let entry = nord(bad);
        let said = install_from(cx, data.path(), &entry, serve(&entry, bad)).expect("refused");
        assert!(said.contains("chrome.accent"), "{said}");
        assert!(said.ends_with("nothing was installed."), "{said}");
        assert_eq!(theme_file(data.path(), "nord-night"), None);
        assert!(nothing_staged(data.path()), "something was left in the staging folder");
    }

    #[gpui::test]
    fn an_install_goes_beside_a_users_file(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        let mine = r##"{"name": "My Nord", "base": "nord"}"##;
        put_theme(data.path(), "nord-night", mine);
        installs(cx, data.path(), &nord(NORD), NORD);
        assert_eq!(theme_file(data.path(), "nord-night").as_deref(), Some(mine), "the user's file");
        assert_eq!(theme_file(data.path(), "nord-night-2").as_deref(), Some(NORD));
        assert_eq!(record(cx)[0].file, "nord-night-2");
    }

    /// The gallery's entry at a newer commit, serving `text`.
    fn newer(text: &str) -> Entry {
        let mut entry = nord(text);
        entry.item.sha = "2".repeat(40);
        entry.item = pin(entry.item, &[(THEME, text)]);
        entry
    }

    #[gpui::test]
    fn an_update_of_an_unchanged_copy_replaces_it(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        installs(cx, data.path(), &nord(NORD), NORD);
        cx.update(|cx| theme_files::set_in_use(cx, None));
        let text = NORD.replace("88c0d0", "8fbcbb");
        installs(cx, data.path(), &newer(&text), &text);
        assert_eq!(theme_file(data.path(), "nord-night").as_deref(), Some(text.as_str()));
        assert!(theme_file(data.path(), "nord-night-2").is_none());
        let record = record(cx);
        let newest = "2".repeat(40);
        assert_eq!((record[0].file.as_str(), record[0].sha.as_str()), ("nord-night", &*newest));
        assert_eq!(in_use(cx), None, "an update puts nothing in use");
    }

    #[gpui::test]
    fn an_update_of_a_changed_copy_goes_beside_and_the_record_follows(
        cx: &mut gpui::TestAppContext,
    ) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        installs(cx, data.path(), &nord(NORD), NORD);
        let mine = NORD.replace("Nord Night", "Nord Night, mine");
        put_theme(data.path(), "nord-night", &mine);
        let text = NORD.replace("88c0d0", "8fbcbb");
        installs(cx, data.path(), &newer(&text), &text);
        assert_eq!(theme_file(data.path(), "nord-night").as_deref(), Some(mine.as_str()));
        assert_eq!(theme_file(data.path(), "nord-night-2").as_deref(), Some(text.as_str()));
        assert_eq!(record(cx)[0].file, "nord-night-2");
        assert_eq!(in_use(cx).as_deref(), Some("nord-night"), "what is in use stays");
    }

    #[gpui::test]
    fn removing_an_unchanged_copy_deletes_it(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        installs(cx, data.path(), &nord(NORD), NORD);
        assert_eq!(in_use(cx).as_deref(), Some("nord-night"));
        assert_eq!(cx.update(|cx| remove(cx, "nord-night")), None);
        assert_eq!(theme_file(data.path(), "nord-night"), None);
        assert!(record(cx).is_empty());
        assert_eq!(in_use(cx), None, "still in use");
    }

    /// A file there that cannot be read (here a folder of that name) is no free name.
    #[gpui::test]
    fn an_install_never_takes_the_name_of_a_file_it_cannot_read(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        fs::create_dir_all(data.path().join("themes").join("nord-night.json")).unwrap();
        installs(cx, data.path(), &nord(NORD), NORD);
        assert_eq!(theme_file(data.path(), "nord-night-2").as_deref(), Some(NORD));
        assert!(data.path().join("themes").join("nord-night.json").is_dir());
    }

    #[gpui::test]
    fn removing_a_changed_copy_keeps_the_file(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        installs(cx, data.path(), &nord(NORD), NORD);
        let mine = NORD.replace("Nord Night", "Nord Night, mine");
        put_theme(data.path(), "nord-night", &mine);
        let said = cx.update(|cx| remove(cx, "nord-night"));
        assert_eq!(said.as_deref(), Some("nord-night.json stays in themes as your own."));
        assert_eq!(theme_file(data.path(), "nord-night").as_deref(), Some(mine.as_str()));
        assert!(record(cx).is_empty());
    }

    #[gpui::test]
    fn a_failed_install_leaves_no_file_and_no_staging(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        let said = install_from(cx, data.path(), &nord(NORD), Web::default()).expect("refused");
        assert!(said.contains("website did not answer"), "{said}");
        assert_eq!(theme_file(data.path(), "nord-night"), None);
        assert!(nothing_staged(data.path()), "something was left in the staging folder");
        let staging = data.path().join(gallery::STAGING_DIR);
        // What an app that ended mid-install left goes at the next start.
        fs::create_dir_all(staging.join("nord-night")).unwrap();
        fs::write(staging.join("nord-night").join(THEME), NORD).unwrap();
        sweep_staging(data.path());
        assert!(!staging.exists());
    }

    /// Tries the gallery's `entry`, served by `web`, and waits for what it read.
    fn tried(cx: &mut gpui::TestAppContext, entry: &Entry, web: Web) -> Result<ThemeFile, String> {
        on_shelf(cx, entry, web);
        let got: Rc<RefCell<Option<Result<ThemeFile, String>>>> = Rc::default();
        let into = got.clone();
        let id = entry.item.id.clone();
        cx.update(|cx| try_theme(cx, &id, move |read, _| *into.borrow_mut() = Some(read)));
        until(cx, "the try", |_| got.borrow().is_some());
        got.borrow_mut().take().unwrap()
    }

    #[gpui::test]
    fn a_try_reads_the_theme_and_writes_nothing(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        let config = data.path().join(names::CONFIG_FILE);
        let before = fs::read(&config).ok();
        let entry = nord(NORD);
        let theme = tried(cx, &entry, serve(&entry, NORD)).unwrap();
        assert_eq!(theme.name, "Nord Night");
        assert_eq!(fs::read(&config).ok(), before, "the config changed");
        assert!(!data.path().join(theme_files::FOLDER).exists(), "a theme was written");
        assert!(nothing_staged(data.path()), "something was left in the staging folder");
        assert!(record(cx).is_empty());
    }

    #[gpui::test]
    fn a_theme_with_a_problem_is_not_tried_and_says_why(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        let bad = r##"{"name": "Nord Night", "chrome": {"accent": "blue"}}"##;
        let entry = nord(bad);
        let why = tried(cx, &entry, serve(&entry, bad)).unwrap_err();
        assert!(why.contains("chrome.accent"), "{why}");
    }

    /// A first install hands its theme to be shown at once (the folder's watcher may have read
    /// the file before it was in use); an update shows nothing.
    #[gpui::test]
    fn a_first_install_shows_its_theme_and_an_update_does_not(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        let shown: Rc<RefCell<Vec<(Palette, String)>>> = Rc::default();
        let install = |entry: &Entry, text: &str, cx: &mut gpui::TestAppContext| {
            on_shelf(cx, entry, serve(entry, text));
            let (into, at) = (shown.clone(), Some(data.path().to_path_buf()));
            let show = move |palette, file, _: &mut App| into.borrow_mut().push((palette, file));
            cx.update(|cx| install_in(cx, entry, at, show));
            assert_eq!(installed_after(cx, &entry.item.id), None);
        };
        install(&nord(NORD), NORD, cx);
        let first = shown.borrow().clone();
        assert_eq!(first.len(), 1);
        let want = theme_file::parse("nord-night", NORD).theme.unwrap().palette;
        assert_eq!(first[0], (want, "nord-night".to_owned()));
        let text = NORD.replace("88c0d0", "8fbcbb");
        install(&newer(&text), &text, cx);
        assert_eq!(shown.borrow().len(), 1, "an update showed its theme");
    }
}
