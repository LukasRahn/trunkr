//! The settings the window shows while it runs: every config write is compared with what was
//! applied last ([`Workspace::settings_changed`]), and only a setting that changed is applied.
//! `workspace::SetTheme` and `workspace::SetFrameSize` switch through the same helpers.

use gpui::{App, Context, KeyDownEvent, Window};
use manifold_config::repair::Config;
use manifold_core::frame_size::FrameSize;
use manifold_core::keybindings::{chord_from_key, way_back_chord};
use manifold_core::palette::ThemeId;
use manifold_core::theme_file::Palette;
use manifold_core::zoom::{DEFAULT_FONT_SIZE, clamp_to_range};
use manifold_discord::presence_enabled;
use manifold_discord::service::Options;
use manifold_ui::motion::{self, Motion};
use serde_json::Value;

use super::Workspace;
use super::settings::config_of;
use crate::theme::{ActiveFrame, ActiveTheme};

/// A gallery theme on screen for a look before its install (#942): nothing of it is saved.
pub(super) struct Trial {
    id: String,
    name: String,
    /// What was shown before the first trial.
    kept: (Palette, Option<String>),
}

/// What of the settings the window shows while it runs, as the config had it when it was last
/// applied: a change in the config is applied, a live switch (`--actions workspace::SetTheme`)
/// stays until the config changes that setting.
#[derive(Clone, PartialEq)]
pub(super) struct Applied {
    theme: ThemeId,
    frame: FrameSize,
    font: f32,
    scrollback: u64,
    pulse: Value,
    discord: Options,
    /// `paneModifier` and `keybindings`: the chords.
    keys: (Value, Value),
    /// The SSH profiles, whose names the panes on them show.
    ssh_profiles: Value,
    motion: Motion,
}

impl Applied {
    pub(super) fn of(cx: &App) -> Applied {
        let empty = Config::new();
        let config = config_of(cx).unwrap_or(&empty);
        let settings = config.get("settings");
        let value = |key: &str| settings.and_then(|s| s.get(key));
        Applied {
            theme: crate::theme::from_config(config),
            frame: crate::theme::frame_from_config(config),
            font: value("fontSize")
                .and_then(Value::as_f64)
                .map_or(DEFAULT_FONT_SIZE, clamp_to_range) as f32,
            scrollback: value("scrollback").and_then(Value::as_u64).unwrap_or(10_000),
            pulse: value("pulse").cloned().unwrap_or(Value::Null),
            discord: Options {
                enabled: presence_enabled(config),
                show_workspace: manifold_discord::show_workspace(config),
                show_tokens: manifold_discord::show_tokens(config),
            },
            ssh_profiles: config.get("sshProfiles").cloned().unwrap_or(Value::Null),
            motion: Motion::from_settings(settings),
            keys: (
                value("paneModifier").cloned().unwrap_or(Value::Null),
                value("keybindings").cloned().unwrap_or(Value::Null),
            ),
        }
    }
}

/// What the way back says it brought back (#940).
pub(super) const WAY_BACK_SAID: &str = "Default layout and Graphite";

/// Whether `e` is the way back's key (#815): `Ctrl+Shift+R`, on a Mac `Shift+Cmd+R`.
pub(super) fn is_way_back(e: &KeyDownEvent) -> bool {
    let (k, mac) = (&e.keystroke, cfg!(target_os = "macos"));
    let m = &k.modifiers;
    let chord = chord_from_key(&k.key, m.control, m.alt, m.shift, m.platform, mac);
    chord.as_deref() == Some(way_back_chord(mac))
}

impl Workspace {
    /// The config changed (Settings, a sync, the zoom's own save): new panes take the shell,
    /// command and account from now on, and what the window shows follows each setting that
    /// changed. Cheap when none did: the session autosave writes the config every few seconds.
    pub(super) fn settings_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(config) = config_of(cx) {
            self.launcher.reload(config);
        }
        self.cat_follows_settings(cx);
        let now = Applied::of(cx);
        let before = std::mem::replace(&mut self.applied, now.clone());
        if now == before {
            return;
        }
        if now.theme != before.theme {
            // A theme file in front (#815) stays until it is left: the config's theme lies under.
            let theme = Palette::builtin(now.theme);
            let shown = cx.try_global::<ActiveTheme>();
            // A trial stays on screen: its end reads the config (#942).
            let tried = self.open.trial.is_some();
            if !tried && shown.is_none_or(|s| s.file.is_none() && s.palette != theme) {
                self.apply_theme(theme, None, cx);
            }
        }
        if now.frame != before.frame {
            self.apply_frame(now.frame, cx);
        }
        if now.font != before.font && now.font != self.font_size {
            self.set_global_font(now.font, window, cx);
        }
        if now.scrollback != before.scrollback {
            for pane in self.panes.values() {
                pane.view.read(cx).set_scrollback(now.scrollback as usize);
            }
        }
        if now.pulse != before.pulse {
            cx.set_global(crate::pulse::PulseSettings(now.pulse.clone()));
        }
        if now.keys != before.keys {
            crate::bind_all_keys(cx);
        }
        if now.motion != before.motion {
            motion::set(cx, now.motion);
            // A blink that stood still starts, one that runs stops at its next frame.
            self.keep_blinking(window, cx);
        }
        if now.ssh_profiles != before.ssh_profiles {
            // A rename shows in the header of every pane on that profile at once (Electron's
            // `refreshSshLabels`); a new host or port takes effect at the next connect.
            let profiles = crate::config::list(cx, "sshProfiles");
            for pane in self.panes.values_mut().filter(|p| p.ssh_label.is_some()) {
                pane.ssh_label = self.launcher.ssh_label(&pane.launch, &profiles);
            }
            cx.notify();
        }
        if now.discord != before.discord {
            if cx.has_global::<crate::Discord>() {
                cx.global::<crate::Discord>().0.set_options(now.discord);
            } else if now.discord.enabled
                && let Some(discord) = config_of(cx).and_then(crate::start_discord)
            {
                cx.set_global(discord);
            }
        }
        cx.notify();
    }

    /// Every pane, also those in other tabs or behind a maximized one, so none shows the old
    /// colours when it comes back.
    pub(super) fn apply_theme(
        &self,
        palette: Palette,
        file: Option<String>,
        cx: &mut Context<Self>,
    ) {
        crate::theme::activate(palette, file, cx);
        for pane in self.panes.values() {
            pane.view.update(cx, |view, cx| view.set_theme(palette.terminal, cx));
        }
    }

    /// #815: the theme file in use as the themes folder has it after a look. A good new version is
    /// shown; a broken one keeps what is shown and says why, once per look that read it; a gone
    /// one leaves the config's built-in theme, the setting kept, so the file shows when it is back.
    pub(super) fn follow_theme_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A trial stays on screen; its end reads the new version (#942).
        if self.open.trial.is_some() {
            return;
        }
        // The file on screen too: the gallery's Remove ends its use before a look sees it gone.
        let on_screen = cx.try_global::<ActiveTheme>().and_then(|t| t.file.clone());
        let Some(id) = crate::theme_files::in_use(cx).or(on_screen) else { return };
        let Some(files) = cx.try_global::<crate::theme_files::ThemeFiles>() else { return };
        if !files.changed.contains(&id) {
            return;
        }
        let good = files.look.good.get(&id).cloned();
        let read = files.look.problems.get(&id).map(|(result, _)| result.clone());
        match read {
            Some(Ok(())) => {
                if let Some(file) = good {
                    self.apply_theme(file.palette, Some(id), cx);
                }
            }
            Some(Err(problem)) => {
                let name = good.map_or(id, |file| file.name);
                manifold_ui::toast_refused(window, cx, format!("{name}: {problem}"));
            }
            None => {
                let shown = cx.try_global::<ActiveTheme>().and_then(|t| t.file.clone());
                if shown.as_deref() == Some(id.as_str()) {
                    let theme = config_of(cx).map(crate::theme::from_config);
                    self.apply_theme(Palette::builtin(theme.unwrap_or_default()), None, cx);
                }
            }
        }
    }

    /// #1026: the theme in use as the themes folder last read it good, or the config's built-in
    /// one: what shows after a package's Remove gave back the theme in use before it.
    pub(super) fn show_theme_in_use(&mut self, cx: &mut Context<Self>) {
        let file = crate::theme_files::in_use(cx);
        let files = cx.try_global::<crate::theme_files::ThemeFiles>();
        let good = file.as_ref().and_then(|f| Some(files?.look.good.get(f)?.palette));
        match (file, good) {
            (Some(file), Some(palette)) => self.apply_theme(palette, Some(file), cx),
            _ => {
                let theme = config_of(cx).map(crate::theme::from_config);
                self.apply_theme(Palette::builtin(theme.unwrap_or_default()), None, cx);
            }
        }
    }

    /// #815: back to Graphite from any theme. It ends this device's theme file and writes nothing
    /// else, so Graphite stays until a theme is picked or the config's theme changes. #940: and
    /// back to the default layout, which ends this device's layout file.
    pub(super) fn way_back(&mut self, cx: &mut Context<Self>) {
        (self.open.trial, self.open.trying) = (None, None);
        crate::theme_files::set_in_use(cx, None);
        self.apply_theme(Palette::builtin(ThemeId::Graphite), None, cx);
        crate::layout_files::set_in_use(cx, None);
        self.show_layout(None, cx);
        // For the rest of the run, until a layout is picked again.
        (self.layout_want, self.layout_back) = (None, true);
        // The drawer's Undo would set what the user just left (#1173); its agent hears of it.
        let talk = &mut self.customise.talk;
        if !talk.turns.is_empty() {
            talk.drop_undos();
            talk.tell("The user went back to the default theme and layout (Ctrl+Shift+R).".into());
        }
    }

    /// #942: the user's Try of the gallery's entry `id`: its theme shows once fetched, unless a
    /// trial ends first or a later Try is wanted instead.
    pub(super) fn want_trial(&mut self, id: &str, cx: &mut Context<Self>) {
        self.open.trying = Some(id.to_owned());
        cx.notify();
    }

    /// The entry whose Try is still fetching.
    pub(super) fn trying(&self) -> Option<&str> {
        self.open.trying.as_deref()
    }

    /// The Try of `id` failed: its row offers Try again.
    pub(super) fn forget_try(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.open.trying.take_if(|wanted| *wanted == id).is_some() {
            cx.notify();
        }
    }

    /// #942: the gallery's theme `name` (entry `id`) on screen, nothing saved, if its Try is still
    /// wanted ([`want_trial`](Self::want_trial)); the first trial keeps what was shown, for
    /// [`end_trial`](Self::end_trial) to fall back on.
    pub(super) fn start_trial(
        &mut self,
        id: String,
        name: String,
        palette: Palette,
        cx: &mut Context<Self>,
    ) {
        // A Try the user left (Esc, Back, another page) or clicked past starts nothing.
        if self.open.trying.take_if(|wanted| *wanted == id).is_none() {
            cx.notify();
            return;
        }
        let shown = cx.try_global::<ActiveTheme>().map(|t| (t.palette, t.file.clone()));
        let kept = match self.open.trial.take() {
            Some(trial) => trial.kept,
            None => shown.unwrap_or_else(|| (crate::theme::palette(cx), None)),
        };
        self.open.trial = Some(Trial { id, name, kept });
        self.apply_theme(palette, None, cx);
        cx.notify();
    }

    /// A trial ends: the theme in use as it is now shows (the file in use, read good; else the
    /// config's built-in theme; else what the trial kept). Nothing without a trial.
    pub(super) fn end_trial(&mut self, cx: &mut Context<Self>) {
        self.open.trying = None;
        let Some(trial) = self.open.trial.take() else { return };
        let files = cx.try_global::<crate::theme_files::ThemeFiles>();
        let file = crate::theme_files::in_use(cx).and_then(|id| {
            let good = files?.look.good.get(&id)?.palette;
            Some((good, Some(id)))
        });
        let builtin = config_of(cx).map(|c| (Palette::builtin(crate::theme::from_config(c)), None));
        let (palette, file) = file.or(builtin).unwrap_or(trial.kept);
        self.apply_theme(palette, file, cx);
        cx.notify();
    }

    /// The trial under way: the gallery entry's id and name.
    pub(super) fn trial(&self) -> Option<(&str, &str)> {
        self.open.trial.as_ref().map(|t| (t.id.as_str(), t.name.as_str()))
    }

    /// The way back's key, ahead of dialogs, menus and the terminal.
    pub(super) fn way_back_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A row of the Keys page that records takes the chord, and refuses it (`Refusal::WayBack`).
        let recording = self.open.settings.as_ref().is_some_and(|(p, _)| p.read(cx).is_recording());
        if is_way_back(e) && !recording {
            self.way_back(cx);
            manifold_ui::toast(window, cx, WAY_BACK_SAID);
            cx.stop_propagation();
        }
    }

    /// Every pane takes the new padding, also those in other tabs (Electron's `setFrameSize`).
    pub(super) fn apply_frame(&self, size: FrameSize, cx: &mut Context<Self>) {
        cx.set_global(ActiveFrame(size));
        for pane in self.panes.values() {
            pane.view.update(cx, |_, cx| cx.notify());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::pane::Shell;
    use crate::theme_files::{self, ThemeFiles};
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use manifold_core::layout::{PaneId, Tabs};
    use manifold_core::palette::Rgb;
    use manifold_core::shell::PaneLaunch;
    use manifold_core::theme_style::Fill;
    use std::path::Path;

    /// Pane 1 in a tab, pane 2 in a second one, their shells never started.
    fn setup(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        let file = manifold_config::store::ConfigFile::detached(
            manifold_config::repair::Platform::current(),
        );
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            manifold_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut tabs = Tabs::new(&[(1, PaneLaunch::default())], 1);
            tabs.open_tab(2, &PaneLaunch::default());
            let shells = [1, 2]
                .map(|id: PaneId| {
                    let none = || "none".to_owned();
                    let palette = Palette::builtin(ThemeId::default());
                    let shell = Shell::start_pane(Err(none()), Some(none()), palette).unwrap();
                    (id, PaneLaunch::default(), shell)
                })
                .into_iter()
                .collect();
            let mut ws = Workspace::new(tabs, shells, launcher, false, window, cx);
            ws.boot = super::super::Boot::Gone;
            ws
        });
        cx.update(|window, _| window.activate_window());
        super::super::ssh_exit::wait_until_ended(&view, cx);
        (view, cx)
    }

    /// #815: a theme file's palette reaches the window and every terminal, also one in a tab
    /// behind.
    #[gpui::test]
    fn apply_theme_recolours_every_pane_with_the_palette(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let mut palette = Palette::builtin(ThemeId::Nord);
        palette.terminal.background = Rgb::hex(0x010203);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| ws.apply_theme(palette, Some("forest".into()), cx))
        });
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.panes.len(), 2);
            for pane in ws.panes.values() {
                assert_eq!(pane.view.read(cx).theme().background, Rgb::hex(0x010203));
            }
            let shown = cx.global::<ActiveTheme>();
            assert_eq!((shown.palette, shown.file.as_deref()), (palette, Some("forest")));
            assert_eq!(*manifold_ui::chrome(cx), palette.chrome);
        });
    }

    /// #815: the config's theme lies under a theme file in front: a change of it waits until the
    /// file is left.
    #[gpui::test]
    fn a_config_theme_change_leaves_a_theme_file_in_front(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let mut palette = Palette::builtin(ThemeId::Nord);
        palette.chrome.accent = manifold_core::chrome::Rgba::hex(0x4caf7a);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.apply_theme(palette, Some("forest".into()), cx);
                crate::config::set_setting(cx, "theme", serde_json::json!("light"));
                ws.settings_changed(window, cx);
            })
        });
        cx.update(|_, cx| assert_eq!(crate::theme::palette(cx), palette, "the file stays"));
    }

    const FOREST: &str = r##"{"base":"nord","terminal":{"background":"#010203"}}"##;
    /// Longer than `FOREST`: a look sees a new size whatever the clock's resolution.
    const FOREST_LATER: &str = r##"{"base":"nord","terminal":{"background":"#040506"}}  "##;

    /// The themes folder in `dir`: its own subfolder, as the history (#943) goes beside it.
    fn themes_in(dir: &Path) -> std::path::PathBuf {
        let themes = dir.join(theme_files::FOLDER);
        std::fs::create_dir_all(&themes).unwrap();
        themes
    }

    fn write_forest(dir: &Path, text: &str) {
        std::fs::write(themes_in(dir).join("forest.json"), text).unwrap();
    }

    /// The themes folder `dir` as the start reads it, with `forest` in use on this device.
    fn open_with_forest(dir: &Path, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            crate::config::set_setting(cx, theme_files::SETTING, serde_json::json!("forest"));
            cx.set_global(theme_files::open(Some(themes_in(dir))));
        });
    }

    /// One look at the folder, taken in as the watch takes it.
    fn look_again(dir: &Path, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            let last = cx.global::<ThemeFiles>().look.clone();
            let next = theme_files::look(&themes_in(dir), &last).expect("the folder changed");
            theme_files::take(next, cx);
        });
    }

    fn backgrounds(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<Rgb> {
        cx.update(|_, cx| {
            let panes = view.read(cx).panes.values();
            panes.map(|pane| pane.view.read(cx).theme().background).collect()
        })
    }

    fn last_toast(cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|window, cx| {
            let host = manifold_ui::OverlayHost::for_window(window, cx)?;
            host.read(cx).last_toast().map(|text| text.to_string())
        })
    }

    /// #815: the theme file in use, changed on disk, reaches the window and every terminal.
    #[gpui::test]
    fn a_changed_theme_in_use_recolours_the_window_and_every_terminal(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let tmp = tempfile::tempdir().unwrap();
        write_forest(tmp.path(), FOREST);
        open_with_forest(tmp.path(), cx);
        assert_eq!(backgrounds(&view, cx), [Rgb::hex(0x010203); 2]);
        write_forest(tmp.path(), FOREST_LATER);
        look_again(tmp.path(), cx);
        assert_eq!(backgrounds(&view, cx), [Rgb::hex(0x040506); 2]);
        cx.update(|_, cx| {
            let shown = cx.global::<ActiveTheme>();
            assert_eq!(shown.file.as_deref(), Some("forest"));
            assert_eq!(shown.palette.base, ThemeId::Nord);
        });
        assert_eq!(last_toast(cx), None);
    }

    /// #815: a broken save of the theme in use keeps its last good version and says why, and a
    /// save half written when the look came applies whole at the next one.
    #[gpui::test]
    fn a_broken_theme_in_use_keeps_the_last_good_and_toasts(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let tmp = tempfile::tempdir().unwrap();
        write_forest(tmp.path(), FOREST);
        open_with_forest(tmp.path(), cx);
        write_forest(tmp.path(), r#"{"terminal":{"backg"#);
        look_again(tmp.path(), cx);
        assert_eq!(backgrounds(&view, cx), [Rgb::hex(0x010203); 2], "the last good");
        let said = last_toast(cx).expect("a toast says why");
        // #938: one short line, not serde's whole sentence.
        assert_eq!(said, "forest: not JSON at line 1, column 19");
        write_forest(tmp.path(), FOREST_LATER);
        look_again(tmp.path(), cx);
        assert_eq!(backgrounds(&view, cx), [Rgb::hex(0x040506); 2], "the whole save");
    }

    /// #815: the theme file in use deleted: the config's built-in theme shows, and the file
    /// shows again when it is back.
    #[gpui::test]
    fn a_deleted_theme_in_use_shows_the_built_in_theme(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let tmp = tempfile::tempdir().unwrap();
        write_forest(tmp.path(), FOREST);
        open_with_forest(tmp.path(), cx);
        std::fs::remove_file(themes_in(tmp.path()).join("forest.json")).unwrap();
        look_again(tmp.path(), cx);
        let graphite = Palette::builtin(ThemeId::Graphite);
        assert_eq!(backgrounds(&view, cx), [graphite.terminal.background; 2]);
        cx.update(|_, cx| {
            assert_eq!(crate::theme::palette(cx), graphite);
            assert_eq!(cx.global::<ActiveTheme>().file, None);
            assert_eq!(theme_files::in_use(cx).as_deref(), Some("forest"), "the setting stays");
        });
        write_forest(tmp.path(), FOREST);
        look_again(tmp.path(), cx);
        assert_eq!(backgrounds(&view, cx), [Rgb::hex(0x010203); 2]);
    }

    /// #942: the gallery's Remove ends the use of the file it deletes: the built-in theme shows.
    #[gpui::test]
    fn a_removed_theme_file_no_longer_in_use_leaves_the_screen(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let tmp = tempfile::tempdir().unwrap();
        write_forest(tmp.path(), FOREST);
        open_with_forest(tmp.path(), cx);
        std::fs::remove_file(themes_in(tmp.path()).join("forest.json")).unwrap();
        cx.update(|_, cx| theme_files::set_in_use(cx, None));
        look_again(tmp.path(), cx);
        let graphite = Palette::builtin(ThemeId::Graphite);
        assert_eq!(backgrounds(&view, cx), [graphite.terminal.background; 2]);
        cx.update(|_, cx| assert_eq!(cx.global::<ActiveTheme>().file, None));
    }

    /// #815: a start with a broken theme file in use shows the built-in theme and says why.
    #[gpui::test]
    fn a_start_with_a_broken_theme_file_shows_the_built_in_theme(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let tmp = tempfile::tempdir().unwrap();
        write_forest(tmp.path(), "{");
        open_with_forest(tmp.path(), cx);
        let graphite = Palette::builtin(ThemeId::Graphite);
        assert_eq!(backgrounds(&view, cx), [graphite.terminal.background; 2]);
        cx.update(|_, cx| assert_eq!(crate::theme::palette(cx), graphite));
        let said = last_toast(cx).expect("a toast says why");
        assert!(said.starts_with("forest: "), "{said}");
    }

    /// The way back's keys as a test window takes them.
    const WAY_BACK: &str = if cfg!(target_os = "macos") { "cmd-shift-r" } else { "ctrl-shift-r" };

    /// #815: the way back shows Graphite over a theme file, in every terminal too. It ends the
    /// file on this device and leaves the synced theme as it was.
    #[gpui::test]
    fn the_way_back_shows_graphite_over_a_theme_file(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let tmp = tempfile::tempdir().unwrap();
        write_forest(tmp.path(), FOREST);
        open_with_forest(tmp.path(), cx);
        let theme = cx.update(|_, cx| crate::config::setting_value(cx, "theme").cloned());
        cx.simulate_keystrokes(WAY_BACK);
        let graphite = Palette::builtin(ThemeId::Graphite);
        assert_eq!(backgrounds(&view, cx), [graphite.terminal.background; 2]);
        cx.update(|_, cx| {
            assert_eq!(crate::theme::palette(cx), graphite);
            assert_eq!(theme_files::in_use(cx), None);
            assert_eq!(crate::config::setting_value(cx, "theme").cloned(), theme);
        });
    }

    /// #940: the way back shows the default layout and Graphite, whatever was in use, ends the
    /// layout file on this device, and says what came back.
    #[gpui::test]
    fn the_way_back_shows_the_default_layout_and_graphite(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let tmp = tempfile::tempdir().unwrap();
        write_forest(tmp.path(), FOREST);
        open_with_forest(tmp.path(), cx);
        let layouts = tmp.path().join(crate::layout_files::FOLDER);
        std::fs::create_dir_all(&layouts).unwrap();
        std::fs::write(layouts.join("focus.json"), r#"{"name":"Focus","body":"panes"}"#).unwrap();
        cx.update(|window, cx| {
            cx.set_global(crate::layout_files::open(Some(layouts)));
            let pick = super::super::SetLayout { id: "focus".into() };
            view.update(cx, |ws, cx| ws.set_layout(&pick, window, cx));
        });
        let shown =
            |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).layout.name.clone());
        assert_eq!(shown(cx), "Focus");
        cx.simulate_keystrokes(WAY_BACK);
        assert_eq!(shown(cx), "Default");
        cx.update(|_, cx| {
            assert_eq!(crate::theme::palette(cx), Palette::builtin(ThemeId::Graphite));
            assert_eq!(crate::layout_files::in_use(cx), None);
        });
        assert_eq!(last_toast(cx).as_deref(), Some(WAY_BACK_SAID));
    }

    /// #815: the way back reaches past an open dialog.
    #[gpui::test]
    fn the_way_back_works_with_a_dialog_open(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let nord = Palette::builtin(ThemeId::Nord);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.apply_theme(nord, None, cx));
            manifold_ui::confirm(window, cx, "Close?", "Body", "Close", "Cancel", |_, _, _| {});
        });
        cx.simulate_keystrokes(WAY_BACK);
        let graphite = Palette::builtin(ThemeId::Graphite);
        cx.update(|_, cx| assert_eq!(crate::theme::palette(cx), graphite));
    }

    /// #815: after the way back, Graphite stays through a save that leaves the config's theme
    /// alone, and a change of that theme shows it.
    #[gpui::test]
    fn graphite_stays_until_a_theme_is_picked(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let save = |key: &str, value: serde_json::Value, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    crate::config::set_setting(cx, key, value);
                    ws.settings_changed(window, cx);
                })
            })
        };
        save("theme", serde_json::json!("nord"), cx);
        cx.update(|_, cx| assert_eq!(crate::theme::palette(cx).base, ThemeId::Nord));
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.way_back(cx)));
        save("chordHints", serde_json::json!(false), cx);
        let graphite = Palette::builtin(ThemeId::Graphite);
        cx.update(|_, cx| assert_eq!(crate::theme::palette(cx), graphite, "Graphite stays"));
        save("theme", serde_json::json!("light"), cx);
        let light = Palette::builtin(ThemeId::Light);
        cx.update(|_, cx| assert_eq!(crate::theme::palette(cx), light, "a picked theme shows"));
    }

    /// #926: ssh's yes/no question takes no click that brings the window forward: one while the
    /// window is behind another app, or right as it comes forward, answers nothing; a click once
    /// it has been in front a moment answers it.
    #[gpui::test]
    fn ssh_yes_no_takes_no_click_that_brings_the_window_forward(cx: &mut TestAppContext) {
        let (_view, cx) = setup(cx);
        cx.deactivate_window();
        let (answer, heard) = std::sync::mpsc::channel();
        let q = crate::ssh_ask::SshQuestion {
            label: "Box".into(),
            prompt: "Are you sure you want to continue connecting (yes/no/[fingerprint])?".into(),
            hint: "".into(),
            answer,
        };
        cx.update(|window, cx| assert!(crate::ssh_ask::ask(q, window, cx, |_| {})));
        // Up long enough, its fade-in done: only the window holds it back.
        std::thread::sleep(manifold_ui::GUARD);
        let draw = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        };
        draw(cx);
        let at = cx.debug_bounds("button:dialog-choice-1").expect("Continue is drawn").center();
        let click = |cx: &mut VisualTestContext| {
            cx.simulate_click(at, gpui::Modifiers::none());
            draw(cx);
        };
        click(cx);
        assert!(heard.try_recv().is_err(), "answered behind another app");
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        click(cx);
        assert!(heard.try_recv().is_err(), "answered by the click that brought the window forward");
        std::thread::sleep(manifold_ui::GUARD);
        click(cx);
        assert_eq!(heard.try_recv(), Ok(Some("yes".to_owned())));
    }

    /// #815: ssh's questions, a yes/no and a typed one, keep the base theme's colours under a
    /// theme file, the field for the typed answer too.
    #[gpui::test]
    fn ssh_questions_keep_the_base_colours_under_a_theme_file(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let mut own = Palette::builtin(ThemeId::Nord);
        own.chrome.text = own.chrome.bg_active;
        cx.update(|_, cx| crate::theme::activate(own, Some("forest".into()), cx));
        let base = *ThemeId::Nord.chrome();
        let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
        let prompts = [
            "Are you sure you want to continue connecting (yes/no/[fingerprint])?",
            "Enter passphrase for key '/k':",
        ];
        for prompt in prompts {
            let (answer, _) = std::sync::mpsc::channel();
            let label = "Box".to_owned();
            let q = crate::ssh_ask::SshQuestion {
                label,
                prompt: prompt.into(),
                hint: "".into(),
                answer,
            };
            cx.update(|window, cx| assert!(crate::ssh_ask::ask(q, window, cx, |_| {})));
            cx.run_until_parked();
            cx.update(|_, cx| {
                assert_eq!(overlay.read(cx).dialog_chrome(cx), Some(base), "{prompt}")
            });
        }
        cx.update(|_, cx| {
            let field = crate::ssh_ask::answer_field("Password:", cx);
            assert_eq!(field.read(cx).given_chrome(), Some(base));
        });
    }

    #[gpui::test]
    fn following_an_agent_asks_in_the_base_colours_under_a_theme_file(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let mut own = Palette::builtin(ThemeId::Nord);
        own.chrome.text = own.chrome.bg_elev;
        cx.update(|_, cx| crate::theme::activate(own, Some("forest".into()), cx));
        let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
        view.update_in(cx, |ws, window, cx| {
            ws.ask_folder(1, "/code/other".into(), None, window, cx)
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(overlay.read(cx).dialog_chrome(cx), Some(*ThemeId::Nord.chrome()))
        });
    }

    /// #942: `palette` tried in `view` as the gallery's Nord Night.
    fn try_out(view: &Entity<Workspace>, palette: Palette, cx: &mut VisualTestContext) {
        let (id, name) = ("nord-night".to_owned(), "Nord Night".to_owned());
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.want_trial(&id, cx);
                ws.start_trial(id, name, palette, cx);
            })
        });
    }

    fn end_trial(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.end_trial(cx)));
    }

    /// #942: a trial shows its theme in the window and every terminal and saves nothing; its
    /// end shows the config's built-in theme again.
    #[gpui::test]
    fn a_trial_shows_the_theme_and_writes_nothing(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let saved = cx.update(|_, cx| crate::config::settings(cx).cloned());
        let nord = Palette::builtin(ThemeId::Nord);
        try_out(&view, nord, cx);
        assert_eq!(backgrounds(&view, cx), [nord.terminal.background; 2]);
        cx.update(|_, cx| {
            assert_eq!(crate::theme::palette(cx), nord);
            assert_eq!(view.read(cx).trial(), Some(("nord-night", "Nord Night")));
            assert_eq!(crate::config::settings(cx).cloned(), saved, "a setting changed");
        });
        end_trial(&view, cx);
        let graphite = Palette::builtin(ThemeId::Graphite);
        assert_eq!(backgrounds(&view, cx), [graphite.terminal.background; 2]);
        cx.update(|_, cx| {
            assert_eq!(crate::theme::palette(cx), graphite);
            assert_eq!(view.read(cx).trial(), None);
        });
    }

    /// #942: a synced theme change during a trial leaves the trial on screen; its end shows it.
    #[gpui::test]
    fn a_theme_change_during_a_trial_shows_once_it_ends(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let nord = Palette::builtin(ThemeId::Nord);
        try_out(&view, nord, cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                crate::config::set_setting(cx, "theme", serde_json::json!("light"));
                ws.settings_changed(window, cx);
            })
        });
        cx.update(|_, cx| assert_eq!(crate::theme::palette(cx), nord, "repainted over the trial"));
        end_trial(&view, cx);
        cx.update(|_, cx| assert_eq!(crate::theme::palette(cx), Palette::builtin(ThemeId::Light)));
    }

    /// #942: the end of a trial shows the theme file in use again.
    #[gpui::test]
    fn back_returns_to_the_theme_in_use(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let tmp = tempfile::tempdir().unwrap();
        write_forest(tmp.path(), FOREST);
        open_with_forest(tmp.path(), cx);
        try_out(&view, Palette::builtin(ThemeId::Light), cx);
        // A second trial keeps what the first one found on screen.
        try_out(&view, Palette::builtin(ThemeId::Nord), cx);
        end_trial(&view, cx);
        assert_eq!(backgrounds(&view, cx), [Rgb::hex(0x010203); 2]);
        cx.update(|_, cx| {
            assert_eq!(cx.global::<ActiveTheme>().file.as_deref(), Some("forest"));
            assert_eq!(theme_files::in_use(cx).as_deref(), Some("forest"));
        });
    }

    /// #942: the file in use, changed during a trial, stays off screen until the trial ends,
    /// which shows its new version.
    #[gpui::test]
    fn back_after_the_file_in_use_changed_shows_its_new_version(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let tmp = tempfile::tempdir().unwrap();
        write_forest(tmp.path(), FOREST);
        open_with_forest(tmp.path(), cx);
        let nord = Palette::builtin(ThemeId::Nord);
        try_out(&view, nord, cx);
        write_forest(tmp.path(), FOREST_LATER);
        look_again(tmp.path(), cx);
        assert_eq!(backgrounds(&view, cx), [nord.terminal.background; 2], "the trial gave way");
        end_trial(&view, cx);
        assert_eq!(backgrounds(&view, cx), [Rgb::hex(0x040506); 2]);
    }

    /// #942: the way back during a trial ends it on Graphite, the file in use ended too.
    #[gpui::test]
    fn the_way_back_during_a_trial_ends_it_on_graphite(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let tmp = tempfile::tempdir().unwrap();
        write_forest(tmp.path(), FOREST);
        open_with_forest(tmp.path(), cx);
        try_out(&view, Palette::builtin(ThemeId::Nord), cx);
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.way_back(cx)));
        end_trial(&view, cx);
        let graphite = Palette::builtin(ThemeId::Graphite);
        assert_eq!(backgrounds(&view, cx), [graphite.terminal.background; 2]);
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).trial(), None);
            assert_eq!(theme_files::in_use(cx), None);
        });
    }

    /// #997: a theme file's `style` shows in the window: its title bar's gradient, the sidebar's
    /// and pane headers' fills, its image behind the panes, square corners and its lines. Back
    /// on a built-in theme the window looks as it did.
    #[gpui::test]
    fn a_theme_files_style_shows_and_without_one_the_window_is_as_before(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(theme_files::FOLDER);
        std::fs::create_dir_all(&dir).unwrap();
        crate::theme_files::tests::png(&dir.join("snow.png"), 4, 4);
        let retro = r##"{"base": "light", "style": {
            "radius": 0, "borderWidth": 2,
            "titleBar": {"gradient": ["#dbe8fc", "#b4cdf6", "#97b8ee"]},
            "sidebar": "#d5e2f7", "paneHeader": "#dfe8f7", "ground": "#c4d6f0",
            "tab": "#c8e6c9", "activeTab": "#a5d6a7",
            "background": {"file": "snow.png", "fit": "tile", "opacity": 0.5}}}"##;
        std::fs::write(dir.join("retro.json"), retro).unwrap();
        cx.update(|_, cx| cx.set_global(theme_files::open(Some(dir.clone()))));
        let drawn = |cx: &mut VisualTestContext, selector: &'static str| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.debug_bounds(selector).is_some()
        };
        let parts = ["title-bar-fill", "sidebar-fill", "pane-header-fill", "ground-image"];
        for part in parts {
            assert!(!drawn(cx, part), "{part} before any style");
        }
        // Acceptance (#1199): the tabs' own colours, and only theirs.
        let tabs = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let t = *manifold_ui::chrome(cx);
                let fill = |active| crate::workspace::sidebar::tab_fill(active, &t, cx);
                (fill(false), fill(true), t.bg_active)
            })
        };
        let (rest, current, chosen) = tabs(cx);
        assert_eq!((rest, current), (None, Some(chosen)), "before any style");
        let palette = Palette::builtin(ThemeId::Light);
        view.update(cx, |ws, cx| ws.apply_theme(palette, Some("retro".into()), cx));
        for part in parts {
            assert!(drawn(cx, part), "{part} with the theme's style");
        }
        let green = [0xc8e6c9, 0xa5d6a7].map(|c| Some(manifold_core::chrome::Rgba::hex(c)));
        assert_eq!(tabs(cx), (green[0], green[1], ThemeId::Light.chrome().bg_active));
        let style = cx.update(|_, cx| crate::theme::style(cx).clone());
        let Some(Fill::Gradient { stops, .. }) = &style.title_bar else { panic!("{style:?}") };
        assert_eq!(stops.len(), 3);
        let radius = manifold_core::chrome::tokens::RADIUS_LG;
        assert_eq!((manifold_ui::rpx(radius), manifold_ui::line()), (gpui::px(0.0), gpui::px(2.0)));
        let image = cx.update(|_, cx| crate::theme::background(cx).map(|(image, _)| image));
        let image = image.expect("the background as drawn");
        assert!(cx.update(|_, cx| image.is_asset_cached(cx)), "drawn");

        view.update(cx, |ws, cx| ws.apply_theme(Palette::builtin(ThemeId::Graphite), None, cx));
        for part in parts {
            assert!(!drawn(cx, part), "{part} back on a built-in theme");
        }
        let (rest, current, chosen) = tabs(cx);
        assert_eq!((rest, current), (None, Some(chosen)), "back on a built-in theme");
        // The image it no longer shows is freed (#997).
        assert!(!cx.update(|_, cx| image.is_asset_cached(cx)), "freed");
        assert_eq!(
            (manifold_ui::rpx(radius), manifold_ui::line()),
            (gpui::px(radius), gpui::px(1.0))
        );
    }
}
