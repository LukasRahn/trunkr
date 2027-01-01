//! The theme the app runs on: one of the ten (`settings.theme`) or a theme file over one of them
//! (#815, `theme_files`), switched live: the terminals' colours, the chrome's (tab bar, dialogs,
//! menus, …), the code's and the agents' states.

use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, Global, WindowAppearance};
use serde_json::Value;
use trunkr_config::repair::Config;
use trunkr_core::chrome::{ChromeTheme, Rgba};
use trunkr_core::frame_size::{FrameMetrics, FrameSize};
use trunkr_core::palette::ThemeId;
use trunkr_core::theme_file::Palette;
use trunkr_core::theme_style::{Background, Fit, Style};

/// The active theme, set before the window opens. New shells start in it. `workspace::SetTheme`
/// changes it without saving, so it can differ from `AppConfig`'s `settings.theme`.
pub struct ActiveTheme {
    /// What everything draws in.
    pub palette: Palette,
    /// The theme file it comes from (`settings.themeFile`), `None` for a built-in theme.
    pub file: Option<String>,
    /// The file's shapes, font and fills (#997); empty for a built-in theme.
    pub style: Style,
    /// Its image behind the panes, made once from the bytes the folder's check read.
    pub image: Option<Arc<gpui::Image>>,
    /// Its ground where that is more than one colour.
    pub ground: Option<Rc<crate::ground::Ground>>,
}

impl ActiveTheme {
    #[cfg(test)]
    pub fn builtin(id: ThemeId) -> ActiveTheme {
        ActiveTheme {
            palette: Palette::builtin(id),
            file: None,
            style: Style::default(),
            image: None,
            ground: None,
        }
    }
}

impl Global for ActiveTheme {}

/// Makes `palette` (of the theme file `file`) the app's theme: new shells start in it and every
/// window draws in it. The terminals already open are switched by the workspace that owns them.
/// The file's `style` comes with it, as the themes folder last read it good (#997).
/// It goes through the windows as a wave where its change has an origin (`theme_wave::comes_from`).
pub fn activate(palette: Palette, file: Option<String>, cx: &mut App) {
    let shown = cx.try_global::<ActiveTheme>().map(|t| (t.palette, t.file.clone()));
    let changed = shown.is_some_and(|shown| shown != (palette, file.clone()));
    crate::theme_wave::begin(&palette.chrome, changed, cx);
    let style = file
        .as_deref()
        .and_then(|id| cx.try_global::<crate::theme_files::ThemeFiles>()?.look.good.get(id))
        .map(|good| good.style.clone())
        .unwrap_or_default();
    trunkr_ui::init_fonts(cx.text_system());
    trunkr_ui::set_style(&style, shown_font(&style, trunkr_ui::installed_font));
    trunkr_ui::ask_in_own_font(is_shipped(file.as_deref(), &palette, &style));
    let image = style.background.as_ref().and_then(image_of);
    let before = cx.try_global::<ActiveTheme>().and_then(|t| t.image.clone());
    if let Some(before) = before.filter(|b| image.as_ref().is_none_or(|i| i.id() != b.id())) {
        free_images(vec![before], cx);
    }
    let before = cx.try_global::<ActiveTheme>().and_then(|t| t.ground.clone());
    let ground = crate::ground::Ground::of(&palette.chrome, &style, before.clone());
    if let Some(gone) = before.filter(|b| ground.as_ref().is_none_or(|g| !Rc::ptr_eq(g, b))) {
        gone.let_go(cx);
    }
    let id = file.as_deref().unwrap_or(palette.base.id());
    if trunkr_core::theme_ours::is_retired(id) && !seen(id, cx) {
        let id = id.to_owned();
        cx.default_global::<Seen>().0.push(id);
    }
    cx.set_global(ActiveTheme { palette, file, style, image, ground });
    trunkr_ui::set_chrome(palette.chrome, cx);
    cx.refresh_windows();
}

/// The themes no longer offered that this run showed, by their ids.
#[derive(Default)]
struct Seen(Vec<String>);

impl Global for Seen {}

/// Whether the window showed the theme `id`, which is no longer offered, in this run.
pub fn seen(id: &str, cx: &App) -> bool {
    cx.try_global::<Seen>().is_some_and(|seen| seen.0.iter().any(|have| have == id))
}

thread_local! {
    /// The theme's images a window has drawn: only those have a texture to free. Asking gpui
    /// for one never drawn would start decoding it.
    static DRAWN: std::cell::RefCell<std::collections::HashSet<u64>> = Default::default();
}

/// Notes that a window draws `image`.
fn mark_drawn(image: &gpui::Image) {
    DRAWN.with_borrow_mut(|drawn| drawn.insert(image.id()));
}

/// Frees images the theme no longer shows: gpui keeps every decoded image for the run, and each
/// window its texture of it. Once the update that replaced them is over (every window is
/// reachable then), each window's texture goes, then the decoded image.
fn free_images(images: Vec<Arc<gpui::Image>>, cx: &mut App) {
    cx.defer(move |cx| {
        let window = cx.windows().into_iter().next();
        for image in images {
            // Every window draws the one decoded image: any of them finds it.
            let was_drawn = DRAWN.with_borrow_mut(|drawn| drawn.remove(&image.id()));
            let drawn = window.filter(|_| was_drawn).and_then(|w| {
                w.update(cx, |_, window, cx| image.clone().get_render_image(window, cx))
                    .ok()
                    .flatten()
            });
            if let Some(drawn) = drawn {
                cx.drop_image(drawn, None);
            }
            gpui::ImageSource::from(image).remove_asset(cx);
        }
    });
}

/// The font `style` shows: the first of its own this computer has, as it spells it (`installed`),
/// else none, so the default one shows (`PROBLEMS.txt` says so).
fn shown_font(
    style: &Style,
    installed: impl Fn(&str) -> Option<&'static str>,
) -> Option<&'static str> {
    style.font.iter().find_map(|font| installed(font))
}

/// The image `bg` names as gpui draws it, from the bytes the check read; `None` before that.
/// The check let only PNG and JPEG through.
fn image_of(bg: &Background) -> Option<Arc<gpui::Image>> {
    let bytes = bg.bytes.as_ref()?.0.to_vec();
    let format = if image::guess_format(&bytes).ok()? == image::ImageFormat::Jpeg {
        gpui::ImageFormat::Jpeg
    } else {
        gpui::ImageFormat::Png
    };
    Some(Arc::new(gpui::Image::from_bytes(format, bytes)))
}

/// The shapes, font and fills the app draws in now (#997); empty before a theme is set.
pub fn style(cx: &App) -> &Style {
    static NONE: std::sync::LazyLock<Style> = std::sync::LazyLock::new(Style::default);
    cx.try_global::<ActiveTheme>().map_or(&*NONE, |t| &t.style)
}

/// The colours of a part that a theme's style may have `filled` in its own way: there the hover's own
/// colour, made for the window's ground, would be a patch of another one, so the pointer lightens or
/// darkens what is there.
pub fn over_fill(t: &ChromeTheme, filled: bool) -> ChromeTheme {
    if filled { ChromeTheme { hover: t.hover_step(), ..*t } } else { *t }
}

/// What an open file, a diff or a note draws in: it lies over the panes, on their ground
/// ([`Palette::paper`]).
pub fn paper(cx: &App) -> Palette {
    palette(cx).paper()
}

/// The image behind the panes (#997) and how it is laid.
pub fn background(cx: &App) -> Option<(Arc<gpui::Image>, &Background)> {
    let theme = cx.try_global::<ActiveTheme>()?;
    Some((theme.image.clone()?, theme.style.background.as_ref()?))
}

/// The colours the app draws in now; Graphite's before a theme is set.
pub fn palette(cx: &App) -> Palette {
    cx.try_global::<ActiveTheme>()
        .map_or_else(|| Palette::builtin(ThemeId::default()), |t| t.palette)
}

/// A state colour of Pulse's as the active theme draws it (`ChromeTheme::state`).
pub fn state(colour: u32, cx: &App) -> Rgba {
    palette(cx).state(colour)
}

/// The most tiles a background repeats: a tiny image is drawn larger rather than as thousands.
const MAX_TILES: usize = 400;

/// The theme's image on the ground (#997), under everything of the window: at its opacity, cover,
/// contain or tiled over `area`. `None` without one.
pub fn image_layer(area: gpui::Size<gpui::Pixels>, cx: &App) -> Option<gpui::Div> {
    use gpui::{ObjectFit, div, img, prelude::*, px};
    background(cx).map(|(image, bg)| {
        let layer = div().absolute().top_0().left_0().size_full().overflow_hidden();
        let layer = layer.opacity(bg.opacity).debug_selector(|| "ground-image".into());
        match bg.fit {
            Fit::Cover | Fit::Contain => {
                let fit = if bg.fit == Fit::Cover { ObjectFit::Cover } else { ObjectFit::Contain };
                mark_drawn(&image);
                layer.child(img(image).size_full().object_fit(fit))
            }
            Fit::Tile => {
                let (w, h, cols, rows) = tile(bg.size, area);
                mark_drawn(&image);
                let cell = move || img(image.clone()).w(px(w)).h(px(h)).flex_none();
                layer
                    .flex()
                    .flex_wrap()
                    .w(px(w * cols as f32))
                    .children((0..cols * rows).map(|_| cell()))
            }
        }
    })
}

/// A tile's size and how many columns and rows of it cover `area`: the image's own size (256 px
/// before it is known), grown until there are at most [`MAX_TILES`].
fn tile(size: Option<(u32, u32)>, area: gpui::Size<gpui::Pixels>) -> (f32, f32, usize, usize) {
    let (mut w, mut h) = size.map_or((256.0, 256.0), |(w, h)| (w.max(1) as f32, h.max(1) as f32));
    let count = |w: f32, h: f32| {
        let cols = (f32::from(area.width) / w).ceil().max(1.0) as usize;
        let rows = (f32::from(area.height) / h).ceil().max(1.0) as usize;
        (cols, rows)
    };
    // Each step grows a quarter: from a 1 px tile over 8K, under 100 steps.
    for _ in 0..100 {
        let (cols, rows) = count(w, h);
        if cols * rows <= MAX_TILES {
            return (w, h, cols, rows);
        }
        // Whole pixels: a row of fractional tiles adds up to more than its width and wraps.
        w = (w * 1.25).ceil();
        h = (h * 1.25).ceil();
    }
    let (cols, rows) = count(w, h);
    (w, h, cols, rows)
}

/// Whether the theme file `file` is one the app ships, as it ships it.
fn is_shipped(file: Option<&str>, palette: &Palette, style: &Style) -> bool {
    file.is_some_and(|id| trunkr_core::theme_file::is_shipped(id, palette, style))
}

/// What a card that asks for a yes draws in (#815): the theme's own colours where the app ships it,
/// as its tests hold them, and the base theme's under any other theme file, so none of those makes a
/// question unreadable or its buttons look like something else. Its font goes by the same
/// ([`trunkr_ui::ask_in_own_font`]).
pub fn asking_chrome(cx: &App) -> ChromeTheme {
    let palette = palette(cx);
    let theme = cx.try_global::<ActiveTheme>();
    match theme.is_some_and(|t| is_shipped(t.file.as_deref(), &t.palette, &t.style)) {
        true => palette.chrome,
        false => *palette.base.chrome(),
    }
}

/// The pane frame's size, `settings.frameSize` at startup, switched live by
/// `workspace::SetFrameSize` (without saving, as SetTheme).
pub struct ActiveFrame(pub FrameSize);

impl Global for ActiveFrame {}

/// The sizes of the pane frame the app runs on; normal before one is set.
pub fn frame(cx: &App) -> FrameMetrics {
    cx.try_global::<ActiveFrame>().map_or(FrameSize::Normal, |f| f.0).metrics()
}

/// The config's frame size: `compact`, `normal` or `large`, else normal.
pub fn frame_from_config(config: &Config) -> FrameSize {
    let size = config.get("settings").and_then(|s| s.get("frameSize")).and_then(Value::as_str);
    FrameSize::parse(size)
}

/// Whether the system shows its windows dark.
pub fn system_is_dark(cx: &App) -> bool {
    matches!(cx.window_appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark)
}

/// [`system_is_dark`] before there is a window; `None` where the desktop has not said it yet, as on
/// Linux.
pub fn system_at_start(cx: &App) -> Option<bool> {
    cfg!(any(windows, target_os = "macos")).then(|| system_is_dark(cx))
}

/// The config's theme. Anything but a known id is Graphite (#5's repair already turns an unknown id
/// into `graphite` on load).
pub fn from_config(config: &Config) -> ThemeId {
    config
        .get("settings")
        .and_then(|settings| settings.get("theme"))
        .and_then(Value::as_str)
        .and_then(ThemeId::from_id)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{activate, asking_chrome, frame_from_config, from_config, palette, state};
    use serde_json::{Value, json};
    use trunkr_core::chrome::Rgba;
    use trunkr_core::chrome::tokens::{
        CTL_RADIUS, CTL_RADIUS_SM, MENU_ITEM_RADIUS, RADIUS_LG, RADIUS_MD, RADIUS_SM,
    };
    use trunkr_core::frame_size::FrameSize;
    use trunkr_core::palette::ThemeId;
    use trunkr_core::theme_file::Palette;
    use trunkr_core::theme_style::Style;

    fn config(value: Value) -> trunkr_config::repair::Config {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn theme_from_config() {
        let theme = |v: Value| from_config(&config(v));
        assert_eq!(theme(json!({"settings": {"theme": "nord"}})), ThemeId::Nord);
        assert_eq!(
            theme(json!({"settings": {"theme": "solarized-light"}})),
            ThemeId::SolarizedLight
        );
        assert_eq!(theme(json!({"settings": {"theme": "dark"}})), ThemeId::Graphite);
        assert_eq!(theme(json!({"settings": {"theme": 7}})), ThemeId::Graphite);
        assert_eq!(theme(json!({"settings": {}})), ThemeId::Graphite);
        assert_eq!(theme(json!({})), ThemeId::Graphite);
    }

    /// #815: the agents' states are drawn in the theme's colours; any other colour as it is.
    #[gpui::test]
    fn state_colours_follow_the_active_palette(cx: &mut gpui::TestAppContext) {
        let mut own = Palette::builtin(ThemeId::Nord);
        own.chrome.states[1] = Rgba::hex(0xaabbcc);
        cx.update(|cx| {
            assert_eq!(palette(cx), Palette::builtin(ThemeId::Graphite), "before any theme");
            activate(own, Some("forest".into()), cx);
            assert_eq!(
                state(trunkr_pulse::state::AgentState::NeedsYou.color(), cx),
                Rgba::hex(0xaabbcc)
            );
            assert_eq!(state(0x123456, cx), Rgba::hex(0x123456));
            assert_eq!(palette(cx), own);
            assert_eq!(*trunkr_ui::chrome(cx), own.chrome);
        });
    }

    /// #815: under a theme file, a card that asks for a yes draws in the base theme's colours.
    #[gpui::test]
    fn asking_chrome_is_the_base_under_a_theme_file(cx: &mut gpui::TestAppContext) {
        let mut own = Palette::builtin(ThemeId::Nord);
        own.chrome.accent = Rgba::hex(0x4caf7a);
        cx.update(|cx| {
            activate(own, Some("forest".into()), cx);
            assert_eq!(asking_chrome(cx), *ThemeId::Nord.chrome());
            assert_ne!(asking_chrome(cx), own.chrome);
        });
    }

    /// WHEN the theme is one the app ships THEN a question is drawn in its colours and its font; a
    /// theme of the user's or an agent's gets neither, also under a shipped one's name or with one
    /// colour changed.
    #[gpui::test]
    fn a_question_is_in_the_shipped_themes_own_look_and_in_no_other(cx: &mut gpui::TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let fonts = || (trunkr_ui::ui_font(), trunkr_ui::in_plain_font(trunkr_ui::ui_font));
        cx.update(|cx| {
            cx.set_global(crate::theme_files::open(Some(folder.path().to_path_buf())));
            let good =
                |cx: &gpui::App| cx.global::<crate::theme_files::ThemeFiles>().look.good.clone();
            for (id, theme) in good(cx) {
                activate(theme.palette, Some(id.clone()), cx);
                assert_eq!(asking_chrome(cx), theme.palette.chrome, "{id}");
                let (own, asks) = fonts();
                assert_eq!(own, asks, "{id}");
            }
            let shipped = good(cx)[":kerb-night"].clone();
            let base = *shipped.palette.base.chrome();
            // All of it, as a file of the user's.
            let as_file = trunkr_core::theme_style::Style { font: vec![], ..shipped.style.clone() };
            cx.global_mut::<crate::theme_files::ThemeFiles>().look.good.insert(
                "mine".into(),
                trunkr_core::theme_file::ThemeFile { style: as_file, ..shipped.clone() },
            );
            activate(shipped.palette, Some("mine".into()), cx);
            assert_eq!(asking_chrome(cx), base, "a copy of a shipped one");
            // Under a shipped one's id, with a main button that looks like the other one.
            let mut forged = shipped.palette;
            forged.chrome.accent_contrast = forged.chrome.accent;
            activate(forged, Some(":kerb-night".into()), cx);
            assert_eq!(asking_chrome(cx), base, "one that says it is a shipped one");
            activate(shipped.palette, Some(":kerb-nights".into()), cx);
            assert_eq!(asking_chrome(cx), base, "an id that no shipped one has");
            activate(shipped.palette, None, cx);
            assert_eq!(asking_chrome(cx), base);
        });
        // A file of such a name in the folder is none of its themes.
        std::fs::write(
            folder.path().join(":kerb-night.json"),
            r##"{"chrome":{"accent":"#1c1210"}}"##,
        )
        .ok();
        let look = crate::theme_files::open(Some(folder.path().to_path_buf())).look;
        let shipped = trunkr_core::theme_file::bundled().iter().find(|(id, _)| id == ":kerb-night");
        assert_eq!(look.good[":kerb-night"], shipped.unwrap().1);
        trunkr_ui::set_style(&Style::default(), None);
    }

    #[test]
    fn frame_size_from_config() {
        let size = |v: Value| frame_from_config(&config(v));
        assert_eq!(size(json!({"settings": {"frameSize": "compact"}})), FrameSize::Compact);
        assert_eq!(size(json!({"settings": {"frameSize": "large"}})), FrameSize::Large);
        assert_eq!(size(json!({"settings": {"frameSize": "huge"}})), FrameSize::Normal);
        assert_eq!(size(json!({"settings": {"frameSize": 2}})), FrameSize::Normal);
        assert_eq!(size(json!({})), FrameSize::Normal);
    }

    /// #997: a theme's font shows, as this computer spells it, when it has it; one it lacks,
    /// the default.
    #[test]
    fn a_themes_font_shows_only_when_installed() {
        let fonts = vec!["No Such Font".into(), "tahoma".into()];
        let style = Style { font: fonts, ..Style::default() };
        let has = |name: &str| name.eq_ignore_ascii_case("Tahoma").then_some("Tahoma");
        assert_eq!(super::shown_font(&style, has), Some("Tahoma"));
        assert_eq!(super::shown_font(&style, |_| None), None);
        assert_eq!(super::shown_font(&Style::default(), has), None);
        trunkr_ui::set_style(&style, super::shown_font(&style, has));
        assert_eq!(trunkr_ui::ui_font(), "Tahoma");
        trunkr_ui::set_style(&style, super::shown_font(&style, |_| None));
        assert_ne!(trunkr_ui::ui_font(), "Tahoma");
    }

    /// #997: a background tiles at its own size, but never as more than 400 tiles, however
    /// small or thin it is.
    #[test]
    fn a_tiled_image_is_never_more_than_400_tiles() {
        let area = gpui::size(gpui::px(2560.0), gpui::px(1440.0));
        assert_eq!(super::tile(Some((256, 256)), area), (256.0, 256.0, 10, 6));
        for size in [Some((1, 1)), Some((1, 4000)), Some((65535, 1)), Some((3, 2)), None] {
            let (w, h, cols, rows) = super::tile(size, area);
            assert!(cols * rows <= 400, "{size:?}: {cols} x {rows}");
            assert!(w * cols as f32 >= 2560.0 && h * rows as f32 >= 1440.0, "{size:?} covers");
        }
    }

    /// #997: every corner of the UI kit and the app goes through the theme's scale, so `radius: 0`
    /// makes cards, buttons, menus and dialogs square. The state marks' square stays as
    /// it is.
    #[test]
    fn every_corner_follows_the_themes_radius() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut left = Vec::new();
        for dir in [root.join("src"), root.join("../ui/src")] {
            walk(&dir, &mut |path, text| {
                // The state marks, whose square must not turn into the dot.
                let art = path.ends_with("mark.rs");
                // `.rounded(` or a side's (`.rounded_t(`), then `px(`: built, so not found here.
                let unscaled =
                    ["", "_t", "_b", "_l", "_r"].map(|side| format!(".rounded{side}(px("));
                if !art && unscaled.iter().any(|u| text.contains(u.as_str())) {
                    left.push(path.display().to_string());
                }
            });
        }
        assert!(left.is_empty(), "corners not scaled by the theme: {left:?}");
        let square = Style { radius: Some(0.0), ..Style::default() };
        trunkr_ui::set_style(&square, None);
        let tokens = [RADIUS_LG, RADIUS_MD, RADIUS_SM, CTL_RADIUS, CTL_RADIUS_SM, MENU_ITEM_RADIUS];
        for r in tokens {
            assert_eq!(trunkr_ui::rpx(r), gpui::px(0.0));
        }
        trunkr_ui::set_style(&Style::default(), None);
        assert_eq!(trunkr_ui::rpx(RADIUS_LG), gpui::px(RADIUS_LG), "no style: as today");
    }

    fn walk(dir: &std::path::Path, each: &mut dyn FnMut(&std::path::Path, &str)) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, each);
            } else if path.extension().is_some_and(|e| e == "rs") {
                each(&path, &std::fs::read_to_string(&path).unwrap());
            }
        }
    }
}
