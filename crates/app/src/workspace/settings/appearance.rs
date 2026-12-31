//! Settings › Appearance: the theme and the theme files, the panes' headers, motion, the title-bar cat
//! and the gallery's themes.

use gpui::{AnyElement, App, Context, Div, SharedString, WeakEntity, Window, div, prelude::*, px};
use serde_json::{Value, json};
use trunkr_core::cat as title_cat;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::flags::Flags;
use trunkr_core::frame_size::FrameSize;
use trunkr_core::palette::ThemeId;
use trunkr_core::theme_file::{Problem, ThemeFile};
use trunkr_core::theme_ours;
pub(in crate::workspace) use trunkr_core::theme_system::Pick as ThemePick;
use trunkr_ui::motion::{self, Motion};
use trunkr_ui::{Button, MenuItem, Size, flash_refused};

use super::rows::{Line, card, heading, icheck, irow, more, row, seg};
use super::{
    Cat, SettingsPanel, config_of, page_failed, set_setting, setting, setting_value, theme_history,
};
use crate::theme_system;
pub(in crate::workspace) use crate::theme_system::{colours, other_side};
use crate::workspace::Workspace;

/// The themes with their names, and which of them is in use.
pub(in crate::workspace) type ThemeRows = (Vec<(SharedString, ThemePick)>, usize);

const FRAMES: [(&str, FrameSize); 3] =
    [("Compact", FrameSize::Compact), ("Normal", FrameSize::Normal), ("Large", FrameSize::Large)];

/// The shipped pairs, day before night, the built-in dark themes, the light ones, then the user's own
/// files: a day and a night of theirs beside each other first, then the rest by name. One that is no
/// longer offered (`theme_ours::is_retired`) is there while the settings name it, as the day's or the
/// night's too, and for the rest of the run in which it was left: a click beside it takes nothing away for good. It shows what the
/// window shows: the theme file in front, else its built-in theme (Graphite after the way back,
/// though the config's theme is another), else the config's.
pub(in crate::workspace) fn theme_rows(cx: &App) -> ThemeRows {
    let good = cx.try_global::<crate::theme_files::ThemeFiles>().map(|f| &f.look.good);
    let shown = cx.try_global::<crate::theme::ActiveTheme>();
    let config = config_of(cx).map(crate::theme::from_config);
    let file = |id: &str| {
        let theme = good?.get(id)?;
        Some((theme.name.clone().into(), ThemePick::File(id.to_owned())))
    };
    let builtin = |id: ThemeId| (id.label().into(), ThemePick::Builtin(id));
    let follow = theme_system::follow(cx);
    let was_shown = |id: &str| {
        let is = |pick: &ThemePick| match pick {
            ThemePick::Builtin(theme) => theme.id() == id,
            ThemePick::File(file) => file == id,
        };
        config.is_some_and(|theme| theme.id() == id)
            || follow.as_ref().is_some_and(|f| is(f.shown()) || is(f.next()))
            || crate::theme_files::in_use(cx).as_deref() == Some(id)
            || crate::theme::seen(id, cx)
    };
    let mut rows: Vec<(SharedString, ThemePick)> = Vec::new();
    rows.extend(theme_ours::DUOS.iter().flat_map(|duo| [duo.day.0, duo.night.0]).filter_map(file));
    let offered = theme_ours::DARK.iter().chain(&theme_ours::LIGHT).map(|(id, _)| builtin(*id));
    let retired = ThemeId::ALL.into_iter().filter(|id| theme_ours::is_retired(id.id()));
    let retired = retired.filter(|id| was_shown(id.id())).map(builtin);
    rows.extend(offered.chain(retired));
    let bundled = |id: &&String| trunkr_core::theme_file::is_bundled(id);
    let gone = good.into_iter().flatten().map(|(id, _)| id).filter(bundled);
    rows.extend(
        gone.filter(|id| theme_ours::is_retired(id) && was_shown(id)).filter_map(|id| file(id)),
    );
    rows.extend(
        own_files(good.into_iter().flatten().collect(), cx).iter().filter_map(|id| file(id)),
    );
    rows.sort_by_key(|(_, pick)| group_of(pick, cx));
    let at = |pick: &ThemePick| rows.iter().position(|(_, p)| p == pick);
    let file = shown.and_then(|s| s.file.clone()).and_then(|id| at(&ThemePick::File(id)));
    let builtin = shown.filter(|s| s.file.is_none()).map(|s| s.palette.base);
    let builtin = builtin.or(config).unwrap_or_default();
    let at = file.or_else(|| at(&ThemePick::Builtin(builtin))).unwrap_or(0);
    (rows, at)
}

/// The ids of the user's own files among `good`, as Settings lists them.
fn own_files<'a>(mut good: Vec<(&'a String, &'a ThemeFile)>, cx: &App) -> Vec<&'a String> {
    good.retain(|(id, _)| !trunkr_core::theme_file::is_bundled(id));
    good.sort_by_key(|(id, theme)| (theme.name.clone(), *id));
    let mut ids: Vec<&String> = Vec::new();
    // A pair where its first is by name, the day before the night.
    for (id, theme) in &good {
        let other = other_side(&ThemePick::File((*id).clone()), cx);
        let other = good.iter().find(|(o, _)| Some(ThemePick::File((*o).clone())) == other);
        let Some((other, second)) = other.filter(|_| !ids.contains(id)) else { continue };
        let day_first = theme.palette.chrome.is_light() || !second.palette.chrome.is_light();
        ids.extend(if day_first { [*id, *other] } else { [*other, *id] });
    }
    let alone: Vec<&String> =
        good.iter().map(|(id, _)| *id).filter(|id| !ids.contains(id)).collect();
    ids.extend(alone);
    ids
}

/// #815: a built-in theme is the config's `theme` and ends this device's theme file; a theme file is
/// this device's `themeFile`, the config's theme left as it is. Either shows at once, and is a side
/// of a theme that follows the system.
pub(in crate::workspace) fn use_theme(
    pick: ThemePick,
    workspace: &WeakEntity<Workspace>,
    cx: &mut App,
) {
    let Some(palette) = colours(&pick, cx) else { return };
    theme_system::took(&pick, cx);
    let file = match pick {
        ThemePick::Builtin(theme) => {
            crate::theme_files::set_in_use(cx, None);
            set_setting(cx, "theme", json!(theme.id()));
            None
        }
        ThemePick::File(id) => {
            crate::theme_files::set_in_use(cx, Some(&id));
            Some(id)
        }
    };
    let _ = workspace.update(cx, |ws, cx| ws.apply_theme(palette, file, cx));
}

/// The switch "Follow the system": on, the theme in use is the day's or the night's, and the one for
/// now shows; off, the theme that shows stays.
fn follow_system(on: bool, workspace: &WeakEntity<Workspace>, cx: &mut App) {
    let (rows, now) = theme_rows(cx);
    let Some((_, now)) = rows.into_iter().nth(now) else { return };
    if !on {
        theme_system::stop(cx);
        return use_theme(now, workspace, cx);
    }
    let dark = crate::theme::system_is_dark(cx);
    let Some((palette, file)) = theme_system::begin(now, dark, true, cx) else { return };
    // Picked now, whoever picked the theme before.
    crate::theme_files::set_in_use(cx, file.as_deref());
    let _ = workspace.update(cx, |ws, cx| ws.apply_theme(palette, file, cx));
}

/// Which group a theme is in: the shipped pairs, the dark ones, the light ones, the user's own files.
pub(in crate::workspace) fn group_of(pick: &ThemePick, cx: &App) -> usize {
    let alone = |light: bool| if light { 2 } else { 1 };
    match pick {
        ThemePick::Builtin(theme) => alone(theme.is_light()),
        ThemePick::File(id) if !trunkr_core::theme_file::is_bundled(id) => super::theme_tiles::OWN,
        ThemePick::File(_) if other_side(pick, cx).is_some() => 0,
        ThemePick::File(_) => alone(colours(pick, cx).is_some_and(|p| p.terminal.is_light())),
    }
}

/// A theme's name below its group's heading, which says dark or light already. A file of the user's
/// keeps the name they gave it.
pub(in crate::workspace) fn short(name: &SharedString, group: usize) -> SharedString {
    let end = ["", " (dark)", " (light)"].get(group).filter(|end| !end.is_empty());
    let cut = end.and_then(|end| name.strip_suffix(*end));
    cut.map_or_else(|| name.clone(), |cut| cut.to_owned().into())
}

/// The theme files with a mistake, under the row of their folder: what is wrong in words, the line
/// `PROBLEMS.txt` has on hover, and a way to the file.
fn broken_files<'a>(t: &ChromeTheme, cx: &'a App) -> Vec<AnyElement> {
    let Some(files) = cx.try_global::<crate::theme_files::ThemeFiles>() else { return Vec::new() };
    let wrong = |(id, (read, _)): (&'a String, &'a (Result<(), Problem>, _))| {
        Some((id, read.as_ref().err()?))
    };
    let of = |(i, (id, problem)): (usize, (&String, &Problem))| {
        let name = format!("{id}.json");
        let file = files.dir.as_ref().map(|dir| dir.join(&name));
        let open = Button::new(("set-theme-broken", i), "Open file").size(Size::Compact).on_press(
            move |_, _, cx| {
                if let Some(file) = &file {
                    cx.open_with_system(file);
                }
            },
        );
        let line = Line::wrong(problem.in_words(), problem.to_string());
        row(name, Some(line), None, open, t)
    };
    files.look.problems.iter().filter_map(wrong).enumerate().map(of).collect()
}

/// Settings' Open folder (#815): the themes folder in the system's file manager, with its guide.
pub(super) fn open_theme_folder(window: &mut Window, cx: &mut App) {
    let Some(dir) = crate::theme_files::folder(cx) else {
        return flash_refused(window, cx, "No data folder");
    };
    match crate::theme_files::ensure(&dir) {
        Ok(()) => cx.open_with_system(&dir),
        Err(e) => page_failed(Cat::Appearance.label(), format!("Themes folder: {e}"), window, cx),
    }
}

impl SettingsPanel {
    /// `width` is the page's.
    pub(super) fn render_appearance(
        &self,
        width: f32,
        window: &Window,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let frame = FrameSize::parse(setting_value(cx, "frameSize").and_then(Value::as_str));
        let (follows, workspace) = (theme_system::follow(cx).is_some(), self.workspace.clone());
        let mut rows = vec![
            icheck("set-theme-system", follows, move |on, window, cx| {
                crate::theme_wave::is_pressed(window, cx);
                follow_system(on, &workspace, cx);
            })
            .into_any_element(),
            self.render_themes(width, window, t, cx),
            irow(
                "set-theme-folder",
                div()
                    .flex()
                    .gap(px(tokens::SPACE_SM))
                    .children(theme_history::history_button(cx))
                    .child(
                        Button::new("set-theme-folder-button", "Open folder")
                            .size(Size::Compact)
                            .on_press(|_, window, cx| open_theme_folder(window, cx)),
                    ),
                t,
            ),
        ];
        rows.extend(broken_files(t, cx));
        let mut panes = vec![irow(
            "set-framesize",
            seg("set-framesize", &FRAMES.map(|(l, f)| (l, f == frame)), t, |i, cx| {
                set_setting(cx, "frameSize", json!(FRAMES[i].1.as_str()))
            }),
            t,
        )];
        if Flags::this_build().title_bar_cat {
            panes.push(cat_row(cx));
        }
        // Motion (#192): whether anything moves, and while it does, how fast.
        let now = Motion::from_settings(config_of(cx).and_then(|c| c.get("settings")));
        let modes = motion::Mode::ALL.map(|m| (m.label(), m == now.mode));
        let speeds = motion::Speed::ALL.map(|s| (s.label(), s == now.speed));
        let mut motion_rows = vec![irow(
            "set-motion",
            seg("set-motion", &modes, t, |i, cx| {
                set_setting(cx, motion::MODE_KEY, json!(motion::Mode::ALL[i].id()))
            }),
            t,
        )];
        if motion::moving(cx) {
            motion_rows.push(irow(
                "set-motion-speed",
                seg("set-motion-speed", &speeds, t, |i, cx| {
                    set_setting(cx, motion::SPEED_KEY, json!(motion::Speed::ALL[i].id()))
                }),
                t,
            ));
        }
        div()
            .child(heading("Theme", true, t))
            .child(card(rows, t))
            .child(heading("Panes and title bar", false, t))
            .child(card(panes, t))
            .child(heading("Motion", false, t))
            .child(card(motion_rows, t))
            .children(self.gallery.clone())
    }
}

/// The title-bar cat (#748, flag `TITLE_BAR_CAT`): her switch, and in the row's menu her sounds.
pub(in crate::workspace) fn cat_row(cx: &App) -> AnyElement {
    let on = setting(cx, title_cat::KEY, true);
    let sounds = |cx: &App| {
        let sounds = setting(cx, title_cat::SOUND_KEY, true);
        let turn = move |_: &mut Window, cx: &mut App| {
            set_setting(cx, title_cat::SOUND_KEY, json!(!sounds))
        };
        vec![MenuItem::item("Cat sounds", turn).icon(crate::icons::SOUND).current(sounds)]
    };
    icheck("set-cat", on, |on, _, cx| set_setting(cx, title_cat::KEY, json!(on)))
        .beside(on.then(|| more("set-cat-more", sounds)))
        .into_any_element()
}
