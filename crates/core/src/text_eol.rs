//! Line-ending fidelity for the Files editor (Electron's `src/shared/text-eol.ts` at 1d9af70f,
//! #504). An editor that hands its text back with one kind of line break would rewrite every line
//! of a CRLF file (a `.bat`, a `.csproj`) on a one-character edit. So the read detects the file's
//! terminator, the editor carries that verdict, and the save re-applies it.

/// A file's line terminator. `Cr` is classic Mac and all but extinct, but a lone CR is a line break
/// to an editor just like a CRLF, so it cannot be lumped in with `Lf`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Eol {
    Lf,
    Crlf,
    Cr,
}

impl Eol {
    /// The name for a toast or status line.
    pub fn label(self) -> &'static str {
        match self {
            Eol::Lf => "LF",
            Eol::Crlf => "CRLF",
            Eol::Cr => "CR",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EolInfo {
    /// The terminator to write back; for a mixed file the most common one.
    pub eol: Eol,
    /// More than one style. Such a file cannot round-trip byte for byte (the editor's
    /// normalisation is lossy), so a save normalises it to `eol`, and the caller says so out loud.
    pub mixed: bool,
}

/// Classifies `text`'s line terminators, counting CRLF pairs, lone LFs and lone CRs apart: a stray
/// CR mid-line (a progress-bar log) becomes a line break in the editor like a real terminator.
/// No line break at all is `Lf`, not mixed (every style writes the same bytes then). A tie prefers
/// CRLF, then LF, then CR.
pub fn detect_eol(text: &str) -> EolInfo {
    let (mut crlf, mut lf, mut cr) = (0usize, 0usize, 0usize);
    let mut bytes = text.bytes().peekable();
    while let Some(b) = bytes.next() {
        match b {
            b'\r' if bytes.next_if_eq(&b'\n').is_some() => crlf += 1,
            b'\r' => cr += 1,
            b'\n' => lf += 1,
            _ => {}
        }
    }
    if crlf + lf + cr == 0 {
        return EolInfo { eol: Eol::Lf, mixed: false };
    }
    let styles = [crlf, lf, cr].iter().filter(|&&n| n > 0).count();
    let eol = if crlf >= lf && crlf >= cr {
        Eol::Crlf
    } else if lf >= cr {
        Eol::Lf
    } else {
        Eol::Cr
    };
    EolInfo { eol, mixed: styles > 1 }
}

/// `text` with every line terminator rewritten to `eol`. Normalises to LF first, so it is
/// idempotent and never turns a CRLF into `\r\r\n`.
pub fn apply_eol(text: &str, eol: Eol) -> String {
    let lf = text.replace("\r\n", "\n").replace('\r', "\n");
    match eol {
        Eol::Lf => lf,
        Eol::Crlf => lf.replace('\n', "\r\n"),
        Eol::Cr => lf.replace('\n', "\r"),
    }
}

#[cfg(test)]
mod tests {
    use super::{Eol, EolInfo, apply_eol, detect_eol};

    fn info(eol: Eol, mixed: bool) -> EolInfo {
        EolInfo { eol, mixed }
    }

    /// What an editor's text box hands back: every CRLF and CR a bare LF.
    fn through_editor(s: &str) -> String {
        s.replace("\r\n", "\n").replace('\r', "\n")
    }

    #[test]
    fn detects_uniform_files() {
        assert_eq!(detect_eol("one\r\ntwo\r\n"), info(Eol::Crlf, false));
        assert_eq!(detect_eol("one\ntwo\n"), info(Eol::Lf, false));
        assert_eq!(detect_eol("one\rtwo\r"), info(Eol::Cr, false));
    }

    #[test]
    fn no_line_break_is_lf_and_not_mixed() {
        assert_eq!(detect_eol("single line"), info(Eol::Lf, false));
        assert_eq!(detect_eol(""), info(Eol::Lf, false));
    }

    #[test]
    fn the_lf_of_a_crlf_pair_is_not_a_lone_lf() {
        // A naive count of '\n' would call every Windows file mixed.
        assert_eq!(detect_eol("a\r\nb\r\nc\r\n"), info(Eol::Crlf, false));
    }

    #[test]
    fn a_mixed_file_is_flagged_and_takes_the_dominant_style() {
        assert_eq!(detect_eol("a\r\nb\r\nc\n"), info(Eol::Crlf, true));
        assert_eq!(detect_eol("a\nb\nc\r\n"), info(Eol::Lf, true));
    }

    #[test]
    fn a_stray_cr_mid_line_is_its_own_style() {
        // One line on disk, two in the editor: saving it back cannot be byte-exact.
        assert_eq!(detect_eol("progress\rdone\n"), info(Eol::Lf, true));
    }

    #[test]
    fn applies_each_style() {
        assert_eq!(apply_eol("a\nb\n", Eol::Crlf), "a\r\nb\r\n");
        assert_eq!(apply_eol("a\nb\n", Eol::Lf), "a\nb\n");
        assert_eq!(apply_eol("a\r\nb\r\n", Eol::Lf), "a\nb\n");
        assert_eq!(apply_eol("a\nb\n", Eol::Cr), "a\rb\r");
    }

    #[test]
    fn applying_crlf_twice_does_not_double_the_cr() {
        assert_eq!(apply_eol("a\r\nb\r\n", Eol::Crlf), "a\r\nb\r\n");
        assert_eq!(apply_eol(&apply_eol("a\nb\n", Eol::Crlf), Eol::Crlf), "a\r\nb\r\n");
    }

    #[test]
    fn text_without_breaks_is_untouched_under_every_style() {
        for eol in [Eol::Lf, Eol::Crlf, Eol::Cr] {
            assert_eq!(apply_eol("no breaks", eol), "no breaks");
        }
    }

    #[test]
    fn detect_then_apply_round_trips_a_uniform_file() {
        for original in ["a\r\nb\r\n", "a\nb\n", "a\rb\r", "no break"] {
            let eol = detect_eol(original).eol;
            assert_eq!(apply_eol(&through_editor(original), eol), original);
        }
    }

    #[test]
    fn labels_each_style() {
        assert_eq!(Eol::Lf.label(), "LF");
        assert_eq!(Eol::Crlf.label(), "CRLF");
        assert_eq!(Eol::Cr.label(), "CR");
    }
}
