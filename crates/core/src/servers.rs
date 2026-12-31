//! The dev servers of the terminals: which pane says `localhost:5173` in its header, and what a pane
//! says whose own server found the port taken. A terminal's text only says which port to ask the
//! system about; that something listens there, and in whose shell, is the system's word.

use std::collections::BTreeMap;

use crate::layout::PaneId;

/// Whether `output` may name a server of this computer: what is worth a look at the terminal's text.
pub fn names_server(output: &[u8]) -> bool {
    const HOSTS: [&[u8]; 4] = [b"localhost", b"127.0.0.1", b"0.0.0.0", b"[::"];
    let mut rest = output;
    while let Some(at) = rest.windows(3).position(|part| part == b"://") {
        rest = &rest[at + 3..];
        if HOSTS.iter().any(|host| rest.starts_with(host)) {
            return true;
        }
    }
    false
}

/// Whether `output` may say that a port is taken.
pub fn names_taken(output: &[u8]) -> bool {
    const WORDS: [&[u8]; 3] = [b" in use", b"already allocated", b"usage of each socket"];
    WORDS.iter().any(|word| output.windows(word.len()).any(|part| part == *word))
}

/// A terminal of this computer, as a look at the ports takes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Terminal {
    pub pane: PaneId,
    /// Its shell's process.
    pub shell: Option<u32>,
    /// A program runs in it that is no agent.
    pub runs: bool,
    /// The ports its text names, and those it showed at the last look.
    pub ports: Vec<u16>,
}

/// A port something listens on, and the shell that was started in, where it is one of ours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Listens {
    pub port: u16,
    pub shell: Option<u32>,
}

/// The ports each pane shows: a server's in the terminal it was started in, whoever named it. One
/// of nobody's shell (in a container, or behind another system's relay) shows where a program runs
/// that named it.
pub fn shown(terminals: &[Terminal], up: &[Listens]) -> BTreeMap<PaneId, Vec<u16>> {
    let mut shown: BTreeMap<PaneId, Vec<u16>> = BTreeMap::new();
    for at in up {
        let names = |t: &&Terminal| t.ports.contains(&at.port);
        if !terminals.iter().any(|t| names(&t)) {
            continue;
        }
        let place = match at.shell {
            Some(shell) => terminals.iter().find(|t| t.shell == Some(shell)),
            None => terminals.iter().filter(names).find(|t| t.runs),
        };
        if let Some(place) = place {
            shown.entry(place.pane).or_default().push(at.port);
        }
    }
    for ports in shown.values_mut() {
        ports.sort_unstable();
        ports.dedup();
    }
    shown
}

/// How much of a server's address a header has room for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Room {
    None,
    Port,
    Whole,
}

impl Room {
    /// In a header `width` px wide.
    pub fn of(width: f32) -> Room {
        match width {
            w if w >= 380.0 => Room::Whole,
            w if w >= 240.0 => Room::Port,
            _ => Room::None,
        }
    }

    /// What it says of the server on `port`.
    pub fn label(self, port: u16) -> Option<String> {
        match self {
            Room::Whole => Some(format!("localhost:{port}")),
            Room::Port => Some(format!(":{port}")),
            Room::None => None,
        }
    }
}

/// Whether `line`, what stands at a shell's prompt once its last command was brought back, is a
/// command that was run in the text `before`, which ends with that prompt still empty.
pub fn stands_above(line: &str, before: &str) -> bool {
    let line = line.trim_end();
    let mut lines = before.lines().rev().map(str::trim_end);
    let prompt = lines.find(|line| !line.is_empty()).unwrap_or_default();
    let command = line.strip_prefix(prompt).unwrap_or_default();
    !prompt.is_empty() && !command.trim().is_empty() && lines.any(|above| above == line)
}

/// The port that the end of a terminal's text says is taken, by the words the common servers and
/// runtimes say it in. A server that goes on to the next port by itself says so, and lacks nothing.
/// Only the last command counts: with a prompt at the end, what stands behind the one before it.
pub fn taken(text: &str) -> Option<u16> {
    const TAKEN: [&str; 5] = [
        "in use",
        "already allocated",
        "already used",
        "being used",
        "only one usage of each socket",
    ];
    const GOES_ON: [&str; 5] =
        ["trying another", "trying port", "using available port", "using port", "instead"];
    let mut lines = text.lines().rev().map(str::trim).filter(|line| !line.is_empty()).peekable();
    let prompt = lines.next_if(|line| line.ends_with(PROMPT_ENDS));
    let lines = lines.take(LINES).take_while(|line| prompt.is_none_or(|p| !line.starts_with(p)));
    let lines: Vec<String> = lines.map(str::to_lowercase).collect();
    let says = |line: &str, words: &[&str]| words.iter().any(|word| line.contains(word));
    if lines.iter().any(|line| says(line, &GOES_ON)) {
        return None;
    }
    lines.iter().filter(|line| says(line, &TAKEN)).find_map(|line| port_in(line))
}

/// The port that `line` is about: the number after "port", else an address's, else one by itself
/// that is no error's.
fn port_in(line: &str) -> Option<u16> {
    let bare = |word: &str| {
        let word = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        word.parse::<u16>().ok().filter(|port| *port > 9)
    };
    let words: Vec<&str> = line.split_whitespace().collect();
    let after = |word: &str| -> Vec<u16> {
        let pairs = words.windows(2).filter(|pair| pair[0].trim_end_matches(':').ends_with(word));
        pairs.filter_map(|pair| bare(pair[1])).collect()
    };
    let of_address = |word: &&str| {
        let word = word.trim_end_matches(|c: char| !c.is_ascii_digit());
        bare(word.rsplit_once(':')?.1)
    };
    let errors = [after("errno"), after("error")].concat();
    after("port")
        .first()
        .copied()
        .or_else(|| words.iter().find_map(of_address))
        .or_else(|| words.iter().copied().filter_map(bare).find(|n| !errors.contains(n)))
}

/// What the prompts of the shells end in.
const PROMPT_ENDS: [char; 6] = ['>', '$', '#', '%', '\u{276f}', '\u{279c}'];

/// How many of the last lines say why a command ended: a runtime prints where it happened after it.
const LINES: usize = 40;

#[cfg(test)]
mod tests {
    use super::*;

    fn terminal(pane: PaneId, shell: u32, runs: bool, ports: &[u16]) -> Terminal {
        Terminal { pane, shell: Some(shell), runs, ports: ports.to_vec() }
    }

    #[test]
    fn only_an_address_of_this_computer_is_worth_a_look() {
        for yes in
            ["Local: http://localhost:\x1b[1m5173", "on https://a.b then http://127.0.0.1:80"]
        {
            assert!(names_server(yes.as_bytes()), "{yes}");
        }
        assert!(names_server(b"http://0.0.0.0:8000/") && names_server(b"http://[::1]:3000"));
        for no in ["https://example.org/localhost", "localhost:5173", "://", "a", ""] {
            assert!(!names_server(no.as_bytes()), "{no}");
        }
    }

    #[test]
    fn a_server_shows_in_the_terminal_it_runs_in() {
        // Pane 1 is an agent that talks about the server of pane 2.
        let terminals = [terminal(1, 10, false, &[5173, 3000]), terminal(2, 20, true, &[])];
        let up = [Listens { port: 5173, shell: Some(20) }];
        assert_eq!(shown(&terminals, &up), BTreeMap::from([(2, vec![5173])]));
        // Nothing listens on the other one, and one nobody named is not told of.
        let up = [Listens { port: 9229, shell: Some(20) }];
        assert!(shown(&terminals, &up).is_empty());
    }

    #[test]
    fn a_server_of_no_shell_shows_where_its_program_runs() {
        let up = [Listens { port: 8080, shell: None }];
        let quiet = terminal(1, 10, false, &[8080]);
        assert!(shown(std::slice::from_ref(&quiet), &up).is_empty());
        let runs = terminal(2, 20, true, &[8080]);
        assert_eq!(shown(&[quiet, runs], &up), BTreeMap::from([(2, vec![8080])]));
    }

    #[test]
    fn a_header_says_as_much_as_it_has_room_for() {
        assert_eq!(Room::of(900.0).label(5173).as_deref(), Some("localhost:5173"));
        assert_eq!(Room::of(300.0).label(5173).as_deref(), Some(":5173"));
        assert_eq!(Room::of(200.0).label(5173), None);
    }

    #[test]
    fn only_the_command_that_stands_above_is_run_again() {
        let before = "PS C:\\web> npm run dev\nPort 5173 is in use\nPS C:\\web> ";
        assert!(stands_above("PS C:\\web> npm run dev", before));
        // Another window's last command, nothing brought back, and no prompt to tell by.
        assert!(!stands_above("PS C:\\web> git push --force", before));
        assert!(!stands_above("PS C:\\web> ", before));
        assert!(!stands_above("npm run dev", "npm run dev\n\n"));
    }

    #[test]
    fn a_taken_port_is_read_from_the_common_words() {
        let node = "Error: listen EADDRINUSE: address already in use :::3000\n    at Server.setup";
        for (text, port) in [
            (node, 3000),
            ("Error: listen EADDRINUSE: address already in use 127.0.0.1:5173", 5173),
            ("Error: Port 5173 is already in use\n", 5173),
            ("Port 3000 is in use by an unknown process.", 3000),
            ("listen tcp :8080: bind: address already in use", 8080),
            ("listen tcp :8080: bind: Only one usage of each socket address is permitted.", 8080),
            ("Bind for 0.0.0.0:5432 failed: port is already allocated", 5432),
            ("Address already in use\nPort 5000 is in use by another program.", 5000),
            (
                "ERROR: [Errno 10048] error while attempting to bind on address \
                 ('127.0.0.1', 8000): address already in use",
                8000,
            ),
        ] {
            assert_eq!(taken(text), Some(port), "{text}");
        }
        for text in [
            "Port 5173 is in use, trying another one...",
            "Port 3000 is in use, using available port 3001 instead.",
            "the port 5173 of my dreams",
            "in use",
            "OSError: [Errno 98] Address already in use",
            "EBUSY: the file 'notes.md' is being used by another process",
            "",
        ] {
            assert_eq!(taken(text), None, "{text}");
        }
    }

    /// WHEN another command ran since THEN what it says counts, not what the one before it said.
    #[test]
    fn only_the_last_commands_port_is_taken() {
        let failed = "PS C:\\web> npm run dev\n> vite\n\nError: Port 5173 is already in use\n\n";
        assert_eq!(taken(&format!("{failed}PS C:\\web> ")), Some(5173));
        let went_on = format!("{failed}PS C:\\web> curl http://localhost:3000/\nhello\n");
        assert_eq!(taken(&format!("{went_on}PS C:\\web> ")), None);
        let zsh = "\u{276f} npm run dev\nPort 3000 is in use\n\nweb on main\n\u{276f}";
        assert_eq!(taken(zsh), Some(3000));
    }
}
