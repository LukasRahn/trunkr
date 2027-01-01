//! The settings the window shows while it runs: every config write is compared with what was
//! applied last ([`Workspace::settings_changed`]), and only a setting that changed is applied.
//! `workspace::SetTheme` and `workspace::SetFrameSize` switch through the same helpers.

use gpui::{App, Context, KeyDownEvent, Window};
use serde_json::Value;
use trunkr_config::repair::Config;
use trunkr_core::frame_size::FrameSize;
use trunkr_core::keybindings::{chord_from_key, way_back_chord};
use trunkr_core::palette::{Theme, ThemeId};
use trunkr_core::terminal_look::{self, CursorLook};
use trunkr_core::theme_file::Palette;
use trunkr_core::zoom::{DEFAULT_FONT_SIZE, clamp_to_range};
use trunkr_discord::presence_enabled;
use trunkr_discord::service::Options;
use trunkr_pulse::bell::Target;
use trunkr_ui::motion::{self, Motion};

use super::settings::config_of;
use super::{Message, Workspace};
use crate::theme::{ActiveFrame, ActiveTheme};
use crate::theme_system;
use crate::theme_wave::{self, Origin};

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
    family: Option<String>,
    cursor: CursorLook,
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
            family: terminal_look::font(settings).map(str::to_owned),
            cursor: CursorLook::of(settings),
            pulse: value("pulse").cloned().unwrap_or(Value::Null),
            discord: Options {
                enabled: presence_enabled(config),
                show_workspace: trunkr_discord::show_workspace(config),
                show_tokens: trunkr_discord::show_tokens(config),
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

/// How long after the start a desktop has said whether it is light or dark.
const SAID_BY: std::time::Duration = std::time::Duration::from_millis(1500);
/// The key of the message that the theme file in use is broken.
const THEME_BROKEN: &str = "theme";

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
            self.pick_accounts(cx);
            self.tell_all_accounts(cx);
        }
        self.cat_follows_settings(cx);
        let now = Applied::of(cx);
        let before = std::mem::replace(&mut self.applied, now.clone());
        if now == before {
            return;
        }
        if now.theme != before.theme {
            // One a new start picked by itself gives way to the user's own, from another device.
            let unpicked = crate::theme_files::is_unpicked(cx);
            if unpicked {
                theme_system::stop(cx);
                crate::theme_files::set_in_use(cx, None);
            }
            // A theme file in front (#815) stays until it is left: the config's theme lies under.
            let theme = Palette::builtin(now.theme);
            let shown = cx.try_global::<ActiveTheme>();
            // A trial stays on screen: its end reads the config (#942).
            // One that follows this device's system does so on, too.
            let stays = self.open.trial.is_some() || theme_system::follow(cx).is_some();
            let ours = |s: &ActiveTheme| (s.file.is_none() || unpicked) && s.palette != theme;
            if !stays && shown.is_none_or(ours) {
                theme_wave::comes_from(Origin::Outside, cx);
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
        if now.family != before.family {
            trunkr_ui::set_term_font(now.family.as_deref());
            for pane in self.panes.values() {
                pane.view.update(cx, |view, cx| view.follow_font(window, cx));
            }
        }
        if now.cursor != before.cursor {
            for pane in self.panes.values() {
                pane.view.update(cx, |view, cx| {
                    view.set_cursor(now.cursor);
                    cx.notify();
                });
            }
        }
        if now.pulse != before.pulse {
            cx.set_global(crate::pulse::PulseSettings(now.pulse.clone()));
            if !crate::pulse::enabled(cx) {
                self.drop_states(cx);
            }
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
            // A rename shows in the header of every pane on that profile at once; a new host or
            // port takes effect at the next connect.
            let profiles = crate::config::list(cx, "sshProfiles");
            let on_servers = self.panes.iter().filter(|(_, pane)| pane.ssh_label.is_some());
            let ids: Vec<_> = on_servers.map(|(&id, _)| id).collect();
            for id in ids {
                let Some(pane) = self.panes.get_mut(&id) else { continue };
                pane.ssh_label = self.launcher.ssh_label(&pane.launch, &profiles);
                let label = pane.named_after().map(str::to_owned);
                self.edit_leaf(id, |tabs| {
                    tabs.name_by_server(id, label.as_deref());
                });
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
        self.recolour_panes(palette.terminal, cx);
    }

    /// The terminals of every pane in the colours of `theme`.
    pub(crate) fn recolour_panes(&self, theme: Theme, cx: &mut Context<Self>) {
        for pane in self.panes.values() {
            pane.view.update(cx, |view, cx| view.set_theme(theme, cx));
        }
    }

    /// The system is dark now or not: a theme that follows it changes sides, softly. A trial stays
    /// on screen; its end shows the new side.
    pub(super) fn system_turned(&mut self, night: bool, cx: &mut Context<Self>) {
        let Some((palette, file)) = theme_system::turned(night, cx) else { return };
        if self.open.trial.is_none() {
            theme_wave::comes_from(Origin::System { night }, cx);
            self.apply_theme(palette, file, cx);
        }
        cx.notify();
    }

    /// Follows the system as it turns light or dark, and looks once a moment after the start: a
    /// desktop that says it late has said it by then.
    pub(super) fn watch_system(window: &mut Window, cx: &mut Context<Self>) {
        let night = |window: &Window| {
            use gpui::WindowAppearance::{Dark, VibrantDark};
            matches!(window.appearance(), Dark | VibrantDark)
        };
        cx.observe_window_appearance(window, move |ws, window, cx| {
            ws.system_turned(night(window), cx)
        })
        .detach();
        // To look at it, a debug build takes the system to turn every so many milliseconds.
        #[cfg(debug_assertions)]
        if let Some(ms) = std::env::var("TRUNKR_SYSTEM_TURNS").ok().and_then(|s| s.parse().ok()) {
            cx.spawn(async move |ws, cx| {
                loop {
                    cx.background_executor().timer(std::time::Duration::from_millis(ms)).await;
                    let turn = |ws: &mut Self, cx: &mut Context<Self>| {
                        let night = theme_system::follow(cx).is_some_and(|f| !f.system_night);
                        ws.system_turned(night, cx);
                    };
                    if ws.update(cx, turn).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        if crate::theme::system_at_start(cx).is_some() {
            return;
        }
        cx.spawn_in(window, async move |ws, cx| {
            cx.background_executor().timer(SAID_BY).await;
            let _ = ws.update_in(cx, |ws, window, cx| ws.system_turned(night(window), cx));
        })
        .detach();
    }

    /// #815: the theme file in use as the themes folder has it after a look. A good new version is
    /// shown; a broken one keeps what is shown and says why for as long as it is broken; a gone
    /// one leaves the config's built-in theme, the setting kept, so the file shows when it is back.
    pub(super) fn follow_theme_files(&mut self, cx: &mut Context<Self>) {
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
                self.unsay(THEME_BROKEN, cx);
                if let Some(file) = good {
                    self.apply_theme(file.palette, Some(id), cx);
                }
            }
            Some(Err(problem)) => {
                let name = good.map_or(id, |file| file.name);
                let said = Message::failed("Theme", format!("{name}: {problem}"));
                self.say(said.at(Target::Page("Appearance")).stays(THEME_BROKEN), cx);
            }
            None => {
                self.unsay(THEME_BROKEN, cx);
                let shown = cx.try_global::<ActiveTheme>().and_then(|t| t.file.clone());
                if shown.as_deref() == Some(id.as_str()) {
                    let theme = config_of(cx).map(crate::theme::from_config);
                    let builtin = (Palette::builtin(theme.unwrap_or_default()), None);
                    let (palette, file) = theme_system::shown(cx).unwrap_or(builtin);
                    self.apply_theme(palette, file, cx);
                }
            }
        }
    }

    /// #815: back to Graphite from any theme. It ends this device's theme file, and that the theme
    /// follows the system, and writes nothing else, so Graphite stays until a theme is picked or the
    /// config's theme changes.
    pub(super) fn way_back(&mut self, cx: &mut Context<Self>) {
        (self.open.trial, self.open.trying) = (None, None);
        theme_system::stop(cx);
        crate::theme_files::set_in_use(cx, None);
        theme_wave::comes_from(Origin::Middle, cx);
        self.apply_theme(Palette::builtin(ThemeId::Graphite), None, cx);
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
    /// system's side of one that follows it; else the config's built-in theme; else what the trial
    /// kept). Nothing without a trial.
    pub(super) fn end_trial(&mut self, cx: &mut Context<Self>) {
        self.open.trying = None;
        let Some(trial) = self.open.trial.take() else { return };
        let files = cx.try_global::<crate::theme_files::ThemeFiles>();
        let file = crate::theme_files::in_use(cx).and_then(|id| {
            let good = files?.look.good.get(&id)?.palette;
            Some((good, Some(id)))
        });
        let builtin = config_of(cx).map(|c| (Palette::builtin(crate::theme::from_config(c)), None));
        let follows = || theme_system::shown(cx);
        let (palette, file) = file.or_else(follows).or(builtin).unwrap_or(trial.kept);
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
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A row of the Keys page that records takes the chord, and refuses it (`Refusal::Fixed`).
        let recording = self.open.settings.as_ref().is_some_and(|(p, _)| p.read(cx).is_recording());
        if is_way_back(e) && !recording {
            self.way_back(cx);
            cx.stop_propagation();
        }
    }

    /// Every pane takes the new padding, also those in other tabs.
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
    use crate::config::{AppConfig, setting_value};
    use crate::pane::Shell;
    use crate::theme_files::{self, ThemeFiles};
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use std::path::Path;
    use trunkr_core::layout::{PaneId, Tabs};
    use trunkr_core::palette::Rgb;
    use trunkr_core::shell::PaneLaunch;
    use trunkr_core::theme_ours;
    use trunkr_core::theme_style::Fill;
    use trunkr_core::theme_system::Pick;

    /// Pane 1 in a tab, pane 2 in a second one, their shells never started.
    fn setup(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        let file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut tabs = Tabs::new(&[(1, PaneLaunch::default())]);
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
            assert_eq!(*trunkr_ui::chrome(cx), palette.chrome);
        });
    }

    /// #815: the config's theme lies under a theme file in front: a change of it waits until the
    /// file is left.
    #[gpui::test]
    fn a_config_theme_change_leaves_a_theme_file_in_front(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let mut palette = Palette::builtin(ThemeId::Nord);
        palette.chrome.accent = trunkr_core::chrome::Rgba::hex(0x4caf7a);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.apply_theme(palette, Some("forest".into()), cx);
                crate::config::set_setting(cx, "theme", serde_json::json!("light"));
                ws.settings_changed(window, cx);
            })
        });
        cx.update(|_, cx| assert_eq!(crate::theme::palette(cx), palette, "the file stays"));
    }

    /// WHEN a device has no config yet THEN it starts in the first theme of the collection, by day
    /// or by night as its system is, and the other devices' theme is not touched; WHEN a sync then
    /// brings the user's own theme THEN that shows, now and at the next start; WHEN they picked one
    /// here THEN it stays.
    #[gpui::test]
    fn a_new_device_starts_in_the_first_theme_until_the_users_own_arrives(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let tmp = tempfile::tempdir().unwrap();
        cx.update(|_, cx| cx.set_global(theme_files::open(Some(themes_in(tmp.path())))));
        let (day, night) = (theme_ours::first(false), theme_ours::first(true));
        for (dark, id) in [(false, day), (true, night)] {
            cx.update(|_, cx| {
                let (palette, file) = theme_files::start_new(dark, cx).expect("it is shipped");
                assert_eq!((palette.chrome.is_light(), file.as_str()), (!dark, id));
                assert_eq!(theme_files::in_use(cx).as_deref(), Some(id));
                assert_eq!(setting_value(cx, "theme"), Some(&serde_json::json!("graphite")));
                view.update(cx, |ws, cx| ws.apply_theme(palette, Some(file), cx));
            });
        }
        let arrives = |theme: &str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                crate::config::set_setting(cx, "theme", serde_json::json!(theme));
                view.update(cx, |ws, cx| ws.settings_changed(window, cx));
            });
            cx.run_until_parked();
            cx.update(|_, cx| (crate::theme::palette(cx), theme_files::in_use(cx)))
        };
        let dracula = Palette::builtin(ThemeId::Dracula);
        assert_eq!(arrives("dracula", cx), (dracula, None));
        assert_eq!(
            cx.update(|_, cx| theme_system::follow(cx)),
            None,
            "nor does it follow the system"
        );
        assert_eq!(backgrounds(&view, cx), [dracula.terminal.background; 2]);
        // Picked here, the same one stays.
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                theme_files::set_in_use(cx, Some(night));
                let palette = cx.global::<ThemeFiles>().look.good[night].palette;
                ws.apply_theme(palette, Some(night.into()), cx);
            })
        });
        assert_eq!(arrives("nord", cx).1.as_deref(), Some(night));
    }

    /// WHEN the theme follows the system THEN its day and its night change as that turns, in every
    /// terminal, and the other devices' theme is not touched; WHEN another is picked THEN it shows
    /// until the system next changes, and is there again on the next day or night; the way back ends
    /// it.
    #[gpui::test]
    fn the_theme_changes_sides_with_the_system(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let tmp = tempfile::tempdir().unwrap();
        cx.update(|_, cx| cx.set_global(theme_files::open(Some(themes_in(tmp.path())))));
        let shows = |cx: &mut VisualTestContext| {
            let shown = cx.update(|_, cx| cx.global::<ActiveTheme>().palette);
            assert_eq!(backgrounds(&view, cx), [shown.terminal.background; 2]);
            cx.update(|_, cx| (shown.base, theme_files::in_use(cx).unwrap_or_default()))
        };
        let turn = |night: bool, cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.update(cx, |ws, cx| ws.system_turned(night, cx)));
            shows(cx).1
        };
        let pick = |pick: Pick, cx: &mut VisualTestContext| {
            let ws = view.downgrade();
            cx.update(|_, cx| super::super::settings::use_theme(pick, &ws, cx));
            shows(cx)
        };
        // A new start by day.
        let (day, night) = (theme_ours::first(false), theme_ours::first(true));
        cx.update(|_, cx| {
            let (palette, file) = theme_files::start_new(false, cx).expect("it is shipped");
            view.update(cx, |ws, cx| ws.apply_theme(palette, Some(file), cx));
        });
        assert_eq!((turn(false, cx).as_str(), turn(true, cx).as_str()), (day, night));
        assert_eq!(turn(false, cx), day);
        // They switch it on themselves.
        cx.update(|_, cx| theme_system::begin(Pick::File(day.into()), false, true, cx));
        // By day the user takes a night: it shows now, and its own day comes with the next one.
        let other = theme_ours::DUOS.iter().find(|duo| duo.day.0 != day).unwrap();
        assert_eq!(pick(Pick::File(other.night.0.into()), cx).1, other.night.0);
        assert_eq!(turn(true, cx), other.night.0, "it is there already");
        assert_eq!(turn(false, cx), other.day.0);
        // One without another side is the night's from now on, and leaves the day's.
        assert_eq!(pick(Pick::Builtin(ThemeId::Nord), cx), (ThemeId::Nord, String::new()));
        assert_eq!((turn(true, cx).as_str(), turn(false, cx).as_str()), ("", other.day.0));
        assert_eq!(turn(true, cx), "");
        assert_eq!(shows(cx).0, ThemeId::Nord);
        // Another device's theme does not reach in here; a start shows what shows now.
        cx.update(|window, cx| {
            assert_eq!(setting_value(cx, "theme"), Some(&serde_json::json!("nord")), "picked");
            crate::config::set_setting(cx, "theme", serde_json::json!("light"));
            view.update(cx, |ws, cx| ws.settings_changed(window, cx));
        });
        assert_eq!(shows(cx).0, ThemeId::Nord);
        let nord = Some((Palette::builtin(ThemeId::Nord), None));
        cx.update(|_, cx| assert_eq!(theme_system::at_start(Some(true), cx), nord));
        cx.update(|_, cx| assert_eq!(theme_system::at_start(None, cx), nord));
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.way_back(cx)));
        assert_eq!((turn(false, cx).as_str(), shows(cx).0), ("", ThemeId::Graphite));
    }

    /// WHEN someone who never asked to follow the system takes a theme with one side only, or a dark
    /// one by day, THEN it stays by day and by night; WHEN they take another day THEN its night comes.
    #[gpui::test]
    fn a_pick_against_the_system_ends_what_a_new_start_began(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let tmp = tempfile::tempdir().unwrap();
        let other = &theme_ours::DUOS[1];
        cx.update(|_, cx| {
            cx.set_global(theme_files::open(Some(themes_in(tmp.path()))));
            let night = Pick::File(other.night.0.into());
            for (pick, follows) in [
                (Pick::Builtin(ThemeId::Light), false),
                (night.clone(), false),
                (Pick::File(other.day.0.into()), true),
            ] {
                theme_files::start_new(false, cx).expect("it is shipped");
                super::super::settings::use_theme(pick, &view.downgrade(), cx);
                let next = theme_system::follow(cx).map(|f| f.next().clone());
                assert_eq!(next, follows.then(|| night.clone()));
            }
        });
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

    /// The lines of the messages on screen.
    fn told(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| view.read(cx).messages().into_iter().map(|(_, line)| line).collect())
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
        assert!(told(&view, cx).is_empty());
    }

    /// #815: a broken save of the theme in use keeps its last good version and says why
    /// for as long as it is broken, and a save half written when the look came applies whole at the
    /// next one.
    #[gpui::test]
    fn a_broken_theme_in_use_keeps_the_last_good_and_says_why(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let tmp = tempfile::tempdir().unwrap();
        write_forest(tmp.path(), FOREST);
        open_with_forest(tmp.path(), cx);
        write_forest(tmp.path(), r#"{"terminal":{"backg"#);
        look_again(tmp.path(), cx);
        assert_eq!(backgrounds(&view, cx), [Rgb::hex(0x010203); 2], "the last good");
        // #938: one short line, not serde's whole sentence.
        assert_eq!(told(&view, cx), ["forest: not JSON at line 1, column 19"]);
        write_forest(tmp.path(), FOREST_LATER);
        look_again(tmp.path(), cx);
        assert_eq!(backgrounds(&view, cx), [Rgb::hex(0x040506); 2], "the whole save");
        assert!(told(&view, cx).is_empty(), "it reads again, and is still told as broken");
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
        let said = told(&view, cx);
        assert!(said.len() == 1 && said[0].starts_with("forest: "), "{said:?}");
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

    /// #815: the way back reaches past an open dialog.
    #[gpui::test]
    fn the_way_back_works_with_a_dialog_open(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let nord = Palette::builtin(ThemeId::Nord);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.apply_theme(nord, None, cx));
            trunkr_ui::confirm(window, cx, "Close?", "Body", "Close", "Cancel", |_, _, _| {});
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
            again: false,
            answer,
        };
        cx.update(|window, cx| assert!(crate::ssh_ask::ask(q, window, cx, |_| {})));
        // Up long enough, its fade-in done: only the window holds it back.
        std::thread::sleep(trunkr_ui::GUARD);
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
        std::thread::sleep(trunkr_ui::GUARD);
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
                again: false,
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
                let t = *trunkr_ui::chrome(cx);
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
        let green = [0xc8e6c9, 0xa5d6a7].map(|c| Some(trunkr_core::chrome::Rgba::hex(c)));
        assert_eq!(tabs(cx), (green[0], green[1], ThemeId::Light.chrome().bg_active));
        let style = cx.update(|_, cx| crate::theme::style(cx).clone());
        let Some(Fill::Gradient { stops, .. }) = &style.title_bar else { panic!("{style:?}") };
        assert_eq!(stops.len(), 3);
        let radius = trunkr_core::chrome::tokens::RADIUS_LG;
        assert_eq!((trunkr_ui::rpx(radius), trunkr_ui::line()), (gpui::px(0.0), gpui::px(2.0)));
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
        assert_eq!((trunkr_ui::rpx(radius), trunkr_ui::line()), (gpui::px(radius), gpui::px(1.0)));
    }

    /// WHEN a theme of the collection is in use THEN its ground lies under all of the window, also
    /// under Home and behind the settings, its pattern where it has one, and the light around the
    /// pane in use is that one's alone; WHEN a built-in theme follows THEN nothing of it is left.
    #[gpui::test]
    fn a_theme_of_the_collection_lights_the_window(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let tmp = tempfile::tempdir().unwrap();
        cx.update(|_, cx| cx.set_global(theme_files::open(Some(themes_in(tmp.path())))));
        let take = |id: &str, cx: &mut VisualTestContext| {
            let palette = cx.update(|_, cx| cx.global::<ThemeFiles>().look.good[id].palette);
            view.update(cx, |ws, cx| ws.apply_theme(palette, Some(id.into()), cx));
        };
        let at = |selector: &'static str, cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.debug_bounds(selector)
        };
        assert_eq!(at("ground-layer", cx), None, "Graphite is one colour");
        let window = cx.update(|window, _| window.viewport_size());
        for id in [theme_ours::first(true), ":kerb-day"] {
            take(id, cx);
            assert_eq!(at("ground-layer", cx).map(|b| b.size), Some(window), "{id}");
            let printed = cx.update(|_, cx| crate::theme::style(cx).pattern.is_some());
            assert_eq!(at("ground-print", cx).is_some(), printed, "{id}");
        }
        take(theme_ours::first(true), cx);
        // Two cards beside each other: the light keeps to the room around the one in use.
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.split_right(&crate::workspace::SplitRight, window, cx))
        });
        let shine = at("pane-shine", cx).expect("the pane in use shines");
        let used = cx.update(|_, cx| view.read(cx).active);
        let terminal = format!("pane-terminal-{used}").leak();
        let card = cx.debug_bounds(terminal).expect("its terminal is drawn");
        assert!(shine.left() <= card.left() && shine.right() >= card.right(), "{shine:?} {card:?}");
        assert!(shine.size.width < window.width / 2.0, "it reaches over the other card: {shine:?}");
        // A document lies over the cards: no light around one that nobody sees.
        let focus = cx.update(|_, cx| view.read(cx).focus.clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        cx.dispatch_action(crate::workspace::side_panel::OpenTestDoc);
        assert!(cx.update(|_, cx| view.read(cx).side.front().is_some()), "no document in front");
        assert_eq!(at("pane-shine", cx), None, "under a document");
        // Home and the settings lie on it.
        view.update_in(cx, |ws, window, cx| ws.show_home(window, cx));
        assert_eq!(at("ground-layer", cx).map(|b| b.size), Some(window), "under Home");
        view.update(cx, |ws, cx| ws.apply_theme(Palette::builtin(ThemeId::Graphite), None, cx));
        assert_eq!(at("ground-layer", cx), None, "back on a built-in theme");
        let left = cx.update(|_, cx| cx.global::<ActiveTheme>().ground.is_none());
        assert!(left, "its pictures stay");
    }
}
