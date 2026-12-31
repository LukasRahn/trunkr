//! A Claude session's model and plan, as its pane's menu and its header's tooltip show them: the
//! model's label and choices, the `/model` switch typed into the pane (the user's draft stashed,
//! #286), the watch for Claude Code's "Switch model?" question it can answer, and the plan readout
//! ("week 61% · 5 h 80%").

/// One pick of the pane menu's Model list: what is typed after `/model `, and the short label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelChoice {
    pub alias: &'static str,
    pub label: &'static str,
}

const fn choice(alias: &'static str, label: &'static str) -> ModelChoice {
    ModelChoice { alias, label }
}

pub const MODEL_CHOICES: [ModelChoice; 9] = [
    choice("default", "Default"),
    choice("best", "Best"),
    choice("opus", "Opus"),
    choice("opus[1m]", "Opus (1M)"),
    choice("sonnet", "Sonnet"),
    choice("sonnet[1m]", "Sonnet (1M)"),
    choice("haiku", "Haiku"),
    choice("fable", "Fable"),
    choice("opusplan", "Opusplan"),
];

/// Empties Claude's composer, so what the user had half typed is not submitted along with the
/// command: typed only into a composer read as empty or just stashed, it is the guard should that
/// read be wrong. Ctrl+E to the end of the cursor's line, then Ctrl+K six times and Ctrl+U twelve
/// times: each takes the rest of a line or the line break next to it, forwards and backwards.
/// Claude Code 2.1.319 (#286): a draft of up to six lines, at most three of them after the
/// cursor's, goes whole. No more keys: Claude Code took a write of 79 bytes for a paste (62 still
/// were keys).
const CLEAR_COMPOSER: &str = concat!(
    "\u{5}",
    "\u{b}\u{b}\u{b}\u{b}\u{b}\u{b}",
    "\u{15}\u{15}\u{15}\u{15}\u{15}\u{15}\u{15}\u{15}\u{15}\u{15}\u{15}\u{15}",
);

/// Ctrl+S, Claude Code's prompt stash: with text in the composer it sets the text aside and
/// empties the composer; on an empty one it brings a held stash back, else it does nothing.
const STASH: &str = "\u{13}";

/// How a model switch goes into a pane, from what its screen shows ([`model_switch_input`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchInput {
    /// A draft and no stash held: Ctrl+S sets the draft aside first, and Claude Code brings it
    /// back itself once the command ran ("Draft restored", 2.1.319).
    Stash,
    /// An empty composer: the clear, then the command. A stash held comes back after it.
    Clear,
    /// Nothing typed. No composer found: a dialog (Enter would answer it, a tool's permission
    /// too), Bash mode (its marker is `!`), a changed look. Or a draft beside a held stash:
    /// Ctrl+S would replace that stash, and the clear empties only so many lines (a tall draft
    /// scrolls in the composer, at least three rows of it shown, so its rows do not tell).
    Refuse,
}

/// What switches a live session's model, typed into its pty: the only way there is. `None` for
/// [`SwitchInput::Refuse`]. The clear stays in every case.
pub fn model_switch_sequence(alias: &str, input: SwitchInput) -> Option<String> {
    let stash = match input {
        SwitchInput::Stash => STASH,
        SwitchInput::Clear => "",
        SwitchInput::Refuse => return None,
    };
    Some(format!("{stash}{CLEAR_COMPOSER}/model {alias}\r"))
}

/// What Claude Code shows right-aligned above its composer while a prompt is stashed, after its
/// other notes there (`◐ medium · /effort · › stashed`; on one row down to 14 columns, 2.1.319).
const STASH_NOTE: &str = "› stashed";

/// How Claude Code's placeholder in an empty composer starts (`Try "how do I log an error?"`,
/// shown with a stash held too, 2.1.319).
const PLACEHOLDER: &str = "Try \"";

/// How the switch goes in (#286). `rows` are the screen's, top to bottom, each from its first
/// column. The composer is the lowest row that starts with its marker `❯` right under a full
/// rule; only the row above that rule is read for the stash, as Claude's own output may say
/// "stashed" anywhere. An empty composer is one row with nothing after the marker but the
/// placeholder, right over its lower rule: should that be a draft after all, it is one line, which
/// the clear takes. With no stash held the placeholder gets Ctrl+S, which does nothing there.
pub fn model_switch_input<S: AsRef<str>>(rows: &[S]) -> SwitchInput {
    let row = |i: usize| rows[i].as_ref();
    let Some(composer) = composer_row(rows) else { return SwitchInput::Refuse };
    let Some(note) = composer.checked_sub(2) else { return SwitchInput::Refuse };
    let nothing = row(composer).trim_start_matches('❯').trim().is_empty();
    let held = row(note).trim_end().ends_with(STASH_NOTE);
    match (nothing, held) {
        (false, false) => SwitchInput::Stash,
        _ if is_empty_at(rows, composer) => SwitchInput::Clear,
        _ => SwitchInput::Refuse,
    }
}

/// Whether the composer in row `at` is empty, and no taller than that row.
fn is_empty_at<S: AsRef<str>>(rows: &[S], at: usize) -> bool {
    let shown = rows[at].as_ref().trim_start_matches('❯').trim();
    let empty = shown.is_empty() || shown.starts_with(PLACEHOLDER);
    empty && rows.get(at + 1).is_some_and(|below| is_rule(below.as_ref()))
}

/// Whether Claude Code's composer on the screen's `rows` holds a prompt not sent yet.
pub fn has_unsent<S: AsRef<str>>(rows: &[S]) -> bool {
    composer_row(rows).is_some_and(|at| !is_empty_at(rows, at))
}

/// The keys that take `text` out of Claude Code's composer again, where the screen's `rows` show that
/// it has just this in it: wrapped as it may be, all of it in sight, and no more lines than the keys
/// take ([`CLEAR_COMPOSER`]).
pub fn takes_back<S: AsRef<str>>(rows: &[S], text: &str) -> Option<&'static str> {
    let row = |i: usize| rows[i].as_ref();
    let at = composer_row(rows)?;
    let low = (at + 1..rows.len()).find(|&i| is_frame(row(i)))?;
    if low - at > 6 || row(low).contains('↓') {
        return None;
    }
    let letters = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let first = letters(row(at).trim_start_matches('❯'));
    let shown = (at + 1..low).fold(first, |all, i| all + &letters(row(i)));
    (!shown.is_empty() && shown == letters(text)).then_some(CLEAR_COMPOSER)
}

/// Where Claude Code's composer is on the screen's `rows`: the lowest row that starts with its
/// marker `❯`, right under a rule, with nothing below it but its own rows and Claude's footer.
/// `None` while it is not there: a dialog in its place (its pick is indented), Bash mode (`!`), a
/// draft whose first row is scrolled away, or no Claude at all. What types a line into a pane looks
/// for it too (#510): a Pulse line is output any program can print.
///
/// Claude indents everything under its marker (the draft's further rows, the footer below the
/// lower rule), so a row that starts in the first column below it is someone else's: the shell's
/// prompt after Claude ended without a word (a crash, a kill, #571), drawn under its last frame.
pub fn composer_row<S: AsRef<str>>(rows: &[S]) -> Option<usize> {
    under_rule(rows).filter(|&at| rows[at].as_ref().starts_with('❯'))
}

/// The first row on screen of what the user writes to Claude Code: its composer's, in Bash mode
/// (`!` for the marker) and in a draft too tall for the composer as well. The marker of such a one
/// is scrolled away under `─── ↑ 3 more ───`, or in Claude's classic renderer the rule and the
/// marker are off the screen, which the draft fills down to the lower rule (2.1.358).
pub fn prompt_row<S: AsRef<str>>(rows: &[S]) -> Option<usize> {
    let row = |i: usize| rows[i].as_ref();
    // A dialog's rows stand further out than a draft's, but for its pick.
    let draft = |r: &str| r.starts_with("  ") && !r.trim_start().starts_with('❯');
    let fills = |low: &usize| {
        let all = (0..*low).all(|i| row(i).is_empty() || draft(row(i)) || i == 0 && marked(row(i)));
        *low > 0 && all && (low + 1..rows.len()).all(|i| is_claudes(row(i)))
    };
    let lower = || rows.iter().rposition(|r| is_frame(r.as_ref())).filter(fills).map(|_| 0);
    under_rule(rows).or_else(lower)
}

/// The first row of Claude Code's composer under its upper rule, with nothing of anyone else below.
fn under_rule<S: AsRef<str>>(rows: &[S]) -> Option<usize> {
    let row = |i: usize| rows[i].as_ref();
    let first = |&i: &usize| {
        let scrolled = row(i - 1).contains("↑ ") && is_claudes(row(i));
        is_frame(row(i - 1)) && (marked(row(i)) || scrolled)
    };
    let at = (1..rows.len()).rev().find(first)?;
    (at + 1..rows.len()).all(|i| is_claudes(row(i))).then_some(at)
}

/// Whether the composer's marker starts `row`, Bash mode's too.
fn marked(row: &str) -> bool {
    row.starts_with(['❯', '!'])
}

/// Whether `row` may be one of Claude Code's under its marker: a shell's starts further out.
fn is_claudes(row: &str) -> bool {
    row.is_empty() || row.starts_with(' ') || is_frame(row)
}

/// A rule over or under the composer, which may hold a text: the session's name (`/rename`), how
/// much of a tall draft is above or below.
fn is_frame(row: &str) -> bool {
    row.starts_with('─') && row.trim_end().ends_with('─')
}

fn is_rule(row: &str) -> bool {
    let r = row.trim();
    !r.is_empty() && r.chars().all(|c| c == '─')
}

/// A switch across families with history makes Claude Code ask first; Enter takes its focused
/// "Yes, switch to …".
pub const MODEL_SWITCH_CONFIRM_ANSWER: &str = "\r";
/// How long after a switch its question is watched for. Past it, nothing is typed: an idle
/// composer must never get a stray Enter.
pub const MODEL_SWITCH_CONFIRM_WINDOW_MS: u64 = 10_000;

/// All three must be on screen, so prose that only mentions the dialog does not count.
const CONFIRM_SIGNATURES: [&str; 3] = ["Switch model?", "1. Yes, switch to", "2. No, go back"];

/// Claude Code's toast when it brings a stashed draft back after the command (#286): no question
/// comes any more, and the draft drawn right after it must never be read as one. Not `Set model
/// to`: a resize or a short pane prints the transcript again, earlier switches included.
const DRAFT_BACK: &str = "Draft restored";

/// How much output the watch keeps (UTF-16 units).
const CONFIRM_BUFFER_MAX: usize = 8192;

/// Output as plain text: OSC, CSI and other escapes and every control character become a space,
/// and runs of spaces one. Claude Code draws the dialog with cursor moves between its words.
fn plain_terminal_text(raw: &str) -> String {
    const ESC: char = '\u{1b}';
    let mut s: Vec<char> = raw.chars().collect();
    // One pass per kind, in this order: OSC (possibly unterminated at the buffer's edge).
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == ESC && s.get(i + 1) == Some(&']') {
            i += 2;
            while i < s.len() && s[i] != '\u{7}' && s[i] != ESC {
                i += 1;
            }
            if s.get(i) == Some(&'\u{7}') {
                i += 1;
            } else if s.get(i) == Some(&ESC) && s.get(i + 1) == Some(&'\\') {
                i += 2;
            }
            out.push(' ');
        } else {
            out.push(s[i]);
            i += 1;
        }
    }
    s = out;
    // CSI: colours, cursor moves, positioning.
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == ESC && s.get(i + 1) == Some(&'[') {
            let mut j = i + 2;
            while j < s.len() && (s[j].is_ascii_digit() || s[j] == ';' || s[j] == '?') {
                j += 1;
            }
            if s.get(j).is_some_and(char::is_ascii_alphabetic) {
                out.push(' ');
                i = j + 1;
                continue;
            }
        }
        out.push(s[i]);
        i += 1;
    }
    s = out;
    // Any other escape and the character after it.
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == ESC && i + 1 < s.len() {
            out.push(' ');
            i += 2;
        } else {
            out.push(s[i]);
            i += 1;
        }
    }
    // Stray control characters, line breaks included; then one space for a run of them.
    let mut text = String::with_capacity(out.len());
    for c in out {
        let c = if c <= '\u{1f}' || c == '\u{7f}' { ' ' } else { c };
        if !(c == ' ' && text.ends_with(' ')) {
            text.push(c);
        }
    }
    text
}

/// Watches a pane's output for Claude Code's "Switch model?" question
/// (`createModelSwitchConfirmMatcher`): fed every chunk, it says yes once, on the chunk that
/// completes the question, and never again.
#[derive(Default)]
pub struct ConfirmMatcher {
    buf: String,
    done: bool,
}

impl ConfirmMatcher {
    pub fn feed(&mut self, chunk: &str) -> bool {
        if self.done {
            return false;
        }
        self.buf.push_str(chunk);
        let units: usize = self.buf.chars().map(char::len_utf16).sum();
        if units > CONFIRM_BUFFER_MAX {
            // The first character that keeps the rest within the window.
            let (over, mut dropped) = (units - CONFIRM_BUFFER_MAX, 0);
            let cut = self.buf.char_indices().find(|(_, c)| {
                let keep = dropped >= over;
                dropped += c.len_utf16();
                keep
            });
            self.buf.drain(..cut.map_or(self.buf.len(), |(i, _)| i));
        }
        let text = plain_terminal_text(&self.buf);
        if text.contains(DRAFT_BACK) {
            self.done = true;
            return false;
        }
        if !CONFIRM_SIGNATURES.iter().all(|s| text.contains(s)) {
            return false;
        }
        self.done = true;
        true
    }
}

/// The families a reported model belongs to, `opusplan` before `opus`: a substring test would
/// take it for plain Opus.
const FAMILIES: [(&str, &str); 5] = [
    ("opusplan", "Opusplan"),
    ("opus", "Opus"),
    ("sonnet", "Sonnet"),
    ("haiku", "Haiku"),
    ("fable", "Fable"),
];

/// The label of a model the hook reported (`labelForModel`): the family, `(1M)` for the
/// long-context variant, else the id as it came. `None` for nothing.
pub fn label_for_model(reported: &str) -> Option<String> {
    let s = reported.trim();
    if s.is_empty() {
        return None;
    }
    let lower = s.to_lowercase();
    let context = if lower.contains("[1m]") { " (1M)" } else { "" };
    let family = FAMILIES.iter().find(|(needle, _)| lower.contains(needle));
    Some(match family {
        Some((_, label)) => format!("{label}{context}"),
        None => s.to_owned(),
    })
}

/// What a pane's Claude account has used of its plan, the week's and the five hours' share, either
/// alone: "week 61% · 5 h 80%". `None` when the status carries neither.
pub fn plan_readout(wk: Option<u8>, s5: Option<u8>) -> Option<String> {
    let parts = [wk.map(|w| format!("week {w}%")), s5.map(|s| format!("5 h {s}%"))];
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(" \u{b7} "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use SwitchInput::{Clear, Refuse, Stash};

    /// Claude Code's "Switch model?" dialog as it renders on the wire, captured verbatim from
    /// Claude Code 2.1.207 under ConPTY: words apart by cursor moves (ESC[1C), lines by absolute
    /// positioning, not by spaces.
    const DIALOG_FRAME: &str = concat!(
        "\u{1b}[38;2;136;136;136m────────────────────────────────",
        "\u{1b}[1m\u{1b}[27;3HSwitch\u{1b}[1Cmodel?\u{1b}[38;2;153;153;153m\u{1b}[22m",
        "\u{1b}[28;3HYour\u{1b}[1Cnext\u{1b}[1Cresponse\u{1b}[1Cwill\u{1b}[1Cbe\u{1b}[1Cslower",
        "\u{1b}[1Cand\u{1b}[1Cuse\u{1b}[1Cmore\u{1b}[1Ctokens\u{1b}[m",
        "\u{1b}[30;3HThis\u{1b}[1Cconversation\u{1b}[1Cis\u{1b}[1Ccached\u{1b}[1Cfor\u{1b}[1Cthe",
        "\u{1b}[1Ccurrent\u{1b}[1Cmodel.",
        "\u{1b}[1CSwitching\u{1b}[1Cto\u{1b}[1m\u{1b}[1CSonnet\u{1b}[1C5\u{1b}[22m\u{1b}[1Cmeans",
        "\u{1b}[1Cthe\u{1b}[1Cfull\u{1b}[1Chistory",
        "\u{1b}[1Cgets\u{1b}[1Cre-read\u{1b}[1Con\u{1b}[1Cyour\u{1b}[31;3Hnext\u{1b}[1Cmessage.",
        "\u{1b}[38;2;177;185;249m\u{1b}[33;3H>\u{1b}[38;2;153;153;153m\u{1b}[1C1.",
        "\u{1b}[38;2;177;185;249m\u{1b}[1CYes,\u{1b}[1Cswitch\u{1b}[1Cto\u{1b}[1CSonnet\u{1b}[1C5",
        "\u{1b}[38;2;153;153;153m\u{1b}[34;5H2.\u{1b}[m\u{1b}[1CNo,\u{1b}[1Cgo\u{1b}[1Cback",
    );

    /// A direct switch (same family, or no history), captured the same way: the "Set model to
    /// …" line, no question.
    const DIRECT_SWITCH_FRAME: &str = concat!(
        "\r\n \u{1b}[1C⏺\u{1b}[m\u{1b}[2CSet\u{1b}[1Cmodel\u{1b}[1Cto\u{1b}[1m\u{1b}[1COpus",
        "\u{1b}[1C4.8\u{1b}[22m\u{1b}[1Cand\u{1b}[1Csaved\u{1b}[1Cas\u{1b}[1Cyour\u{1b}[1Cdefault",
        "\u{1b}[1Cfor\u{1b}[1Cnew\u{1b}[1Csessions",
    );

    #[test]
    fn the_choices_offer_the_aliases_and_their_long_context_variants() {
        let aliases: Vec<&str> = MODEL_CHOICES.iter().map(|c| c.alias).collect();
        for a in ["default", "opus", "sonnet", "haiku", "opus[1m]", "sonnet[1m]", "best"] {
            assert!(aliases.contains(&a), "{a}");
        }
    }

    #[test]
    fn a_switch_clears_the_composer_before_the_command() {
        // Without the clear, `/model …` joined a half-written prompt and the whole line went out.
        // In every case, so one Enter goes out, after the command.
        for input in [Stash, Clear] {
            let typed = model_switch_sequence("opus", input).unwrap();
            assert!(typed.ends_with(&format!("{CLEAR_COMPOSER}/model opus\r")), "{input:?}");
            assert_eq!(typed.matches('\r').count(), 1, "{input:?}");
        }
        // To the line's end, then six lines' worth forwards and backwards.
        let keys = |c: char| CLEAR_COMPOSER.matches(c).count();
        assert_eq!(CLEAR_COMPOSER.chars().next(), Some('\u{5}'));
        assert_eq!((keys('\u{b}'), keys('\u{15}'), CLEAR_COMPOSER.len()), (6, 12, 19));
    }

    #[test]
    fn a_switch_stays_short_enough_to_be_read_as_keys() {
        // Claude Code 2.1.319 took a write of 79 bytes for a paste: no key ran, no Enter (#286).
        let typed = |c: &ModelChoice| model_switch_sequence(c.alias, Stash).unwrap().len();
        assert!(MODEL_CHOICES.iter().map(typed).max().unwrap() <= 48);
    }

    #[test]
    fn a_draft_is_stashed_first_and_a_refused_switch_types_nothing() {
        let s = |input| model_switch_sequence("opus", input);
        assert_eq!(s(Stash), Some(format!("\u{13}{CLEAR_COMPOSER}/model opus\r")));
        assert_eq!(s(Clear), Some(format!("{CLEAR_COMPOSER}/model opus\r")));
        assert_eq!(s(Refuse), None);
    }

    /// The bottom of Claude Code 2.1.319's screen under ConPTY, 120 columns, trailing blanks cut
    /// (#286): its note row, the composer between two rules, the footer.
    fn bottom(note: &str, composer: &[&str]) -> Vec<String> {
        let rule = "─".repeat(120);
        let mut rows = vec!["● ok".to_owned(), String::new(), format!("{note:>120}"), rule.clone()];
        rows.extend(composer.iter().map(|r| r.to_string()));
        rows.extend([rule, "  ⏵⏵ auto mode on (shift+tab to cycle)".to_owned(), String::new()]);
        rows
    }

    #[test]
    fn a_draft_with_no_stash_held_is_stashed_first() {
        let input = |note, composer: &[&str]| model_switch_input(&bottom(note, composer));
        assert_eq!(input("", &["❯ my draft"]), Stash);
        assert_eq!(input("Draft restored", &["❯ draft one"]), Stash);
        assert_eq!(input("Ctrl+Y to paste deleted text", &["❯ x"]), Stash);
        // A draft over several rows, or taller than the composer, which shows only part of it.
        let two = ["❯ draft three is a longer line that will wrap in", "  a narrow pane for sure"];
        assert_eq!(input("", &two), Stash);
        assert_eq!(input("", &["❯ tall7", "  tall8", "  tall9"]), Stash);
        // The placeholder: Ctrl+S on an empty composer with no stash does nothing.
        assert_eq!(input("", &["❯ Try \"how do I log an error?\""]), Stash);
    }

    #[test]
    fn an_empty_composer_is_cleared_without_ctrl_s() {
        // Ctrl+S there could only bring back a stash this read missed.
        assert_eq!(model_switch_input(&bottom("", &["❯"])), Clear);
        assert_eq!(model_switch_input(&bottom("", &["❯  "])), Clear);
        assert_eq!(model_switch_input(&bottom("› stashed", &["❯"])), Clear);
        // The placeholder, with a stash held too: Claude Code switches and brings the stash back.
        let placeholder = ["❯ Try \"how do I log an error?\""];
        assert_eq!(model_switch_input(&bottom("› stashed", &placeholder)), Clear);
    }

    #[test]
    fn a_draft_beside_a_held_stash_is_refused() {
        let input = |note, composer: &[&str]| model_switch_input(&bottom(note, composer));
        let notes = "◐ medium · /effort · › stashed";
        assert_eq!(input(notes, &["❯ second text"]), Refuse);
        assert_eq!(input("Draft restored · › stashed", &["❯ x"]), Refuse);
        // During a turn: its spinner is above the note row.
        let mut turn = bottom(notes, &["❯ draft during turn"]);
        turn[1] = "✶ Tomfoolering…".into();
        assert_eq!(model_switch_input(&turn), Refuse);
        // 14 columns: the note keeps its row.
        let rule = "─".repeat(14);
        let narrow = ["   › stashed", rule.as_str(), "❯ draft", rule.as_str()];
        assert_eq!(model_switch_input(&narrow), Refuse);
        // On more than one row nothing proves the placeholder.
        assert_eq!(input("› stashed", &["❯ Try \"x\"", "  and more"]), Refuse);
        // Rows do not tell lines: a tall draft scrolls in the composer.
        assert_eq!(input("› stashed", &["❯ tall7", "  tall8", "  tall9"]), Refuse);
        assert_eq!(input("› stashed", &["❯", "  second line"]), Refuse);
        // A short pane: the composer shows at least three rows, the cursor's an empty one (12
        // rows), or its lower rule is off screen (10 and 8 rows).
        assert_eq!(input("› stashed", &["❯ n7", "  n8", ""]), Refuse);
        let (note, rule) = (format!("{:>30}", "› stashed"), "─".repeat(30));
        let cut = ["", note.as_str(), rule.as_str(), "❯"];
        assert_eq!(model_switch_input(&cut), Refuse);
        assert_eq!(input("", &["❯", "  second line"]), Refuse);
    }

    /// #510: what a line is typed into only while it is there, below its rule.
    #[test]
    fn a_prompt_not_sent_yet_is_told_from_an_empty_composer() {
        let unsent = |composer: &[&str]| has_unsent(&bottom("", composer));
        assert!(unsent(&["❯ fix the login"]) && unsent(&["❯ ", "  a second line"]));
        assert!(!unsent(&["❯ "]) && !unsent(&["❯ Try \"how do I log an error?\""]));
        assert!(!has_unsent(&["❯ git status", "  ⎿  clean"]), "no composer");
    }

    /// WHEN a text of the app's is to leave the composer again THEN only where it is all that stands
    /// there, also over several rows.
    #[test]
    fn only_what_stands_there_alone_is_taken_back() {
        let back = |composer: &[&str], text: &str| takes_back(&bottom("", composer), text);
        let text = "Checkout: Take the second of them";
        assert_eq!(back(&["❯ Checkout: Take the second of them"], text), Some(CLEAR_COMPOSER));
        assert!(back(&["❯ Checkout: Take the", "  second of them"], text).is_some());
        for other in [
            &["❯ Checkout: Take the second of them, please"][..],
            &["❯ Please. Checkout: Take the second of them"],
            &["❯ Checkout: Take the second of them", "  Now"],
            &["❯ Checkout: Take the"],
            &["❯ "],
            &["! Checkout: Take the second of them"],
        ] {
            assert_eq!(back(other, text), None, "{other:?}");
        }
        assert_eq!(back(&["❯ "], " "), None);
        let seven = ["❯ a", "  a", "  a", "  a", "  a", "  a", "  a"];
        assert_eq!(back(&seven, "aaaaaaa"), None, "more than the keys take");
    }

    #[test]
    fn the_composer_is_the_lowest_marked_row_under_a_rule() {
        assert_eq!(composer_row(&bottom("", &["❯ my draft", "  more"])), Some(4));
        assert_eq!(composer_row(&bottom("› stashed", &["❯"])), Some(4));
        let shell = ["user@box:~$ printf '\\e]777;trunkr;{\"k\":\"ready\"}\\a'", "user@box:~$"];
        assert_eq!(composer_row(&shell), None);
        assert_eq!(composer_row(&["❯ git status", "  ⎿  clean", "❯ "]), None, "no rule");
        assert_eq!(composer_row(&bottom("", &["! ls"])), None, "Bash mode");
    }

    /// Claude Code 2.1.358: the rule over the composer holds the session's name.
    #[test]
    fn a_named_session_has_a_composer_too() {
        let named = |composer: &[&str]| {
            let mut rows = bottom("", composer);
            rows[3] = format!("{} my-session ─", "─".repeat(107));
            rows
        };
        assert_eq!(composer_row(&named(&["❯ my draft", "  more"])), Some(4));
        assert_eq!(model_switch_input(&named(&["❯ my draft"])), Stash);
        assert_eq!(model_switch_input(&named(&["❯"])), Clear);
        assert!(has_unsent(&named(&["❯ my draft"])) && !has_unsent(&named(&["❯ "])));
        assert_eq!(composer_row(&named(&["❯ my draft", "$ "])), None, "a shell's under it");
    }

    /// Where the user writes: Bash mode and a tall draft too, no question of Claude Code's.
    #[test]
    fn the_prompt_is_there_in_bash_mode_and_in_a_tall_draft_too() {
        assert_eq!(prompt_row(&bottom("", &["❯ my draft", "  more"])), Some(4));
        assert_eq!(prompt_row(&bottom("", &["! echo one", "  echo two"])), Some(4));
        let rule = |text: &str| format!("─── {text} {}", "─".repeat(60));
        let mut tall = bottom("", &["", "  x", "  ──────", "  last"]);
        assert_eq!(prompt_row(&tall), None, "nothing says that this is a draft");
        tall[3] = rule("↑ 1 more");
        assert_eq!((prompt_row(&tall), composer_row(&tall)), (Some(4), None));
        tall[8] = rule("↓ 2 more");
        assert_eq!(prompt_row(&tall), Some(4), "scrolled up again");
        tall.push("user@box:~$ ".into());
        assert_eq!(prompt_row(&tall), None, "a shell's prompt under it");
        // The classic renderer: the draft fills the screen, its marker still there or gone.
        let low = "─".repeat(60);
        let fills = |rows: &[&str]| {
            let all = [rows, &[low.as_str(), "  ? for shortcuts", ""]].concat();
            assert_eq!(composer_row(&all), None, "nothing is typed for the user there");
            prompt_row(&all)
        };
        assert_eq!(fills(&["❯ one", "", "  two"]), Some(0));
        assert_eq!(fills(&["", "  two", "    three"]), Some(0));
        assert_eq!(fills(&["  text", " Do you want to proceed?", " ❯ 1. Yes"]), None);
        assert_eq!(fills(&["  text", "  ❯ 1. Yes", "    2. No"]), None);
        assert_eq!(fills(&["● ok", "", "  text"]), None);
        assert_eq!(fills(&[]), None);
        // Its permission prompt.
        let question = [" Bash command", "", " Do you want to proceed?", " ❯ 1. Yes", "   2. No"];
        assert_eq!(prompt_row(&bottom("", &question)), None);
        assert_eq!(prompt_row(&["! ls", "  ⎿  a.txt"]), None, "one that was sent");
        assert_eq!(prompt_row::<&str>(&[]), None);
    }

    /// #571: Claude ended without its SessionEnd hook, and the shell took the pane back under its
    /// last frame. That frame's composer is no place to type a line into.
    #[test]
    fn a_shell_prompt_under_claudes_last_frame_is_no_composer() {
        let after = |prompt: &str| [bottom("", &["❯ "]), vec![prompt.to_owned()]].concat();
        assert_eq!(composer_row(&after("user@box:~$ ")), None);
        assert_eq!(composer_row(&after("PS C:\\Users\\me> ")), None);
        let mut scrolled = after("user@box:~$ ");
        scrolled.remove(0);
        assert_eq!(composer_row(&scrolled), None, "a full screen moved up a row");
        // Its lower rule off a short screen: the shell's prompt is still below.
        assert_eq!(composer_row(&["─".repeat(30), "❯ ".into(), "$ ".into()]), None);
        // Claude's own rows under the marker keep it: a draft's further rows, the footer.
        let footer = [bottom("", &["❯ draft", "  more"]), vec!["  ? for shortcuts".into()]];
        assert_eq!(composer_row(&footer.concat()), Some(4));
    }

    #[test]
    fn stashed_anywhere_else_on_screen_is_no_stash() {
        let above = ["❯ git stash", "  ⎿  › stashed", "› stashed"].map(String::from);
        let rows = [above.to_vec(), bottom("", &["❯ my draft"])].concat();
        assert_eq!(model_switch_input(&rows), Stash);
    }

    #[test]
    fn without_its_composer_the_switch_is_refused() {
        // The "Switch model?" dialog in the composer's place: its pick is indented, and the
        // prompts above it in the transcript have no rule over them. Enter would answer it.
        let top = "▔".repeat(120);
        let dialog: [&str; 9] = [
            "● ok",
            "",
            "❯ /model sonnet",
            "  ⎿  › stashed",
            "",
            &top,
            "   Switch model?",
            "   ❯ 1. Yes, switch to Sonnet 5.5",
            "     2. No, go back",
        ];
        assert_eq!(model_switch_input(&dialog), Refuse);
        // Bash mode (2.1.321): `!` for the marker, so what is left could run as a command.
        let bash = bottom("◐ medium · /effort", &["! echo leftover"]);
        assert_eq!(model_switch_input(&bash), Refuse);
        assert_eq!(model_switch_input::<&str>(&[]), Refuse);
        assert_eq!(model_switch_input(&["❯ x"]), Refuse);
        assert_eq!(model_switch_input(&["─────", "❯ x"]), Refuse, "no row for the note");
        assert_eq!(model_switch_input(&["", "", "❯ x"]), Refuse, "no rule over it");
        assert_eq!(model_switch_input(&["", "─────", "❯"]), Refuse, "no rule under it");
    }

    #[test]
    fn the_dialog_is_found_whole_and_in_tiny_chunks_once() {
        assert!(ConfirmMatcher::default().feed(DIALOG_FRAME));
        let mut m = ConfirmMatcher::default();
        let chars: Vec<char> = DIALOG_FRAME.chars().collect();
        let hits = chars.chunks(3).filter(|c| m.feed(&c.iter().collect::<String>())).count();
        assert_eq!(hits, 1);
        let mut once = ConfirmMatcher::default();
        assert!(once.feed(DIALOG_FRAME));
        assert!(!once.feed(DIALOG_FRAME), "a repaint never answers twice");
    }

    #[test]
    fn a_direct_switch_or_prose_about_the_dialog_is_no_question() {
        assert!(!ConfirmMatcher::default().feed(DIRECT_SWITCH_FRAME));
        let prose = "The Switch model? dialog asks for confirmation before re-reading history.";
        assert!(!ConfirmMatcher::default().feed(prose));
        let mut m = ConfirmMatcher::default();
        assert!(!m.feed("Switch model? 1. Yes, switch to Sonnet 5"));
        assert!(m.feed("2. No, go back"), "all three parts, across chunks");
        let mut after_noise = ConfirmMatcher::default();
        assert!(!after_noise.feed("some earlier terminal noise\r\n"));
        assert!(after_noise.feed(DIALOG_FRAME));
    }

    #[test]
    fn an_earlier_switch_printed_again_still_lets_the_question_through() {
        // A resize or a short pane prints the transcript again before the dialog (#286).
        assert!(ConfirmMatcher::default().feed(&format!("{DIRECT_SWITCH_FRAME}{DIALOG_FRAME}")));
    }

    /// Claude Code 2.1.319 bringing a stashed draft back (#286): the toast, then the composer.
    const DRAFT_BACK_FRAME: &str = concat!(
        "\u{1b}[38;2;153;153;153m\u{1b}[36;105HDraft restored\u{1b}[38;2;136;136;136m\r\n",
        "────────────────────────────────\u{1b}[m❯ draft\u{1b}[1Cone\u{1b}[7m \u{1b}[27m",
    );

    #[test]
    fn after_the_draft_came_back_nothing_is_a_question() {
        // The draft, drawn right after its toast, could quote the dialog.
        let mut m = ConfirmMatcher::default();
        assert!(!m.feed(DRAFT_BACK_FRAME));
        assert!(!m.feed(DIALOG_FRAME));
        assert!(!ConfirmMatcher::default().feed(&format!("{DRAFT_BACK_FRAME}{DIALOG_FRAME}")));
    }

    #[test]
    fn the_watch_keeps_only_the_recent_output() {
        let mut m = ConfirmMatcher::default();
        assert!(!m.feed("Switch model? 1. Yes, switch to Sonnet 5 "));
        assert!(!m.feed(&"x".repeat(CONFIRM_BUFFER_MAX)));
        assert!(!m.feed("2. No, go back"), "the title fell out of the window");
    }

    #[test]
    fn the_answer_and_the_window_are_bounded() {
        assert_eq!(MODEL_SWITCH_CONFIRM_ANSWER, "\r");
        assert!((5_000..=30_000).contains(&MODEL_SWITCH_CONFIRM_WINDOW_MS));
    }

    #[test]
    fn a_reported_model_reads_as_its_family() {
        let l = |s: &str| label_for_model(s);
        assert_eq!(l("claude-opus-4-8").as_deref(), Some("Opus"));
        assert_eq!(l("claude-sonnet-5").as_deref(), Some("Sonnet"));
        assert_eq!(l("claude-haiku-4-5").as_deref(), Some("Haiku"));
        assert_eq!(l("claude-opus-4-9").as_deref(), Some("Opus"));
        assert_eq!(l("opus").as_deref(), Some("Opus"));
        assert_eq!(l("claude-opus-4-8[1m]").as_deref(), Some("Opus (1M)"));
        assert_eq!(l("sonnet[1m]").as_deref(), Some("Sonnet (1M)"));
        assert_eq!(l("opusplan").as_deref(), Some("Opusplan"));
        assert_eq!(l("  some-future-model ").as_deref(), Some("some-future-model"));
        assert_eq!(l(""), None);
        assert_eq!(l("   "), None);
    }

    #[test]
    fn the_plan_readout_names_the_limits_it_knows() {
        assert_eq!(plan_readout(None, None), None);
        assert_eq!(plan_readout(Some(61), Some(80)).as_deref(), Some("week 61% · 5 h 80%"));
        assert_eq!(plan_readout(Some(61), None).as_deref(), Some("week 61%"));
        assert_eq!(plan_readout(None, Some(95)).as_deref(), Some("5 h 95%"));
    }
}
