//! What reads an SSH pane's output: the stored-password auto-answer for when `SSH_ASKPASS` cannot
//! be used, the guard that types the "On connect" / run-on-open command once the remote shell rests
//! at a prompt, and the matchers both share. Pure state machines: the caller feeds output chunks,
//! the user's writes and the clock, and does the writing.
//!
//! The threat model for the password: it is written at most once, and only while the session still
//! looks pre-authentication. Any sign of a session (too much output, a `Last login:` line, a
//! resting shell prompt, the user typing, the time) disarms it for good. Every heuristic fails
//! safe: a wrong disarm only means the user types the password.

use crate::askpass::{matches_password_prompt, passphrase_prompts};
use crate::js::js_space;
use crate::shell::start_command_lines;
use crate::ssh::{NO_FOLDER_MARKER, NO_SETTINGS_MARKER, REATTACH_MARKER};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use zeroize::Zeroizing;

/// How long ssh's own prompt may still be answered after the first visible output (or the
/// host-key answer): it bounds the gap before the prompt, not the whole setup (#106).
pub const AUTOFILL_TTL_MS: u64 = 10_000;
/// From the spawn, the longest the decrypted password is held at all.
pub const AUTOFILL_CONNECT_CAP_MS: u64 = 120_000;
/// Host-key lines and a banner fit in this much visible output; more is a session already.
pub const AUTOFILL_MAX_PREAUTH_CHARS: usize = 4096;
/// How long an armed init guard waits for the next resting prompt (`SSH_INIT_CAP_MS`).
pub const INIT_CAP_MS: u64 = 120_000;

/// How much of the output the guards keep to match on (`TAIL_KEEP`), in characters.
const TAIL_KEEP: usize = 256;

const ESC: char = '\u{1b}';
const BEL: char = '\u{7}';

/// The length of `s` as JavaScript's `.length` counts it: UTF-16 units, so an emoji is 2.
fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// The end of `s` at most `units` UTF-16 units long (`.slice(-units)`), whole characters only:
/// a pair JavaScript would cut in half is left out.
fn js_tail(s: &str, units: usize) -> &str {
    let mut kept = 0;
    let mut start = s.len();
    for (i, c) in s.char_indices().rev() {
        kept += c.len_utf16();
        if kept > units {
            break;
        }
        start = i;
    }
    &s[start..]
}

/// The last `TAIL_KEEP` UTF-16 units of `s`.
fn tail(s: &str) -> String {
    js_tail(s, TAIL_KEEP).to_owned()
}

/// Removes terminal control sequences, so the matchers see only the visible text (Windows' ConPTY
/// interleaves a prompt with cursor moves and a window title, #45): OSC (`ESC ] … BEL` or `ESC \`),
/// CSI (`ESC [ params intermediates final`), charset designators (`ESC ( x`) and the other two-byte
/// escapes.
pub fn strip_terminal_noise(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        match (chars[i] == ESC).then(|| sequence_len(&chars[i..])).flatten() {
            Some(len) => i += len,
            None => {
                out.push(chars[i]);
                i += 1;
            }
        }
    }
    out
}

/// The length of the control sequence at the start of `s` (which starts with ESC), if one is.
fn sequence_len(s: &[char]) -> Option<usize> {
    let next = *s.get(1)?;
    // OSC: everything up to BEL or ESC \, with no other ESC or BEL inside.
    if next == ']' {
        let body = s[2..].iter().position(|&c| c == BEL || c == ESC);
        if let Some(at) = body {
            let end = 2 + at;
            if s[end] == BEL {
                return Some(end + 1);
            }
            if s.get(end + 1) == Some(&'\\') {
                return Some(end + 2);
            }
        }
        // Unterminated (or cut by another ESC): the two bytes go as a bare escape, below.
    }
    if next == '[' {
        let mut i = 2;
        while s.get(i).is_some_and(|c| "0123456789;?<>=!".contains(*c)) {
            i += 1;
        }
        while s.get(i).is_some_and(|c| (' '..='/').contains(c)) {
            i += 1;
        }
        if s.get(i).is_some_and(|c| ('@'..='~').contains(c)) {
            return Some(i + 1);
        }
    }
    if "()#".contains(next) && s.get(2).is_some_and(char::is_ascii_alphanumeric) {
        return Some(3);
    }
    let fe = ('@'..='Z').contains(&next) || ('\\'..='_').contains(&next) || "=><".contains(next);
    fe.then_some(2)
}

/// Whether a write to the pty is a report the terminal sends by itself, not the user typing
/// (`isTerminalAutoReply`): a focus report, a cursor-position report, DSR ok, or a DA answer,
/// as the whole write. Strict on purpose: a server can make the terminal answer a query it
/// plants, so anything looser would let it keep the guard armed.
pub fn is_terminal_auto_reply(bytes: &str) -> bool {
    let Some(rest) = bytes.strip_prefix("\u{1b}[") else { return false };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if rest == "I" || rest == "O" || rest == "0n" {
        return true;
    }
    if let Some(pos) = rest.strip_suffix('R') {
        return pos.split_once(';').is_some_and(|(r, c)| digits(r) && digits(c));
    }
    if let Some(da) = rest.strip_suffix('c') {
        let params = da.strip_prefix('?').or_else(|| da.strip_prefix('>'));
        return params.is_some_and(|p| p.bytes().all(|b| b.is_ascii_digit() || b == b';'));
    }
    false
}

/// A resting shell prompt: a prompt character, then only spaces or tabs, no line break after.
fn shell_prompt_tail(visible: &str) -> bool {
    let t = visible.trim_end_matches([' ', '\t']);
    t.ends_with(['$', '#', '%', '>', '❯'])
}

/// sshd prints `Last login:` only after a successful login.
fn post_login_marker(visible: &str) -> bool {
    let lower = visible.to_lowercase();
    lower.starts_with("last login: ")
        || lower.contains("\rlast login: ")
        || lower.contains("\nlast login: ")
}

/// ssh's host-key question, maybe with the start of a `yes` or `no` after it. ssh echoes what is
/// typed there, so nothing else counts (#556): a password typed there would be on screen.
fn host_key_question(visible: &str) -> bool {
    let t = visible.trim_end_matches(js_space);
    let start = t.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let typed = t[start.len()..].to_ascii_lowercase();
    if !("yes".starts_with(&typed) || "no".starts_with(&typed)) {
        return false;
    }
    let t = start.trim_end_matches(js_space);
    let Some(t) = t.strip_suffix(")?") else { return false };
    let lower = t.to_ascii_lowercase();
    let Some(at) = lower.rfind("(yes/no") else { return false };
    !t[at + "(yes/no".len()..].contains([')', '\r', '\n'])
}

/// ssh's question for a key's passphrase, not the account's password, also where a drive's colon
/// cuts it for [`matches_password_prompt`].
fn passphrase_question(visible: &str) -> bool {
    let line = visible.rsplit(['\r', '\n']).next().unwrap_or_default();
    let prompt = line.trim_end_matches([' ', '\t']).ends_with(':');
    prompt && line.to_ascii_lowercase().contains("passphrase")
}

/// The last non-empty visible line of an output tail, at most 200 characters: where ssh prints
/// why it ended ("Connection timed out", "Permission denied …", #108).
pub fn last_visible_line(tail: &str) -> Option<String> {
    let visible = strip_terminal_noise(tail);
    let line =
        visible.split(['\r', '\n']).map(|l| l.trim_matches(js_space)).rfind(|l| !l.is_empty())?;
    // `.slice(0, 200)`, whole characters.
    let mut units = 0;
    let mut end = line.len();
    for (i, c) in line.char_indices() {
        units += c.len_utf16();
        if units > 200 {
            end = i;
            break;
        }
    }
    Some(line[..end].to_owned())
}

/// Whether the output is that of a session: a line of this app's own script on the server, the
/// greeting of a login, or a shell at its prompt. ssh says none of it before the login is through; a
/// server can only claim it of itself.
pub fn logged_in(tail: &str) -> bool {
    let visible = strip_terminal_noise(tail);
    let mut lines = visible.split(['\r', '\n']);
    lines.any(|line| line.starts_with("[Trunkr] ") || line.starts_with("Last login: "))
        || shell_prompt_tail(&visible)
}

/// Whether the output ends with the user leaving tmux, whose session runs on: tmux says so, and ssh
/// has a line of its own after it. With no line break before it: tmux clears the screen first.
pub fn left_tmux(tail: &str) -> bool {
    let visible = strip_terminal_noise(tail);
    let lines = visible.split(['\r', '\n']).rev().filter(|line| !line.trim().is_empty());
    lines.take(2).any(|line| line.contains("[detached (from session "))
}

/// The stored-password auto-answer of one ssh pane (`SshAutofillState`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Autofill {
    /// The last output, raw: a control sequence cut at a chunk boundary rejoins the next chunk.
    tail: String,
    /// Visible output since the spawn, in characters.
    chars: usize,
    /// Visible output was seen: only from then on does the window run (#106).
    saw_output: bool,
    /// The password went out: done.
    pub answered: bool,
    /// Gave up: done.
    pub disarmed: bool,
    /// The profile's key file, its path as this machine spells it: ssh's passphrase question
    /// for it is answered too, as askpass does. Another key's is the user's to answer.
    pub key: Option<String>,
}

/// What an output chunk asks of the caller.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AutofillStep {
    /// Write the password and Enter now.
    pub answer: bool,
    /// Start the window over: this was the first visible output.
    pub restart_ttl: bool,
}

impl Autofill {
    pub fn done(&self) -> bool {
        self.answered || self.disarmed
    }

    /// One chunk of output, `elapsed_ms` after the window last (re)started.
    pub fn on_output(&mut self, chunk: &str, elapsed_ms: u64) -> AutofillStep {
        if self.done() {
            return AutofillStep::default();
        }
        let visible_chunk = strip_terminal_noise(chunk);
        let first_output = !self.saw_output && !visible_chunk.trim_matches(js_space).is_empty();
        if self.saw_output && elapsed_ms >= AUTOFILL_TTL_MS {
            self.disarmed = true;
            return AutofillStep::default();
        }
        let scan = format!("{}{chunk}", self.tail);
        self.tail = tail(&scan);
        self.chars += js_len(&visible_chunk);
        self.saw_output |= first_output;
        let clean = strip_terminal_noise(&scan);
        let clean_tail = tail(&clean);
        if self.chars > AUTOFILL_MAX_PREAUTH_CHARS || post_login_marker(&clean) {
            self.disarmed = true;
            return AutofillStep::default();
        }
        let own_key = self.key.as_deref().is_some_and(|key| own_key_question(&clean_tail, key));
        if own_key || (matches_password_prompt(&clean_tail) && !passphrase_question(&clean_tail)) {
            self.answered = true;
            return AutofillStep { answer: true, restart_ttl: false };
        }
        if shell_prompt_tail(&clean_tail) {
            self.disarmed = true;
            return AutofillStep::default();
        }
        AutofillStep { answer: false, restart_ttl: first_output }
    }

    /// The user typed (an auto-reply is filtered out before): that disarms, except an answer to
    /// the host-key or a passphrase question, which keeps it and restarts the window. Returns
    /// that restart.
    pub fn on_user_input(&mut self) -> bool {
        if self.done() {
            return false;
        }
        if answered_by_hand(&strip_terminal_noise(&self.tail)) {
            return true;
        }
        self.disarmed = true;
        false
    }

    /// The window ran out, `since_spawn_ms` after the spawn: whether it may run once more (a
    /// still silent connection, or the user reading a host key or typing a passphrase), within
    /// the connect cap.
    pub fn on_ttl_expiry(&self, since_spawn_ms: u64) -> bool {
        if self.done() || since_spawn_ms >= AUTOFILL_CONNECT_CAP_MS {
            return false;
        }
        !self.saw_output || answered_by_hand(&strip_terminal_noise(&self.tail))
    }
}

/// Whether the output rests on ssh's passphrase question for `key`, its separators mixed or not
/// (Windows' ssh prints `~/.ssh/id` as `C:\Users\u/.ssh/id`) and on Windows in any case, as
/// askpass compares it. The spaces after it may arrive as cursor moves.
fn own_key_question(visible: &str, key: &str) -> bool {
    let fold = |p: &str| {
        let p = p.trim_end_matches([' ', '\t']).replace('/', "\\");
        if cfg!(windows) { p.to_lowercase() } else { p }
    };
    let line = fold(visible.rsplit(['\r', '\n']).next().unwrap_or_default());
    passphrase_prompts(key).iter().any(|p| fold(p.as_str()) == line)
}

/// A question before the login that the user answers here: the password's prompt still comes.
fn answered_by_hand(visible: &str) -> bool {
    host_key_question(visible) || passphrase_question(visible)
}

/// What is typed after login (`sshInitSteps`): all of the pane's own lines as one write when it
/// has any, else the profile's "On connect" line. The pane's replaces the profile's.
pub fn init_steps(profile_command: Option<&str>, pane_command: Option<&str>) -> Vec<String> {
    let lines = start_command_lines(pane_command);
    if !lines.is_empty() {
        return vec![lines.iter().map(|l| format!("{l}\r")).collect()];
    }
    profile_command.filter(|c| !c.is_empty()).map(|c| vec![format!("{c}\r")]).unwrap_or_default()
}

/// Types the init steps into an ssh pane, each at a resting shell prompt (`SshInitState`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InitGuard {
    tail: String,
    steps: Vec<String>,
    /// What to type instead where the server took no settings file for `claude`.
    plain: Option<Vec<String>>,
    /// A step went out: the next prompt counts only after a line break.
    needs_line: bool,
    /// The user typed, the session was re-attached, or its folder is not there: done.
    pub disarmed: bool,
}

impl InitGuard {
    pub fn new(steps: Vec<String>) -> InitGuard {
        InitGuard { steps, ..InitGuard::default() }
    }

    /// Nothing left to type, or given up.
    pub fn done(&self) -> bool {
        self.disarmed || self.steps.is_empty()
    }

    /// One chunk of output: the next step to write now, when the shell rests at a prompt.
    pub fn on_output(&mut self, chunk: &str) -> Option<String> {
        if self.done() {
            return None;
        }
        let scan = format!("{}{chunk}", self.tail);
        let visible = strip_terminal_noise(&scan);
        // Before the prompt: tmux repaints a re-attached session in the same chunk.
        let stops =
            |line: &str| [REATTACH_MARKER, NO_FOLDER_MARKER].iter().any(|m| line.starts_with(m));
        if visible.split(['\r', '\n']).any(stops) {
            self.tail.clear();
            self.disarmed = true;
            return None;
        }
        if visible.split(['\r', '\n']).any(|line| line.starts_with(NO_SETTINGS_MARKER)) {
            self.steps = self.plain.take().unwrap_or_else(|| std::mem::take(&mut self.steps));
        }
        let needs_line = self.needs_line && !visible.contains(['\r', '\n']);
        if needs_line || !shell_prompt_tail(&tail(&visible)) {
            self.tail = tail(&scan);
            self.needs_line = needs_line;
            return None;
        }
        self.tail.clear();
        self.needs_line = true;
        Some(self.steps.remove(0))
    }

    /// The user typed `data` (auto-replies filtered out before): that disarms, except while the
    /// output rests on a prompt answered by hand (host key, password, passphrase). At the host-key
    /// question only (part of) a `yes` or `no` answers it, also pasted at once (#556).
    pub fn on_user_input(&mut self, data: &str) {
        if self.done() {
            return;
        }
        let visible = strip_terminal_noise(&self.tail);
        let answer = data.trim_end_matches(['\r', '\n']).to_ascii_lowercase();
        let yes_no = "yes".contains(answer.as_str()) || "no".contains(answer.as_str());
        if !((host_key_question(&visible) && yes_no) || matches_password_prompt(&visible)) {
            self.disarmed = true;
        }
    }
}

/// Whether an ssh pane's connection goes to its target directly, as its `ssh -G` says: decided
/// off the spawn path, shared with the autofill. A jump host or a proxy command (also one the
/// user's ssh_config adds) prompts on the same terminal with a prompt that looks like the
/// target's, so the password is only typed once the route is known to be direct: unknown at the
/// prompt means the user types it.
/// The default is unknown (0).
#[derive(Clone, Debug, Default)]
pub struct Route(Arc<AtomicU8>);

const ROUTE_DIRECT: u8 = 1;
const ROUTE_HOP: u8 = 2;

impl Route {
    /// A route already known to be direct (tests, and a caller that has checked).
    pub fn direct() -> Route {
        let route = Route::default();
        route.set_direct(true);
        route
    }

    /// The verdict: `true` only for a connection with no hop at all.
    pub fn set_direct(&self, direct: bool) {
        self.0.store(if direct { ROUTE_DIRECT } else { ROUTE_HOP }, Ordering::Release);
    }

    fn is_direct(&self) -> bool {
        self.0.load(Ordering::Acquire) == ROUTE_DIRECT
    }
}

/// Both guards of one ssh pane with their clocks. Times are ms of a monotonic clock the caller
/// keeps; it calls [`SshGuards::tick`] at [`SshGuards::next_deadline`], so the password is let go
/// on time even while the pane is silent.
#[derive(Default)]
pub struct SshGuards {
    autofill: Option<ArmedAutofill>,
    init: Option<ArmedInit>,
}

struct ArmedAutofill {
    state: Autofill,
    password: Zeroizing<String>,
    route: Route,
    /// When the window last (re)started.
    armed_at: u64,
    spawn_at: u64,
    ttl_at: u64,
}

struct ArmedInit {
    state: InitGuard,
    cap_at: u64,
}

impl SshGuards {
    /// A freshly spawned ssh pane at `now`: the stored password to answer its prompt with (none
    /// when askpass answers, or the user types it), its connection's [`Route`] and the profile's
    /// key file ([`Autofill::key`]), and the [`init_steps`] to type after login.
    pub fn new(
        password: Option<(Zeroizing<String>, Route, Option<String>)>,
        steps: Vec<String>,
        now: u64,
    ) -> SshGuards {
        let autofill = password.map(|(password, route, key)| ArmedAutofill {
            state: Autofill { key, ..Autofill::default() },
            password,
            route,
            armed_at: now,
            spawn_at: now,
            ttl_at: now + AUTOFILL_TTL_MS,
        });
        let init = (!steps.is_empty())
            .then(|| ArmedInit { state: InitGuard::new(steps), cap_at: now + INIT_CAP_MS });
        SshGuards { autofill, init }
    }

    /// `steps` are typed instead where the server says that it took no settings file for `claude`
    /// ([`NO_SETTINGS_MARKER`]): one that is named and not there keeps `claude` from starting.
    pub fn or_plain(mut self, steps: Vec<String>) -> SshGuards {
        if let Some(init) = &mut self.init {
            init.state.plain = Some(steps);
        }
        self
    }

    /// Nothing armed any more.
    pub fn is_idle(&self) -> bool {
        self.autofill.is_none() && self.init.is_none()
    }

    /// Whether the password is still held.
    pub fn holds_password(&self) -> bool {
        self.autofill.is_some()
    }

    /// Whether the init lines still wait for the login: until then the user's keys answered it.
    pub fn init_pending(&self) -> bool {
        self.init.is_some()
    }

    /// One chunk of output: what to write into the pty now, in order (the password and Enter,
    /// a step of the init lines).
    pub fn on_output(&mut self, chunk: &str, now: u64) -> Vec<Zeroizing<String>> {
        let mut writes = Vec::new();
        if let Some(a) = &mut self.autofill {
            let step = a.state.on_output(chunk, now.saturating_sub(a.armed_at));
            // Not known to be direct: the prompt may be a hop's, and the password is not typed.
            if step.answer && a.route.is_direct() {
                // ssh reads it with echo off: nothing is printed.
                writes.push(Zeroizing::new(format!("{}\r", a.password.as_str())));
            }
            if a.state.done() {
                self.autofill = None;
            } else if step.restart_ttl {
                (a.armed_at, a.ttl_at) = (now, now + AUTOFILL_TTL_MS);
            }
        }
        if let Some(i) = &mut self.init {
            if let Some(step) = i.state.on_output(chunk) {
                writes.push(Zeroizing::new(step));
                i.cap_at = now + INIT_CAP_MS;
            }
            if i.state.done() {
                self.init = None;
            }
        }
        writes
    }

    /// The user wrote `data` into the pty (keys, a paste, a mouse report). A terminal's own
    /// report ([`is_terminal_auto_reply`]) is no typing.
    pub fn on_user_input(&mut self, data: &str, now: u64) {
        if is_terminal_auto_reply(data) {
            return;
        }
        if let Some(a) = &mut self.autofill {
            if a.state.on_user_input() {
                (a.armed_at, a.ttl_at) = (now, now + AUTOFILL_TTL_MS);
            }
            if a.state.done() {
                self.autofill = None;
            }
        }
        if let Some(i) = &mut self.init {
            i.state.on_user_input(data);
            if i.state.done() {
                self.init = None;
            }
        }
    }

    /// The clock reached a deadline: the password's window ends (or runs once more, see
    /// [`Autofill::on_ttl_expiry`]); an init guard that waited [`INIT_CAP_MS`] gives up.
    pub fn tick(&mut self, now: u64) {
        if let Some(a) = &mut self.autofill
            && now >= a.ttl_at
        {
            if a.state.on_ttl_expiry(now.saturating_sub(a.spawn_at)) {
                a.ttl_at = now + AUTOFILL_TTL_MS;
            } else {
                self.autofill = None;
            }
        }
        if self.init.as_ref().is_some_and(|i| now >= i.cap_at) {
            self.init = None;
        }
    }

    /// When [`SshGuards::tick`] is next due; `None` once nothing is armed.
    pub fn next_deadline(&self) -> Option<u64> {
        let ttl = self.autofill.as_ref().map(|a| a.ttl_at);
        let cap = self.init.as_ref().map(|i| i.cap_at);
        ttl.into_iter().chain(cap).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_is_told_from_what_ssh_asks_before_it() {
        let before = [
            "",
            "Warning: Permanently added 'box' (ED25519) to the list of known hosts.\r\n",
            "me@box's password: ",
            "Are you sure you want to continue connecting (yes/no/[fingerprint])? ",
            "########\r\n# Keep out #\r\n########\r\n",
            "ssh: connect to host box port 22: Connection refused\r\n",
        ];
        for said in before {
            assert!(!logged_in(said), "{said:?}");
        }
        let after = [
            "me@box's password: \r\nLast login: Tue Dec  1 09:12:03 2026 from 10.0.0.2\r\n",
            "\u{1b}[?1h[Trunkr] Re-attached to the running tmux session.\r\n",
            "Welcome\r\nme@box:~$ ",
        ];
        for said in after {
            assert!(logged_in(said), "{said:?}");
        }
    }

    /// What tmux 3.4 and ssh leave at a detach, and at the end of the shell.
    #[test]
    fn a_detach_is_told_from_the_end_of_the_shell() {
        let after = |said: &str| {
            format!(
                "me@box:~# \u{1b}[1;0r\u{1b}[H\u{1b}[2J\u{1b}[?1049l\u{1b}[23;0;0t{said}\r\n\
                 Connection to box closed.\r\r\n"
            )
        };
        assert!(left_tmux(&after("[detached (from session trunkr-abcd1234)]")));
        assert!(!left_tmux(&after("[exited]")) && !left_tmux(""));
        let before = "[detached (from session trunkr-abcd1234)]\r\nme@box:~# exit\r\nlogout\r\n";
        assert!(!left_tmux(before), "the shell went on after it");
    }
    use crate::ssh::keep_alive_command;

    const E: &str = "\u{1b}";

    fn feed(chunks: &[(&str, u64)], start: Option<Autofill>) -> (Autofill, Vec<bool>) {
        let mut s = start.unwrap_or_default();
        let answers = chunks.iter().map(|(c, t)| s.on_output(c, *t).answer).collect();
        (s, answers)
    }

    #[test]
    fn answers_the_prompt_alone_after_a_banner_and_after_hash_art() {
        let (s, a) = feed(&[("lukas@server's password: ", 800)], None);
        assert_eq!((a, s.answered), (vec![true], true));
        let banner = "*****\r\n* Unauthorized access is strictly forbidden *\r\n*****\r\n";
        assert_eq!(
            feed(&[(banner, 900), ("lukas@server's password: ", 1200)], None).1,
            [false, true]
        );
        let art = "#################\r\n#  Legal notice  #\r\n#################\r\n";
        let (s, a) = feed(&[(art, 500), ("Password:", 700)], None);
        assert!(!s.disarmed);
        assert_eq!(a, [false, true]);
    }

    #[test]
    fn the_host_key_answer_keeps_it_armed_and_restarts_the_window() {
        let q = "The authenticity of host 'srv (10.0.0.5)' can't be established.\r\nED25519 key \
                 fingerprint is SHA256:abcdef.\r\nAre you sure you want to continue connecting \
                 (yes/no/[fingerprint])? ";
        let (mut s, _) = feed(&[(q, 1000)], None);
        for echo in ["y", "e", "s"] {
            assert!(s.on_user_input());
            assert!(!s.disarmed);
            s = feed(&[(echo, 1500)], Some(s)).0;
        }
        let rest = [
            ("\r\n", 1600),
            ("Warning: Permanently added 'srv' (ED25519) to the list of known hosts.\r\n", 1700),
            ("lukas@srv's password: ", 1900),
        ];
        assert_eq!(feed(&rest, Some(s)).1, [false, false, true]);
    }

    #[test]
    fn a_session_never_gets_the_password() {
        let (s, a) = feed(
            &[
                ("Last login: Thu Jul  3 09:00:00 2026 from 10.0.0.5\r\n", 2000),
                ("lukas@srv:~$ ", 2100),
                ("sudo apt update\r\n", 4000),
                ("[sudo] password for lukas: ", 4200),
            ],
            None,
        );
        assert_eq!((a, s.disarmed), (vec![false; 4], true));
        let (s, a) = feed(&[("lukas@srv:~$ ", 2000), ("[sudo] password for lukas: ", 5000)], None);
        assert_eq!((a, s.disarmed), (vec![false, false], true));
        let motd = "Welcome to Ubuntu 22.04.3 LTS\r\nLast login: Thu Jul  3 09:00:00 2026\r\n";
        assert_eq!(
            feed(&[(motd, 2000), ("Please re-enter your password: ", 2200)], None).1,
            [false, false]
        );
        let same =
            "Last login: Thu Jul  3 09:00:00 2026\r\nSecurity check, please type your password: ";
        let (s, a) = feed(&[(same, 2000)], None);
        assert_eq!((a, s.disarmed), (vec![false], true));
        let motd = "x".repeat(AUTOFILL_MAX_PREAUTH_CHARS + 1);
        let (s, a) = feed(&[(&motd, 1500), ("password: ", 1600)], None);
        assert_eq!((a, s.disarmed), (vec![false, false], true));
    }

    #[test]
    fn escape_overhead_is_no_volume_and_a_retry_is_not_answered_twice() {
        let only = format!("{E}[?25l").repeat(1000);
        assert!(only.len() > AUTOFILL_MAX_PREAUTH_CHARS);
        assert!(!feed(&[(&only, 800)], None).0.disarmed);
        let (first, a) = feed(&[("lukas@srv's password: ", 800)], None);
        assert_eq!(a, [true]);
        let again = [
            ("\r\nPermission denied, please try again.\r\n", 1500),
            ("lukas@srv's password: ", 1600),
        ];
        assert_eq!(feed(&again, Some(first)).1, [false, false]);
    }

    #[test]
    fn the_window_runs_from_the_first_visible_output() {
        let (s, a) = feed(&[("lukas@srv's password: ", AUTOFILL_TTL_MS + 5000)], None);
        assert_eq!((a, s.answered), (vec![true], true));
        let late = [("Welcome banner\r\n", 500), ("lukas@srv's password: ", AUTOFILL_TTL_MS)];
        let (s, a) = feed(&late, None);
        assert_eq!((a, s.disarmed), (vec![false, false], true));
        let mut s = Autofill::default();
        let init = format!("{E}[?9001h{E}[?1004h");
        let r = s.on_output(&init, AUTOFILL_TTL_MS + 2000);
        assert!(!s.disarmed && !r.restart_ttl);
        assert!(s.on_output("lukas@srv's password: ", AUTOFILL_TTL_MS + 4000).answer);
        let mut s = Autofill::default();
        assert!(s.on_output("banner line\r\n", 11_000).restart_ttl);
        assert!(!s.on_output("more banner\r\n", 500).restart_ttl);
    }

    #[test]
    fn typing_disarms_and_done_is_done() {
        let (mut s, _) = feed(&[("Connecting...\r\n", 500)], None);
        assert!(!s.on_user_input());
        assert!(s.disarmed);
        assert_eq!(feed(&[("password: ", 900)], Some(s)).1, [false]);
        let (mut answered, _) = feed(&[("Password: ", 500)], None);
        let before = answered.clone();
        assert!(!answered.on_user_input());
        assert_eq!(answered, before);
        let mut disarmed = Autofill { disarmed: true, ..Autofill::default() };
        assert!(!disarmed.on_output("Password: ", 600).answer);
    }

    #[test]
    fn conpty_noise_is_read_through() {
        let decorated = format!("{E}[2K{E}[Glukas@srv's password: {E}]0;ssh srv\u{7}{E}[?25h");
        assert_eq!(feed(&[(&decorated, 800)], None).1, [true]);
        assert_eq!(feed(&[(&format!("password:{E}[1C{E}[?25h"), 700)], None).1, [true]);
        let split = [
            (&*format!("lukas@srv's password: {E}]0;s"), 800),
            (&*format!("sh srv\u{7}{E}[?25h"), 850),
        ];
        assert_eq!(feed(&split, None).1, [false, true]);
        let q = format!(
            "{E}[2K{E}[GAre you sure you want to continue connecting (yes/no/[fingerprint])? \
             {E}]0;ssh srv\u{7}{E}[?25h"
        );
        let (mut s, _) = feed(&[(&q, 1000)], None);
        assert!(s.on_user_input());
        assert!(!s.disarmed);
        let prompt = format!("{E}[?25l{E}[mlukas@srv:~$ {E}]0;bash\u{7}{E}[?25h");
        let (s, a) = feed(&[(&prompt, 2000), ("[sudo] password for lukas: ", 5000)], None);
        assert_eq!((a, s.disarmed), (vec![false, false], true));
    }

    #[test]
    fn only_the_exact_auto_replies_pass() {
        for yes in [
            "[I",
            "[O",
            "[24;80R",
            "[1;1R",
            "[0n",
            "[?1;2c",
            "[?64;1;2;6;9;15;18;21;22c",
            "[>0;276;0c",
        ] {
            assert!(is_terminal_auto_reply(&format!("{E}{yes}")), "{yes}");
        }
        for no in ["y", "\r", "yes\r", ""] {
            assert!(!is_terminal_auto_reply(no), "{no:?}");
        }
        for no in [
            format!("{E}[A"),
            format!("{E}[200~"),
            format!("{E}[6n"),
            format!("{E}[c"),
            format!("{E}[Ifoo"),
            format!("x{E}[I"),
            format!("{E}[;1R"),
            format!("{E}[1;R"),
        ] {
            assert!(!is_terminal_auto_reply(&no), "{no:?}");
        }
        // As the write path uses it: a reply keeps the guard, a key disarms it.
        let mut s = Autofill::default();
        if !is_terminal_auto_reply(&format!("{E}[O")) {
            s.on_user_input();
        }
        assert!(s.on_output("lukas@srv's password: ", 900).answer);
    }

    #[test]
    fn noise_is_stripped_and_text_left_alone() {
        assert_eq!(strip_terminal_noise("lukas@srv's password: "), "lukas@srv's password: ");
        assert_eq!(strip_terminal_noise(&format!("{E}[?25l{E}[2J{E}[Hhi{E}[1C{E}[?25h")), "hi");
        assert_eq!(strip_terminal_noise(&format!("a{E}]0;my title\u{7}b")), "ab");
        assert_eq!(strip_terminal_noise(&format!("a{E}]0;my title{E}\\b")), "ab");
        // An OSC cut short goes as a bare two-byte escape, as the JavaScript pattern reads it.
        assert_eq!(strip_terminal_noise(&format!("x{E}]0;s")), "x0;s");
        assert_eq!(strip_terminal_noise(&format!("{E}(B{E}=ok{E}[")), format!("ok{E}["));
    }

    #[test]
    fn the_ttl_policy() {
        let q = "Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
        assert!(Autofill::default().on_ttl_expiry(30_000));
        assert!(!Autofill::default().on_ttl_expiry(AUTOFILL_CONNECT_CAP_MS));
        let (s, _) = feed(&[(q, 1000)], None);
        assert!(s.on_ttl_expiry(30_000));
        assert!(!s.on_ttl_expiry(AUTOFILL_CONNECT_CAP_MS));
        let (s, _) = feed(&[("some banner text\r\n", 1000)], None);
        assert!(!s.on_ttl_expiry(15_000));
        assert!(!Autofill { answered: true, ..Autofill::default() }.on_ttl_expiry(1000));
        assert!(!Autofill { disarmed: true, ..Autofill::default() }.on_ttl_expiry(1000));
    }

    #[test]
    fn the_last_visible_line() {
        let t = format!(
            "banner\r\n{E}[?25hssh: connect to host 1.2.3.4 port 22: Connection timed out\r\n{E}[?9001l{E}[?1004l"
        );
        assert_eq!(
            last_visible_line(&t).as_deref(),
            Some("ssh: connect to host 1.2.3.4 port 22: Connection timed out")
        );
        assert_eq!(last_visible_line(&format!("{E}[?9001h{E}[?1004h \r\n  \r\n")), None);
        assert_eq!(last_visible_line(""), None);
        assert_eq!(last_visible_line(&"x".repeat(1000)).unwrap().len(), 200);
    }

    #[test]
    fn the_steps_after_login() {
        assert_eq!(init_steps(Some("cd /srv"), Some("tail -f app.log")), ["tail -f app.log\r"]);
        assert_eq!(
            init_steps(Some("cd /srv"), Some("cd logs\ntail -f app.log")),
            ["cd logs\rtail -f app.log\r"]
        );
        assert_eq!(init_steps(Some("cd /srv"), None), ["cd /srv\r"]);
        assert_eq!(init_steps(None, Some("htop")), ["htop\r"]);
        assert!(init_steps(None, None).is_empty());
        assert_eq!(
            init_steps(None, Some("  cd a  \r\n\r\n  npm run dev \n")),
            ["cd a\rnpm run dev\r"]
        );
        assert_eq!(init_steps(Some("cd /srv"), Some("   \n  ")), ["cd /srv\r"]);
    }

    const PROFILE: &str = "cd /srv\r";
    const PANE: &str = "tail -f app.log\r";

    fn one() -> InitGuard {
        InitGuard::new(vec![PROFILE.into()])
    }

    fn both() -> InitGuard {
        InitGuard::new(vec![PROFILE.into(), PANE.into()])
    }

    fn reattached() -> String {
        format!("{REATTACH_MARKER} to the running tmux session.\r\n")
    }

    fn init(chunks: &[&str], mut s: InitGuard) -> (InitGuard, Vec<(usize, String)>) {
        let mut writes = Vec::new();
        for (i, c) in chunks.iter().enumerate() {
            if let Some(w) = s.on_output(c) {
                writes.push((i, w));
            }
        }
        (s, writes)
    }

    fn sent(chunks: &[&str], s: InitGuard) -> Vec<String> {
        init(chunks, s).1.into_iter().map(|(_, w)| w).collect()
    }

    #[test]
    fn init_fires_once_at_a_resting_prompt_and_not_before() {
        let mut s = one();
        assert_eq!(s.on_output("Last login: Mon\r\nuser@host:~$ ").as_deref(), Some(PROFILE));
        assert!(s.done());
        assert_eq!(one().on_output("user@host's password: "), None);
        assert_eq!(
            one().on_output("Are you sure you want to continue connecting (yes/no)? "),
            None
        );
        let chunks = ["user@host's password: ", "Welcome to Ubuntu\r\n", "user@host:~$ "];
        assert_eq!(init(&chunks, one()).1[0].0, 2);
        assert_eq!(init(&["user@host:~", "$ "], one()).1[0].0, 1);
        let noisy = format!("user@host:~$ {E}[1C{E}]0;title\u{7}{E}[?25h");
        assert_eq!(one().on_output(&noisy).as_deref(), Some(PROFILE));
        let mut s = one();
        s.on_output("user@host:~$ ");
        assert_eq!(s.on_output("cd /srv\r\nuser@host:/srv$ "), None);
        assert_eq!(one().on_output("read more >\r\n"), None);
    }

    #[test]
    fn typing_first_sends_nothing() {
        let (mut s, _) = init(&["Welcome\r\n"], one());
        s.on_user_input("x");
        assert!(s.disarmed);
        let (mut s, _) = init(&["Welcome\r\n"], both());
        s.on_user_input("x");
        assert!(sent(&["user@host:~$ ", "x\r\nuser@host:~$ "], s).is_empty());
        let all = ["Welcome\r\n", "user@host:~$ ", "cd /srv\r\nuser@host:/srv$ "];
        assert_eq!(sent(&all, both()), [PROFILE, PANE]);
    }

    #[test]
    fn two_steps_each_on_its_own_prompt() {
        let chunks = [
            "Last login: Mon\r\nuser@host:~$ ",
            "cd /srv",
            "\r\n",
            "user@host:/srv$ ",
            "tail -f app.log\r\nsome log line\r\nuser@host:/srv$ ",
        ];
        let (s, writes) = init(&chunks, both());
        assert_eq!(writes, [(0, PROFILE.to_owned()), (3, PANE.to_owned())]);
        assert!(s.done());
        let pane = InitGuard::new(vec![PANE.into()]);
        let chunks = ["user@host's password: ", "\r\nuser@host:~$ ", "x\r\nuser@host:~$ "];
        let (s, writes) = init(&chunks, pane);
        assert_eq!(writes, [(1, PANE.to_owned())]);
        assert!(s.done());
    }

    #[test]
    fn the_second_step_waits_for_a_line_break_and_a_new_prompt() {
        let mut s = both();
        assert_eq!(s.on_output("Last login: Mon\r\nuser@host:~$ ").as_deref(), Some(PROFILE));
        assert_eq!(s.clone().on_output(&format!("{E}[?25h")), None);
        for echo in ["cd $", "echo 50%", "cat a >", "cd /srv #"] {
            assert_eq!(s.clone().on_output(echo), None, "{echo}");
        }
        assert!(sent(&["cd $", "HOME/app"], s.clone()).is_empty());
        let (_, writes) = init(&["cd $", "HOME/app\r\n", "user@host:~/app$ "], s);
        assert_eq!(writes, [(2, PANE.to_owned())]);
    }

    #[test]
    fn a_password_asked_by_the_first_step_never_gets_the_second() {
        let mut s = InitGuard::new(vec!["sudo -i\r".into(), PANE.into()]);
        s.on_output("user@host:~$ ");
        let (mut asking, w) = init(&["sudo -i\r\n[sudo] password for user: "], s);
        assert!(w.is_empty());
        asking.on_user_input("pw\r");
        assert!(!asking.disarmed);
        assert_eq!(sent(&["\r\nroot@host:~# "], asking), [PANE]);
    }

    #[test]
    fn typing_between_the_steps_drops_the_rest() {
        let mut s = both();
        s.on_output("user@host:~$ ");
        let (running, _) = init(&["cd /srv\r\n"], s);
        let mut typed = running.clone();
        typed.on_user_input("x");
        assert!(typed.disarmed && typed.done());
        assert!(sent(&["user@host:/srv$ ", "ls\r\nuser@host:/srv$ "], typed).is_empty());
        assert_eq!(sent(&["user@host:/srv$ "], running), [PANE]);
    }

    #[test]
    fn a_reattached_session_gets_nothing() {
        let r = reattached();
        let (s, writes) = init(&[&format!("{r}{E}[H{E}[2Jmysql> ")], both());
        assert!(writes.is_empty() && s.disarmed);
        assert!(sent(&["user@host:~$ ", "x\r\nuser@host:~$ "], s).is_empty());
        let after_pw = ["user@host's password: ", &format!("\r\n{r}"), "user@host:~$ "];
        assert!(sent(&after_pw, both()).is_empty());
        assert_eq!(sent(&[&format!("{E}[H{E}[2Jmysql> ")], both()), [PROFILE]);
        let (a, b) = r.split_at(12);
        let (s, writes) = init(&[a, &format!("{b}user@host:~$ ")], both());
        assert!(writes.is_empty() && s.disarmed);
        let noisy = [&*format!("{E}[?25l{E}[H{a}"), &*format!("{E}[?25h{b}"), "user@host:~$ "];
        assert!(sent(&noisy, both()).is_empty());
    }

    #[test]
    fn the_marker_counts_only_as_visible_text_at_a_line_start() {
        let r = reattached();
        let t = r.trim();
        assert_eq!(sent(&[&format!("{E}]0;{t}\u{7}"), "user@host:~$ "], both()), [PROFILE]);
        assert_eq!(sent(&[&format!("{E}]0;x\r\n{t}{E}\\user@host:~$ ")], both()), [PROFILE]);
        assert_eq!(sent(&[&format!("motd: {r}"), "user@host:~$ "], both()), [PROFILE]);
        assert_eq!(sent(&[&format!("echo \"{t}\"\r\n"), "user@host:~$ "], both()), [PROFILE]);
        // The wrapper's own command line in a window title, whole or cut, never reads as it.
        let title = |text: &str| format!("{E}]0;ssh -t web {text}\u{7}");
        let disarmed_at_some_cut = |t: &str| {
            let chars: Vec<char> = t.chars().collect();
            (1..chars.len()).any(|cut| {
                let (a, b): (String, String) =
                    (chars[..cut].iter().collect(), chars[cut..].iter().collect());
                init(&[&a, &b], both()).0.disarmed
            })
        };
        let wrapper = title(&keep_alive_command("abc12345").unwrap());
        assert_eq!(init(&[&wrapper, "user@host:~$ "], both()).1, [(1, PROFILE.to_owned())]);
        assert!(!disarmed_at_some_cut(&wrapper));
        assert!(disarmed_at_some_cut(&title(&format!("\r\n{REATTACH_MARKER} x"))));
    }

    /// The agent's line is not typed into a shell that is not in its folder.
    #[test]
    fn a_folder_that_is_not_there_disarms_the_steps() {
        let said = format!("{NO_FOLDER_MARKER}: /srv/api\r\n");
        assert_eq!(sent(&[&said, "user@host:~$ "], one()), Vec::<String>::new());
        assert_eq!(sent(&["user@host:~$ "], one()), [PROFILE]);
    }

    /// Where the server took no settings file the line without it is typed: `claude` would not start
    /// with one that is not there.
    #[test]
    fn a_settings_file_that_is_not_there_is_not_named() {
        let line = "claude --settings ~/.trunkr/claude-status.json\r";
        let typed = |chunks: &[&str]| -> Vec<String> {
            let guards = SshGuards::new(None, vec![line.into()], 0);
            let mut guards = guards.or_plain(vec!["claude\r".into()]);
            let steps = chunks.iter().flat_map(|said| guards.on_output(said, 10));
            steps.map(|step| step.as_str().to_owned()).collect()
        };
        let prompt = "user@host:~$ ";
        assert_eq!(typed(&[prompt]), [line]);
        let said = format!("{NO_SETTINGS_MARKER}status.json\r\n");
        let (begins, ends) = said.split_at(20);
        for chunks in [vec![said.as_str(), prompt], vec![begins, ends, prompt]] {
            assert_eq!(typed(&chunks), ["claude\r"]);
        }
        assert_eq!(typed(&[&format!("{said}{prompt}")]), ["claude\r"]);
    }

    #[test]
    fn prompts_answered_by_hand_keep_it_armed_and_are_never_typed_into() {
        let (mut s, _) = init(&["Are you sure you want to continue connecting (yes/no)? "], one());
        s.on_user_input("yes\r");
        assert!(!s.disarmed);
        let (mut pw, _) = init(&["user@host's password: "], one());
        pw.on_user_input("hunter2\r");
        assert!(!pw.disarmed);
        let (mut pass, _) = init(&["Enter passphrase for key 'id_ed25519': "], one());
        pass.on_user_input("secret\r");
        assert!(!pass.disarmed);
        assert_eq!(pw.on_output("\r\nWelcome\r\nuser@host:~$ ").as_deref(), Some(PROFILE));
        for prompt in [
            "Are you sure you want to continue connecting (yes/no/[fingerprint])? ",
            "user@host's password: ",
            "(user@host) Password: ",
            "Enter passphrase for key '/home/u/.ssh/id_ed25519': ",
        ] {
            let (mut s, writes) = init(&["The authenticity of host…\r\n", prompt], both());
            assert!(writes.is_empty(), "{prompt}");
            s.on_user_input("y");
            assert!(!s.disarmed, "{prompt}");
        }
    }

    #[test]
    fn known_gap_a_server_worded_prompt_is_typed_into() {
        // Pinned so the module doc stays honest.
        for prompt in ["Verification code> ", "PIN# ", "Authorized users only. Continue %"] {
            assert_eq!(both().on_output(prompt).as_deref(), Some(PROFILE), "{prompt}");
        }
    }

    #[test]
    fn inert_when_done() {
        let mut s = one();
        s.on_output("user@host:~$ ");
        assert!(s.done());
        assert_eq!(s.on_output("user@host:~$ "), None);
        let before = s.clone();
        s.on_user_input("x");
        assert_eq!(s, before);
        let mut off = InitGuard { disarmed: true, ..both() };
        assert!(off.done());
        assert_eq!(off.on_output("user@host:~$ "), None);
        let mut empty = InitGuard::new(Vec::new());
        assert!(empty.done());
        assert_eq!(empty.on_output("user@host:~$ "), None);
        assert!(!both().done());
    }

    fn texts(writes: Vec<Zeroizing<String>>) -> Vec<String> {
        writes.iter().map(|w| w.as_str().to_owned()).collect()
    }

    fn pw() -> Option<(Zeroizing<String>, Route, Option<String>)> {
        Some((Zeroizing::new("hunter2".to_owned()), Route::direct(), None))
    }

    #[test]
    fn the_password_is_typed_only_on_a_route_known_to_be_direct() {
        let prompt = "lukas@bastion's password: ";
        // The ssh -G verdict has not come: the user types it.
        let unknown = Route::default();
        let password = Some((Zeroizing::new("s".into()), unknown, None));
        let mut g = SshGuards::new(password, Vec::new(), 0);
        assert!(g.on_output(prompt, 10).is_empty());
        assert!(!g.holds_password());
        // A hop from the user's ssh_config: the prompt may be the hop's.
        let hop = Route::default();
        let password = Some((Zeroizing::new("s".into()), hop.clone(), None));
        let mut g = SshGuards::new(password, Vec::new(), 0);
        hop.set_direct(false);
        assert!(g.on_output(prompt, 10).is_empty());
        assert!(!g.holds_password());
        // Decided after the spawn, before the prompt: answered.
        let direct = Route::default();
        let password = Some((Zeroizing::new("s".into()), direct.clone(), None));
        let mut g = SshGuards::new(password, Vec::new(), 0);
        direct.set_direct(true);
        assert_eq!(texts(g.on_output("lukas@box's password: ", 10)), ["s\r"]);
    }

    #[test]
    fn guards_answer_the_prompt_then_type_the_init_line_at_the_shell() {
        let mut g = SshGuards::new(pw(), init_steps(Some("cd /srv"), None), 0);
        assert!(texts(g.on_output("lukas@box's password: ", 500)) == ["hunter2\r"]);
        assert!(!g.holds_password());
        assert!(g.on_output("\r\nWelcome\r\n", 900).is_empty());
        assert_eq!(texts(g.on_output("lukas@box:~$ ", 1000)), ["cd /srv\r"]);
        assert!(g.is_idle() && g.next_deadline().is_none());
    }

    #[test]
    fn the_password_goes_at_the_deadline_unless_the_line_is_still_silent() {
        let mut g = SshGuards::new(pw(), Vec::new(), 1000);
        assert_eq!(g.next_deadline(), Some(1000 + AUTOFILL_TTL_MS));
        // Silent so far: one more window, up to the connect cap.
        g.tick(1000 + AUTOFILL_TTL_MS);
        assert!(g.holds_password());
        assert_eq!(g.next_deadline(), Some(1000 + 2 * AUTOFILL_TTL_MS));
        // The first visible output starts the window over.
        assert!(g.on_output("banner\r\n", 25_000).is_empty());
        assert_eq!(g.next_deadline(), Some(25_000 + AUTOFILL_TTL_MS));
        g.tick(25_000 + AUTOFILL_TTL_MS - 1);
        assert!(g.holds_password());
        g.tick(25_000 + AUTOFILL_TTL_MS);
        assert!(!g.holds_password() && g.is_idle());
        // A silent connection is never waited on past the cap.
        let mut g = SshGuards::new(pw(), Vec::new(), 0);
        let mut now = 0;
        while g.holds_password() {
            now = g.next_deadline().unwrap();
            g.tick(now);
        }
        assert_eq!(now, AUTOFILL_CONNECT_CAP_MS);
    }

    #[test]
    fn typing_disarms_both_but_a_terminal_report_does_not() {
        let mut g = SshGuards::new(pw(), init_steps(None, Some("htop")), 0);
        g.on_user_input("\u{1b}[I", 10);
        g.on_user_input("\u{1b}[12;1R", 10);
        assert!(g.holds_password() && !g.is_idle());
        g.on_user_input("l", 20);
        assert!(g.is_idle());
        assert!(g.on_output("lukas@box's password: ", 30).is_empty());
    }

    /// #556: the pane's command waits through keys that answer the login, not through others.
    #[test]
    fn the_init_line_waits_through_a_login_answered_by_hand() {
        let mut g = SshGuards::new(None, init_steps(None, Some("tail -f log")), 0);
        let q = "Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
        assert!(g.on_output(q, 100).is_empty());
        g.on_user_input("yes\r", 200);
        assert!(g.on_output("\r\nlukas@box's password: ", 300).is_empty());
        g.on_user_input("hunter2\r", 400);
        assert!(g.init_pending());
        assert_eq!(texts(g.on_output("\r\nlukas@box:~$ ", 500)), ["tail -f log\r"]);
        assert!(!g.init_pending());
        let mut g = SshGuards::new(None, init_steps(None, Some("ls")), 0);
        g.on_user_input("l", 10);
        assert!(!g.init_pending());
        // ssh echoes the host-key answer: a password typed or pasted there answers nothing.
        for (echoed, key, waits) in [
            ("", "hunter2\r", false),
            ("hunter2", "\r", false),
            ("h", "u", false),
            ("Y", "e", true),
        ] {
            let mut g = SshGuards::new(None, init_steps(None, Some("ls")), 0);
            assert!(g.on_output(&format!("{q}{echoed}"), 10).is_empty());
            g.on_user_input(key, 20);
            assert_eq!(g.init_pending(), waits, "{echoed:?} then {key:?}");
        }
    }

    #[test]
    fn a_host_key_answer_keeps_the_password_and_restarts_its_window() {
        let mut g = SshGuards::new(pw(), Vec::new(), 0);
        let q = "Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
        assert!(g.on_output(q, 100).is_empty());
        g.on_user_input("yes\r", 9_000);
        assert_eq!(g.next_deadline(), Some(9_000 + AUTOFILL_TTL_MS));
        assert_eq!(texts(g.on_output("\r\nlukas@box's password: ", 12_000)), ["hunter2\r"]);
    }

    #[test]
    fn a_key_passphrase_is_answered_only_for_the_profiles_own_key() {
        let ask = "Enter passphrase for key '/home/u/.ssh/id_ed25519': ";
        // Another key's: the user answers it, and the password still goes to its own prompt.
        let mut a = Autofill::default();
        assert!(!a.on_output(ask, 100).answer);
        assert!(a.on_user_input() && a.on_ttl_expiry(30_000));
        assert!(a.on_output("\r\nlukas@box's password: ", 200).answer);
        let mut win = Autofill::default();
        let drive = "Enter passphrase for key 'C:\\Users\\u\\.ssh\\id': ";
        assert!(!win.on_output(drive, 100).answer);
        assert!(win.on_user_input());
        // The profile's own key: the password is its passphrase, as askpass answers it. A default
        // key ssh tries first is not it.
        let mut own = Autofill { key: Some("/home/u/.ssh/work".into()), ..Autofill::default() };
        assert!(!own.on_output(ask, 100).answer);
        assert!(own.on_user_input());
        let work = "\r\nEnter passphrase for key '/home/u/.ssh/work':";
        assert!(own.on_output(work, 200).answer, "the spaces after it may come as cursor moves");
        let key = Some(r"C:\Users\u\.ssh\work".to_string());
        let mut own_win = Autofill { key, ..Autofill::default() };
        let slashed = "Enter passphrase for key 'C:/Users/u/.ssh/work': ";
        assert!(own_win.on_output(slashed, 100).answer);
        // `~/.ssh/work` as Windows' ssh prints it, the separators mixed.
        let key = Some(r"C:\Users\u\.ssh\work".to_string());
        let mut own_mixed = Autofill { key, ..Autofill::default() };
        let mixed = r"Enter passphrase for key 'C:\Users\u/.ssh/work': ";
        assert!(own_mixed.on_output(mixed, 100).answer);
    }

    #[test]
    fn the_init_guard_gives_up_at_its_cap() {
        let mut g = SshGuards::new(None, init_steps(Some("ls"), None), 0);
        assert!(!g.holds_password());
        assert_eq!(g.next_deadline(), Some(INIT_CAP_MS));
        g.tick(INIT_CAP_MS);
        assert!(g.is_idle());
        assert!(SshGuards::new(None, Vec::new(), 0).is_idle());
    }

    #[test]
    fn output_is_counted_as_javascript_counts_it() {
        // An emoji is two units there: 2500 of them are past the pre-auth budget.
        let mut a = Autofill::default();
        let art = format!("{}\r\n", "\u{1f600}".repeat(2500));
        assert!(!a.on_output(&art, 100).answer);
        assert!(a.disarmed);
        assert_eq!(js_tail("a\u{1f600}b", 2), "b");
        assert_eq!(js_tail("a\u{1f600}b", 3), "\u{1f600}b");
        assert_eq!(tail(&"\u{1f600}".repeat(200)).encode_utf16().count(), TAIL_KEEP);
    }

    #[test]
    fn visible_means_what_javascript_trim_leaves() {
        // NEL is no JavaScript whitespace: it is output, and the window starts.
        let mut a = Autofill::default();
        assert!(a.on_output("\u{85}", 100).restart_ttl);
        // A BOM is: still silent.
        let mut a = Autofill::default();
        assert!(!a.on_output("\u{feff}", 100).restart_ttl);
        assert_eq!(last_visible_line("x\r\n\u{feff}\r\n"), Some("x".into()));
    }
}
