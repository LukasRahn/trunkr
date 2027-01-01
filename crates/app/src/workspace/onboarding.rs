//! What a start tells the user on its own: news of an update, and that the account has Premium, each
//! a message once. A first start tells nothing: the introduction comes up ([`super::first_steps`]). The
//! one flag is the config's `ui.lastSeenVersion`, which the session autosave keeps as it finds it.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Canvas, Context, FontWeight, Pixels, Window, actions, canvas, div,
    prelude::*, px, relative,
};
use serde_json::{Value, json};
use trunkr_config::store::Fallback;
use trunkr_core::chrome::tokens;
use trunkr_core::onboarding::{CHANGELOG, NoteKind, Release, UiFlags, whats_new_on_launch};
use trunkr_pulse::bell::Target;
use trunkr_ui::{Choice, ChoiceKind, DialogOptions, chrome, hsla, open_dialog};

use super::Workspace;
use super::messages::Message;
use crate::config::{self, AppConfig};
use crate::icons;

actions!(workspace, [ShowWhatsNew]);

/// The running build, which "What's new" compares with `ui.lastSeenVersion`.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// What a build has that is no release: nobody knows its number.
const NO_NUMBER: &str = "0.0.0";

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
    /// On every start: records the running version, and says what landed since this device last
    /// ran.
    pub(super) fn tell_whats_new(&mut self, cx: &mut Context<Self>) {
        self.tell_news_of(VERSION, CHANGELOG, cx);
    }

    fn tell_news_of(
        &mut self,
        version: &'static str,
        changelog: &'static [Release],
        cx: &mut Context<Self>,
    ) {
        let from = ui_flags(cx);
        let launch = whats_new_on_launch(changelog, version, &from, fresh_install(cx));
        // A build without notes of its own (0.0.0, a build that is no release) records nothing: the
        // first real release would then read it as the last version seen and show the whole history.
        if launch.record && changelog.iter().any(|r| r.version == version) {
            record_version(cx, version);
        }
        if launch.show.is_empty() {
            return;
        }
        let news = Message::news(format!("Trunkr {version}"), "Updated");
        self.say(
            news.action("What's new", move |_, window, cx| {
                show_whats_new(launch.show.clone(), from.last_seen_version.clone(), window, cx)
            }),
            cx,
        );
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

/// "What's new" as Help and Settings open it: every bundled release, no "Updated from".
pub(super) fn show_all_news(window: &mut Window, cx: &mut App) {
    show_whats_new(CHANGELOG.iter().collect(), None, window, cx);
}

/// "What's new in Trunkr X", from `from` when it is an update. Nothing to show puts up nothing,
/// never an empty card.
fn show_whats_new(
    releases: Vec<&'static Release>,
    from: Option<String>,
    window: &mut Window,
    cx: &mut App,
) {
    if releases.is_empty() {
        return;
    }
    let notes = cx.new(|_| WhatsNew { releases, from });
    let number = Some(VERSION).filter(|number| *number != NO_NUMBER);
    let title =
        number.map_or("What's new in Trunkr".into(), |n| format!("What's new in Trunkr {n}"));
    let got_it = Choice::new("Got it", ChoiceKind::Primary, ());
    let mut opts = DialogOptions::new(title, vec![got_it]);
    opts.content = Some(notes.into());
    opts.close_button = true;
    opts.width = 560.0;
    open_dialog(window, cx, opts, |_, _, _| {});
}

/// The release notes in "What's new".
struct WhatsNew {
    releases: Vec<&'static Release>,
    from: Option<String>,
}

impl Render for WhatsNew {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let mut rows: Vec<AnyElement> = Vec::new();
        for (i, release) in self.releases.iter().enumerate() {
            rows.push(
                div()
                    .mt(px(if i == 0 { 0.0 } else { tokens::SPACE_LG }))
                    .mb(px(tokens::SPACE_SM))
                    .text_size(px(tokens::UI_FONT_XS))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(t.text_faint))
                    .child(release.version)
                    .into_any_element(),
            );
            for note in release.notes {
                let glyph = match note.kind {
                    NoteKind::Feature => icons::AGENT,
                    NoteKind::Improvement => icons::BOLT,
                    NoteKind::Fix => icons::WRENCH,
                    NoteKind::Security => icons::LOCK,
                };
                let text = div()
                    .min_w(px(0.0))
                    .line_height(relative(1.45))
                    .child(
                        div()
                            .text_size(px(tokens::UI_FONT_MD))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(t.text))
                            .child(note.title),
                    )
                    .children(note.body.map(|body| {
                        div()
                            .mt(px(1.0))
                            .text_size(px(tokens::UI_FONT_SM))
                            .text_color(hsla(t.text_dim))
                            .child(body)
                    }));
                rows.push(
                    div()
                        .flex()
                        .gap(px(12.0))
                        .py(px(4.0))
                        // One text line high, so the icon sits on the title's line.
                        .child(
                            div()
                                .flex_none()
                                .h(px(20.0))
                                .flex()
                                .items_center()
                                .child(icons::icon(glyph, 16.0).text_color(hsla(t.text_dim))),
                        )
                        .child(text)
                        .into_any_element(),
                );
            }
        }
        div()
            .mb(px(tokens::SPACE_LG))
            .children(self.from.as_ref().map(|from| {
                div()
                    .mb(px(tokens::SPACE_LG))
                    .text_size(px(tokens::UI_FONT_MD))
                    .text_color(hsla(t.text_dim))
                    .child(format!("Updated from {from}"))
            }))
            .children(rows)
    }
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

    const NOTE: &[ReleaseNote] =
        &[ReleaseNote { kind: NoteKind::Feature, title: "A new thing", body: None }];
    const LOG: &[Release] =
        &[Release { version: "0.9.0", notes: NOTE }, Release { version: "0.8.0", notes: NOTE }];

    /// After an update there is one message, no dialog; its button opens the notes of what landed
    /// since. The next start says nothing.
    #[gpui::test]
    fn an_update_is_a_message_that_opens_the_notes(cx: &mut gpui::TestAppContext) {
        let (view, cx) = bare_window(cx);
        cx.update(|_, cx| {
            cx.global_mut::<AppConfig>().0.fallback = Fallback::None;
            record_version(cx, "0.8.0");
        });
        let start = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.update(cx, |ws, cx| ws.tell_news_of("0.9.0", LOG, cx)));
            cx.run_until_parked();
            cx.update(|_, cx| view.read(cx).messages())
        };
        let said = start(cx);
        assert_eq!(said, [("Trunkr 0.9.0".to_owned(), "Updated".to_owned())]);
        assert_eq!(cx.update(|_, cx| ui_flags(cx).last_seen_version).as_deref(), Some("0.9.0"));
        assert_eq!(cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count()), 0);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let (_, run) = ws.messages.stack.visible()[0].action.clone().expect("its button");
                run(ws, window, cx);
            })
        });
        let title = cx.update(|_, cx| view.read(cx).overlay.read(cx).top_dialog_title(cx));
        assert!(title.is_some_and(|t| t.starts_with("What's new in Trunkr")));
        assert_eq!(start(cx).len(), 1, "said again");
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
