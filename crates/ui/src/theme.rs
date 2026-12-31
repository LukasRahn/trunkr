//! The chrome theme as a gpui global, and the conversions from `trunkr_core::chrome`.

use std::cell::Cell;

use gpui::{App, BoxShadow, Div, FocusHandle, Global, Hsla, Window, div, point, prelude::*, px};
use trunkr_core::chrome::{
    ChromeTheme, Rgba,
    tokens::{self, Shadow},
};

/// The active chrome theme. Set by `trunkr_ui::init`; the theme switch (#8) replaces it
/// ([`set_chrome`]).
pub struct Chrome(pub ChromeTheme);

impl Global for Chrome {}

thread_local! {
    /// `ChromeTheme::shade` of the active theme, kept as a style's shapes are (`crate::style`).
    static SHADE: Cell<f32> = const { Cell::new(1.0) };
}

/// Makes `theme` the active chrome theme. The app's windows still have to be drawn again.
pub fn set_chrome(theme: ChromeTheme, cx: &mut App) {
    SHADE.set(theme.shade());
    cx.set_global(Chrome(theme));
}

/// The active chrome theme, Graphite if none was set.
pub fn chrome(cx: &App) -> &ChromeTheme {
    cx.try_global::<Chrome>().map_or(&ChromeTheme::GRAPHITE, |c| &c.0)
}

pub fn hsla(c: Rgba) -> Hsla {
    let ch = |v: u8| f32::from(v) / 255.0;
    gpui::Rgba { r: ch(c.r), g: ch(c.g), b: ch(c.b), a: c.a }.into()
}

/// The focus ring, 2 px wide and 1 px off the element, outside it only. A gpui shadow would also
/// fill a transparent element's inside, so the ring is a frame around it. `radius` and `border` are
/// the element's own.
pub fn focus_ring(radius: f32, border: f32, t: &ChromeTheme) -> Div {
    let reach = tokens::RING_GAP + tokens::RING_WIDTH;
    let out = px(-(border + reach));
    div()
        .absolute()
        .top(out)
        .left(out)
        .right(out)
        .bottom(out)
        // Around the corner: its radius grows by the ring's reach, unless it is square.
        .rounded(if crate::style::rpx(radius) > px(0.0) {
            crate::style::rpx(radius) + px(reach)
        } else {
            px(0.0)
        })
        .border(px(tokens::RING_WIDTH))
        .border_color(hsla(t.ring()))
        .child(crate::keys::keys_are_here())
}

/// `el` as a text link: the text's colour with a line under it at 40 %, whole under the pointer.
pub fn link<E: Styled + InteractiveElement>(el: E, t: &ChromeTheme) -> E {
    let (text, line) = t.link();
    el.cursor_pointer()
        .text_color(hsla(text))
        .underline()
        .text_decoration_color(hsla(line))
        .hover(move |s| s.underline().text_decoration_color(hsla(text)))
}

/// Focused, and the last input came from the keyboard.
pub fn focus_visible(handle: &FocusHandle, window: &Window) -> bool {
    handle.is_focused(window) && window.last_input_was_keyboard()
}

/// `--shadow-modal` / `--shadow-popover`, as strong as the active theme takes it.
pub fn shadow(s: Shadow) -> BoxShadow {
    BoxShadow {
        color: hsla(crate::style::shadow_colour().with_alpha(s.alpha * SHADE.get())),
        offset: point(px(0.0), px(s.y)),
        blur_radius: px(s.blur),
        spread_radius: px(0.0),
        inset: false,
    }
}

/// Each platform's own UI font. gpui takes no generic family on Linux: `sans-serif` failed every
/// text layout's font lookup, then walked gpui's own fallbacks (a monospace one first). So it is
/// the first desktop font this system has, in the order of gpui's fallbacks: Ubuntu, GNOME 47,
/// older GNOME, KDE, then what nearly every distro ships. macOS takes gpui's own name for the
/// system font, which `all_font_names` does not list.
const UI_STACK: &[&str] = if cfg!(windows) {
    &["Segoe UI"]
} else if cfg!(target_os = "macos") {
    &[".SystemUIFont"]
} else {
    &["Ubuntu", "Adwaita Sans", "Cantarell", "Noto Sans", "DejaVu Sans", "Liberation Sans"]
};

/// The first of these the system has, ending in what Linux's `monospace` usually is.
const MONO_STACK: &[&str] = if cfg!(target_os = "macos") {
    &["SF Mono", "Menlo", "Cascadia Code", "Monaco"]
} else {
    &["Cascadia Code", "Consolas", "Menlo", "DejaVu Sans Mono", "Liberation Mono", "Noto Sans Mono"]
};

/// The terminal's font. Cascadia Mono: Cascadia Code without the ligatures; Windows 10 does not
/// ship it, so Consolas after it.
const TERM_STACK: &[&str] = if cfg!(windows) {
    &["Cascadia Mono", "Consolas"]
} else if cfg!(target_os = "macos") {
    &["Menlo", "SF Mono", "Monaco"]
} else {
    &["DejaVu Sans Mono", "Liberation Mono", "Noto Sans Mono", "Ubuntu Mono"]
};

static UI: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
static MONO: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
static TERM: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
/// The terminals' font the user picked, over [`TERM`].
static TERM_OWN: std::sync::RwLock<Option<&'static str>> = std::sync::RwLock::new(None);
/// Every family this computer has, as gpui listed them at the start.
static INSTALLED: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// The first family of `stack` this system has. gpui takes one family, and one it does not find
/// fails its lookup on every layout before it falls back to a font of its own choosing.
fn pick(stack: &'static [&'static str], installed: &[String]) -> &'static str {
    stack.iter().copied().find(|f| installed.iter().any(|i| i == f)).unwrap_or(stack[0])
}

/// [`pick`], but the first one that also `has_bold` where there is one: gpui draws a variable font
/// (Ubuntu's own, Cantarell) in one weight on Linux, and no heading looked like one.
fn pick_with_bold(
    stack: &'static [&'static str],
    installed: &[String],
    has_bold: impl Fn(&str) -> bool,
) -> &'static str {
    let here = |f: &&str| installed.iter().any(|i| i == f);
    let bold = stack.iter().copied().filter(here).find(|f| has_bold(f));
    bold.unwrap_or_else(|| pick(stack, installed))
}

/// Looks the fonts up, once (before the first window, `trunkr_ui::init` at the latest).
pub fn init_fonts(text: &gpui::TextSystem) {
    if INSTALLED.get().is_some() {
        return;
    }
    let installed = text.all_font_names();
    let has_bold = |family: &str| {
        let regular = gpui::font(family.to_owned());
        text.resolve_font(&regular.clone().bold()) != text.resolve_font(&regular)
    };
    UI.get_or_init(|| match cfg!(target_os = "linux") {
        true => pick_with_bold(UI_STACK, &installed, has_bold),
        false => pick(UI_STACK, &installed),
    });
    MONO.get_or_init(|| pick(MONO_STACK, &installed));
    TERM.get_or_init(|| pick(TERM_STACK, &installed));
    INSTALLED.get_or_init(|| installed);
}

/// Whether this computer has the font family `name` (#997), in any case; `None` before the
/// fonts were looked up.
pub fn has_font(name: &str) -> Option<bool> {
    INSTALLED.get().map(|_| installed_font(name).is_some())
}

/// The family `name` as this computer spells it (#997): gpui finds a family by its exact name
/// on Linux, so a theme's `tahoma` is drawn as `Tahoma`. `None` when it has none.
pub fn installed_font(name: &str) -> Option<&'static str> {
    let all: &'static Vec<String> = INSTALLED.get()?;
    all.iter().find(|f| f.eq_ignore_ascii_case(name)).map(String::as_str)
}

/// The font of the chrome: labels, buttons, dialogs; a theme's own when it set one (#997).
pub fn ui_font() -> &'static str {
    if let Some(own) = crate::style::font_override() {
        return own;
    }
    UI.get().copied().unwrap_or(UI_STACK[0])
}

/// The monospace font of text areas, code and key caps.
pub fn mono_font() -> &'static str {
    MONO.get().copied().unwrap_or(MONO_STACK[0])
}

/// The font a terminal pane draws its cells in: the user's own while this computer has it.
pub fn term_font() -> &'static str {
    let own = *TERM_OWN.read().unwrap_or_else(|e| e.into_inner());
    own.unwrap_or_else(own_term_font)
}

/// The one the app picks where the user names none.
pub fn own_term_font() -> &'static str {
    TERM.get().copied().unwrap_or(TERM_STACK[0])
}

/// The terminals are drawn in `family` from their next look at [`term_font`] on; in the app's own
/// for `None`, and for one this computer does not have. Once the fonts are known ([`init_fonts`]).
pub fn set_term_font(family: Option<&str>) {
    let own = family.and_then(installed_font);
    *TERM_OWN.write().unwrap_or_else(|e| e.into_inner()) = own;
}

/// Every family this computer has.
pub(crate) fn families() -> impl Iterator<Item = &'static str> {
    INSTALLED.get().into_iter().flatten().map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::{MONO_STACK, TERM_STACK, UI_STACK, hsla, pick, pick_with_bold};
    use trunkr_core::chrome::Rgba;

    #[test]
    fn each_font_is_the_first_one_of_its_stack_installed() {
        let have = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        for stack in [UI_STACK, MONO_STACK, TERM_STACK] {
            let last = stack[stack.len() - 1];
            assert_eq!(pick(stack, &have(&["Arial", last])), last);
            if let Some(second) = stack.get(1) {
                assert_eq!(pick(stack, &have(&[last, second])), *second);
            }
            // None of them: the first, which gpui then replaces with its own fallback.
            assert_eq!(pick(stack, &have(&["Arial"])), stack[0]);
        }
    }

    #[test]
    fn a_font_with_a_bold_of_its_own_goes_first() {
        const STACK: &[&str] = &["Variable", "Missing", "Files", "More files"];
        let here = ["Variable", "Files", "More files"].map(String::from);
        let has_bold = |f: &str| f != "Variable";
        assert_eq!(pick_with_bold(STACK, &here, has_bold), "Files");
        assert_eq!(pick_with_bold(STACK, &here[..1], has_bold), "Variable", "better than none");
    }

    #[test]
    fn no_stack_names_a_generic_family() {
        // gpui looks a family up by its name only: these resolve to nothing.
        for stack in [UI_STACK, MONO_STACK, TERM_STACK] {
            for f in stack {
                assert!(!["sans-serif", "serif", "monospace", "system-ui"].contains(f), "{f}");
            }
        }
    }

    fn back(c: gpui::Hsla) -> (u8, u8, u8, f32) {
        let r = c.to_rgb();
        let ch = |v: f32| (v * 255.0).round() as u8;
        (ch(r.r), ch(r.g), ch(r.b), r.a)
    }

    #[test]
    fn colours_survive_the_trip_through_gpui() {
        for c in
            [Rgba::hex(0x5fa3a3), Rgba::hex(0x1a1a1a), Rgba::hex(0xe6e6e6), Rgba::hex(0xc96e6e)]
        {
            assert_eq!(back(hsla(c)), (c.r, c.g, c.b, 1.0), "{c:?}");
        }
        assert_eq!(back(hsla(Rgba::hexa(0xffffff, 0.06))).3, 0.06);
    }
}
