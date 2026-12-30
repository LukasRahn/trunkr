//! How a terminal's text and its cursor look, as Settings has it.

use serde_json::Value;

/// The font family of the terminals, this device's alone: another may not have it. Absent: the one
/// the app picks.
pub const FONT_KEY: &str = "terminalFont";
/// The cursor's shape where the program asks for none.
pub const CURSOR_KEY: &str = "cursorShape";
/// Whether that cursor blinks; absent means yes.
pub const BLINK_KEY: &str = "cursorBlink";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorShape {
    #[default]
    Block,
    Bar,
    Underline,
}

impl CursorShape {
    /// Each with its name and its value of [`CURSOR_KEY`].
    pub const ALL: [(CursorShape, &'static str, &'static str); 3] = [
        (CursorShape::Block, "Block", "block"),
        (CursorShape::Bar, "Bar", "bar"),
        (CursorShape::Underline, "Underline", "underline"),
    ];
}

/// The cursor of a program that asks for no other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorLook {
    pub shape: CursorShape,
    pub blinks: bool,
}

impl Default for CursorLook {
    fn default() -> Self {
        CursorLook { shape: CursorShape::Block, blinks: true }
    }
}

impl CursorLook {
    pub fn of(settings: Option<&Value>) -> CursorLook {
        let value = |key: &str| settings.and_then(|all| all.get(key));
        let named = value(CURSOR_KEY).and_then(Value::as_str);
        let shape = CursorShape::ALL.iter().find(|(.., id)| Some(*id) == named);
        CursorLook {
            shape: shape.map_or(CursorShape::Block, |(shape, ..)| *shape),
            blinks: value(BLINK_KEY).and_then(Value::as_bool).unwrap_or(true),
        }
    }
}

/// The font family the settings name.
pub fn font(settings: Option<&Value>) -> Option<&str> {
    settings?.get(FONT_KEY)?.as_str().filter(|name| !name.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_setting_nobody_knows_is_the_usual_look() {
        let of = |settings: Value| CursorLook::of(Some(&settings));
        assert_eq!(CursorLook::of(None), CursorLook::default());
        let bar = CursorLook { shape: CursorShape::Bar, blinks: false };
        assert_eq!(of(json!({"cursorShape": "bar", "cursorBlink": false})), bar);
        assert_eq!(of(json!({"cursorShape": "star", "cursorBlink": 1})), CursorLook::default());
        assert_eq!(font(Some(&json!({"terminalFont": " "}))), None);
        let named = json!({"terminalFont": "Mono"});
        assert_eq!(font(Some(&named)), Some("Mono"));
    }
}
