//! Customise (#981, flag `CUSTOMISE`): Claude Code in a folder of its own (`<data>/customise`),
//! whose `CLAUDE.md` points it at the guides of the themes, layouts and mods folders beside it.
//! The user only describes what they want; nothing in their projects or `~/.claude` changes. It
//! runs without a window or terminal (#995, `customise_run`), and the app's drawer shows it.
//!
//! Ctrl+K asks it too (#986): the picker turns into the line that asks Manifold when nothing
//! matches what was typed and it reads as an instruction ([`AskSwitch`]); while the drawer is
//! closed, its state is one line under the title bar ([`last_sentence`]).

use std::path::{Path, PathBuf};

use crate::shell::find_in_path;

/// The folder in the data folder.
pub const FOLDER: &str = "customise";
/// The file Claude Code reads at its start in that folder.
pub const GUIDE: &str = "CLAUDE.md";
/// What runs: the plain agent.
pub const COMMAND: &str = "claude";
/// The one line when Claude Code is not there.
pub const NOT_INSTALLED: &str = "Claude Code is not installed";

/// What the agent reads at its start: what it is there for, and where each kind's guide is.
/// The mods only where this build runs them, the gallery's sharing only where it is on.
pub fn guide(mods: bool, gallery: bool) -> String {
    let mut kinds = vec![
        "- A look (colours): read `../themes/AGENTS.md`; theme files go into `../themes/`.",
        "- An arrangement (which parts show where, and how large): read `../layouts/AGENTS.md`; \
        layout files go into `../layouts/`.",
    ];
    if gallery {
        kinds.push(
            "- Sharing one with the gallery: read the last part of its kind's guide; the folder \
            goes into `../share/`.",
        );
    }
    if mods {
        kinds.push(
            "- A part of its own (a panel of its own, a button): read `../mods/AGENTS.md`; \
            a mod is a folder in `../mods/`. Check it with `check_mod`; it says \
            the size its view needs and which float is too small for it, so check again once the \
            layout places it. `window_picture` is not here: give a text room for its longest value.",
        );
    }
    format!(
        "# Customising Manifold\n\
        \n\
        You run inside Manifold, behind its Customise drawer, without a terminal. The user \
        describes how Manifold should look or be arranged, and you make it. Ask one short \
        question when a wish is unclear; otherwise make it and say in one line what you made.\n\
        \n\
        Before you write a file, read the guide of its kind:\n\
        \n\
        {}\n\
        \n\
        Each guide says how to check a file. After each save, read `PROBLEMS.txt` in that \
        folder and fix what it names. Then switch to what you made with `set_theme` or \
        `set_layout`: here they apply at once, without a card, and the user can undo them. A \
        mod you write or change waits until the user turns it on in the drawer; then it runs \
        with the user's rights. Ctrl+Shift+R always brings the \
        default look and layout back.\n\
        \n\
        You have no shell and no web: read and write files, and Manifold's tools. You are there \
        for Manifold's look and arrangement, never for work on a project: for that, say in one \
        line that a pane of its own is the place.\n\
        \n\
        Write only in those folders: never in the user's projects, and never in `~/.claude`.\n",
        kinds.join("\n")
    )
}

/// Whether Claude Code is on `path` (a `PATH` value): on Windows its installer's `.exe` or
/// npm's `.cmd` shim.
pub fn installed(path: &str, windows: bool, exists: impl Fn(&Path) -> bool) -> bool {
    locate(path, windows, exists).is_some()
}

/// Where Claude Code is on `path`, as [`installed`] finds it.
pub fn locate(path: &str, windows: bool, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    find_in_path(COMMAND, path, Some(".EXE;.CMD"), windows, exists)
}

/// What Ctrl+K is now (#986): the search, or the line that asks Manifold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Search,
    Ask,
}

impl Mode {
    pub fn other(self) -> Mode {
        match self {
            Mode::Search => Mode::Ask,
            Mode::Ask => Mode::Search,
        }
    }
}

/// First words that make a line an instruction, English and German (the user's own words),
/// lowercase. `manifold` for "Manifold should look like …".
const ASK_WORDS: &[&str] = &[
    "make", "create", "change", "set", "add", "build", "give", "turn", "use", "put", "switch",
    "manifold", "i", "please", "can", "could", "mach", "mache", "erstelle", "erstell", "ändere",
    "änder", "setze", "setz", "gib", "bau", "baue", "füge", "zeig", "zeige", "bitte", "kannst",
    "ich",
];

/// Whether `text` reads as something for Manifold to do rather than a search: three words or
/// more, or a first word of [`ASK_WORDS`]. A search's own prefix (`@` for SSH, `>` for actions)
/// never does.
pub fn reads_as_instruction(text: &str) -> bool {
    let text = text.trim();
    if text.starts_with(['@', '>']) {
        return false;
    }
    let mut words = text.split_whitespace();
    let Some(first) = words.next() else { return false };
    let first = first.trim_end_matches([',', ':', '!', '.']).to_lowercase();
    // A first word alone is still being typed: "make" could be a folder.
    let more = words.count();
    more >= 2 || more >= 1 && ASK_WORDS.contains(&first.as_str())
}

/// Ctrl+K's switch between search and asking (#986). It turns to asking on its own only when
/// nothing matches and the text reads as an instruction, so the line never jumps while there is a
/// hit; Tab switches by hand both ways and holds until the field is empty again; Esc while it
/// asks goes back to the search first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AskSwitch {
    /// Chosen by hand (Tab, Esc).
    forced: Option<Mode>,
}

impl AskSwitch {
    /// What Ctrl+K is for `text`, with `hit` whether the search lists anything for it.
    pub fn mode(&self, text: &str, hit: bool) -> Mode {
        self.forced.unwrap_or(if !hit && reads_as_instruction(text) {
            Mode::Ask
        } else {
            Mode::Search
        })
    }

    /// Tab: the other one, from `now`.
    pub fn tab(&mut self, now: Mode) {
        self.forced = Some(now.other());
    }

    /// The field changed to `text`: emptied, the switch is automatic again.
    pub fn edited(&mut self, text: &str) {
        if text.trim().is_empty() {
            self.forced = None;
        }
    }

    /// Esc in `now`: `true` when Ctrl+K closes; while it asks, it goes back to the search.
    pub fn escape(&mut self, now: Mode) -> bool {
        if now == Mode::Ask {
            self.forced = Some(Mode::Search);
            return false;
        }
        true
    }
}

/// How long the answer line may be before it is cut, in characters.
pub const ANSWER_MAX: usize = 160;

/// The answer line under the title bar (#986): the last sentence of the agent's last answer, on
/// one line. Markdown's marks around words go, a code span keeps its text. `None` for nothing
/// to say.
pub fn last_sentence(text: &str) -> Option<String> {
    // The last line of prose: not inside a code block, nor a fence.
    let mut fenced = false;
    let mut last = None;
    for l in text.lines().map(str::trim) {
        if l.starts_with("```") || l.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        let l = l.trim_start_matches(['#', '-', '*', '>', ' ']).trim();
        if !fenced && !l.is_empty() {
            last = Some(l);
        }
    }
    let line = last?.replace(['*', '`'], "");
    let line = line.trim().trim_end_matches(':').trim();
    // The last sentence: after the last full stop that ends one inside the line.
    let cut = line
        .char_indices()
        .rev()
        .map(|(i, c)| (c, i + c.len_utf8()))
        .find(|&(c, end)| {
            matches!(c, '.' | '!' | '?')
                && line[end..].starts_with(' ')
                && line[end..].trim().len() > 1
        })
        .map(|(_, end)| end);
    let sentence = cut.map_or(line, |at| line[at..].trim());
    if sentence.is_empty() {
        return None;
    }
    let mut out: String = sentence.chars().take(ANSWER_MAX).collect();
    if sentence.chars().count() > ANSWER_MAX {
        out.push('\u{2026}');
    }
    Some(out)
}

/// Where Claude Code's installers put it on Linux and macOS, as a `PATH` value under `home`: a
/// pane's login shell finds it there even when the app, started from the desktop, has a shorter
/// `PATH`.
pub fn usual_folders(home: &str) -> String {
    let home = home.trim_end_matches('/');
    [
        format!("{home}/.local/bin"),
        format!("{home}/.claude/local"),
        format!("{home}/.npm-global/bin"),
        "/opt/homebrew/bin".to_owned(),
        "/usr/local/bin".to_owned(),
    ]
    .join(":")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #981: started from the desktop, the app's `PATH` may lack the folder the installer used;
    /// the pane's login shell has it, so those count too.
    #[test]
    fn claude_in_an_installers_folder_counts_off_the_path() {
        // A Windows host joins with `\`: the folders are Unix ones either way.
        let at =
            |want: &'static str| move |p: &Path| p.to_string_lossy().replace('\\', "/") == want;
        let usual = usual_folders("/home/u/");
        assert!(installed(&usual, false, at("/home/u/.local/bin/claude")));
        assert!(installed(&usual, false, at("/opt/homebrew/bin/claude")));
        assert!(!installed(&usual, false, at("/srv/claude")));
    }

    #[test]
    fn the_guide_names_each_kinds_guide_and_keeps_out_of_projects() {
        let guide = guide(true, true);
        for kind in ["themes", "layouts", "mods"] {
            assert!(guide.contains(&format!("../{kind}/AGENTS.md")), "{kind}");
        }
        assert!(guide.contains("PROBLEMS.txt") && guide.contains("Ctrl+Shift+R"));
        assert!(guide.contains("never in `~/.claude`"));
        // #1170: the mods guide asks for `check_mod`, which the drawer answers.
        assert!(guide.contains("`check_mod`"));
    }

    /// #995: the agent switches with Manifold's tools at once, has no shell, and does no
    /// project work.
    #[test]
    fn the_guide_names_the_switches_and_no_shell() {
        let guide = guide(false, true);
        for tool in ["set_theme", "set_layout"] {
            assert!(guide.contains(&format!("`{tool}`")), "{tool}");
        }
        assert!(guide.contains("without a card") && guide.contains("no shell"));
        assert!(guide.contains("never for work on a project"));
    }

    /// #986: a search with a hit stays a search, whatever was typed.
    #[test]
    fn a_hit_keeps_ctrl_k_a_search() {
        let switch = AskSwitch::default();
        assert_eq!(switch.mode("make the tabs green", true), Mode::Search);
        assert_eq!(switch.mode("make the tabs green", false), Mode::Ask);
    }

    #[test]
    fn what_reads_as_an_instruction() {
        for ask in [
            "make it green",
            "Manifold should look like a forest",
            "erstelle mir einen Workspace",
            "mach es grün",
            "a workspace with three panes",
        ] {
            assert!(reads_as_instruction(ask), "{ask}");
        }
        for search in ["", "make", "proj", "my repo", "@host", "> split", "@ make it green"] {
            assert!(!reads_as_instruction(search), "{search}");
        }
    }

    /// #986: Tab switches by hand both ways and holds while typing; an empty field is automatic
    /// again; Esc while asking goes back to the search first, then closes.
    #[test]
    fn tab_switches_by_hand_and_esc_goes_back_first() {
        let mut switch = AskSwitch::default();
        assert_eq!(switch.mode("proj", false), Mode::Search);
        switch.tab(Mode::Search);
        assert_eq!(switch.mode("proj", true), Mode::Ask, "held, hit or not");
        switch.tab(Mode::Ask);
        assert_eq!(switch.mode("make the tabs green", false), Mode::Search, "held");
        switch.edited("");
        assert_eq!(switch.mode("make the tabs green", false), Mode::Ask, "automatic again");
        assert!(!switch.escape(Mode::Ask), "back to the search");
        assert_eq!(switch.mode("make the tabs green", false), Mode::Search);
        assert!(switch.escape(Mode::Search), "then it closes");
    }

    #[test]
    fn the_answer_line_is_the_last_sentence() {
        let said =
            "I made `forest.json`.\n\nIt is a **green** theme. Switched to it: agree on the card.";
        assert_eq!(last_sentence(said).as_deref(), Some("Switched to it: agree on the card."));
        assert_eq!(last_sentence("Done.\n```\ncode\n```").as_deref(), Some("Done."));
        assert_eq!(last_sentence("Done.\n~~~\ncode\n~~~").as_deref(), Some("Done."));
        assert_eq!(last_sentence("- one\n- **two** items:").as_deref(), Some("two items"));
        assert_eq!(last_sentence("  \n"), None);
        let long = "a".repeat(ANSWER_MAX + 5);
        assert_eq!(last_sentence(&long).unwrap().chars().count(), ANSWER_MAX + 1);
    }

    #[test]
    fn without_mods_the_guide_names_no_mods_folder() {
        assert!(!guide(false, true).contains("mods"));
    }

    /// #942: the gallery is off in a release: the guide offers no sharing then.
    #[test]
    fn the_guide_offers_the_gallery_only_when_it_is_on() {
        assert!(guide(true, true).contains("`../share/`"));
        assert!(!guide(true, false).contains("share") && !guide(true, false).contains("gallery"));
    }

    #[test]
    fn claude_is_found_on_the_path_or_not() {
        let only = |name: &'static str| move |p: &Path| p == Path::new(name);
        assert!(!installed("/usr/bin:/opt/c", false, |_| false));
        assert!(installed("/usr/bin:/opt/c", false, only("/opt/c/claude")));
        // Windows: the installer's `.exe` and npm's `.cmd` shim count, a `.ps1` does not.
        assert!(installed(r"C:\npm", true, only(r"C:\npm\claude.CMD")));
        assert!(installed(r"C:\bin", true, only(r"C:\bin\claude.EXE")));
        assert!(!installed(r"C:\npm", true, only(r"C:\npm\claude.ps1")));
    }
}
