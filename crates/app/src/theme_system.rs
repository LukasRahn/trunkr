//! "Follow the system" (`trunkr_core::theme_system`): the day's and the night's theme kept in this
//! device's settings, and the one that shows as the system turns. `settings.themeFile` always names
//! the file that shows, so whoever asks for the theme in use hears the right one; the built-in
//! `settings.theme`, which other devices get too, changes only by a hand.

use gpui::App;
use serde_json::Value;
use trunkr_core::theme_file::Palette;
use trunkr_core::theme_system::{Follow, KEY, Pick, Picked};

use crate::theme_files::{SETTING, ThemeFiles};

/// The two themes, while this device follows the system.
pub fn follow(cx: &App) -> Option<Follow> {
    Follow::read(crate::config::setting_value(cx, KEY))
}

/// The theme that is the other side of `pick`, the night to a day: each of the two files names the
/// other (`pair`). A built-in theme has none.
pub fn other_side(pick: &Pick, cx: &App) -> Option<Pick> {
    let Pick::File(id) = pick else { return None };
    let good = &cx.try_global::<ThemeFiles>()?.look.good;
    let other = good.get(id)?.pair.as_ref()?;
    (good.get(other)?.pair.as_ref() == Some(id)).then(|| Pick::File(other.clone()))
}

/// The colours of `pick`; `None` for a theme file that is gone.
pub fn colours(pick: &Pick, cx: &App) -> Option<Palette> {
    match pick {
        Pick::Builtin(theme) => Some(Palette::builtin(*theme)),
        Pick::File(id) => {
            let files = cx.try_global::<ThemeFiles>()?;
            files.look.good.get(id).map(|theme| theme.palette)
        }
    }
}

fn picked(pick: Pick, cx: &App) -> Option<Picked> {
    let dark = !colours(&pick, cx)?.chrome.is_light();
    Some(Picked { other: other_side(&pick, cx), dark, pick })
}

/// What `follow` shows now, as `theme::activate` takes it. A theme file that is gone leaves the plain
/// theme of its side: a dark room gets no light window for it.
fn look(follow: &Follow, cx: &App) -> (Palette, Option<String>) {
    let of = |pick: &Pick| {
        let file = if let Pick::File(id) = pick { Some(id.clone()) } else { None };
        Some((colours(pick, cx)?, file))
    };
    let plain = Pick::plain(follow.shows_night);
    of(follow.shown())
        .or_else(|| of(&plain))
        .unwrap_or((Palette::builtin(Default::default()), None))
}

/// Keeps `follow`, and the file it shows as the one in use here. That nobody picked it stays known.
fn keep(follow: &Follow, cx: &mut App) {
    let (_, file) = look(follow, cx);
    let value = follow.write();
    crate::config::update(cx, |config| {
        let mut next = config.clone();
        if let Some(settings) = next.get_mut("settings").and_then(Value::as_object_mut) {
            settings.insert(KEY.into(), value);
            match file {
                Some(id) => settings.insert(SETTING.into(), id.into()),
                None => settings.shift_remove(SETTING),
            };
        }
        next
    });
}

/// The theme no longer follows the system; what shows stays.
pub fn stop(cx: &mut App) {
    if crate::config::setting_value(cx, KEY).is_none() {
        return;
    }
    crate::config::update(cx, |config| {
        let mut next = config.clone();
        if let Some(settings) = next.get_mut("settings").and_then(Value::as_object_mut) {
            settings.shift_remove(KEY);
        }
        next
    });
}

/// The theme `now`, which shows, begins to follow the system, `dark` or not: what is to show for it.
/// `asked`: the user switched it on.
pub fn begin(
    now: Pick,
    dark: bool,
    asked: bool,
    cx: &mut App,
) -> Option<(Palette, Option<String>)> {
    let follow = Follow::begin(picked(now, cx)?, dark, asked);
    keep(&follow, cx);
    Some(look(&follow, cx))
}

/// The user took `pick`, before it is saved as the theme in use.
pub fn took(pick: &Pick, cx: &mut App) {
    let (Some(mut follow), Some(picked)) = (follow(cx), picked(pick.clone(), cx)) else { return };
    if !follow.stays_with(&picked) {
        return stop(cx);
    }
    follow.pick(picked);
    keep(&follow, cx);
}

/// The system is dark now or not: what shows for it, if that is another theme than before.
pub fn turned(dark: bool, cx: &mut App) -> Option<(Palette, Option<String>)> {
    let mut follow = follow(cx)?;
    let before = follow.clone();
    let shows = follow.turn(dark);
    if follow != before {
        keep(&follow, cx);
    }
    shows.then(|| look(&follow, cx))
}

/// What shows while the theme follows the system.
pub fn shown(cx: &App) -> Option<(Palette, Option<String>)> {
    follow(cx).map(|follow| look(&follow, cx))
}

/// What a start shows then: the system may have turned since the last one. It is `dark` or not, once
/// that is known.
pub fn at_start(dark: Option<bool>, cx: &mut App) -> Option<(Palette, Option<String>)> {
    if let Some(dark) = dark {
        turned(dark, cx);
    }
    shown(cx)
}
