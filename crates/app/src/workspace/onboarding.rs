//! What a start tells the user on its own, each once: what is new after an update (its pages,
//! [`super::whats_new`], or a message where nothing big is), and in a message that the account has
//! Premium. A first start tells nothing: the introduction comes up ([`super::first_steps`]). The
//! one flag is the config's `ui.lastSeenVersion`, which the session autosave keeps as it finds it.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{App, Bounds, Canvas, Context, Pixels, Window, actions, canvas, prelude::*};
use serde_json::{Value, json};
use trunkr_config::store::Fallback;
use trunkr_core::onboarding::{CHANGELOG, Release, UiFlags, whats_new_on_launch};
use trunkr_pulse::bell::Target;

use super::messages::Message;
use super::{Boot, Workspace};
use crate::config::{self, AppConfig};
use crate::icons;

actions!(workspace, [ShowWhatsNew]);

/// The running build, which "What's new" compares with `ui.lastSeenVersion`.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// What a build has that is no release: nobody knows its number.
const NO_NUMBER: &str = "0.0.0";
/// How often a start that has pages to show looks whether its start screen is gone.
const BOOT_LOOK: Duration = Duration::from_millis(100);

/// Records where its parent is drawn. The parent must be `relative`. Pinned to the parent's corner:
/// an absolute child without insets sits at its static position, inside the parent's padding or
/// below an in-flow sibling, and would report bounds shifted by it.
pub(crate) fn probe(cell: &Rc<Cell<Bounds<Pixels>>>) -> Canvas<()> {
    let cell = cell.clone();
    canvas(move |b, _, _| cell.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full()
}

fn ui_flags(cx: &App) -> UiFlags {
    let ui = cx.try_global::<AppConfig>().and_then(|c| c.0.config.get("ui"));
    UiFlags::from_ui(ui.unwrap_or(&Value::Null))
}

/// This start created the config: no file was there.
pub(super) fn fresh_install(cx: &App) -> bool {
    cx.try_global::<AppConfig>().is_some_and(|c| c.0.fallback == Fallback::Missing)
}

/// `ui.lastSeenVersion` set and saved at once.
fn record_version(cx: &mut App, version: &str) {
    config::update(cx, |c| {
        let mut next = c.clone();
        let ui = next.entry("ui").or_insert_with(|| json!({}));
        if let Some(ui) = ui.as_object_mut() {
            ui.insert("lastSeenVersion".to_owned(), version.into());
        }
        next
    });
}

impl Workspace {
    /// On every start: records the running version, and shows what landed since this device last
    /// ran: its pages where there is a big thing among it, else a message that leads to the list.
    pub(super) fn tell_whats_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tell_news_of(VERSION, CHANGELOG, window, cx);
    }

    fn tell_news_of(
        &mut self,
        version: &'static str,
        changelog: &'static [Release],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from = ui_flags(cx);
        let launch = whats_new_on_launch(changelog, version, &from, fresh_install(cx));
        // A build without notes of its own (0.0.0, a build that is no release) records nothing: the
        // first real release would then read it as the last version seen and show the whole history.
        if launch.record && changelog.iter().any(|r| r.version == version) {
            record_version(cx, version);
        }
        // A run on a config it cannot read or write knows nothing of the last one.
        let unsaved = cx.try_global::<AppConfig>().is_some_and(|c| c.0.fallback.keeps_file());
        if launch.show.is_empty() || unsaved {
            return;
        }
        // The introduction is one thing at a time by itself: no dialog over it.
        if super::whats_new::is_big(&launch.show) && !self.on_first_steps() {
            // Over the window, not over the start screen, which ends by itself.
            let boots = |ws: &mut Workspace, _: &mut Context<Workspace>| ws.boot != Boot::Gone;
            return cx
                .spawn_in(window, async move |this, cx| {
                    while this.update(cx, boots).unwrap_or(false) {
                        cx.background_executor().timer(BOOT_LOOK).await;
                    }
                    let _ = this.update_in(cx, |_, window, cx| {
                        show_whats_new(&launch.show, true, window, cx);
                    });
                })
                .detach();
        }
        let news = Message::news(format!("Trunkr {version}"), "Updated").sign(icons::BRAND);
        let open = move |_: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
            show_whats_new(&launch.show, false, window, cx)
        };
        self.say(news.action("What's new", open), cx);
    }

    /// Help's "What's new".
    pub(super) fn show_whats_new_action(
        &mut self,
        _: &ShowWhatsNew,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        show_all_news(window, cx);
    }

    /// Premium, once per account on this device (#695). Not in a scripted run, which does not own
    /// the session.
    pub(super) fn tell_premium(&mut self, cx: &mut Context<Self>) {
        if self.autosave.saver.is_none() {
            return;
        }
        if let Some((title, line, page)) = crate::account_dialogs::premium_news(cx) {
            self.say(Message::news(title, line).at(Target::Page(page)), cx);
        }
    }
}

/// "What's new" as Help and Settings open it: of every bundled release.
pub(super) fn show_all_news(window: &mut Window, cx: &mut App) {
    show_whats_new(&CHANGELOG.iter().collect::<Vec<_>>(), false, window, cx);
}

/// "What's new" of `releases`; `unbidden`: it comes up by itself.
fn show_whats_new(
    releases: &[&'static Release],
    unbidden: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let number = Some(VERSION).filter(|number| *number != NO_NUMBER);
    super::whats_new::open(releases, number, unbidden, window, cx);
}

/// A window with a workspace of one pane that has no terminal (nothing is spawned), drawn and
/// active, its root focused: for the window tests of Settings, the HUD and more.
#[cfg(test)]
pub(crate) fn bare_window(
    cx: &mut gpui::TestAppContext,
) -> (gpui::Entity<Workspace>, &mut gpui::VisualTestContext) {
    let file =
        trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
    window_on(file, false, cx)
}

/// [`bare_window`] on `file`; `autosave` as the app's own start has it, which then also says and
/// asks what a start does.
#[cfg(test)]
pub(super) fn window_on(
    file: trunkr_config::store::ConfigFile,
    autosave: bool,
    cx: &mut gpui::TestAppContext,
) -> (gpui::Entity<Workspace>, &mut gpui::VisualTestContext) {
    use trunkr_core::layout::Tabs;
    use trunkr_core::shell::PaneLaunch;
    let launcher = crate::launch::Launcher::new(&file.config, None, None);
    cx.update(|cx| {
        cx.set_global(AppConfig(file));
        crate::bind_all_keys(cx);
    });
    let (view, cx) = cx.add_window_view(|window, cx| {
        let tabs = Tabs::new(&[(1, PaneLaunch::default())]);
        let mut ws = Workspace::new(tabs, vec![], launcher, autosave, window, cx);
        ws.boot = super::Boot::Gone;
        ws
    });
    cx.update(|window, cx| {
        window.activate_window();
        view.update(cx, |ws, cx| window.focus(&ws.focus, cx));
        window.refresh();
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    (view, cx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_core::names;
    use trunkr_core::onboarding::ReleaseNote;

    /// The dialogs and messages up once a start on `native`'s config has settled.
    fn asked_at_start(native: &std::path::Path, cx: &mut gpui::TestAppContext) -> (usize, usize) {
        let file = config::load_from(native, trunkr_config::repair::Platform::current());
        let (view, cx) = window_on(file, true, cx);
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            (ws.overlay.read(cx).dialog_count(), ws.messages().len())
        })
    }

    /// #1127: WHEN the app starts on a new computer THEN it asks nothing and says nothing.
    #[gpui::test]
    fn a_first_start_on_a_new_computer_asks_nothing(cx: &mut gpui::TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let native = root.path().join(names::DATA_DIR);
        assert_eq!(asked_at_start(&native, cx), (0, 0));
    }

    /// #1127: WHEN the app starts on a computer that has the data folder of the app before this one THEN it does
    /// not ask to import, also where an earlier version left an import pending (it asked then
    /// whether to import the older app's settings over these).
    #[gpui::test]
    fn a_start_beside_an_older_apps_folder_does_not_ask_to_import(cx: &mut gpui::TestAppContext) {
        use trunkr_config::paths::CONFIG_FILE;
        let root = tempfile::tempdir().unwrap();
        let older = config::tests::predecessors_folder(root.path());
        let before = config::tests::snapshot(&older);
        let native = root.path().join(names::DATA_DIR);
        std::fs::create_dir(&native).unwrap();
        std::fs::write(native.join(CONFIG_FILE), r#"{"settings": {"theme": "ocean"}}"#).unwrap();
        std::fs::write(native.join("electron-import-pending"), "1").unwrap();
        assert_eq!(asked_at_start(&native, cx), (0, 0));
        assert_eq!(config::tests::snapshot(&older), before);
    }

    /// WHEN the settings file cannot be read THEN the start says so for as long as nothing is saved:
    /// news that comes after it takes it away neither from the column nor from the title bar.
    #[gpui::test]
    fn a_start_that_saves_nothing_says_so_all_along(cx: &mut gpui::TestAppContext) {
        use super::super::messages::Message;
        use trunkr_pulse::bell::Room;
        let native = tempfile::tempdir().unwrap();
        // A folder in its place, which nobody reads as a file.
        std::fs::create_dir(native.path().join(trunkr_config::paths::CONFIG_FILE)).unwrap();
        let file = config::load_from(native.path(), trunkr_config::repair::Platform::current());
        assert_eq!(file.fallback, Fallback::Unreadable);
        let (view, cx) = window_on(file, true, cx);
        let warning = "File not readable. Using defaults, not saving".to_owned();
        let warning = ("Settings".to_owned(), warning);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                assert_eq!(ws.messages(), std::slice::from_ref(&warning));
                ws.say(Message::news("Terminals", "3 terminals are back"), cx);
                assert!(ws.messages().contains(&warning));
                ws.messages.stack.set_room(Room::Line, 0);
                assert_eq!(ws.messages(), std::slice::from_ref(&warning));
                // Not by its time either.
                ws.messages.stack.expire(u64::MAX / 2);
                assert_eq!(ws.messages(), [warning]);
            })
        });
    }

    const fn note(title: &'static str) -> ReleaseNote {
        ReleaseNote { kind: trunkr_core::onboarding::NoteKind::Feature, title, body: None }
    }
    const SMALL: &[ReleaseNote] = &[note("A small thing")];
    const BIG: &[ReleaseNote] = &[note("Home says who needs you"), note("A small thing")];
    const LOG: &[Release] =
        &[Release { version: "0.9.0", notes: SMALL }, Release { version: "0.8.0", notes: SMALL }];
    const BIG_LOG: &[Release] =
        &[Release { version: "0.9.0", notes: BIG }, Release { version: "0.8.0", notes: SMALL }];

    /// A start of 0.9.0 where 0.8.0 ran last: what it says, and how many dialogs it puts up.
    fn updated(
        log: &'static [Release],
        view: &gpui::Entity<Workspace>,
        cx: &mut gpui::VisualTestContext,
    ) -> (Vec<(String, String)>, usize) {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.tell_news_of("0.9.0", log, window, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            (ws.messages(), ws.overlay.read(cx).dialog_count())
        })
    }

    fn ran_before(cx: &mut gpui::VisualTestContext) {
        cx.update(|_, cx| {
            cx.global_mut::<AppConfig>().0.fallback = Fallback::None;
            record_version(cx, "0.8.0");
        });
    }

    /// WHEN an update brings nothing big THEN there is one message, no dialog; its button opens the
    /// notes of what landed since. The next start says nothing.
    #[gpui::test]
    fn a_small_update_is_a_message_that_opens_the_notes(cx: &mut gpui::TestAppContext) {
        let (view, cx) = bare_window(cx);
        ran_before(cx);
        let said = ("Trunkr 0.9.0".to_owned(), "Updated".to_owned());
        assert_eq!(updated(LOG, &view, cx), (vec![said], 0));
        assert_eq!(cx.update(|_, cx| ui_flags(cx).last_seen_version).as_deref(), Some("0.9.0"));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let (_, run) = ws.messages.stack.visible()[0].action.clone().expect("its button");
                run(ws, window, cx);
            })
        });
        let title = cx.update(|_, cx| view.read(cx).overlay.read(cx).top_dialog_title(cx));
        assert!(title.is_some_and(|t| t.starts_with("What's new in Trunkr")));
        let (said, dialogs) = updated(LOG, &view, cx);
        assert_eq!((said.len(), dialogs), (1, 1), "said again");
    }

    /// WHEN an update brings a big thing THEN its pages come up by themselves, once, and no message
    /// says the same.
    #[gpui::test]
    fn a_big_update_shows_its_pages_once(cx: &mut gpui::TestAppContext) {
        let (view, cx) = bare_window(cx);
        ran_before(cx);
        assert_eq!(updated(BIG_LOG, &view, cx), (Vec::new(), 1));
        let title = cx.update(|_, cx| view.read(cx).overlay.read(cx).top_dialog_title(cx));
        assert!(title.is_some_and(|t| t.starts_with("What's new in Trunkr")));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(updated(BIG_LOG, &view, cx), (Vec::new(), 0), "shown again");
    }

    /// WHEN the introduction is open at that start THEN nothing lies over it: a message leads there.
    #[gpui::test]
    fn the_pages_do_not_cover_the_introduction(cx: &mut gpui::TestAppContext) {
        let (view, cx) = bare_window(cx);
        ran_before(cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_first_steps(window, cx)));
        let (said, dialogs) = updated(BIG_LOG, &view, cx);
        assert_eq!((said.len(), dialogs), (1, 0));
    }

    /// WHEN the start screen still shows THEN the pages wait for its end.
    #[gpui::test]
    fn the_pages_wait_for_the_start_screen(cx: &mut gpui::TestAppContext) {
        let (view, cx) = bare_window(cx);
        ran_before(cx);
        cx.update(|_, cx| view.update(cx, |ws, _| ws.boot = Boot::Showing));
        assert_eq!(updated(BIG_LOG, &view, cx).1, 0, "over the start screen");
        cx.update(|_, cx| view.update(cx, |ws, _| ws.boot = Boot::Gone));
        cx.executor().advance_clock(BOOT_LOOK * 2);
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count()), 1);
    }

    /// WHEN the settings could not be read THEN nothing says that there was an update: nobody knows.
    #[gpui::test]
    fn a_start_without_its_settings_tells_no_news(cx: &mut gpui::TestAppContext) {
        let (view, cx) = bare_window(cx);
        cx.update(|_, cx| cx.global_mut::<AppConfig>().0.fallback = Fallback::Unreadable);
        assert_eq!(updated(BIG_LOG, &view, cx), (Vec::new(), 0));
    }

    /// Premium is a message, once per account on this device; a scripted run gets none.
    #[gpui::test]
    fn premium_is_said_once_per_account(cx: &mut gpui::TestAppContext) {
        use crate::account::testing::{ann, premium, set_state};
        use trunkr_account::AuthState;
        let (view, cx) = bare_window(cx);
        // Account `id` signs in with Premium (0: signs out); how many messages it brings.
        let account = |id: i64, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.update(cx, |ws, _| ws.messages.stack = Default::default()));
            let alpha = AuthState { id: Some(id), ..ann(Some(premium(true, Some("alpha"), None))) };
            let state = if id == 0 { AuthState::logged_out() } else { alpha };
            cx.update(|_, cx| set_state(cx, state));
            cx.run_until_parked();
            let said = cx.update(|_, cx| view.read(cx).messages());
            said.into_iter().filter(|(title, _)| title == "Premium").count()
        };
        assert_eq!(account(1, cx), 0, "a scripted run");
        account(0, cx);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.autosave.saver = Some(cx.global::<AppConfig>().0.saver());
            })
        });
        assert_eq!(account(1, cx), 1);
        let said = cx.update(|_, cx| view.read(cx).messages());
        assert!(said.contains(&("Premium".to_owned(), "Active on this account".to_owned())));
        assert_eq!(cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count()), 0);
        account(0, cx);
        assert_eq!(account(1, cx), 0, "told again");
        account(0, cx);
        assert_eq!(account(2, cx), 1, "another account");
    }
}
