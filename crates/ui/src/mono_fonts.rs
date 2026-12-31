//! The fonts a terminal can be drawn in: the installed families whose characters are all as wide as
//! each other. Nothing in a font's name says so, and asking each one loads it, so it is done once
//! and away from the UI thread.

use std::sync::OnceLock;

use gpui::{App, Pixels, Task, TextSystem, px};

/// What is measured of each: narrow, wide, a digit, a sign and an accent.
const SAMPLE: [char; 8] = ['i', 'W', 'm', '0', '.', '|', '{', '\u{e9}'];
const AT: Pixels = px(100.0);

static FOUND: OnceLock<Vec<&'static str>> = OnceLock::new();

/// The monospace families of this computer, by name; empty before [`find`] has them.
pub fn mono_fonts() -> &'static [&'static str] {
    FOUND.get().map(Vec::as_slice).unwrap_or_default()
}

/// Looks for them, if that was not done yet: the list is there once this ends.
pub fn find(cx: &App) -> Task<()> {
    if FOUND.get().is_some() {
        return Task::ready(());
    }
    let text = cx.text_system().clone();
    cx.background_executor().spawn(async move {
        FOUND.get_or_init(|| {
            let mut found: Vec<_> =
                crate::theme::families().filter(|name| is_mono(name, &text)).collect();
            found.sort_by_key(|name| name.to_lowercase());
            found.dedup();
            found
        });
    })
}

/// Whether `family` is one for a terminal. A font of signs has no letters, and Windows' `@` ones
/// lie on their side.
fn is_mono(family: &str, text: &TextSystem) -> bool {
    if family.starts_with(['@', '.']) {
        return false;
    }
    let font = gpui::font(family.to_owned());
    let id = text.resolve_font(&font);
    // One the system lists and does not open is drawn in another.
    if text.get_font_for_id(id).is_none_or(|got| got.family != font.family) {
        return false;
    }
    same_width(
        SAMPLE.iter().map(|ch| text.advance(id, AT, *ch).ok().map(|size| f32::from(size.width))),
    )
}

/// Whether every character is there, and as wide as the first.
fn same_width(mut widths: impl Iterator<Item = Option<f32>>) -> bool {
    let Some(Some(first)) = widths.next() else { return false };
    first > 0.0 && widths.all(|width| width.is_some_and(|width| (width - first).abs() < 0.5))
}

#[cfg(test)]
mod tests {
    use super::same_width;

    #[test]
    fn a_font_is_for_a_terminal_when_all_is_there_and_as_wide() {
        let same = |widths: &[f32]| same_width(widths.iter().map(|w| Some(*w)));
        assert!(same(&[60.0, 60.0, 60.2]));
        assert!(!same(&[28.0, 95.0, 60.0]));
        assert!(!same(&[0.0, 0.0]), "a font of marks");
        assert!(!same_width([Some(60.0), None].into_iter()), "a letter is missing");
        assert!(!same_width(std::iter::empty()));
    }
}
