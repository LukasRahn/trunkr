//! The form a saved prompt is written in: its name and its text. A message becomes one with it
//! ("Save as prompt"), and the prompt list opens it to write or to change one.

use std::rc::Rc;

use gpui::{App, AppContext as _, Context, Entity, Focusable, Window, div, prelude::*, px};
use trunkr_core::chrome::tokens;
use trunkr_pulse::notes::NoteError;
use trunkr_pulse::prompt_edit::{self, Opened};
use trunkr_pulse::prompts::{create, library_dir};
use trunkr_ui::{
    AreaLook, Choice, ChoiceKind, DialogOptions, TextArea, TextField, TextFieldOptions, chrome,
    confirm, hsla, open_dialog,
};

/// A name taken from a prompt's first line is this long at most.
const NAME: usize = 60;
/// How the gaps are written, under the text.
const GAPS: &str = "{{name}} is a gap: it is asked for each time";

/// What the form is for.
#[derive(Clone)]
enum Of {
    New,
    /// The prompt `id`, as it was opened.
    Old(String, Opened),
}

/// It is closed: the id of the prompt that was saved, if one was.
type Done = Rc<dyn Fn(Option<&str>, &mut Window, &mut App)>;

pub(crate) struct PromptForm {
    name: Entity<TextField>,
    area: Entity<TextArea>,
    /// What stood in both when it opened.
    was: (String, String),
    of: Of,
}

impl PromptForm {
    fn edited(&self, cx: &App) -> bool {
        let now = (self.name.read(cx).text(cx), self.area.read(cx).text(cx));
        (now.0.as_ref(), now.1.as_ref()) != (self.was.0.as_str(), self.was.1.as_str())
    }

    /// Saves what it holds; what is wrong is said at the field it is about.
    fn save(&self, window: &mut Window, cx: &mut App) -> Option<String> {
        let dir = library_dir(&crate::config::data_dir(cx)?);
        let (name, text) = (self.name.read(cx).text(cx), self.area.read(cx).text(cx));
        let done = match &self.of {
            Of::New => create(&dir, &name, &text),
            Of::Old(id, opened) => {
                prompt_edit::change(&dir, id, opened, &name, &text).map(|()| id.clone())
            }
        };
        let why = match done {
            Ok(id) => return Some(id),
            Err(NoteError::Failed(why)) => why,
            Err(_) => "Its file changed meanwhile. Copy your text and open it again".to_owned(),
        };
        if text.trim().is_empty() && !name.trim().is_empty() {
            self.area.update(cx, |area, cx| area.refuse(why, window, cx));
        } else {
            self.name.update(cx, |field, cx| field.refuse(why, window, cx));
        }
        None
    }
}

impl Render for PromptForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let hint =
            div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_faint)).child(GAPS);
        div()
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_SM))
            .mb(px(tokens::SPACE_MD))
            .child(self.name.clone())
            .child(self.area.clone())
            .child(hint)
    }
}

/// The first line of `text` as a name to start from.
fn name_of(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
    let line = line.trim_end_matches(['.', ':', ',', ';']);
    if line.chars().count() <= NAME {
        return line.to_owned();
    }
    let cut: String = line.chars().take(NAME).collect();
    // Not in the middle of a word.
    cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head).to_owned()
}

/// `text` as a new prompt; `name` is what the user called it already.
pub(crate) fn new_prompt(
    name: Option<&str>,
    text: &str,
    done: impl Fn(Option<&str>, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Entity<PromptForm> {
    let name = name.map_or_else(|| name_of(text), str::to_owned);
    open_form(Of::New, name, text.to_owned(), Rc::new(done), window, cx)
}

/// The prompt `id`, called `title`, to be changed. `None`: it is gone.
pub(crate) fn change_prompt(
    id: &str,
    title: &str,
    done: impl Fn(Option<&str>, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<PromptForm>> {
    let dir = library_dir(&crate::config::data_dir(cx)?);
    let opened = prompt_edit::open(&dir, id, title)?;
    let (name, text) = (opened.title.clone(), opened.body.clone());
    let of = Of::Old(id.to_owned(), opened);
    Some(open_form(of, name, text, Rc::new(done), window, cx))
}

fn open_form(
    of: Of,
    name: String,
    text: String,
    done: Done,
    window: &mut Window,
    cx: &mut App,
) -> Entity<PromptForm> {
    let of_new = matches!(of, Of::New);
    let field = cx.new(|cx| {
        let opts = TextFieldOptions {
            initial: name.clone().into(),
            placeholder: "Name".into(),
            ..TextFieldOptions::default()
        };
        let mut field = TextField::new(opts, cx);
        if of_new {
            field.select_all(cx);
        }
        field
    });
    let area = cx.new(|cx| {
        let area = TextArea::new(8, &text, cx).look(AreaLook::Dialog).wraps(cx).from_top(cx);
        let mut area = area.grows(14);
        area.set_placeholder("What the agent is asked to do\u{2026}".into(), cx);
        area
    });
    let form = cx.new(|_| PromptForm { name: field, area, was: (name, text), of });
    show(form.clone(), done, window, cx);
    form
}

/// The dialog on `form`; again after "Keep editing", with what was typed.
fn show(form: Entity<PromptForm>, done: Done, window: &mut Window, cx: &mut App) {
    let (title, keys) = {
        let this = form.read(cx);
        match this.of {
            Of::New if this.was.1.is_empty() => ("New prompt", this.name.focus_handle(cx)),
            Of::New => ("Save as prompt", this.name.focus_handle(cx)),
            Of::Old(..) => ("Edit prompt", this.area.focus_handle(cx)),
        }
    };
    let kept: Rc<std::cell::RefCell<Option<String>>> = Rc::default();
    let mut save = Choice::new("Save", ChoiceKind::Primary, true);
    let (checked, id) = (form.clone(), kept.clone());
    save.validate = Some(Rc::new(move |window: &mut Window, cx: &mut App| {
        let done = checked.update(cx, |form, cx| form.save(window, cx));
        let yes = done.is_some();
        *id.borrow_mut() = done;
        yes
    }));
    let mut opts =
        DialogOptions::new(title, vec![Choice::new("Cancel", ChoiceKind::Normal, false), save]);
    opts.content = Some(form.clone().into());
    opts.close_button = true;
    opts.focus = 1;
    opts.focus_view = Some(keys);
    opts.width = 520.0;
    open_dialog(window, cx, opts, move |_, window, cx| {
        if let Some(id) = kept.take() {
            return done(Some(&id), window, cx);
        }
        if !form.read(cx).edited(cx) {
            return done(None, window, cx);
        }
        let (title, body) = ("Discard unsaved changes?", "What you wrote is not saved yet.");
        confirm(window, cx, title, body, "Discard", "Keep editing", move |discard, window, cx| {
            match discard {
                true => done(None, window, cx),
                false => show(form, done, window, cx),
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_is_called_by_its_first_line() {
        assert_eq!(name_of("\n  Fix the tests.\nThen push"), "Fix the tests");
        let long = name_of(&"word ".repeat(40));
        assert!(long.ends_with("word") && long.chars().count() <= NAME, "{long}");
        assert_eq!(name_of(""), "");
    }
}
