//! A terminal's lines quoted into an agent's prompt.

/// The most of it that goes along, and the most lines.
const CHARS: usize = 20_000;
const LINES: usize = 400;

/// `text` as a quote for an agent, with where it is from: a single line behind that, more under it.
/// `None` for nothing but blanks. Of a long text the end counts: what went wrong stands there.
/// `from`: what its terminal is called, none for the agent's own words.
pub fn quote(text: &str, from: Option<&str>) -> Option<String> {
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let full = |line: &&str| !line.is_empty();
    let first = lines.iter().position(|line| full(&line))?;
    let last = lines.iter().rposition(|line| full(&line))?;
    let lines = &lines[first..=last];
    let mut room = CHARS;
    let fits = |line: &&&str| {
        let long = line.chars().count() + 1;
        let fits = long <= room;
        room = room.saturating_sub(long);
        fits
    };
    // The last line goes whatever it is: a single one can be longer than all of the room.
    let kept = lines.iter().rev().take(LINES).take_while(fits).count().max(1);
    let left = lines.len() - kept;
    let from = from.map(|from| {
        let from: String = from.chars().filter(|c| !c.is_control()).collect();
        format!("From the terminal \u{201c}{}\u{201d}:", from.trim())
    });
    if let [line] = lines {
        let line: String = line.trim_start().chars().take(CHARS).collect();
        return Some(match from {
            Some(from) => format!("{from} {line}"),
            None => format!("About \u{201c}{line}\u{201d}:"),
        });
    }
    let mut out = from.unwrap_or_default();
    if left > 0 {
        let lines = if left == 1 { "line" } else { "lines" };
        out += &format!("\n> \u{2026} {left} {lines} before");
    }
    for line in &lines[left..] {
        out += "\n> ";
        out.extend(line.chars().take(CHARS));
    }
    Some(out.trim_start().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selection_is_quoted_with_where_it_is_from() {
        let text = "\n\nerror: no field `total`   \r\n  --> src/main.rs:3\n\n";
        let quoted = "From the terminal \u{201c}npm test\u{201d}:\n> error: no field `total`\n>   \
                      --> src/main.rs:3";
        assert_eq!(quote(text, Some(" npm\u{7} test ")).as_deref(), Some(quoted));
        // One line needs no line break, which some agents would take for the Enter.
        let one = "From the terminal \u{201c}a\u{201d}: error: no field `total`";
        assert_eq!(quote("\n  error: no field `total`  \n", Some("a")).as_deref(), Some(one));
        assert_eq!(quote(" \n\t\n", Some("a")), None);
        // The agent's own words need no name.
        assert_eq!(
            quote(" two tests\n", None).as_deref(),
            Some("About \u{201c}two tests\u{201d}:")
        );
        assert_eq!(quote("a\nb\n", None).as_deref(), Some("> a\n> b"));
    }

    #[test]
    fn of_a_long_text_the_end_goes_along() {
        let long: String = (0..1000).map(|n| format!("line {n}\n")).collect();
        let quoted = quote(&long, Some("a")).unwrap();
        assert!(quoted.contains("> \u{2026} 600 lines before\n> line 600\n"), "{quoted}");
        assert!(quoted.ends_with("> line 999"));
        let wide = quote(&format!("short\n{}", "x".repeat(50_000)), Some("a")).unwrap();
        assert!(wide.contains("1 line before") && wide.chars().count() < CHARS + 100);
    }
}
