//! Settings › Appearance: the theme and the theme files, the panes' headers, motion, the title-bar cat
//! and the gallery's themes.

use gpui::{
    AnyElement, App, Context, Div, Entity, SharedString, Subscription, WeakEntity, Window, div,
    prelude::*, px,
};
use serde_json::{Value, json};
use trunkr_core::cat as title_cat;
use trunkr_core::chrome::ChromeTheme;
use trunkr_core::flags::Flags;
use trunkr_core::frame_size::FrameSize;
use trunkr_core::palette::ThemeId;
use trunkr_core::theme_file::{Palette, Problem};
use trunkr_ui::motion::{self, Motion};
use trunkr_ui::{Button, MenuItem, Select, SelectEvent, Size, flash_refused};

use super::rows::{Line, card, heading, icheck, irow, more, row, seg};
use super::{
    Cat, SettingsPanel, config_of, page_failed, set_setting, setting, setting_value, theme_history,
};
use crate::workspace::Workspace;

/// A row of the Theme select (#815): a built-in theme, or a theme file by its id.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::workspace) enum ThemePick {
    Builtin(ThemeId),
    File(String),
}

/// The Theme select's rows, and the one it shows.
pub(in crate::workspace) type ThemeRows = (Vec<(SharedString, ThemePick)>, usize);

const FRAMES: [(&str, FrameSize); 3] =
    [("Compact", FrameSize::Compact), ("Normal", FrameSize::Normal), ("Large", FrameSize::Large)];

/// The dark themes, the light ones, then the user's own files by name; the built-in ones before
/// those the app ships (#757). It shows what the window shows: the theme file in front, else its built-in theme
/// (Graphite after the way back, though the config's theme is another), else the config's.
pub(in crate::workspace) fn theme_rows(cx: &App) -> ThemeRows {
    let files = cx.try_global::<crate::theme_files::ThemeFiles>().map(|f| &f.look.good);
    let files = files.into_iter().flatten().map(|(id, f)| (f.name.clone(), id.clone()));
    let mut files: Vec<(String, String)> = files.collect();
    // The themes the app ships (#757) right after the ten, then the folder's by name.
    files.sort_by_key(|(name, id)| (!trunkr_core::theme_file::is_bundled(id), name.clone()));
    let builtin = ThemeId::ALL.iter().map(|t| (t.label().into(), ThemePick::Builtin(*t)));
    let files = files.into_iter().map(|(name, id)| (name.into(), ThemePick::File(id)));
    let mut rows: Vec<(SharedString, ThemePick)> = builtin.chain(files).collect();
    rows.sort_by_key(|(_, pick)| group_of(pick, cx));
    let at = |pick: &ThemePick| rows.iter().position(|(_, p)| p == pick);
    let shown = cx.try_global::<crate::theme::ActiveTheme>();
    let file = shown.and_then(|s| s.file.clone()).and_then(|id| at(&ThemePick::File(id)));
    let config = || config_of(cx).map(crate::theme::from_config).unwrap_or_default();
    let builtin = shown.filter(|s| s.file.is_none()).map_or_else(config, |s| s.palette.base);
    let at = file.or_else(|| at(&ThemePick::Builtin(builtin))).unwrap_or(0);
    (rows, at)
}

/// The colours of `pick`; `None` for a theme file that is gone.
pub(in crate::workspace) fn colours(pick: &ThemePick, cx: &App) -> Option<Palette> {
    match pick {
        ThemePick::Builtin(theme) => Some(Palette::builtin(*theme)),
        ThemePick::File(id) => {
            let files = cx.try_global::<crate::theme_files::ThemeFiles>()?;
            files.look.good.get(id).map(|theme| theme.palette)
        }
    }
}

/// #815: a built-in theme is the config's `theme` and ends this device's theme file; a theme file is
/// this device's `themeFile`, the config's theme left as it is. Either shows at once.
pub(in crate::workspace) fn use_theme(
    pick: ThemePick,
    workspace: &WeakEntity<Workspace>,
    cx: &mut App,
) {
    let Some(palette) = colours(&pick, cx) else { return };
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

/// The groups of the Theme select, in its order.
const GROUPS: [&str; 3] = ["Dark", "Light", "Your theme files"];

/// Which of [`GROUPS`] a theme is in.
pub(in crate::workspace) fn group_of(pick: &ThemePick, cx: &App) -> usize {
    match pick {
        ThemePick::Builtin(theme) => theme.is_light().into(),
        ThemePick::File(id) if !trunkr_core::theme_file::is_bundled(id) => 2,
        ThemePick::File(id) => {
            let files = cx.try_global::<crate::theme_files::ThemeFiles>();
            let shipped = files.and_then(|files| files.look.good.get(id));
            shipped.is_some_and(|theme| theme.palette.terminal.is_light()).into()
        }
    }
}

/// A theme's name below its group's heading, which says dark or light already. A file of the user's
/// keeps the name they gave it.
pub(in crate::workspace) fn short(name: &SharedString, group: usize) -> SharedString {
    let end = [" (dark)", " (light)"].get(group);
    let cut = end.and_then(|end| name.strip_suffix(end));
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
    /// The Theme select, its rows as [`theme_rows`] has them now.
    pub(super) fn theme_select(cx: &mut Context<Self>) -> (Entity<Select>, Subscription) {
        let (rows, at) = theme_rows(cx);
        let labels = rows.iter().map(|(label, pick)| short(label, group_of(pick, cx))).collect();
        let first = |group| rows.iter().position(|(_, pick)| group_of(pick, cx) == group);
        let headings = GROUPS.iter().enumerate();
        let headings = headings.filter_map(|(i, name)| Some((first(i)?, (*name).into()))).collect();
        let select =
            cx.new(|cx| Select::new(Size::Compact, labels, at, cx).with_headings(headings));
        let changed = cx.subscribe(&select, move |this, _, SelectEvent::Changed(i), cx| {
            if let Some((_, pick)) = rows.get(*i) {
                this.pick_theme(pick.clone(), cx);
            }
        });
        (select, changed)
    }

    /// The theme files or the config's theme changed: the Theme select follows.
    pub(super) fn themes_changed(&mut self, cx: &mut Context<Self>) {
        (self.theme, self._theme_changed) = Self::theme_select(cx);
        self.theme_from = theme_rows(cx);
        cx.notify();
    }

    pub(super) fn pick_theme(&mut self, pick: ThemePick, cx: &mut Context<Self>) {
        use_theme(pick, &self.workspace, cx);
        self.theme_from = theme_rows(cx);
    }

    pub(super) fn render_appearance(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let frame = FrameSize::parse(setting_value(cx, "frameSize").and_then(Value::as_str));
        let mut rows = vec![
            irow(
                "set-theme",
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().w(px(220.0)).child(self.theme.clone()))
                    .children(theme_history::history_button(cx)),
                t,
            ),
            irow(
                "set-theme-folder",
                Button::new("set-theme-folder-button", "Open folder")
                    .size(Size::Compact)
                    .on_press(|_, window, cx| open_theme_folder(window, cx)),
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
