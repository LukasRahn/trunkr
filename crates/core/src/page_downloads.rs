//! What a page in a browser pane downloads: the name a file gets in the Downloads folder
//! ([`download_name`]) and the pane's list of them ([`Downloads`]), as its strips show it.
//!
//! The name is the page's word, so it is cleaned as hostile text: it never leaves the folder, never
//! hides its real ending and never names a device. Nothing here opens a file: one a page chose is
//! only ever shown in its folder.

use std::path::PathBuf;

use crate::agent_tools::invisible;
use crate::js::js_to_fixed;
use crate::sftp::{format_size, is_device_name};

/// How many run at once in one pane. One more is refused.
pub const MAX_RUNNING: usize = 3;
/// How many strips show. What is older is a `+2` in the last one.
pub const STRIPS: usize = 3;
/// How long a finished one stays in its strip, in seconds.
pub const DONE_STAYS: u64 = 12;
/// How many a pane remembers: failed ones stay until the user closes them.
const KEPT: usize = 20;

const MAX_NAME: usize = 120;
/// What is longer than this after the last dot is no ending, but part of the name.
const MAX_ENDING: usize = 20;
const FORBIDDEN: [char; 7] = ['<', '>', ':', '"', '|', '?', '*'];

/// The name a download gets in its folder: the last part of what the page suggests, without
/// control and invisible characters, and good on every system. `file` when nothing is left, and
/// ` (2)` and so on in front of the ending while `exists` says the name is taken.
pub fn download_name(suggested: &str, exists: impl Fn(&str) -> bool) -> String {
    let last = suggested.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last
        .chars()
        .filter(|c| !c.is_control() && !invisible(*c))
        .map(|c| if FORBIDDEN.contains(&c) { '_' } else { c })
        .collect();
    let clean = clean.trim_start_matches([' ', '.']).trim_end_matches([' ', '.']);
    let clean = if clean.is_empty() { "file" } else { clean };
    let first = clean.split('.').next().unwrap_or_default();
    let device = if is_device_name(first.trim_end()) { "_" } else { "" };
    let (stem, ending) = match clean.rfind('.') {
        Some(at) if at > 0 && clean[at..].chars().count() <= MAX_ENDING => clean.split_at(at),
        _ => (clean, ""),
    };
    let with = |more: &str| {
        let room = MAX_NAME - device.len() - ending.chars().count() - more.len();
        let stem: String = stem.chars().take(room).collect();
        format!("{device}{}{more}{ending}", stem.trim_end_matches([' ', '.']))
    };
    let plain = with("");
    if !exists(&plain) {
        return plain;
    }
    (2u32..).map(|n| with(&format!(" ({n})"))).find(|name| !exists(name)).unwrap_or(plain)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// `of` is `None` while the server does not say how long the file is.
    Running {
        got: u64,
        of: Option<u64>,
    },
    /// All of it is there, but the engine's check does not vouch for it: the user keeps it or
    /// not.
    Unsure,
    Done,
    /// Why, as the strip's tooltip says it.
    Failed(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Download {
    pub id: u32,
    pub name: String,
    pub path: PathBuf,
    pub state: State,
}

impl Download {
    /// It goes on, or waits for the user.
    pub fn is_running(&self) -> bool {
        matches!(self.state, State::Running { .. } | State::Unsure)
    }

    /// What stands behind the name: `1.2 of 4.0 MB`, `Downloaded`.
    pub fn text(&self) -> String {
        match self.state {
            State::Running { got, of: Some(of) } if of > 0 => progress(got, of),
            State::Running { got, .. } => format_size(got as f64),
            State::Unsure => "Might be unsafe".into(),
            State::Done => "Downloaded".into(),
            State::Failed(_) => "Download failed".into(),
        }
    }
}

/// `1.2 of 4.0 MB`: both in the unit of the whole.
fn progress(got: u64, of: u64) -> String {
    let whole = format_size(of as f64);
    let unit = whole.rsplit(' ').next().unwrap_or_default();
    let power = ["B", "KB", "MB", "GB", "TB"].iter().position(|u| *u == unit).unwrap_or(0);
    let part = got.min(of) as f64 / 1024f64.powi(power as i32);
    let digits = usize::from(power > 0 && part < 9.95);
    format!("{} of {whole}", js_to_fixed(part, digits))
}

/// A pane's downloads, the newest first.
#[derive(Debug, Default)]
pub struct Downloads(Vec<Download>);

impl Downloads {
    pub fn add(&mut self, id: u32, path: PathBuf) {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.0.insert(0, Download { id, name, path, state: State::Running { got: 0, of: None } });
        if self.0.len() > KEPT
            && let Some(oldest) = self.0.iter().rposition(|d| !d.is_running())
        {
            self.0.remove(oldest);
        }
    }

    /// How download `id` stands now. Returns it when this ended it, or it waits for the user from
    /// now on.
    pub fn set(&mut self, id: u32, state: State) -> Option<&Download> {
        let d = self.0.iter_mut().find(|d| d.id == id && d.is_running())?;
        let was = std::mem::replace(&mut d.state, state);
        (was != state && !matches!(state, State::Running { .. })).then_some(&*d)
    }

    /// Those that run have failed, for `why`: returns them.
    pub fn lose(&mut self, why: &'static str) -> Vec<Download> {
        let running = self.0.iter_mut().filter(|d| d.is_running());
        running
            .map(|d| {
                d.state = State::Failed(why);
                d.clone()
            })
            .collect()
    }

    pub fn get(&self, id: u32) -> Option<&Download> {
        self.0.iter().find(|d| d.id == id)
    }

    pub fn remove(&mut self, id: u32) {
        self.0.retain(|d| d.id != id);
    }

    pub fn count(&self) -> usize {
        self.0.len()
    }

    pub fn running(&self) -> usize {
        self.0.iter().filter(|d| d.is_running()).count()
    }

    /// The ones with a strip, where `fit` have room.
    pub fn strips(&self, fit: usize) -> &[Download] {
        &self.0[..self.0.len().min(STRIPS).min(fit)]
    }

    /// Those of another pane, which go on in this one.
    pub fn take(&mut self, mut other: Downloads) {
        other.0.append(&mut self.0);
        self.0 = other.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hostile_name_stays_a_plain_file_in_the_folder() {
        let free = |_: &str| false;
        for (suggested, name) in [
            ("report.pdf", "report.pdf"),
            (r"..\..\x.exe", "x.exe"),
            ("../../etc/passwd", "passwd"),
            ("CON.txt", "_CON.txt"),
            ("con", "_con"),
            ("aux .tar.gz", "_aux .tar.gz"),
            ("COM1", "_COM1"),
            // The ending shows as what it is.
            ("a.pdf\u{202E}exe", "a.pdfexe"),
            ("a\u{200B}\0\r\n.txt", "a.txt"),
            ("a:b*c?.txt", "a_b_c_.txt"),
            ("file.txt:stream", "file.txt_stream"),
            (".bashrc", "bashrc"),
            ("name. . ", "name"),
            ("", "file"),
            ("..", "file"),
            ("folder/", "file"),
            ("\u{202E}", "file"),
            ("Übersicht 2026.xlsx", "Übersicht 2026.xlsx"),
        ] {
            assert_eq!(download_name(suggested, free), name, "{suggested:?}");
        }
    }

    #[test]
    fn a_long_name_keeps_its_ending_and_a_taken_one_gets_a_number() {
        let free = |_: &str| false;
        let long = download_name(&format!("{}.pdf", "é".repeat(300)), free);
        assert_eq!(long.chars().count(), MAX_NAME);
        assert!(long.ends_with("é.pdf"));
        // What is no ending is cut like the rest.
        assert_eq!(download_name(&"a.b".repeat(100), free).chars().count(), MAX_NAME);
        assert_eq!(
            download_name(&format!("a.{}", "b".repeat(300)), free).chars().count(),
            MAX_NAME
        );

        let taken = |n: &str| ["a.pdf", "a (2).pdf", "b"].contains(&n);
        assert_eq!(download_name("a.pdf", taken), "a (3).pdf");
        assert_eq!(download_name("b", taken), "b (2)");
        let full = format!("{}.pdf", "x".repeat(116));
        let second = download_name(&full, |n| n == full);
        assert_eq!(second.chars().count(), MAX_NAME);
        assert!(second.ends_with("x (2).pdf"));
    }

    #[test]
    fn progress_reads_in_the_unit_of_the_whole() {
        let text = |got, of| {
            let state = State::Running { got, of };
            Download { id: 1, name: String::new(), path: PathBuf::new(), state }.text()
        };
        const MB: u64 = 1024 * 1024;
        assert_eq!(text(MB + MB / 5, Some(4 * MB)), "1.2 of 4.0 MB");
        assert_eq!(text(0, Some(40 * MB)), "0.0 of 40 MB");
        assert_eq!(text(12 * MB, Some(40 * MB)), "12 of 40 MB");
        assert_eq!(text(300, Some(900)), "300 of 900 B");
        // A server that sends more than it said, one that says nothing, and one that says 0.
        assert_eq!(text(5 * MB, Some(4 * MB)), "4.0 of 4.0 MB");
        assert_eq!(text(MB + MB / 5, None), "1.2 MB");
        assert_eq!(text(10, Some(0)), "10 B");
    }

    #[test]
    fn the_newest_three_have_strips() {
        let mut list = Downloads::default();
        for id in 1..=5 {
            list.add(id, PathBuf::from(format!("/downloads/{id}.pdf")));
        }
        let ids = |list: &Downloads| list.strips(9).iter().map(|d| d.id).collect::<Vec<_>>();
        assert_eq!((ids(&list), list.count()), (vec![5, 4, 3], 5));
        assert_eq!(list.strips(1).len(), 1);
        assert_eq!(list.get(5).unwrap().name, "5.pdf");

        assert!(list.set(5, State::Running { got: 1, of: None }).is_none());
        // One the engine does not vouch for asks once, and goes on once it is kept.
        assert_eq!(list.set(5, State::Unsure).unwrap().text(), "Might be unsafe");
        assert!(list.set(5, State::Unsure).is_none());
        assert_eq!(list.running(), 5);
        assert!(list.set(5, State::Running { got: 1, of: None }).is_none());
        assert_eq!(list.set(5, State::Done).unwrap().id, 5);
        // It ended once: what the engine says after that is no news.
        assert!(list.set(5, State::Failed("")).is_none());
        list.remove(5);
        list.remove(4);
        assert_eq!((ids(&list), list.running()), (vec![3, 2, 1], 3));
        let mut others = Downloads::default();
        others.add(7, PathBuf::from("7.pdf"));
        list.take(others);
        assert_eq!(ids(&list), [7, 3, 2]);
        list.remove(7);

        // Failed ones pile up only so far, and a running one is never dropped for them.
        for id in 10..60 {
            list.add(id, PathBuf::from("x"));
            list.set(id, State::Failed("No space"));
        }
        assert_eq!(list.0.len(), KEPT);
        assert!(list.get(1).is_some_and(Download::is_running));
        assert_eq!(list.lose("Gone").iter().map(|d| d.id).collect::<Vec<_>>(), [3, 2, 1]);
        assert!(list.lose("Gone").is_empty());
    }
}
