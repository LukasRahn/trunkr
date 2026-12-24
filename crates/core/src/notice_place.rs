//! Where the in-app notices show (#688): a corner or the middle of the window's top or bottom, or
//! nowhere. UI-free.
//!
//! The place is `settings.noticePlace`, of the native app only: absent means the default (top
//! right), and Electron's repair keeps it as a key it does not know. Off is Electron's own switch
//! `settings.pulse.inAppNotifications` turned off, so both apps read it as off.

use serde_json::Value;

pub const KEY: &str = "noticePlace";
/// Electron's switch in `settings.pulse`.
pub const SWITCH: &str = "inAppNotifications";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NoticePlace {
    #[default]
    TopRight,
    TopCenter,
    TopLeft,
    BottomRight,
    BottomCenter,
    BottomLeft,
}

/// Where across the window a place lies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Across {
    Left,
    Center,
    Right,
}

impl NoticePlace {
    /// In the order Settings lists them.
    pub const ALL: [NoticePlace; 6] = [
        NoticePlace::TopRight,
        NoticePlace::TopCenter,
        NoticePlace::TopLeft,
        NoticePlace::BottomRight,
        NoticePlace::BottomCenter,
        NoticePlace::BottomLeft,
    ];

    pub fn id(self) -> &'static str {
        match self {
            NoticePlace::TopRight => "topRight",
            NoticePlace::TopCenter => "topCenter",
            NoticePlace::TopLeft => "topLeft",
            NoticePlace::BottomRight => "bottomRight",
            NoticePlace::BottomCenter => "bottomCenter",
            NoticePlace::BottomLeft => "bottomLeft",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            NoticePlace::TopRight => "Top right",
            NoticePlace::TopCenter => "Top center",
            NoticePlace::TopLeft => "Top left",
            NoticePlace::BottomRight => "Bottom right",
            NoticePlace::BottomCenter => "Bottom center",
            NoticePlace::BottomLeft => "Bottom left",
        }
    }

    pub fn top(self) -> bool {
        matches!(self, NoticePlace::TopRight | NoticePlace::TopCenter | NoticePlace::TopLeft)
    }

    pub fn across(self) -> Across {
        match self {
            NoticePlace::TopLeft | NoticePlace::BottomLeft => Across::Left,
            NoticePlace::TopCenter | NoticePlace::BottomCenter => Across::Center,
            NoticePlace::TopRight | NoticePlace::BottomRight => Across::Right,
        }
    }

    /// Where the config's `settings` puts the notices, or `None` for Off.
    pub fn of(settings: &Value) -> Option<NoticePlace> {
        if settings["pulse"][SWITCH] == false {
            return None;
        }
        let id = settings[KEY].as_str();
        Some(NoticePlace::ALL.into_iter().find(|p| Some(p.id()) == id).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn top_right_unless_another_place_or_off_is_set() {
        assert_eq!(NoticePlace::of(&json!({})), Some(NoticePlace::TopRight));
        let on = json!({"pulse": {SWITCH: true}});
        assert_eq!(NoticePlace::of(&on), Some(NoticePlace::TopRight));
        for place in NoticePlace::ALL {
            let set = json!({"pulse": {SWITCH: true}, KEY: place.id()});
            assert_eq!(NoticePlace::of(&set), Some(place), "{place:?}");
        }
        // A value nobody offers is the default.
        assert_eq!(NoticePlace::of(&json!({KEY: "middle"})), Some(NoticePlace::TopRight));
        // Electron's switch off is Off, whatever the place says.
        let off = json!({"pulse": {SWITCH: false}, KEY: "bottomLeft"});
        assert_eq!(NoticePlace::of(&off), None);
    }

    #[test]
    fn each_place_lies_at_one_edge_and_one_column() {
        let tops = NoticePlace::ALL.iter().filter(|p| p.top()).count();
        assert_eq!(tops, 3);
        assert_eq!(NoticePlace::BottomCenter.across(), Across::Center);
        assert_eq!(NoticePlace::TopLeft.across(), Across::Left);
        assert!(!NoticePlace::BottomRight.top());
    }
}
