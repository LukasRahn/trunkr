//! The app's building blocks: buttons, checkboxes, text fields, selects, dialogs, tooltips, menus,
//! scroll areas and flashes. Colours and sizes come from `trunkr_core::chrome`; the logic
//! behind them lives in `trunkr_core` too.

mod button;
mod checkbox;
mod dialog;
mod drag;
mod flash;
mod hover;
pub mod icons;
mod inline_edit;
mod keys;
mod list;
mod mark;
mod menu;
pub mod mono_fonts;
pub mod motion;
mod overlay;
mod popup;
mod problem;
mod read_text;
mod scroll;
mod segmented;
mod select;
mod style;
mod switch;
mod text_field;
mod text_input;
mod theme;
mod tooltip;

use gpui::{App, InteractiveElement, KeyBinding, actions};
use trunkr_core::chrome::ChromeTheme;

actions!(ui, [FocusNext, FocusPrev]);

/// The key context in which Tab and Shift+Tab move the focus like in a browser form. Only views
/// that ask for it get it: a terminal pane keeps its Tab.
pub const TABBING: &str = "UiTabbing";

/// Makes Tab and Shift+Tab walk the focusable elements inside `el`.
pub fn tabbing<E: InteractiveElement>(el: E) -> E {
    el.key_context(TABBING)
        .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
        .on_action(|_: &FocusPrev, window, cx| window.focus_prev(cx))
}

pub use button::{Button, ButtonVariant, IconButton, IconKind, Pressable, Pressed, pressable};
pub use checkbox::{BoxState, Checkbox, tick_box};
pub use dialog::{
    CanDismiss, CardHandle, CardOptions, CheckText, Choice, DialogOptions, DialogView, GUARD,
    OneField, PromptOptions, Validate, Within, agree, agree_later, confirm, one_field,
    open_bare_card, open_card, open_dialog, open_dialog_handle, open_work, prompt, prompt_saying,
};
pub use drag::{AtPointer, drag_chip};
pub use flash::{flash, flash_at, flash_by, flash_refused, flash_result};
pub use hover::{HoverFade, HoverLook, Hovering, Turn, between, hovering, turn};
pub use inline_edit::{InlineEdit, InlineEditEvent};
pub use keys::{RowKey, go_into, list_ring, picked_row, row_ring, stepping_in, tabbing_in, walk};
pub use list::{ListRow, PickerRow};
pub use mark::{MarkShape, mark};
pub use menu::{
    MarkChoice, MenuFamily, MenuItem, SubmenuHandle, Tile, menu_anchor, open_dropdown,
    open_dropdown_above, open_dropdown_off, open_menu, refill_menu,
};
pub use overlay::{
    LOOK_HEAD, OVER_DIALOGS, OverlayHost, PRESS_REST, QUIET, TERMINAL_CONTEXT, forget_keys,
    key_held, known_keys, mono_ms, pointer_rests, press_rests, rest_pointer, typed_now, types_for,
    window_root,
};
pub use popup::{Place, Popup};
pub use problem::Problem;
pub use read_text::ReadText;
pub use scroll::{
    GUTTER, ListScroll, ScrollArea, UniformScroll, offset_for_thumb, read_on, read_on_list,
    show_row, thumb_metrics,
};
pub use segmented::{Segmented, segmented};
pub use select::{OptionLine, Select, SelectEvent, SelectLead, step, typeahead_char};
pub use switch::Switch;
pub use trunkr_core::dialog::ChoiceKind;
pub use trunkr_core::placement::Align;
/// The select's actions, for dispatching them from outside (tests, the gallery).
pub mod select_actions {
    pub use crate::select::{Cancel, Choose, Down, Open, Up};
}
/// A text field's actions, for a view that takes one before its field does (the picker's
/// Backspace, Home's arrows and paste, the browser pane's Delete, the Enter of a message).
pub mod text_input_actions {
    pub use crate::text_input::{
        Backspace, Copy, Cut, Delete, Down, End, Enter, Left, Newline, PageDown, PageUp, Paste,
        Redo, Right, SelectAll, SelectDown, SelectUp, Undo, Up,
    };
}
pub use style::{
    PlainFont, ask_in_own_font, backdrop, fill_layer, in_plain_font, inner_rpx, line, plain_font,
    rpx, set_style, shadow_colour,
};
pub use text_field::{AreaLook, FieldLook, TextArea, TextField, TextFieldOptions, input_box};
pub use text_input::{TextFieldEvent, TextInput, submit_on_enter};
pub use theme::{
    Chrome, chrome, focus_ring, focus_visible, has_font, hsla, init_fonts, installed_font, link,
    mono_font, own_term_font, set_chrome, set_term_font, shadow, term_font, ui_font,
};
pub use tooltip::{
    InfoTip, LinkText, LinkTip, Tip, cut_text, explained_row, info_tip, link_text, link_text_with,
    overflows,
};

/// The two control tiers: regular (34 px, dialogs and the wizard) and compact (30 px, the
/// settings).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Size {
    #[default]
    Regular,
    Compact,
}

/// A state drawn without the mouse or keyboard, for the gallery's screenshots.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ForcedState {
    #[default]
    None,
    Hover,
    Focus,
}

/// Call once at startup, before the first window opens.
pub fn init(cx: &mut App) {
    if cx.try_global::<Chrome>().is_none() {
        cx.set_global(Chrome(ChromeTheme::GRAPHITE));
    }
    theme::init_fonts(cx.text_system());
    cx.bind_keys(button::bindings());
    cx.bind_keys(text_input::bindings());
    cx.bind_keys(select::bindings());
    cx.bind_keys(dialog::bindings());
    cx.bind_keys([
        KeyBinding::new("tab", FocusNext, Some(TABBING)),
        KeyBinding::new("shift-tab", FocusPrev, Some(TABBING)),
    ]);
    OverlayHost::intercept_keys(cx);
}
