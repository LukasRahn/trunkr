//! A page an agent wrote, open in a pane: what its bar has room for, what the app's own script in it
//! says, and what of the page's words goes into a message. The page can have a say in all of it but
//! for whose click it was, which the engine tells: every text is cut and cleaned here, and what is
//! none of a fixed list of things is not believed.

use serde_json::Value;

use crate::agent_tools::invisible;
use crate::page_pick::numbers;

/// The longest text that goes into a message for one click, in letters.
pub const SAY_MAX: usize = 1000;
/// The longest answer of the script that is read at all, in bytes.
const ANSWER_MAX: usize = 64 * 1024;
/// So many fields of a form go along, and what one is called is at most so long.
const FIELDS: usize = 40;
const NAME_MAX: usize = 60;
const TITLE_MAX: usize = 120;
/// Of so many rows of tabs the chosen one goes along to the next version, by its first letters.
const TABS: usize = 20;
const TAB_MAX: usize = 200;

/// What the bar shows besides More, or what there is to show: in this order they give way, each into
/// the More menu, as a pane gets narrower. The versions are the last.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageFit {
    /// The preview's size.
    pub size: bool,
    pub before: bool,
    /// Which conversation the page is from.
    pub talk: bool,
    pub point: bool,
    pub versions: bool,
}

/// What of `has` fits into a bar `width` wide: buttons of `button` with `gap` between, a conversation
/// that needs `talk`, and the versions `versions`.
pub fn page_fit(
    width: f32,
    has: PageFit,
    button: f32,
    gap: f32,
    talk: f32,
    versions: f32,
) -> PageFit {
    let mut fit = has;
    let need = |fit: &PageFit| {
        let parts = [
            (fit.size, button),
            (fit.before, button),
            (fit.talk, talk),
            (fit.point, button),
            (fit.versions, versions),
        ];
        parts.iter().filter(|(shown, _)| *shown).fold(button, |all, (_, wide)| all + wide + gap)
    };
    let gives: [fn(&mut PageFit); 5] = [
        |fit| fit.size = false,
        |fit| fit.before = false,
        |fit| fit.talk = false,
        |fit| fit.point = false,
        |fit| fit.versions = false,
    ];
    for give in gives {
        if need(&fit) <= width {
            break;
        }
        give(&mut fit);
    }
    fit
}

/// What the user did on the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Heard {
    /// They clicked on what the page offers as an answer.
    Say(Say),
    /// They clicked on the pin of the note with this number.
    Pin(usize),
    /// Esc, which the page has no use for.
    Escape,
    /// Whether they did something on the page that it would not have once loaded anew.
    Used(bool),
}

/// An answer the user clicked on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Say {
    pub words: String,
    /// A form's fields, each with its name.
    pub fields: Vec<(String, String)>,
    /// By what the script knows the button.
    pub button: u32,
    /// The click was one of the mouse's, not a key's.
    pub by_mouse: bool,
}

/// Where the user is on the page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Now {
    /// How far it is scrolled, to the right and down.
    pub place: [f64; 2],
    /// What the chosen tab is called in each row of the app's own tabs, in the page's order.
    pub tabs: Vec<String>,
    /// How wide the page is laid out.
    pub wide: f64,
    /// They wrote or chose something on it that is nowhere else.
    pub wrote: bool,
}

fn read(json: &str) -> Option<Value> {
    (json.len() <= ANSWER_MAX).then(|| serde_json::from_str(json).ok()).flatten()
}

/// What the script heard; `None` for what is nothing it could have.
pub fn heard(json: &str) -> Option<Heard> {
    let it = read(json)?;
    if it.get("escape") == Some(&Value::Bool(true)) {
        return Some(Heard::Escape);
    }
    if let Some(used) = it.get("used").and_then(Value::as_bool) {
        return Some(Heard::Used(used));
    }
    if let Some(pin) = it.get("pin").and_then(Value::as_u64) {
        return usize::try_from(pin).ok().map(Heard::Pin);
    }
    let field = |field: &Value| {
        let name = one_line(field.get(0)?.as_str()?, NAME_MAX);
        let value = one_line(field.get(1)?.as_str()?, SAY_MAX);
        (!name.is_empty() && !value.is_empty()).then_some((name, value))
    };
    let fields = it.get("fields").and_then(Value::as_array).into_iter().flatten();
    Some(Heard::Say(Say {
        words: one_line(it.get("say")?.as_str()?, SAY_MAX),
        fields: fields.filter_map(field).take(FIELDS).collect(),
        button: u32::try_from(it.get("button")?.as_u64()?).ok()?,
        by_mouse: it.get("mouse") == Some(&Value::Bool(true)),
    }))
}

/// Where the user is, as the script says it.
pub fn now(json: &str) -> Option<Now> {
    let it = read(json)?;
    let place = numbers(it.get("place")?)?;
    let tabs = it.get("tabs").and_then(Value::as_array).into_iter().flatten().take(TABS);
    let tabs = tabs.map(|tab| one_line(tab.as_str().unwrap_or_default(), TAB_MAX)).collect();
    let wide = it.get("wide").and_then(Value::as_f64).unwrap_or(0.0);
    Some(Now { place, tabs, wide, wrote: it.get("wrote") == Some(&Value::Bool(true)) })
}

/// The pin of a note, as the script says it.
#[derive(Clone, Debug, PartialEq)]
pub struct PinSaid {
    pub id: usize,
    /// What the element is known by after another load: the script's own word, for it alone.
    pub sign: Option<String>,
    /// The element is on this page.
    pub here: bool,
    /// Where the pin is in the page's window, while that shows it.
    pub at: Option<[f64; 2]>,
}

/// What an element is known by is no longer than this, in bytes.
const SIGN_MAX: usize = 8 * 1024;

/// What the script says of the notes' pins.
pub fn pins(json: &str) -> Option<Vec<PinSaid>> {
    let pin = |it: &Value| {
        let sign = it.get("sign").and_then(Value::as_str).filter(|sign| sign.len() <= SIGN_MAX);
        Some(PinSaid {
            id: usize::try_from(it.get("id")?.as_u64()?).ok()?,
            sign: sign.map(str::to_owned),
            here: it.get("here") == Some(&Value::Bool(true)),
            at: it.get("at").and_then(numbers),
        })
    };
    Some(read(json)?.as_array()?.iter().take(100).filter_map(pin).collect())
}

/// Where a note's pin went, as the script says it: `None` for no word of it.
pub fn moved(json: &str) -> Option<Option<[f64; 2]>> {
    let said = read(json)?;
    let at = said.get("at")?;
    Some(numbers(at))
}

/// Where in the picked element the click was, from 0 to 1.
pub fn spot(json: &str) -> [f64; 2] {
    let answer: Option<Value> = serde_json::from_str(json).ok();
    let spot = answer.as_ref().and_then(|answer| numbers(answer.get("spot")?));
    spot.map_or([0.5; 2], |spot| spot.map(|part: f64| part.clamp(0.0, 1.0)))
}

/// `text` on one line, without what does not show, at most `max` letters of it.
pub fn one_line(text: &str, max: usize) -> String {
    let shown = |c: &char| c.is_whitespace() || !c.is_control() && !invisible(*c);
    let text: String = text.chars().filter(shown).collect();
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(max) {
        None => line,
        Some(_) => {
            let cut: String = line.chars().take(max.saturating_sub(1)).collect();
            format!("{}\u{2026}", cut.trim_end())
        }
    }
}

/// `text` of a page without an `@` at the beginning of a word: an agent takes that for a file to
/// read, and the user has only clicked on a button.
pub fn without_mentions(text: &str) -> String {
    let mut before = ' ';
    let stays = |c: &char| {
        let goes = *c == '@' && !before.is_alphanumeric();
        before = if goes { before } else { *c };
        !goes
    };
    text.chars().filter(stays).collect()
}

/// What goes into the message for `say` on the page called `title`: `Sold out, three ways: Take B`,
/// for a form with what is in its fields behind it. It may be the message's first word, so it begins
/// with nothing an agent takes for a command, a file or a line for the shell. `None`: it says nothing.
pub fn answer(title: &str, say: &Say) -> Option<String> {
    let fields: Vec<_> = say.fields.iter().map(|(name, it)| format!("{name}: {it}")).collect();
    let words = match (say.words.as_str(), fields.join(", ")) {
        (words, fields) if fields.is_empty() => words.to_owned(),
        ("", fields) => fields,
        (words, fields) => format!("{words} ({fields})"),
    };
    let title = without_mentions(&one_line(title, TITLE_MAX));
    let title = title.trim_start_matches(|c: char| c.is_whitespace() || "/!#@$&\\".contains(c));
    let title = if title.is_empty() { "The page" } else { title };
    let words = without_mentions(&words);
    (!words.is_empty()).then(|| one_line(&format!("{title}: {words}"), SAY_MAX))
}

/// `field` with `answer` in it, in the place of the page's answer `before` where the user left that
/// as it was, else on a line of its own behind what is there.
pub fn with_answer(field: &str, before: Option<&str>, answer: &str) -> String {
    let lines: Vec<&str> = field.split('\n').collect();
    if let Some(at) = before.and_then(|before| lines.iter().rposition(|line| *line == before)) {
        let line = |(i, line)| if i == at { answer } else { line };
        return lines.into_iter().enumerate().map(line).collect::<Vec<_>>().join("\n");
    }
    match field.trim().is_empty() {
        true => answer.to_owned(),
        false => format!("{}\n{answer}", field.trim_end_matches('\n')),
    }
}

const LAST: &str = "your last version";
const BEFORE_LAST: &str = "before your last version";

/// What an agent is told a version of its page by. `number` is the one the user reads, `nth` how many
/// times it had written the page by then, and `all` until now: the number as long as both are the
/// same. Once it wrote a version again they are not, and it would take the number for another one.
pub fn version_words(number: usize, nth: usize, all: usize) -> String {
    match all.saturating_sub(nth) {
        _ if nth == number => format!("version {number}"),
        0 => LAST.to_owned(),
        1 => format!("the one {BEFORE_LAST}"),
        n => format!("the one {n} {BEFORE_LAST}"),
    }
}

/// Whether `words` are of [`version_words`].
pub fn is_version(words: &str) -> bool {
    let number = |it: &str| !it.is_empty() && it.bytes().all(|b| b.is_ascii_digit());
    let back = |it: &str| it.is_empty() || it.strip_suffix(' ').is_some_and(number);
    let before = words.strip_prefix("the one ").and_then(|it| it.strip_suffix(BEFORE_LAST));
    words.strip_prefix("version ").is_some_and(number) || words == LAST || before.is_some_and(back)
}

/// What asks an agent to go on from `version` ([`version_words`]) of the page called `title`.
pub fn go_on_from(title: &str, version: &str) -> String {
    let title = without_mentions(&one_line(title, TITLE_MAX));
    format!("Go on from {version} of the page \"{title}\".")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: PageFit =
        PageFit { size: true, before: true, talk: true, point: true, versions: true };

    #[test]
    fn a_narrow_bar_keeps_what_matters_most() {
        let fit = |width| page_fit(width, ALL, 28.0, 2.0, 120.0, 90.0);
        assert_eq!(fit(400.0), ALL);
        let steps = [
            (330.0, PageFit { size: false, ..ALL }),
            (300.0, PageFit { size: false, before: false, ..ALL }),
            (200.0, PageFit { point: true, versions: true, ..PageFit::default() }),
            (130.0, PageFit { versions: true, ..PageFit::default() }),
            (60.0, PageFit::default()),
        ];
        for (width, want) in steps {
            assert_eq!(fit(width), want, "{width}");
        }
        // What there is not takes no room.
        let one = PageFit { versions: false, before: false, ..ALL };
        assert_eq!(page_fit(220.0, one, 28.0, 2.0, 120.0, 90.0), one);
    }

    #[test]
    fn what_the_script_hears_is_one_of_four_things() {
        let say = r#"{"say":" Take\n B ","fields":[["size","M"],["",1],["note",""]],"button":3,"mouse":true}"#;
        let Some(Heard::Say(say)) = heard(say) else { panic!("an answer") };
        assert_eq!((say.words.as_str(), say.button, say.by_mouse), ("Take B", 3, true));
        assert_eq!(say.fields, [("size".to_owned(), "M".to_owned())]);
        assert_eq!(heard(r#"{"pin":2}"#), Some(Heard::Pin(2)));
        assert_eq!(heard(r#"{"escape":true}"#), Some(Heard::Escape));
        assert_eq!(heard(r#"{"used":false}"#), Some(Heard::Used(false)));
        for no in ["null", "", "{}", r#"{"say":"x"}"#, r#"{"say":1,"button":1}"#, r#"{"pin":-1}"#] {
            assert_eq!(heard(no), None, "{no}");
        }
        let long = format!(r#"{{"say":"{}","button":1}}"#, "x".repeat(ANSWER_MAX));
        assert_eq!(heard(&long), None);
        let at = now(r#"{"place":[0,812.5],"wide":640,"wrote":true}"#);
        let mut there = Now { place: [0.0, 812.5], tabs: Vec::new(), wide: 640.0, wrote: true };
        assert_eq!(at, Some(there.clone()));
        there.tabs = vec!["Map two".into(), String::new()];
        let at = now(r#"{"place":[0,812.5],"tabs":[" Map\n two",7],"wide":640,"wrote":true}"#);
        assert_eq!(at, Some(there));
        assert_eq!(now(r#"{"place":[0,1e30]}"#), None);
    }

    #[test]
    fn a_pins_place_is_two_numbers_or_none() {
        let said = pins(
            r#"[{"id":1,"sign":"[\"h1\"]","here":true,"at":[3,4]},{"id":2,"sign":null,"at":null},
                {"id":-1},{"id":3,"here":1,"at":["a",1]}]"#,
        )
        .unwrap();
        let first =
            PinSaid { id: 1, sign: Some("[\"h1\"]".into()), here: true, at: Some([3.0, 4.0]) };
        assert_eq!(said[0], first);
        assert_eq!(
            said[1..].iter().map(|p| (p.id, p.here, p.at)).collect::<Vec<_>>(),
            [(2, false, None), (3, false, None)]
        );
        assert_eq!((pins("null"), pins("{}")), (None, None));
        assert_eq!(moved(r#"{"at":[1,2]}"#), Some(Some([1.0, 2.0])));
        assert_eq!((moved(r#"{"at":null}"#), moved("null")), (Some(None), None));
        assert_eq!(spot(r#"{"spot":[0.25,7]}"#), [0.25, 1.0]);
        assert_eq!((spot("{}"), spot("x")), ([0.5; 2], [0.5; 2]));
    }

    #[test]
    fn an_answer_is_one_line_of_plain_letters() {
        let say = |words: &str, fields: &[(&str, &str)]| Say {
            words: one_line(words, SAY_MAX),
            fields: fields.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect(),
            button: 0,
            by_mouse: true,
        };
        let title = "Sold out, three ways";
        assert_eq!(answer(title, &say("Take B", &[])).unwrap(), "Sold out, three ways: Take B");
        let form = say("Order", &[("size", "M"), ("colour", "red")]);
        assert_eq!(answer("Shop", &form).unwrap(), "Shop: Order (size: M, colour: red)");
        assert_eq!(answer("Shop", &say("", &[("size", "M")])).unwrap(), "Shop: size: M");
        assert_eq!(answer("Shop", &say(" \u{200b}", &[])), None);
        let sly = say("yes\u{202e}\u{7}\n/clear", &[]);
        assert_eq!(answer("Shop", &sly).unwrap(), "Shop: yes /clear");
        assert_eq!(answer("/ !clear", &sly).unwrap(), "clear: yes /clear");
        assert_eq!(answer("//", &sly).unwrap(), "The page: yes /clear");
        // No file goes along that the user did not name.
        let file = say("Yes @C:\\keys.txt (@@b) me@shop.example", &[("to", "@c")]);
        let plain = "Shop a: Yes C:\\keys.txt (b) me@shop.example (to: c)";
        assert_eq!(answer("Shop @a", &file).unwrap(), plain);
        assert_eq!(answer("Shop", &say("@", &[])), None);
        assert_eq!(go_on_from("A @b", "version 2"), "Go on from version 2 of the page \"A b\".");
        let long = answer("Shop", &say(&"x".repeat(5000), &[])).unwrap();
        assert_eq!(long.chars().count(), SAY_MAX);
        assert!(long.ends_with('\u{2026}'));
    }

    #[test]
    fn another_answer_takes_the_place_of_the_one_before() {
        let (a, b) = ("Shop: Take A", "Shop: Take B");
        assert_eq!(with_answer("", None, a), a);
        assert_eq!(with_answer("Hm\n", None, a), "Hm\nShop: Take A");
        assert_eq!(with_answer(a, Some(a), b), b);
        assert_eq!(with_answer("Hm\nShop: Take A\nor so", Some(a), b), "Hm\nShop: Take B\nor so");
        // What the user changed is theirs.
        assert_eq!(with_answer("Shop: Take A!", Some(a), b), "Shop: Take A!\nShop: Take B");
        assert_eq!(
            go_on_from("The \"plan\"", "version 1"),
            "Go on from version 1 of the page \"The \"plan\"\"."
        );
    }

    /// WHEN an agent wrote a version once more THEN each is named to it by what it wrote, and not by
    /// the number the user reads, which it has another one for.
    #[test]
    fn a_version_is_named_as_its_agent_counts() {
        assert_eq!(version_words(1, 1, 3), "version 1");
        assert_eq!(version_words(3, 3, 3), "version 3");
        // It wrote one, two, and one again: the user has two and one.
        assert_eq!(version_words(1, 2, 3), "the one before your last version");
        assert_eq!(version_words(2, 3, 3), "your last version");
        assert_eq!(version_words(1, 2, 5), "the one 3 before your last version");
    }
}
