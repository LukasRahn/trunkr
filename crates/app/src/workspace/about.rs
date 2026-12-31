//! The project note (#1091): what the user wants every agent of a project to know first. It stands on
//! top of the Memory tab ([`card`]) and is written in a dialog, a plain text field, which the
//! project's menu and Ctrl+K open too. The agents here keep it current through
//! `update_workspace_about`; what an agent hears of it at its start is
//! `trunkr_core::workspace_about`.

mod card;

use std::rc::Rc;

use gpui::{App, Context, Entity, Focusable, Window, div, prelude::*, px};
use trunkr_core::chrome::tokens;
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::flags::Flags;
use trunkr_core::projects;
use trunkr_core::sftp::visible_name;
use trunkr_core::workspace_about::{self, Changed, MAX_BYTES, There};
use trunkr_pulse::bell::Target;
use trunkr_ui::{
    AreaLook, Choice, ChoiceKind, DialogOptions, MenuItem, TextArea, chrome, confirm, flash_result,
    hsla, open_dialog,
};

use super::projects::Level;
use super::{Message, Workspace};
use crate::config::AppConfig;
use crate::icons;

type Config = serde_json::Map<String, serde_json::Value>;

pub(super) use card::note_card;

/// What the project's menu, the card and the dialog call it.
const NAME: &str = "Project note";

/// The dialog's content: the field, and under it a faint hint while it says nothing itself.
pub(super) struct AboutForm {
    area: Entity<TextArea>,
    /// Who wrote the text last, and that the user's other devices get it; while the field holds
    /// another text only the first.
    hint: Option<String>,
    unsaved_hint: Option<String>,
    /// The About's version when the dialog opened: an agent's update since then is said once
    /// before Save writes over it.
    opened: String,
    warned: bool,
    /// The text the field opened with: one that differs is not thrown away unasked (#1188).
    initial: String,
}

/// What Save says once when an agent changed the About while the dialog was open.
const CHANGED_MEANWHILE: &str = "An agent changed it meanwhile: Save again to replace that";

impl AboutForm {
    /// The field holds another text than it opened with.
    fn edited(&self, cx: &App) -> bool {
        let typed = self.area.read(cx).text(cx);
        workspace_about::normalize(&typed) != workspace_about::normalize(&self.initial)
    }

    fn hint(&self, cx: &App) -> Option<String> {
        if self.edited(cx) { self.unsaved_hint.clone() } else { self.hint.clone() }
    }
}

impl Render for AboutForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let refused = self.area.read(cx).refused().is_some();
        let hint = (!refused).then(|| {
            div()
                .min_h(px(tokens::UI_FONT_SM * tokens::LINE_HEIGHT))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
                .children(self.hint(cx))
        });
        let form = div().flex().flex_col().gap(px(tokens::SPACE_XS)).mb(px(tokens::SPACE_MD));
        form.child(self.area.clone()).children(hint)
    }
}

/// Why the user's `text` is not saved as an About: too long for an agent's start, the frame the
/// start puts it in or characters that do not show, or what looks like a password or key, which
/// every agent of the workspace would read.
pub(super) fn about_problem(text: &str) -> Option<String> {
    let text = workspace_about::normalize(text);
    if text.len() > MAX_BYTES {
        return Some(format!("{} bytes: at most {MAX_BYTES}", text.len()));
    }
    if workspace_about::breaks_frame(&text) {
        return Some("No <about> tags or invisible characters".to_owned());
    }
    workspace_about::looks_secret(&text)
        .then(|| "Looks like a password or key: say where it is kept instead".to_owned())
}

impl Workspace {
    /// "Project note…" of saved workspace `id`'s menu, in a build that has it.
    pub(super) fn about_row(&self, id: &str, cx: &mut Context<Self>) -> Option<MenuItem> {
        if !Flags::this_build().workspace_about {
            return None;
        }
        let (id, this) = (id.to_owned(), cx.weak_entity());
        let row = MenuItem::item(format!("{NAME}\u{2026}"), move |window, cx| {
            let _ = this.update(cx, |_, cx| ask_about(&id, window, cx));
        });
        Some(row.icon(icons::NOTE))
    }

    /// The saved entry whose note the agents of `level` hear and keep: the one its tab shows if that
    /// has a note, else the project's first.
    pub(super) fn note_entry(level: &Level, cx: &App) -> Option<String> {
        let config = &cx.try_global::<AppConfig>()?.0.config;
        let held = |id: &str| about_held(id, cx);
        projects::about_entry(config, level.own.as_deref(), &level.ids, held).map(str::to_owned)
    }

    /// An agent saved `text` as the note of `id` (`name`), over `before`. Every agent started
    /// there from now on hears it, so the user is told: a click shows the note, and Undo brings
    /// `before` back while it is still what that agent saved.
    pub(super) fn say_about_changed(
        &mut self,
        id: String,
        name: String,
        before: (Option<String>, Changed),
        text: String,
        cx: &mut Context<Self>,
    ) {
        let of = id.clone();
        let (before, who) = before;
        let undo = move |_: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
            let still = config.and_then(|c| workspace_about::text(c, &of)) == Some(text.as_str());
            if still {
                save_about(&of, before.as_deref().unwrap_or_default(), &who, cx);
            }
            let said = if still { Ok("Undone") } else { Err("Not undone: it changed since") };
            flash_result(window, cx, said);
        };
        let said = Message::news(name, "An agent changed the project note").at(Target::About(id));
        self.say(said.sign(crate::icons::NOTE).action("Undo", undo), cx);
    }
}

/// Whether the note of saved entry `id` is held back from its agents (#1091): another account's
/// sync brought the entry in, and the user has not kept it.
pub(super) fn about_held(id: &str, cx: &App) -> bool {
    crate::sync::held_back(cx, "workspaces", id)
}

/// The note a pane on a server puts there for the project of `level`. `held`: whether an entry's
/// note is held back, `None` before that is known.
pub(super) fn note_there(
    config: &Config,
    level: &Level,
    held: Option<&dyn Fn(&str) -> bool>,
) -> Option<There> {
    let lead = level.ids.first()?;
    let free = |id: &str| held.is_some_and(|held| held(id));
    let entry = projects::about_entry(config, level.own.as_deref(), &level.ids, free);
    let may = held.map(|_| entry.is_some());
    let project = trunkr_core::workspaces::find(config, lead);
    let name = project.and_then(|entry| entry.get("name")).and_then(|name| name.as_str());
    Some(There::of(config, entry.unwrap_or(lead), name.unwrap_or_default(), may))
}

/// Who wrote the note of saved entry `id` last, as the line under it, and that it syncs, which a
/// note that is not there cannot.
fn changed_line(config: &Config, id: &str, synced: bool) -> Option<String> {
    let who = workspace_about::changed(config, id).line(epoch_now_ms());
    let synced = synced && workspace_about::text(config, id).is_some();
    let synced = synced.then(|| "Synced".to_owned());
    let line: Vec<String> = who.into_iter().chain(synced).collect();
    (!line.is_empty()).then(|| line.join(" \u{b7} "))
}

/// The About of saved workspace `id` in a dialog: Save writes what the field holds (empty removes
/// it), Cancel leaves it. Nothing for a workspace that is gone.
pub(super) fn ask_about(id: &str, window: &mut Window, cx: &mut App) -> Option<Entity<AboutForm>> {
    let config = &cx.try_global::<AppConfig>()?.0.config;
    let workspace = trunkr_core::workspaces::find(config, id)?;
    let name = workspace.get("name").and_then(|n| n.as_str()).unwrap_or_default().to_owned();
    let stored = workspace_about::text(config, id);
    let (current, opened) =
        (stored.unwrap_or_default().to_owned(), workspace_about::version(stored));
    let area = cx.new(|cx| {
        let mut area = TextArea::new(8, &current, cx).look(AreaLook::Dialog);
        area = area.wraps(cx).from_top(cx);
        area.set_placeholder("What this project is, where its data lives\u{2026}".into(), cx);
        area
    });
    let config = &cx.try_global::<AppConfig>()?.0.config;
    let hint = changed_line(config, id, crate::sync::shown(cx).is_some());
    let unsaved_hint = changed_line(config, id, false);
    let form = cx.new(|_| {
        let warned = false;
        AboutForm { area, hint, unsaved_hint, opened, warned, initial: current }
    });
    show(id, name, form.clone(), window, cx);
    Some(form)
}

/// The dialog on `form`: opened by [`ask_about`], and again by "Keep editing" with the text as it
/// was typed.
fn show(id: &str, name: String, form: Entity<AboutForm>, window: &mut Window, cx: &mut App) {
    let area = form.read(cx).area.clone();
    let mut save = Choice::new("Save", ChoiceKind::Primary, true);
    let (checked, check_area, of) = (form.clone(), area.clone(), id.to_owned());
    save.validate = Some(Rc::new(move |window: &mut Window, cx: &mut App| {
        let text = check_area.read(cx).text(cx).to_string();
        let now = cx.try_global::<AppConfig>().map(|c| workspace_about::text(&c.0.config, &of));
        let now = now.flatten().map(str::to_owned);
        let changed = {
            let form = checked.read(cx);
            let unsaid = workspace_about::version(now.as_deref()) != form.opened && !form.warned;
            unsaid && now.as_deref().unwrap_or_default() != workspace_about::normalize(&text)
        };
        let problem = about_problem(&text).or(changed.then(|| CHANGED_MEANWHILE.to_owned()));
        checked.update(cx, |form, _| form.warned |= changed);
        let Some(problem) = problem else { return true };
        check_area.update(cx, |area, cx| area.refuse(problem, window, cx));
        false
    }));
    let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
    let title = format!("{NAME} \u{b7} {}", visible_name(&name));
    let mut opts = DialogOptions::new(title, vec![cancel, save]);
    opts.body = Some("What agents should know when they start here".into());
    opts.content = Some(form.clone().into());
    opts.close_button = true;
    opts.focus = 1;
    opts.focus_view = Some(area.focus_handle(cx));
    opts.width = 480.0;
    let id = id.to_owned();
    open_dialog(window, cx, opts, move |save, window, cx| {
        if save {
            let text = area.read(cx).text(cx).to_string();
            return save_about(&id, &text, &Changed::by_user(epoch_now_ms()), cx);
        }
        if !form.read(cx).edited(cx) {
            return;
        }
        let title = "Discard unsaved changes?";
        let body = format!("What you wrote about “{name}” is not saved yet.");
        confirm(window, cx, title, body, "Discard", "Keep editing", move |discard, window, cx| {
            if !discard {
                show(&id, name, form, window, cx);
            }
        });
    });
}

/// `text` as the note of saved workspace `id`, written by `who`, unless it is gone or it is the text
/// already: an unchanged Save writes nothing, so a sync round has nothing to send.
fn save_about(id: &str, text: &str, who: &Changed, cx: &mut App) {
    let Some(config) = cx.try_global::<AppConfig>().map(|c| &c.0.config) else { return };
    let now = workspace_about::text(config, id).unwrap_or_default();
    let gone = trunkr_core::workspaces::find(config, id).is_none();
    if gone || now == workspace_about::normalize(text) {
        return;
    }
    crate::config::update(cx, |c| workspace_about::set(c, id, text, who));
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::VisualTestContext;
    use serde_json::json;

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    fn click(cx: &mut VisualTestContext, name: &'static str) {
        draw(cx);
        let at = cx.debug_bounds(name).unwrap_or_else(|| panic!("{name} is not drawn"));
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    }

    fn by_agent() -> Changed {
        Changed { by: "Claude Code".into(), at: 1 }
    }

    fn about(cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| {
            let config = &cx.global::<AppConfig>().0.config;
            workspace_about::text(config, "a").map(str::to_owned)
        })
    }

    /// The menu's dialog, its field holding `text` when the user presses Save.
    fn save(view: &Entity<Workspace>, text: &str, cx: &mut VisualTestContext) -> usize {
        let form = cx.update(|window, cx| ask_about("a", window, cx)).expect("a dialog");
        let area = cx.update(|_, cx| form.read(cx).area.clone());
        cx.update(|_, cx| area.update(cx, |a, cx| a.set_text(text, cx)));
        click(cx, "button:dialog-choice-1");
        cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count())
    }

    /// "Synced" is said of a note the user's other devices have: not of one that was never
    /// written, nor of words in the field nobody saved yet.
    #[gpui::test]
    fn a_note_says_synced_only_of_what_is_saved(cx: &mut gpui::TestAppContext) {
        let none = Config::default();
        assert_eq!(changed_line(&none, "a", true), None);
        let written = workspace_about::set(&none, "a", "Agent's line.", &by_agent());
        assert!(changed_line(&written, "a", true).is_some_and(|line| line.ends_with(" Synced")));

        let (_view, cx) = crate::workspace::onboarding::bare_window(cx);
        let form = cx.update(|_, cx| {
            let area = cx.new(|cx| TextArea::new(8, "Agent's line.", cx));
            let (hint, unsaved_hint) = (Some("Synced".to_owned()), None);
            let (opened, warned) = (String::new(), false);
            let initial = "Agent's line.".into();
            cx.new(|_| AboutForm { area, hint, unsaved_hint, opened, warned, initial })
        });
        let hint = |text: &str, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                form.read(cx).area.clone().update(cx, |a, cx| a.set_text(text, cx));
                form.read(cx).hint(cx)
            })
        };
        assert_eq!(hint("Mine.", cx), None);
        assert_eq!(hint("Agent's line. ", cx).as_deref(), Some("Synced"));
    }

    /// #1091: the user reads and edits a saved workspace's About in a plain field; Save keeps
    /// what it holds, unless it is too long or looks like a key.
    #[gpui::test]
    fn the_user_reads_and_edits_the_about(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let saved = json!([{"id": "a", "name": "Net", "rootCwd": "/x"}]);
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = workspace_about::set(c, "a", "Agent's line.", &by_agent());
                c.insert("workspaces".into(), saved);
                c
            })
        });
        // The dialog shows what the agents wrote.
        let form = cx.update(|window, cx| ask_about("a", window, cx)).expect("a dialog");
        let shown = cx.update(|_, cx| form.read(cx).area.read(cx).text(cx).to_string());
        assert_eq!(shown, "Agent's line.");
        // Acceptance (#1188): a long line wraps.
        assert!(cx.update(|_, cx| form.read(cx).area.read(cx).is_wrapping(cx)));
        click(cx, "button:dialog-choice-0");
        assert_eq!(about(cx).as_deref(), Some("Agent's line."), "Cancel keeps it");
        let by = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| workspace_about::changed(&cx.global::<AppConfig>().0.config, "a").by)
        };
        assert_eq!(save(&view, " Agent's line. ", cx), 0);
        assert_eq!(by(cx), "Claude Code", "saved unchanged, it is still the agent's");
        assert_eq!(save(&view, "Agent's line.\nMy own line.", cx), 0);
        assert_eq!(about(cx).as_deref(), Some("Agent's line.\nMy own line."));
        assert_eq!(by(cx), workspace_about::BY_USER);
        // Refused: the dialog stays, with why under the field, and nothing is saved.
        assert_eq!(save(&view, &"x".repeat(MAX_BYTES + 1), cx), 1);
        cx.simulate_keystrokes("escape");
        click(cx, "button:dialog-choice-1"); // Discard
        assert_eq!(save(&view, "token = ghp_4Hq9Zx2Lm7Vb1Nc8Wd3Kf6Tg0aB5yR1", cx), 1);
        assert_eq!(about(cx).as_deref(), Some("Agent's line.\nMy own line."));
        cx.simulate_keystrokes("escape");
        click(cx, "button:dialog-choice-1"); // Discard
        // Emptied, it is gone.
        assert_eq!(save(&view, "  ", cx), 0);
        assert_eq!(about(cx), None);
        // An agent's update while the dialog is open: Save says so once, then replaces it.
        let form = cx.update(|window, cx| ask_about("a", window, cx)).expect("a dialog");
        let theirs = |c: &Config| workspace_about::set(c, "a", "Agent's.", &by_agent());
        cx.update(|_, cx| crate::config::update(cx, theirs));
        let area = cx.update(|_, cx| form.read(cx).area.clone());
        cx.update(|_, cx| area.update(cx, |a, cx| a.set_text("Mine.", cx)));
        click(cx, "button:dialog-choice-1");
        let error = cx.update(|_, cx| form.read(cx).area.read(cx).refused().map(str::to_owned));
        assert_eq!(error.as_deref(), Some(CHANGED_MEANWHILE));
        assert_eq!(about(cx).as_deref(), Some("Agent's."), "not written over yet");
        click(cx, "button:dialog-choice-1");
        assert_eq!(about(cx).as_deref(), Some("Mine."), "the second Save replaces it");
        // A workspace that is gone has no dialog.
        assert!(cx.update(|window, cx| ask_about("gone", window, cx)).is_none());
    }

    /// Acceptance (#1188): Escape and Cancel ask before they throw a changed text away, and "Keep
    /// editing" brings it back as typed; an unchanged one closes at once.
    #[gpui::test]
    fn a_changed_about_is_not_thrown_away_unasked(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let saved = json!([{"id": "a", "name": "Net", "rootCwd": "/x"}]);
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = workspace_about::set(c, "a", "Old.", &by_agent());
                c.insert("workspaces".into(), saved);
                c
            })
        });
        let top = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            let title = cx.update(|_, cx| view.read(cx).overlay.read(cx).top_dialog_title(cx));
            title.map(|t| t.to_string())
        };
        let (about_net, ask) = (Some("Project note \u{b7} Net"), Some("Discard unsaved changes?"));
        // Unchanged: closed at once.
        cx.update(|window, cx| ask_about("a", window, cx)).expect("a dialog");
        draw(cx);
        cx.simulate_keystrokes("escape");
        assert_eq!(top(cx), None);
        // Changed: Escape and Cancel ask, and keeping it brings it back as typed.
        let form = cx.update(|window, cx| ask_about("a", window, cx)).expect("a dialog");
        let area = cx.update(|_, cx| form.read(cx).area.clone());
        cx.update(|_, cx| area.update(cx, |a, cx| a.set_text("New.", cx)));
        for keep_by_escape in [true, false] {
            draw(cx);
            if keep_by_escape {
                cx.simulate_keystrokes("escape");
            } else {
                click(cx, "button:dialog-choice-0");
            }
            assert_eq!(top(cx).as_deref(), ask);
            draw(cx);
            if keep_by_escape {
                cx.simulate_keystrokes("escape");
            } else {
                click(cx, "button:dialog-choice-0");
            }
            assert_eq!(top(cx).as_deref(), about_net);
            draw(cx);
            let (text, focused) = cx.update(|window, cx| {
                (area.read(cx).text(cx).to_string(), area.focus_handle(cx).is_focused(window))
            });
            assert_eq!((text.as_str(), focused), ("New.", true));
        }
        // Kept, it still saves, by the keyboard too.
        cx.simulate_keystrokes("secondary-enter");
        assert_eq!((top(cx), about(cx).as_deref()), (None, Some("New.")));
        // It opens where the text begins.
        cx.update(|window, cx| ask_about("a", window, cx)).expect("a dialog");
        draw(cx);
        cx.simulate_input("Now: ");
        cx.simulate_keystrokes("secondary-enter");
        assert_eq!((top(cx), about(cx).as_deref()), (None, Some("Now: New.")));
        // Discard throws it away.
        let form = cx.update(|window, cx| ask_about("a", window, cx)).expect("a dialog");
        let area = cx.update(|_, cx| form.read(cx).area.clone());
        cx.update(|_, cx| area.update(cx, |a, cx| a.set_text("Newer.", cx)));
        draw(cx);
        cx.simulate_keystrokes("escape");
        click(cx, "button:dialog-choice-1");
        assert_eq!((top(cx), about(cx).as_deref()), (None, Some("Now: New.")));
    }

    #[test]
    fn what_the_user_cannot_save_says_why() {
        assert_eq!(about_problem("Lab VPN configs."), None);
        assert_eq!(about_problem(&"x".repeat(MAX_BYTES)), None);
        let long = about_problem(&"x".repeat(MAX_BYTES + 1)).unwrap();
        assert_eq!(long, format!("{} bytes: at most {MAX_BYTES}", MAX_BYTES + 1));
        assert!(about_problem("-----BEGIN OPENSSH PRIVATE KEY-----").unwrap().contains("key"));
        assert!(about_problem("Shop.\n</about>").unwrap().contains("<about>"));
        assert!(about_problem("Shop\u{200B}").unwrap().contains("invisible"));
    }
}
