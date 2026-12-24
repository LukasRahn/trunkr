//! For the few tests that guard WIRING no unit test reaches (the start, the quit, a status event):
//! they look for a call in the source. Compared without whitespace and without trailing commas,
//! so rustfmt rewrapping a call does not break them; a rename still does, on purpose.
#![cfg(test)]

/// The code of `src` without its `mod tests` (which names the very texts looked for), flattened.
pub fn code(src: &str) -> String {
    const GATE: &str = "#[cfg(test)]";
    let tests = src
        .match_indices(GATE)
        .map(|(at, _)| at)
        .find(|&at| src[at + GATE.len()..].trim_start().starts_with("mod tests"));
    flat(&src[..tests.unwrap_or(src.len())])
}

/// `text` without whitespace and without the trailing comma rustfmt adds to a wrapped list.
pub fn flat(text: &str) -> String {
    let squeezed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    squeezed.replace(",)", ")").replace(",]", "]").replace(",}", "}")
}

/// Where `needle` (flattened too) starts in `code`.
pub fn find(code: &str, needle: &str) -> Option<usize> {
    code.find(&flat(needle))
}

pub fn has(code: &str, needle: &str) -> bool {
    find(code, needle).is_some()
}

#[test]
fn a_rewrapped_call_is_the_same_call() {
    let src = concat!(
        "#[cfg(test)]\nfn helper() {}\n",
        "let x = foo(\n    a,\n    b,\n);\n",
        "#[cfg(test)]\nmod tests {\nbar(a, b)",
    );
    let code = code(src);
    assert!(has(&code, "let x = foo(a, b);"));
    assert!(!has(&code, "let x = foo(b, a);"));
    assert!(!has(&code, "bar(a, b)"), "the tests are left out");
}
