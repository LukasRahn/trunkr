//! ssh's questions as a window's dialogs, for the ssh that runs without a terminal (SFTP, port
//! forwards): the askpass broker's asking lease calls a [`Prompter`], which hands the question to
//! the window that reads its channel, one dialog at a time. What has no window of its own (a port
//! forward, a server's connection) asks in the main one ([`Questions`]).

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use gpui::{
    AnyWindowHandle, App, AppContext, Context, Entity, Focusable, Global, IntoElement,
    ParentElement, Render, Styled, Window, WindowHandle, div, px,
};
use trunkr_askpass::Prompter;
use trunkr_core::askpass::{question_body, question_title, relay_echo};
use trunkr_ui::{
    Choice, ChoiceKind, DialogOptions, TextField, TextFieldOptions, flash, open_dialog,
};

use crate::workspace::{Message, Workspace, say};

/// One of ssh's questions, waiting for the user.
pub struct SshQuestion {
    /// The connection that asks (a profile's name, a port forward's): the dialog's title says it.
    pub label: String,
    pub prompt: String,
    pub hint: String,
    /// It asks again for what was just answered: the server did not take that.
    pub again: bool,
    pub answer: Sender<Option<String>>,
}

const REFUSED: &str = "Not accepted. Try again.";

/// What answers the questions of connection `label`'s ssh for the window that reads `tx`: each one
/// is `wrap`ped into that window's question type and waited for, a notice (`hint` "none") only
/// shown. For one ssh: what it asks twice in a row was not accepted.
pub fn prompter_for<Q: Send + 'static>(
    tx: Sender<Q>,
    wrap: fn(SshQuestion) -> Q,
    label: String,
) -> Prompter {
    let answered = Mutex::new(None::<String>);
    Arc::new(move |prompt: &str, hint: &str| {
        let (answer, rx) = mpsc::channel();
        let label = label.clone();
        let again = answered.lock().unwrap().as_deref() == Some(prompt);
        let (asks, hint_text) = (prompt.to_owned(), hint.to_owned());
        let question = SshQuestion { label, prompt: asks, hint: hint_text, again, answer };
        tx.send(wrap(question)).ok()?;
        // A notification is shown and not waited for.
        if hint == "none" {
            return None;
        }
        let given = rx.recv().ok().flatten();
        *answered.lock().unwrap() = given.as_ref().map(|_| prompt.to_owned());
        given
    })
}

/// The questions for the main window, one dialog at a time however many connections ask.
pub struct Questions {
    main: WindowHandle<Workspace>,
    tx: Sender<SshQuestion>,
    rx: Receiver<SshQuestion>,
    /// A question's dialog is up: the next waits.
    asking: bool,
}

impl Global for Questions {}

impl Questions {
    /// The first caller's window is the main one.
    pub fn install(main: WindowHandle<Workspace>, cx: &mut App) {
        if !cx.has_global::<Questions>() {
            let (tx, rx) = mpsc::channel();
            cx.set_global(Questions { main, tx, rx, asking: false });
        }
    }
}

/// What answers the questions of connection `label`'s ssh with dialogs of the main window.
pub fn main_prompter(label: String, cx: &App) -> Option<Prompter> {
    let tx = cx.try_global::<Questions>()?.tx.clone();
    Some(prompter_for(tx, |q| q, label))
}

/// The next of ssh's questions as a dialog in the main window, once the one before is answered.
/// With the main window gone it is dropped, which ssh hears as a Cancel. Called by every tick of
/// those that ask.
pub fn ask_next(cx: &mut App) {
    let Some(this) = cx.try_global::<Questions>() else { return };
    let (main, asking) = (this.main, this.asking);
    // A dialog is up, unless the window went with it (the app is quitting): then the queue moves
    // on, and each question in it is dropped.
    if asking && main.is_active(cx).is_some() {
        return;
    }
    let Ok(q) = cx.global::<Questions>().rx.try_recv() else { return };
    let done = |cx: &mut App| cx.global_mut::<Questions>().asking = false;
    // The app in front in another of its windows (a torn-off pane's): the question comes forward
    // too. Never over another app, where a password being typed would land in its field.
    let other = cx.active_window().filter(|w| *w != AnyWindowHandle::from(main));
    let in_front =
        other.is_some_and(|w| w.update(cx, |_, w, _| w.is_window_active()).unwrap_or(false));
    let question = q.hint != "none";
    let asking = main.update(cx, |ws, window, cx| {
        if question && in_front {
            window.activate_window();
        } else if question && !window.is_window_active() {
            // Out of sight: the taskbar flashes, the Dock bounces.
            window.request_attention();
        }
        if ws.typed_page(cx).is_some() {
            trunkr_ui::typed_now(cx);
        }
        ask(q, window, cx, done)
    });
    cx.global_mut::<Questions>().asking = asking.unwrap_or(false);
}

/// The answer's field, the dialog's gap over its buttons as under a body (#675).
struct Answer(Entity<TextField>);

impl Render for Answer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().pb(px(trunkr_core::chrome::tokens::SPACE_LG)).child(self.0.clone())
    }
}

/// The field for a typed answer to `prompt`, masked unless ssh echoes it. #815: it keeps the
/// base theme's colours, so no theme file hides what the user types.
pub(crate) fn answer_field(prompt: &str, cx: &mut App) -> Entity<TextField> {
    let base = crate::theme::asking_chrome(cx);
    cx.new(|cx| {
        let opts = TextFieldOptions { masked: !relay_echo(prompt), ..TextFieldOptions::default() };
        let mut field = TextField::new(opts, cx);
        field.set_chrome(base, cx);
        field
    })
}

/// Shows `q` in `window`: a notice as a message (`false`: nothing to wait for), a question as a
/// dialog whose answer goes back to ssh, after which `done` runs (`true`). A notice may
/// wait for the user's hand ("Confirm user presence for key …") while the main window is behind
/// the one they connect in: it is said there too.
pub fn ask(
    q: SshQuestion,
    window: &mut Window,
    cx: &mut App,
    done: impl FnOnce(&mut App) + 'static,
) -> bool {
    let SshQuestion { label, prompt, hint, again, answer } = q;
    if hint == "none" {
        if window.window_handle().downcast::<Workspace>().is_none() {
            flash(window, cx, prompt.clone());
        }
        say(window, cx, Message::news("Server", prompt));
        return false;
    }
    let yes_no = hint == "confirm" || prompt.to_lowercase().contains("(yes/no");
    let title = question_title(&label, &prompt, yes_no);
    if yes_no {
        let mut opts = DialogOptions::new(
            title,
            vec![
                Choice::new("Cancel", ChoiceKind::Normal, false),
                Choice::new("Continue", ChoiceKind::Primary, true),
            ],
        );
        opts.body = Some(question_body(&prompt).into());
        opts.dismiss = 0;
        opts.focus = 0;
        opts.width = 560.0;
        // #815: ssh's question keeps the base theme's colours under a theme file.
        opts.chrome = Some(crate::theme::asking_chrome(cx));
        // #926: it may come while the window is behind another app: Continue takes no click
        // that brings the window forward.
        opts.guarded = true;
        open_dialog(window, cx, opts, move |yes, _, cx| {
            let _ = answer.send(yes.then(|| "yes".to_string()));
            done(cx);
        });
        return true;
    }
    let base = crate::theme::asking_chrome(cx);
    let field = answer_field(&prompt, cx);
    let mut opts = DialogOptions::new(
        title,
        vec![
            Choice::new("Cancel", ChoiceKind::Normal, false),
            Choice::new("OK", ChoiceKind::Primary, true),
        ],
    );
    let body = question_body(&prompt);
    opts.body = Some(if again { format!("{REFUSED}\n{body}").into() } else { body.into() });
    opts.content = Some(cx.new(|_| Answer(field.clone())).into());
    opts.focus_view = Some(field.focus_handle(cx));
    opts.chrome = Some(base);
    opts.dismiss = 0;
    opts.focus = 1;
    // It comes when ssh is that far: the rest of a line meant for a terminal is no answer.
    opts.guarded = true;
    open_dialog(window, cx, opts, move |ok, _, cx| {
        let typed = ok.then(|| field.read(cx).text(cx).to_string());
        let _ = answer.send(typed);
        done(cx);
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    /// WHEN ssh asks for a password while the user types in a terminal THEN the rest of the line and
    /// its Enter are no password.
    #[gpui::test]
    fn a_password_question_takes_no_line_meant_for_a_terminal(cx: &mut TestAppContext) {
        let (_view, cx) = crate::workspace::onboarding::bare_window(cx);
        let (answer, answered) = mpsc::channel();
        cx.simulate_keystrokes("l");
        cx.update(|window, cx| {
            let (label, prompt) = ("box".into(), "me@box's password: ".into());
            let q = SshQuestion { label, prompt, hint: String::new(), again: false, answer };
            assert!(ask(q, window, cx, |_| {}));
        });
        // Up long enough for a click: only the typing holds it.
        std::thread::sleep(trunkr_ui::GUARD);
        cx.simulate_input("s -la");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(answered.try_recv().is_err(), "it went to the server");
        cx.executor().advance_clock(trunkr_ui::QUIET);
        cx.run_until_parked();
        cx.simulate_input("secret");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(answered.try_recv().unwrap().as_deref(), Some("secret"));
    }

    /// A wrong password brought the same dialog again without a word.
    #[gpui::test]
    fn a_password_that_was_refused_is_asked_for_again_in_other_words(cx: &mut TestAppContext) {
        let (_view, cx) = crate::workspace::onboarding::bare_window(cx);
        let (tx, rx) = mpsc::channel();
        let prompter = prompter_for(tx, |q| q, "box".into());
        let ssh = std::thread::spawn(move || {
            ["me@box's password: ", "me@box's password: ", "me@next's password: "]
                .map(|prompt| prompter(prompt, ""))
        });
        for refused in [false, true, false] {
            let q = rx.recv().unwrap();
            cx.update(|window, cx| assert!(ask(q, window, cx, |_| {})));
            cx.run_until_parked();
            cx.update(|window, cx| {
                let overlay = trunkr_ui::OverlayHost::for_window(window, cx).unwrap();
                let body = overlay.read(cx).top_dialog_body(cx).unwrap();
                assert_eq!(body.starts_with(REFUSED), refused, "{body}");
            });
            cx.executor().advance_clock(trunkr_ui::QUIET);
            std::thread::sleep(trunkr_ui::GUARD);
            cx.simulate_input("secret");
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
        }
        assert!(ssh.join().unwrap().iter().all(|given| given.as_deref() == Some("secret")));
    }
}
