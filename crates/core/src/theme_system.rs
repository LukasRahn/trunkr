//! "Follow the system": a theme for the day and one for the night, and which of them shows as the
//! system turns light or dark. A theme that is picked shows at once and is the day's or the night's
//! from then on; the other one comes when the system next changes. Kept on this device only: another
//! device has another room and another clock.

use serde_json::{Value, json};

use crate::palette::ThemeId;

/// The device-local setting: absent while the theme does not follow the system.
pub const KEY: &str = "themeSystem";

/// A theme to pick (#815): a built-in theme, or a theme file by its id.
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    Builtin(ThemeId),
    File(String),
}

impl Pick {
    fn read(value: Option<&Value>) -> Option<Pick> {
        let named = |key: &str| value?.get(key)?.as_str();
        let file = || named("themeFile").map(|id| Pick::File(id.to_owned()));
        named("theme").and_then(ThemeId::from_id).map(Pick::Builtin).or_else(file)
    }

    fn write(&self) -> Value {
        match self {
            Pick::Builtin(theme) => json!({ "theme": theme.id() }),
            Pick::File(id) => json!({ "themeFile": id }),
        }
    }

    /// The plain one for the day or the night, for a theme that has no other side.
    pub fn plain(night: bool) -> Pick {
        Pick::Builtin(if night { ThemeId::Graphite } else { ThemeId::Light })
    }
}

/// The two themes of a window that follows the system.
#[derive(Clone, Debug, PartialEq)]
pub struct Follow {
    pub day: Pick,
    pub night: Pick,
    /// The night's shows.
    pub shows_night: bool,
    /// What the system was when it was last looked at: only a change of it changes the theme.
    pub system_night: bool,
    /// The user switched it on. A new start begins without being asked.
    pub asked: bool,
}

/// A theme as it is picked: its other side, if it has one, and whether it is a dark one.
pub struct Picked {
    pub pick: Pick,
    pub other: Option<Pick>,
    pub dark: bool,
}

impl Follow {
    /// The theme begins to follow a system that is dark now or not: the one in use is a side of it,
    /// and the system's own side shows. `asked`: the user wants it so.
    pub fn begin(now: Picked, system_night: bool, asked: bool) -> Follow {
        let other = now.other.unwrap_or_else(|| Pick::plain(!now.dark));
        let (day, night) = if now.dark { (other, now.pick) } else { (now.pick, other) };
        Follow { day, night, shows_night: system_night, system_night, asked }
    }

    /// From `settings.themeSystem`; `None` when it is absent or names no two themes.
    pub fn read(value: Option<&Value>) -> Option<Follow> {
        let value = value?;
        let is = |key: &str| value.get(key).and_then(Value::as_bool).unwrap_or(false);
        Some(Follow {
            day: Pick::read(value.get("day"))?,
            night: Pick::read(value.get("night"))?,
            shows_night: is("showsNight"),
            system_night: is("systemNight"),
            asked: is("asked"),
        })
    }

    pub fn write(&self) -> Value {
        json!({
            "day": self.day.write(),
            "night": self.night.write(),
            "showsNight": self.shows_night,
            "systemNight": self.system_night,
            "asked": self.asked,
        })
    }

    /// The theme that shows, and the one that comes when the system changes.
    pub fn shown(&self) -> &Pick {
        if self.shows_night { &self.night } else { &self.day }
    }

    pub fn next(&self) -> &Pick {
        if self.shows_night { &self.day } else { &self.night }
    }

    /// Whether it still follows the system once `picked` is taken. Who never asked for that and takes a
    /// dark theme by day, or one without another side, wants just that one.
    pub fn stays_with(&self, picked: &Picked) -> bool {
        self.asked || (picked.other.is_some() && picked.dark == self.system_night)
    }

    /// A theme is picked: it shows now, whatever the system is, and keeps its place by day or by
    /// night. One with two sides brings the other one too.
    pub fn pick(&mut self, picked: Picked) {
        let (own, other) = match picked.dark {
            true => (&mut self.night, &mut self.day),
            false => (&mut self.day, &mut self.night),
        };
        *own = picked.pick;
        if let Some(with) = picked.other {
            *other = with;
        }
        self.shows_night = picked.dark;
    }

    /// The system is dark now or not: whether another theme shows for it.
    pub fn turn(&mut self, system_night: bool) -> bool {
        if self.system_night == system_night {
            return false;
        }
        self.system_night = system_night;
        std::mem::replace(&mut self.shows_night, system_night) != system_night
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(id: &str) -> Pick {
        Pick::File(id.into())
    }

    fn picked(pick: Pick, other: Option<Pick>, dark: bool) -> Picked {
        Picked { pick, other, dark }
    }

    #[test]
    fn a_pair_changes_with_the_system_and_only_with_it() {
        let night = picked(file("a-night"), Some(file("a-day")), true);
        let mut follow = Follow::begin(night, false, false);
        assert_eq!((follow.shown(), follow.next()), (&file("a-day"), &file("a-night")));
        assert!(!follow.turn(false), "the system said nothing new");
        assert!(follow.turn(true));
        assert_eq!(follow.shown(), &file("a-night"));
        assert!(!follow.turn(true));
        assert!(follow.turn(false));
        assert_eq!(follow.shown(), &file("a-day"));
    }

    #[test]
    fn a_theme_without_another_side_gets_the_plain_one() {
        let nord = Pick::Builtin(ThemeId::Nord);
        let follow = Follow::begin(picked(nord.clone(), None, true), true, true);
        assert_eq!((&follow.night, &follow.day), (&nord, &Pick::Builtin(ThemeId::Light)));
        let own = Follow::begin(picked(file("mine"), None, false), true, true);
        assert_eq!(own.shown(), &Pick::Builtin(ThemeId::Graphite));
        assert_eq!(own.next(), &file("mine"));
    }

    #[test]
    fn a_pick_shows_at_once_and_stays_until_the_system_changes() {
        let day = picked(file("a-day"), Some(file("a-night")), false);
        let mut follow = Follow::begin(day, false, true);
        let dracula = Pick::Builtin(ThemeId::Dracula);
        follow.pick(picked(dracula.clone(), None, true));
        assert_eq!(follow.shown(), &dracula, "a dark one by day");
        assert_eq!(follow.day, file("a-day"), "the day keeps its own");
        assert!(!follow.turn(false));
        assert!(!follow.turn(true), "it is dark now and the night's shows already");
        assert_eq!(follow.shown(), &dracula);
        assert!(follow.turn(false));
        assert_eq!(follow.shown(), &file("a-day"));
        follow.pick(picked(file("b-day"), Some(file("b-night")), false));
        assert_eq!((&follow.day, &follow.night), (&file("b-day"), &file("b-night")));
    }

    #[test]
    fn who_never_asked_for_it_keeps_the_theme_they_take() {
        let first = || picked(file("a-day"), Some(file("a-night")), false);
        let began = Follow::begin(first(), false, false);
        assert!(began.stays_with(&picked(file("b-day"), Some(file("b-night")), false)));
        assert!(!began.stays_with(&picked(file("b-night"), Some(file("b-day")), true)));
        assert!(!began.stays_with(&picked(Pick::Builtin(ThemeId::Light), None, false)));
        let asked = Follow::begin(first(), false, true);
        assert!(asked.stays_with(&picked(Pick::Builtin(ThemeId::Nord), None, true)));
    }

    #[test]
    fn it_is_kept_as_written_and_anything_else_is_none() {
        let mut follow = Follow::begin(picked(file(":x-day"), None, false), false, true);
        follow.pick(picked(Pick::Builtin(ThemeId::Tokyo), None, true));
        assert_eq!(Follow::read(Some(&follow.write())), Some(follow));
        assert_eq!(Follow::read(None), None);
        for bad in [json!(true), json!({}), json!({"day": {"theme": "no such"}, "night": {}})] {
            assert_eq!(Follow::read(Some(&bad)), None, "{bad}");
        }
    }
}
