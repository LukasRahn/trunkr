//! The head of a text open over a view: a file of Files, one of the SFTP browser, a memory note. Its
//! name and, faint after it, where it lies; a dot while it is not saved; its buttons at the end.

use gpui::{
    AnyElement, App, ClickEvent, Div, FontWeight, SharedString, Window, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::keybindings::Action as KeyAction;
use trunkr_ui::{Button, ButtonVariant, Size, cut_text, hsla};

use crate::config::AppConfig;

/// What lies left and right of the text under the head, and of the head's own name.
pub(crate) const EDGE: f32 = tokens::SPACE_LG;

pub(crate) struct DocHead {
    /// Its parts' ids start with it.
    pub id: &'static str,
    pub name: SharedString,
    /// The folder, the server: cut at its start, whole on hover.
    pub place: Option<SharedString>,
    pub dirty: bool,
    /// What a double-click on the name does: a file is renamed.
    pub on_name_twice: Option<OnPress>,
}

/// What a press does.
pub(crate) type OnPress = Box<dyn Fn(&mut Window, &mut App)>;

impl DocHead {
    pub fn draw(self, t: &ChromeTheme, buttons: impl IntoIterator<Item = AnyElement>) -> Div {
        let unsaved = self.dirty.then(|| {
            div().flex_none().size(px(8.0)).rounded_full().bg(hsla(t.text_dim)).into_any_element()
        });
        let place = self.place.map(|place| {
            cut_text((self.id, 1usize), place)
                .flex_1()
                .text_ellipsis_start()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
        });
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(tokens::ROW_H_TWO))
            .pl(px(EDGE))
            .pr(px(tokens::SPACE_SM))
            .child(
                div()
                    .id((self.id, 2usize))
                    .flex_initial()
                    .min_w(px(0.0))
                    .child(
                        cut_text((self.id, 0usize), self.name)
                            .text_size(px(tokens::UI_FONT_MD))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(t.text)),
                    )
                    .when_some(self.on_name_twice, |d, twice| {
                        d.on_click(move |e: &ClickEvent, window, cx| {
                            if e.click_count() == 2 {
                                twice(window, cx);
                            }
                        })
                    }),
            )
            .children(unsaved)
            .when(place.is_none(), |d| d.child(div().flex_1()))
            .children(place)
            .child(
                div().flex().flex_none().items_center().gap(px(tokens::SPACE_XS)).children(buttons),
            )
    }
}

/// The head's Save: the primary button while there is something to save.
pub(crate) fn save_button(id: &'static str, dirty: bool) -> Button {
    let variant = if dirty { ButtonVariant::Primary } else { ButtonVariant::Standard };
    Button::new(id, "Save").variant(variant).size(Size::Compact).disabled(!dirty)
}

/// Its tooltip, with the key that saves too.
pub(crate) const SAVE_TIP: &str =
    if cfg!(target_os = "macos") { "Save (Cmd+S)" } else { "Save (Ctrl+S)" };

/// The tooltip of the ✕ of a text that can be written in: its key, as Esc only leads to the list.
pub(crate) fn close_tip(cx: &App) -> String {
    let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
    crate::resolved_bindings(config).labeled("Close", KeyAction::CloseTab)
}
