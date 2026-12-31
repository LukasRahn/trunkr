//! What a file is by the ending of its name, where the app does not show it itself.

/// What the name of a file ends with after its last dot, small. Empty without one, and for a name
/// that is only that (`.gitignore`).
pub fn ending(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    match name.rsplit_once('.') {
        Some((stem, ending)) if !stem.is_empty() => ending.to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// Documents, pictures, sound, video and archives: what the system's own program only shows. Never
/// a program, a script, a shortcut or an installer, nor a document with macros of its own: a
/// project brings those along, and one press would run them; the office files of old (`.doc`) can
/// hold macros under their plain name. So this names what may, and leaves out whatever nobody
/// thought of.
const SHOWN_ELSEWHERE: &[&str] = &[
    "pdf", "epub", "docx", "xlsx", "pptx", "odt", "ods", "odp", "rtf", "csv", "tsv", "txt", "md",
    "markdown", "log", "html", "htm", "svg", "png", "jpg", "jpeg", "jfif", "gif", "webp", "bmp",
    "ico", "tif", "tiff", "avif", "heic", "psd", "ai", "fig", "sketch", "mp3", "wav", "flac",
    "ogg", "opus", "m4a", "aac", "mp4", "m4v", "mov", "mkv", "webm", "avi", "zip", "7z", "tar",
    "gz", "tgz", "xz", "ttf", "otf", "woff", "woff2", "drawio", "stl", "obj", "glb", "gltf",
];

/// What of these is never a text to write in, whatever bytes it has: a PDF's first lines would pass
/// for one.
const NEVER_TEXT: &[&str] = &[
    "pdf", "epub", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "heic", "psd",
    "ai", "fig", "sketch", "mp3", "wav", "flac", "ogg", "opus", "m4a", "aac", "mp4", "m4v", "mov",
    "mkv", "webm", "avi", "zip", "7z", "tar", "gz", "tgz", "xz", "ttf", "otf", "woff", "woff2",
    "glb",
];

/// Whether the file `name` is of a kind that no text editor is for.
pub fn is_never_text(name: &str) -> bool {
    NEVER_TEXT.contains(&ending(name).as_str())
}

/// Whether the file `name` may be opened with the system's own program for it.
pub fn opens_outside(name: &str) -> bool {
    // Windows drops dots and blanks at the end, and what is left could be a program's.
    let plain = name.trim_end_matches(['.', ' ']) == name && !name.contains(':');
    plain && SHOWN_ELSEWHERE.contains(&ending(name).as_str())
}

/// Whether the file `name` is a page: the user's browser opens it.
pub fn is_page(name: &str) -> bool {
    matches!(ending(name).as_str(), "html" | "htm")
}

/// Whether the file `name` is written in Markdown.
pub fn is_markdown(name: &str) -> bool {
    matches!(ending(name).as_str(), "md" | "markdown" | "mdown" | "mkd")
}

/// What kind of file `name` is, in a word: "PDF". Empty where its ending says nothing.
pub fn kind_word(name: &str) -> String {
    let ending = ending(name);
    let plain =
        (1..=8).contains(&ending.len()) && ending.bytes().all(|b| b.is_ascii_alphanumeric());
    if plain { ending.to_ascii_uppercase() } else { String::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_that_runs_opens_outside() {
        for shown in ["a.pdf", "docs/Report.DOCX", "b.c.zip", "page.html"] {
            assert!(opens_outside(shown), "{shown}");
        }
        for runs in [
            "a.exe",
            "a.bat",
            "a.cmd",
            "a.ps1",
            "a.js",
            "a.vbs",
            "a.lnk",
            "a.url",
            "a.msi",
            "a.docm",
            "a.doc",
            "a.XLS",
            "a.sh",
            "a.py",
            "a.jar",
            "a.scr",
            "a.hta",
            "a.app",
            "a.command",
            "a.reg",
            "pdf",
            ".pdf",
            "a.pdf.",
            "a.exe:b.pdf",
            "a.pdf ",
            "a",
            "",
        ] {
            assert!(!opens_outside(runs), "{runs}");
        }
    }

    #[test]
    fn a_kind_is_its_ending() {
        assert_eq!(kind_word("a/b.pdf"), "PDF");
        assert_eq!((kind_word("Makefile"), kind_word(".env")), (String::new(), String::new()));
        assert!(is_markdown("README.MD") && !is_markdown("a.txt") && is_page("a.htm"));
        assert!(is_never_text("a.PDF") && !is_never_text("a.csv") && !is_never_text("a.svg"));
    }
}
