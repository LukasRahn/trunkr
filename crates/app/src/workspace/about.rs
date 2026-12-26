//! "About this project…" of a project's menu (#1091): its short note for the agents started there, as
//! a plain text field the user reads and edits. The agents keep it current through
//! `update_workspace_about`; what they hear of it at their start is `trunkr_core::workspace_about`.

use std::rc::Rc;

use gpui::{App, Context, Entity, Focusable, SharedString, Window, div, prelude::*, px};
use trunkr_core::chrome::tokens;
use trunkr_core::flags::Flags;
use trunkr_core::workspace_about::{self, MAX_BYTES};
use trunkr_pulse::bell::Target;
use trunkr_ui::{
    AreaLook, Choice, ChoiceKind, DialogOptions, MenuItem, TextArea, chrome, confirm, flash_result,
    hsla, open_dialog,
};

use super::{Message, Workspace};
use crate::config::AppConfig;

/// The dialog's content: the field, and under it what is wrong with the text or a faint hint.
pub(super) struct AboutForm {
    area: Entity<TextArea>,
    error: Option<SharedString>,
    /// The About's version when the dialog opened: an agent's update since then is said once
    /// before Save writes over it.
    opened: String,
    warned: bool,
    /// The text the field opened with: one that differs is not thrown away unasked (#1188).
    initial: String,
}

/// What Save says once when an agent changed the About while the dialog was open.
const CHANGED_MEANWHILE: &str = "An agent changed it meanwhile: Save again to replace that";

impl Render for AboutForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let (line, colour) = match &self.error {
            Some(error) => (error.clone(), t.danger),
            None if crate::sync::shown(cx).is_some() => ("Synced".into(), t.text_faint),
            None => (SharedString::default(), t.text_faint),
        };
        div().flex().flex_col().child(div().mb(px(8.0)).child(self.area.clone())).child(
            div()
                .mb(px(12.0))
                .min_h(px(tokens::UI_FONT_SM * tokens::LINE_HEIGHT))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(colour))
                .child(line),
        )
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
    /// "About this project…" of saved workspace `id`'s menu, with the workspace's About in this build.
    pub(super) fn about_row(&self, id: &str, cx: &mut Context<Self>) -> Option<MenuItem> {
        if !Flags::this_build().workspace_about {
            return None;
        }
        let (id, this) = (id.to_owned(), cx.weak_entity());
        Some(MenuItem::item("About this project\u{2026}", move |window, cx| {
            let _ = this.update(cx, |_, cx| ask_about(&id, window, cx));
        }))
    }

    /// An agent saved `text` as the About of `id` (`name`), over `before`. Every agent started
    /// there from now on hears it, so the user is told: a click shows the About, and Undo brings
    /// `before` back while it is still what that agent saved.
    pub(super) fn say_about_changed(
        &mut self,
        id: String,
        name: String,
        before: Option<String>,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let of = id.clone();
        let undo = move |_: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
            let still = config.and_then(|c| workspace_about::text(c, &of)) == Some(text.as_str());
            if still {
                save_about(&of, before.as_deref().unwrap_or_default(), cx);
            }
            let said = if still { Ok("Undone") } else { Err("Not undone: it changed since") };
            flash_result(window, cx, said);
        };
        let said = Message::news(name, "An agent changed what it says about this project")
            .at(Target::About(id));
        self.say(said.action("Undo", undo), cx);
    }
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
        let mut area = TextArea::new(8, &current, cx).look(AreaLook::Dialog).wraps(cx);
        area.set_placeholder("What this project is, where its data lives\u{2026}".into(), cx);
        area
    });
    let form = cx.new(|_| AboutForm { area, error: None, opened, warned: false, initial: current });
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
        let ok = problem.is_none();
        checked.update(cx, |form, cx| {
            form.warned |= changed;
            form.error = problem.map(Into::into);
            cx.notify();
        });
        if !ok {
            window.focus(&check_area.focus_handle(cx), cx);
        }
        ok
    }));
    let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
    let mut opts = DialogOptions::new("About this project", vec![cancel, save]);
    opts.body = Some("Every agent that starts here reads this".into());
    opts.content = Some(form.clone().into());
    opts.close_button = true;
    opts.focus = 1;
    opts.focus_view = Some(area.focus_handle(cx));
    opts.width = 480.0;
    let id = id.to_owned();
    open_dialog(window, cx, opts, move |save, window, cx| {
        if save {
            let text = area.read(cx).text(cx).to_string();
            return save_about(&id, &text, cx);
        }
        let typed = workspace_about::normalize(&area.read(cx).text(cx));
        if typed == workspace_about::normalize(&form.read(cx).initial) {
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

/// The user's `text` as the About of saved workspace `id`, unless it is gone or it is the text
/// already: an unchanged Save writes nothing, so a sync round has nothing to send.
fn save_about(id: &str, text: &str, cx: &mut App) {
    let Some(config) = cx.try_global::<AppConfig>().map(|c| &c.0.config) else { return };
    let now = workspace_about::text(config, id).unwrap_or_default();
    let gone = trunkr_core::workspaces::find(config, id).is_none();
    if gone || now == workspace_about::normalize(text) {
        return;
    }
    crate::config::update(cx, |c| workspace_about::set(c, id, text));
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

    /// #1091: the user reads and edits a saved workspace's About in a plain field; Save keeps
    /// what it holds, unless it is too long or looks like a key.
    #[gpui::test]
    fn the_user_reads_and_edits_the_about(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let saved = json!([{"id": "a", "name": "Net", "rootCwd": "/x"}]);
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = workspace_about::set(c, "a", "Agent's line.");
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
        assert_eq!(save(&view, "Agent's line.\nMy own line.", cx), 0);
        assert_eq!(about(cx).as_deref(), Some("Agent's line.\nMy own line."));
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
        cx.update(|_, cx| crate::config::update(cx, |c| workspace_about::set(c, "a", "Agent's.")));
        let area = cx.update(|_, cx| form.read(cx).area.clone());
        cx.update(|_, cx| area.update(cx, |a, cx| a.set_text("Mine.", cx)));
        click(cx, "button:dialog-choice-1");
        let error = cx.update(|_, cx| form.read(cx).error.clone());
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
                let mut c = workspace_about::set(c, "a", "Old.");
                c.insert("workspaces".into(), saved);
                c
            })
        });
        let top = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            let title = cx.update(|_, cx| view.read(cx).overlay.read(cx).top_dialog_title(cx));
            title.map(|t| t.to_string())
        };
        let (about_net, ask) = (Some("About this project"), Some("Discard unsaved changes?"));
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
        // Kept, it still saves.
        click(cx, "button:dialog-choice-1");
        assert_eq!((top(cx), about(cx).as_deref()), (None, Some("New.")));
        // Discard throws it away.
        let form = cx.update(|window, cx| ask_about("a", window, cx)).expect("a dialog");
        let area = cx.update(|_, cx| form.read(cx).area.clone());
        cx.update(|_, cx| area.update(cx, |a, cx| a.set_text("Newer.", cx)));
        draw(cx);
        cx.simulate_keystrokes("escape");
        click(cx, "button:dialog-choice-1");
        assert_eq!((top(cx), about(cx).as_deref()), (None, Some("New.")));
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
