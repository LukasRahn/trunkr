//! Where a link in a file of a project leads: another file of it, a place in this one, or the web.
//! What a file says is data: nothing here reaches past the project's folder, a share or a drive.

use crate::osc::decode_uri_component;

/// Where a link leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lead {
    /// A web page.
    Web,
    /// A heading of the same file.
    Here(String),
    /// A file or folder of the project, by its path from the root (`""`: the root itself), and the
    /// line or the heading in it.
    File { path: String, line: Option<u32>, heading: Option<String> },
    /// Anywhere else.
    Nowhere,
}

/// Where `target` leads, as a file in `folder` (from the project's root, `""` in the root) says it.
pub fn lead(folder: &str, target: &str) -> Lead {
    let target = target.trim();
    if let Some((scheme, _)) = target.split_once(':').filter(|(scheme, _)| is_scheme(scheme)) {
        let web = ["http", "https"].iter().any(|known| scheme.eq_ignore_ascii_case(known));
        return if web { Lead::Web } else { Lead::Nowhere };
    }
    let (path, heading) = target.split_once('#').unwrap_or((target, ""));
    let heading = decoded(heading);
    if path.is_empty() {
        return if heading.is_empty() { Lead::Nowhere } else { Lead::Here(heading) };
    }
    let path = decoded(path.split('?').next().unwrap_or(path)).replace('\\', "/");
    if path.starts_with("//") || path.contains([':', '\0']) {
        return Lead::Nowhere;
    }
    // From the root of the project where it begins with a stroke.
    let from = if path.starts_with('/') { "" } else { folder };
    let mut parts: Vec<&str> = from.split('/').filter(|part| !part.is_empty()).collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Lead::Nowhere;
                }
            }
            part => parts.push(part),
        }
    }
    let line = heading.strip_prefix(['L', 'l']).and_then(|rest| {
        let digits = rest.split(|c: char| !c.is_ascii_digit()).next()?;
        digits.parse().ok()
    });
    let heading = (line.is_none() && !heading.is_empty()).then_some(heading);
    Lead::File { path: parts.join("/"), line, heading }
}

/// `https`, and `c` of `c:\file` too.
fn is_scheme(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
}

/// With its `%20` as blanks; as it is where that is not what it means.
fn decoded(text: &str) -> String {
    decode_uri_component(text).unwrap_or_else(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> Lead {
        Lead::File { path: path.into(), line: None, heading: None }
    }

    #[test]
    fn a_link_leads_from_the_files_own_folder() {
        assert_eq!(lead("docs", "guide.md"), file("docs/guide.md"));
        assert_eq!(lead("docs", "./a%20b.md?raw=1"), file("docs/a b.md"));
        assert_eq!(lead("docs/en", "../../src/main.rs"), file("src/main.rs"));
        assert_eq!(lead("docs", "/LICENSE"), file("LICENSE"));
        assert_eq!(lead("docs", "img\\a.png"), file("docs/img/a.png"));
        assert_eq!(lead("docs", ".."), file(""));
        assert_eq!(lead("", "100%.md"), file("100%.md"));
    }

    #[test]
    fn a_link_names_a_place_too() {
        assert_eq!(lead("", "#set-up"), Lead::Here("set-up".into()));
        let at = |line, heading: Option<&str>| Lead::File {
            path: "a.rs".into(),
            line,
            heading: heading.map(str::to_owned),
        };
        assert_eq!(lead("", "a.rs#L12-L20"), at(Some(12), None));
        assert_eq!(lead("", "a.rs#%C3%BCber"), at(None, Some("\u{fc}ber")));
        assert_eq!(lead("", "#"), Lead::Nowhere);
    }

    /// Nothing leads out of the project, to a share or a drive, or starts a program.
    #[test]
    fn a_link_stays_in_the_project() {
        assert_eq!(lead("", "HTTPS://a.example/x"), Lead::Web);
        for out in [
            "../x",
            "docs/../../x",
            "//host/share/a.png",
            "\\\\host\\a",
            "%5C%5Chost%5Ca",
            "c:/x",
            "C:\\x",
            "file:///c:/x",
            "mailto:a@b.example",
            "javascript:x",
            "a.txt:stream",
            "a%3Ab",
        ] {
            assert_eq!(lead("", out), Lead::Nowhere, "{out}");
        }
    }
}
