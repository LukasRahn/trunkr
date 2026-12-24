//! Syntax highlighting for the Files editor (Electron's `src/shared/syntax-highlight.ts` at
//! 1d9af70f): which language a path is written in, and a text's tokens as byte ranges. Electron
//! builds an HTML overlay from sticky regexes, some with lookbehind; here every regex is a small
//! scanner, tried in Electron's order by the same first-match tokenizer, so the tokens are exactly
//! Electron's spans (the golden test renders them back into Electron's HTML, byte for byte).
//!
//! Text that no rule colours is not a token. Every token starts and ends on a char boundary, and
//! the tokens come in order without overlapping.

use std::collections::HashMap;
use std::ops::Range;

use crate::chrome::Rgba;
use crate::palette::ThemeId;

/// A language the editor colours (`Lang`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Js,
    Ts,
    Json,
    Python,
    Shell,
    Css,
    Html,
    Markdown,
    Yaml,
    Ini,
    Generic,
    Plain,
}

/// What a token is (`TokenType`), which the theme colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Comment,
    String,
    Number,
    Keyword,
    Literal,
    Function,
    Variable,
    Tag,
    Attr,
    Heading,
    Meta,
}

impl Kind {
    pub const ALL: [Kind; 11] = [
        Kind::Comment,
        Kind::String,
        Kind::Number,
        Kind::Keyword,
        Kind::Literal,
        Kind::Function,
        Kind::Variable,
        Kind::Tag,
        Kind::Attr,
        Kind::Heading,
        Kind::Meta,
    ];

    /// Its colour in `theme` (`--syn-<name>`, `themes.ts`): one set for the dark themes, one for
    /// Light, and their own for the five that bring one.
    pub fn colour(self, theme: ThemeId) -> Rgba {
        // In `ALL`'s order.
        const DARK: [u32; 11] = [
            0x7a8779, 0x8bbf8b, 0xd9b06c, 0x6a9fd4, 0xc890c8, 0x86b4e0, 0xe08a8a, 0xd16969,
            0x7fc0b0, 0x8fc7c7, 0xd4a3d4,
        ];
        const LIGHT: [u32; 11] = [
            0x8a8f88, 0x116329, 0x9a6700, 0x0550ae, 0x6639ba, 0x0969da, 0xa40e26, 0xc0392b,
            0x1b7c83, 0x1b7c83, 0x8250df,
        ];
        const NORD: [u32; 11] = [
            0x616e88, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xd08770, 0xbf616a,
            0x8fbcbb, 0x88c0d0, 0xb48ead,
        ];
        const DRACULA: [u32; 11] = [
            0x6272a4, 0xf1fa8c, 0xbd93f9, 0xff79c6, 0xbd93f9, 0x50fa7b, 0xffb86c, 0xff79c6,
            0x50fa7b, 0x8be9fd, 0xbd93f9,
        ];
        const GRUVBOX: [u32; 11] = [
            0x928374, 0xb8bb26, 0xd3869b, 0xfb4934, 0xd3869b, 0xfabd2f, 0x83a598, 0xfb4934,
            0x8ec07c, 0x8ec07c, 0xd3869b,
        ];
        const TOKYO: [u32; 11] = [
            0x565f89, 0x9ece6a, 0xff9e64, 0xbb9af7, 0xff9e64, 0x7aa2f7, 0xf7768e, 0xf7768e,
            0x73daca, 0x7dcfff, 0xbb9af7,
        ];
        const CATPPUCCIN: [u32; 11] = [
            0x6c7086, 0xa6e3a1, 0xfab387, 0xcba6f7, 0xfab387, 0x89b4fa, 0xf38ba8, 0xf38ba8,
            0x94e2d5, 0x89dceb, 0xf5c2e7,
        ];
        const SOLARIZED_LIGHT: [u32; 11] = [
            0x93a1a1, 0x2aa198, 0xd33682, 0x859900, 0x6c71c4, 0x268bd2, 0xcb4b16, 0xdc322f,
            0xb58900, 0x268bd2, 0x6c71c4,
        ];
        let set = match theme {
            ThemeId::Graphite | ThemeId::Ocean | ThemeId::Amber => &DARK,
            ThemeId::Light => &LIGHT,
            ThemeId::Nord => &NORD,
            ThemeId::Dracula => &DRACULA,
            ThemeId::Gruvbox => &GRUVBOX,
            ThemeId::Tokyo => &TOKYO,
            ThemeId::Catppuccin => &CATPPUCCIN,
            ThemeId::SolarizedLight => &SOLARIZED_LIGHT,
        };
        Rgba::hex(set[self as usize])
    }

    /// Electron's name for it (its class `tk-<name>`).
    pub fn name(self) -> &'static str {
        match self {
            Kind::Comment => "comment",
            Kind::String => "string",
            Kind::Number => "number",
            Kind::Keyword => "keyword",
            Kind::Literal => "literal",
            Kind::Function => "function",
            Kind::Variable => "variable",
            Kind::Tag => "tag",
            Kind::Attr => "attr",
            Kind::Heading => "heading",
            Kind::Meta => "meta",
        }
    }
}

/// A coloured stretch of the text, in bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub range: Range<usize>,
    pub kind: Kind,
}

impl Lang {
    /// The language of a file by its name (`languageForPath`): a few bare names and dotfiles,
    /// the `.env.*` family, else the extension, without regard to case. Anything else is plain.
    pub fn for_path(path: &str) -> Lang {
        let base = path.rsplit(['/', '\\']).next().unwrap_or("");
        let lower = base.to_lowercase();
        if let Some(lang) = named(&BARE_NAMES, &lower) {
            return lang;
        }
        if lower.starts_with(".env.") {
            return Lang::Ini;
        }
        match lower.rfind('.') {
            Some(dot) if dot > 0 => named(&EXTENSIONS, &lower[dot + 1..]).unwrap_or(Lang::Plain),
            _ => Lang::Plain,
        }
    }
}

/// Bare file names (lower case) without a telling extension (`BARE_MAP`).
const BARE_NAMES: [(Lang, &str); 4] = [
    (Lang::Shell, ".bashrc .zshrc .bash_profile .profile .zshenv .zprofile"),
    (Lang::Shell, ".bash_aliases .bash_logout"),
    (Lang::Ini, ".env .gitconfig .npmrc .editorconfig .gitmodules"),
    (Lang::Generic, "dockerfile makefile cmakelists.txt"),
];

/// Extensions (lower case) by language (`EXT_MAP`). PowerShell is not shell, but shares what the
/// rules colour: `#` comments, `$var`, quotes. The config family is `ini`.
const EXTENSIONS: [(Lang, &str); 12] = [
    (Lang::Js, "js mjs cjs jsx"),
    (Lang::Ts, "ts mts cts tsx"),
    (Lang::Json, "json jsonc json5 jsonl webmanifest"),
    (Lang::Python, "py pyw pyi"),
    (Lang::Shell, "sh bash zsh ksh fish ps1 psm1 psd1"),
    (Lang::Css, "css scss sass less"),
    (Lang::Html, "html htm xhtml xml svg vue svelte xsl xslt xsd plist"),
    (Lang::Markdown, "md markdown mdx"),
    (Lang::Yaml, "yml yaml"),
    (Lang::Ini, "ini conf cfg cnf toml properties env desktop service"),
    (Lang::Generic, "c h cc cpp cxx hpp hh hxx go rs java kt kts cs swift php rb pl scala"),
    (Lang::Generic, "groovy gradle dart zig mm ino proto"),
];

fn named(table: &[(Lang, &str)], name: &str) -> Option<Lang> {
    table.iter().find(|(_, names)| listed(names, name)).map(|(lang, _)| *lang)
}

/// `code`'s tokens in `lang` (`highlight`), in order.
pub fn highlight(code: &str, lang: Lang) -> Vec<Token> {
    let mut out = Vec::new();
    match lang {
        Lang::Plain => {}
        Lang::Html => html(code, &mut out),
        Lang::Markdown => markdown(code, &mut out),
        Lang::Js => tokenize(code, 0, JS, &mut out),
        Lang::Ts => tokenize(code, 0, TS, &mut out),
        Lang::Json => tokenize(code, 0, JSON, &mut out),
        Lang::Python => tokenize(code, 0, PYTHON, &mut out),
        Lang::Shell => tokenize(code, 0, SHELL, &mut out),
        Lang::Css => tokenize(code, 0, CSS, &mut out),
        Lang::Yaml => tokenize(code, 0, YAML, &mut out),
        Lang::Ini => tokenize(code, 0, INI, &mut out),
        Lang::Generic => tokenize(code, 0, GENERIC, &mut out),
    }
    out
}

// --- keywords ------------------------------------------------------------------------------------

const JS_KEYWORDS: &str = "break case catch class const continue debugger default delete do else
    export extends finally for function if import in instanceof new return super switch this throw
    try typeof var void while with yield let static async await get set of";
const TS_KEYWORDS: &str = "break case catch class const continue debugger default delete do else
    export extends finally for function if import in instanceof new return super switch this throw
    try typeof var void while with yield let static async await get set of interface type enum
    implements namespace declare readonly abstract keyof infer satisfies as is asserts unique
    override public private protected any unknown never boolean number string object symbol bigint";
const JS_LITERALS: &str = "true false null undefined NaN Infinity";
const PY_KEYWORDS: &str = "and as assert async await break class continue def del elif else except
    finally for from global if import in is lambda nonlocal not or pass raise return try while with
    yield match case";
const PY_LITERALS: &str = "True False None";
const SHELL_KEYWORDS: &str = "if then elif else fi for while do done case esac function in select
    until return break continue local export readonly declare unset shift";
const GENERIC_KEYWORDS: &str = "auto bool break byte case catch char class const constexpr continue
    default delete do double else enum explicit extern final float for friend func goto if impl
    inline int interface long map mut mutable namespace new noexcept operator override package
    private protected pub public range ref register return short signed sizeof static strictfp
    struct super switch synchronized template this throw throws trait transient try typedef typename
    union unsafe unsigned use using val var virtual void volatile when where while yield abstract
    assert boolean chan defer dyn extends fallthrough fn go implements instanceof internal lazy let
    match mod move native object open select sealed suspend crate";
const GENERIC_LITERALS: &str = "true false null nil None nullptr undefined NaN";
/// Compared in lower case: config files spell their booleans every which way.
const INI_LITERALS: &str = "true false on off yes no none null";
const YAML_LITERALS: &str = "true false null yes no on off True False Null Yes No On Off TRUE FALSE
    NULL YES NO ON OFF";

fn listed(list: &str, word: &str) -> bool {
    list.split_ascii_whitespace().any(|w| w == word)
}

/// A bare identifier (`wordType`): keyword, then literal, then a call (right before `(`), else
/// not coloured.
fn word_kind(text: &str, code: &str, end: usize, keywords: &str, literals: &str) -> Option<Kind> {
    if listed(keywords, text) {
        Some(Kind::Keyword)
    } else if listed(literals, text) {
        Some(Kind::Literal)
    } else if code.as_bytes().get(end) == Some(&b'(') {
        Some(Kind::Function)
    } else {
        None
    }
}

fn js_word_kind(text: &str, code: &str, end: usize) -> Option<Kind> {
    word_kind(text, code, end, JS_KEYWORDS, JS_LITERALS)
}

fn ts_word_kind(text: &str, code: &str, end: usize) -> Option<Kind> {
    word_kind(text, code, end, TS_KEYWORDS, JS_LITERALS)
}

fn py_word_kind(text: &str, code: &str, end: usize) -> Option<Kind> {
    word_kind(text, code, end, PY_KEYWORDS, PY_LITERALS)
}

fn shell_word_kind(text: &str, code: &str, end: usize) -> Option<Kind> {
    word_kind(text, code, end, SHELL_KEYWORDS, "")
}

fn generic_word_kind(text: &str, code: &str, end: usize) -> Option<Kind> {
    word_kind(text, code, end, GENERIC_KEYWORDS, GENERIC_LITERALS)
}

fn yaml_word_kind(text: &str, _: &str, _: usize) -> Option<Kind> {
    listed(YAML_LITERALS, text).then_some(Kind::Literal)
}

fn ini_word_kind(text: &str, _: &str, _: usize) -> Option<Kind> {
    listed(INI_LITERALS, &text.to_ascii_lowercase()).then_some(Kind::Literal)
}

// --- characters ----------------------------------------------------------------------------------

fn ch(code: &str, i: usize) -> Option<char> {
    code.get(i..).and_then(|s| s.chars().next())
}

/// JavaScript's `\s`.
fn space(c: char) -> bool {
    ('\t'..='\r').contains(&c)
        || ('\u{2000}'..='\u{200a}').contains(&c)
        || matches!(c, ' ' | '\u{a0}' | '\u{1680}' | '\u{2028}' | '\u{2029}' | '\u{202f}')
        || matches!(c, '\u{205f}' | '\u{3000}' | '\u{feff}')
}

/// What JavaScript's `.` does not match.
fn line_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// `\w`.
fn word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

fn word_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_'
}

fn digit(c: &u8) -> bool {
    c.is_ascii_digit()
}

/// The end of the run of bytes from `i` that `f` takes.
fn run(b: &[u8], i: usize, f: impl Fn(u8) -> bool) -> usize {
    b[i.min(b.len())..].iter().position(|&c| !f(c)).map_or(b.len(), |k| i + k)
}

/// The end of the run of chars from `i` that `f` takes.
fn run_chars(code: &str, i: usize, f: impl Fn(char) -> bool) -> usize {
    code[i..].char_indices().find(|&(_, c)| !f(c)).map_or(code.len(), |(k, _)| i + k)
}

fn digits(b: &[u8], i: usize) -> usize {
    run(b, i, |c| c.is_ascii_digit())
}

/// Past the first `close` from `from`, or the end when there is none.
fn past(code: &str, from: usize, close: &str) -> usize {
    code[from..].find(close).map_or(code.len(), |k| from + k + close.len())
}

/// Where the line holding `i` ends: its `\n`, or the end.
fn line_end(code: &str, i: usize) -> usize {
    code[i..].find('\n').map_or(code.len(), |k| i + k)
}

/// `(?<!\S)`: at the start, or after a space.
fn after_space(code: &str, i: usize) -> bool {
    code[..i].chars().next_back().is_none_or(space)
}

/// `(?<=(?:^|\n)[ \t]*(?:- )*)`: nothing but blanks, then (with `dashes`) `- ` list markers,
/// between the line's start and `i`.
fn line_lead(code: &str, i: usize, dashes: bool) -> bool {
    let b = code.as_bytes();
    let mut p = i;
    while dashes && p >= 2 && b[p - 1] == b' ' && b[p - 2] == b'-' {
        p -= 2;
    }
    while p > 0 && matches!(b[p - 1], b' ' | b'\t') {
        p -= 1;
    }
    p == 0 || b[p - 1] == b'\n'
}

// --- the rules -----------------------------------------------------------------------------------

/// One rule's scanner: the end of its match at `i`, which is never empty.
type Scan = fn(&str, usize) -> Option<usize>;
/// A word's kind from its text, the whole text and where it ends; `None` leaves it uncoloured.
type Classify = fn(&str, &str, usize) -> Option<Kind>;
/// Asked only when the rule failed at its opener: an index the rule cannot match before (`Dead`),
/// 0 for none. It keeps a rule that scans to the end of the line before it fails from doing that
/// at every position of a long line (#516).
type Dead = fn(&str, usize, &mut Finder<'_>) -> usize;

enum Emit {
    Kind(Kind),
    /// Taken, so no later rule looks inside it, but not coloured.
    Plain,
    Word(Classify),
}

struct Rule {
    emit: Emit,
    scan: Scan,
    dead: Option<(u8, Dead)>,
}

const fn rule(kind: Kind, scan: Scan) -> Rule {
    Rule { emit: Emit::Kind(kind), scan, dead: None }
}

const fn words(classify: Classify, scan: Scan) -> Rule {
    Rule { emit: Emit::Word(classify), scan, dead: None }
}

const fn dead(kind: Kind, scan: Scan, opener: u8, hook: Dead) -> Rule {
    Rule { emit: Emit::Kind(kind), scan, dead: Some((opener, hook)) }
}

static JS: &[Rule] = &[
    rule(Kind::Meta, shebang),
    rule(Kind::Comment, line_slash),
    rule(Kind::Comment, block_comment),
    rule(Kind::String, template),
    rule(Kind::String, dq),
    rule(Kind::String, sq),
    rule(Kind::Number, number),
    words(js_word_kind, js_word),
];

static TS: &[Rule] = &[
    rule(Kind::Meta, shebang),
    rule(Kind::Comment, line_slash),
    rule(Kind::Comment, block_comment),
    rule(Kind::String, template),
    rule(Kind::String, dq),
    rule(Kind::String, sq),
    rule(Kind::Number, number),
    words(ts_word_kind, js_word),
];

static JSON: &[Rule] = &[
    rule(Kind::Attr, json_key),
    rule(Kind::String, dq),
    rule(Kind::Number, json_number),
    rule(Kind::Literal, json_literal),
];

static PYTHON: &[Rule] = &[
    rule(Kind::Meta, shebang),
    rule(Kind::Comment, hash_comment),
    rule(Kind::String, triple_dq),
    rule(Kind::String, triple_sq),
    rule(Kind::String, dq),
    rule(Kind::String, sq),
    rule(Kind::Variable, py_decorator),
    rule(Kind::Number, py_number),
    words(py_word_kind, word_at),
];

static SHELL: &[Rule] = &[
    rule(Kind::Meta, shebang),
    rule(Kind::Comment, hash_comment_ws),
    rule(Kind::String, dq),
    rule(Kind::String, sq),
    dead(Kind::Variable, sh_brace, b'$', sh_brace_dead),
    dead(Kind::Variable, sh_paren, b'$', sh_paren_dead),
    rule(Kind::Variable, sh_name),
    rule(Kind::Variable, sh_special),
    rule(Kind::Number, number),
    words(shell_word_kind, word_at),
];

static CSS: &[Rule] = &[
    rule(Kind::Comment, block_comment),
    rule(Kind::String, dq),
    rule(Kind::String, sq),
    rule(Kind::Meta, css_at_rule),
    rule(Kind::Number, css_hex),
    rule(Kind::Attr, css_prop),
    rule(Kind::Number, css_number),
    Rule { emit: Emit::Plain, scan: css_ident, dead: None },
];

static YAML: &[Rule] = &[
    rule(Kind::Comment, hash_comment_ws),
    rule(Kind::Tag, yaml_list),
    rule(Kind::Variable, yaml_anchor),
    rule(Kind::String, dq),
    rule(Kind::String, sq),
    rule(Kind::Attr, yaml_key),
    rule(Kind::Number, yaml_number),
    words(yaml_word_kind, word_at),
];

static INI: &[Rule] = &[
    rule(Kind::Comment, hash_comment_ws),
    rule(Kind::Comment, semi_comment_ws),
    rule(Kind::Tag, ini_section),
    rule(Kind::String, dq),
    rule(Kind::String, sq),
    rule(Kind::Attr, ini_key),
    rule(Kind::Number, number),
    words(ini_word_kind, word_at),
];

static GENERIC: &[Rule] = &[
    rule(Kind::Meta, shebang),
    rule(Kind::Comment, line_slash),
    rule(Kind::Comment, block_comment),
    rule(Kind::String, dq),
    rule(Kind::String, sq),
    rule(Kind::Number, number),
    words(generic_word_kind, word_at),
];

static MD_INLINE: &[Rule] = &[
    rule(Kind::Meta, md_code),
    rule(Kind::Meta, md_bold),
    rule(Kind::Meta, md_italic),
    dead(Kind::Meta, md_link, b'[', md_link_dead),
];

// --- the tokenizer -------------------------------------------------------------------------------

/// The first `ch` at or after `at` (`makeFinder`). The tokenizer only moves forward, so an answer
/// is reused while it still lies ahead: each search is amortized O(1).
struct Finder<'a> {
    code: &'a [u8],
    memo: HashMap<u8, (usize, Option<usize>)>,
}

impl Finder<'_> {
    fn find(&mut self, c: u8, at: usize) -> Option<usize> {
        // Reusable only when computed from no later than `at` and not behind it.
        if let Some(&(from, idx)) = self.memo.get(&c)
            && at >= from
            && idx.is_none_or(|x| x >= at)
        {
            return idx;
        }
        let idx = self.code.get(at..).and_then(|s| s.iter().position(|&x| x == c)).map(|k| at + k);
        self.memo.insert(c, (at, idx));
        idx
    }

    fn line_end(&mut self, i: usize) -> usize {
        self.find(b'\n', i).unwrap_or(self.code.len())
    }
}

/// One pass over `code`, always forward (`tokenize`): at each position the rules in order, the
/// first match taken whole; where none matches, one char goes by uncoloured. `base` is where
/// `code` starts in the whole text.
fn tokenize(code: &str, base: usize, rules: &[Rule], out: &mut Vec<Token>) {
    let mut dead = vec![0; rules.len()];
    let mut finder = Finder { code: code.as_bytes(), memo: HashMap::new() };
    let mut i = 0;
    'scan: while i < code.len() {
        for (r, rule) in rules.iter().enumerate() {
            if i < dead[r] {
                continue;
            }
            if let Some(end) = (rule.scan)(code, i) {
                let kind = match rule.emit {
                    Emit::Kind(kind) => Some(kind),
                    Emit::Plain => None,
                    Emit::Word(classify) => classify(&code[i..end], code, end),
                };
                if let Some(kind) = kind {
                    out.push(Token { range: base + i..base + end, kind });
                }
                i = end;
                continue 'scan;
            }
            if let Some((opener, hook)) = rule.dead
                && code.as_bytes()[i] == opener
            {
                dead[r] = dead[r].max(hook(code, i, &mut finder));
            }
        }
        i += ch(code, i).map_or(1, char::len_utf8);
    }
}

// --- scanners: comments and strings --------------------------------------------------------------

/// `^#![^\n]*`: only at the very start.
fn shebang(code: &str, i: usize) -> Option<usize> {
    (i == 0 && code.starts_with("#!")).then(|| line_end(code, 0))
}

fn line_slash(code: &str, i: usize) -> Option<usize> {
    code[i..].starts_with("//").then(|| line_end(code, i))
}

/// `/* … */`, or to the end when it is not closed.
fn block_comment(code: &str, i: usize) -> Option<usize> {
    if !code[i..].starts_with("/*") {
        return None;
    }
    Some(past(code, i + 2, "*/"))
}

fn hash_comment(code: &str, i: usize) -> Option<usize> {
    (code.as_bytes()[i] == b'#').then(|| line_end(code, i))
}

/// A `#` comment only after a space or at the start, so a `#` inside a word stays.
fn hash_comment_ws(code: &str, i: usize) -> Option<usize> {
    (code.as_bytes()[i] == b'#' && after_space(code, i)).then(|| line_end(code, i))
}

fn semi_comment_ws(code: &str, i: usize) -> Option<usize> {
    (code.as_bytes()[i] == b';' && after_space(code, i)).then(|| line_end(code, i))
}

/// `(?:\\.|[^q\\\n])*` from `j`: up to the closing quote, the line's end, or a backslash before a
/// line break or the end.
fn quoted_body(code: &str, mut j: usize, q: u8) -> usize {
    let b = code.as_bytes();
    while let Some(&c) = b.get(j) {
        if c == q || c == b'\n' {
            break;
        }
        if c == b'\\' {
            match ch(code, j + 1) {
                Some(next) if !line_break(next) => j += 1 + next.len_utf8(),
                _ => break,
            }
        } else {
            j += 1;
        }
    }
    j
}

/// `"(?:\\.|[^"\\\n])*"?`: an unclosed string runs to the line's end.
fn quoted(code: &str, i: usize, q: u8) -> Option<usize> {
    let b = code.as_bytes();
    if b[i] != q {
        return None;
    }
    let end = quoted_body(code, i + 1, q);
    Some(if b.get(end) == Some(&q) { end + 1 } else { end })
}

fn dq(code: &str, i: usize) -> Option<usize> {
    quoted(code, i, b'"')
}

fn sq(code: &str, i: usize) -> Option<usize> {
    quoted(code, i, b'\'')
}

/// A template literal, across lines, to its closing backtick or the end.
fn template(code: &str, i: usize) -> Option<usize> {
    let b = code.as_bytes();
    if b[i] != b'`' {
        return None;
    }
    let mut j = i + 1;
    while let Some(&c) = b.get(j) {
        match c {
            b'`' => break,
            b'\\' => match ch(code, j + 1) {
                Some(next) => j += 1 + next.len_utf8(),
                None => break,
            },
            _ => j += 1,
        }
    }
    Some(if b.get(j) == Some(&b'`') { j + 1 } else { j })
}

/// `"""…"""` (or `'''`), or to the end.
fn triple(code: &str, i: usize, q: &str) -> Option<usize> {
    if !code[i..].starts_with(q) {
        return None;
    }
    Some(past(code, i + 3, q))
}

fn triple_dq(code: &str, i: usize) -> Option<usize> {
    triple(code, i, "\"\"\"")
}

fn triple_sq(code: &str, i: usize) -> Option<usize> {
    triple(code, i, "'''")
}

// --- scanners: numbers and words -----------------------------------------------------------------

/// `\d+\.?\d*|\.\d+`.
fn decimal(b: &[u8], i: usize) -> Option<usize> {
    let d = digits(b, i);
    if d > i {
        return Some(if b.get(d) == Some(&b'.') { digits(b, d + 1) } else { d });
    }
    (b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(digit)).then(|| digits(b, i + 1))
}

/// `(?:[eE][+-]?\d+)?` at `j`.
fn exponent(b: &[u8], j: usize) -> usize {
    if !matches!(b.get(j), Some(b'e' | b'E')) {
        return j;
    }
    let k = if matches!(b.get(j + 1), Some(b'+' | b'-')) { j + 2 } else { j + 1 };
    let end = digits(b, k);
    if end > k { end } else { j }
}

fn hex(c: u8) -> bool {
    c.is_ascii_hexdigit()
}

fn bin(c: u8) -> bool {
    c == b'0' || c == b'1'
}

fn oct(c: u8) -> bool {
    (b'0'..=b'7').contains(&c)
}

/// `0x…`, `0b…`, `0o…`, else a decimal with its exponent (and, `imaginary`, Python's `j`).
fn number_at(code: &str, i: usize, imaginary: bool) -> Option<usize> {
    let b = code.as_bytes();
    if b[i] == b'0' {
        let radix: Option<fn(u8) -> bool> = match b.get(i + 1) {
            Some(b'x' | b'X') => Some(hex),
            Some(b'b' | b'B') => Some(bin),
            Some(b'o' | b'O') => Some(oct),
            _ => None,
        };
        if let Some(f) = radix {
            let end = run(b, i + 2, f);
            if end > i + 2 {
                return Some(end);
            }
        }
    }
    let mut j = exponent(b, decimal(b, i)?);
    if imaginary && matches!(b.get(j), Some(b'j' | b'J')) {
        j += 1;
    }
    Some(j)
}

fn number(code: &str, i: usize) -> Option<usize> {
    number_at(code, i, false)
}

fn py_number(code: &str, i: usize) -> Option<usize> {
    number_at(code, i, true)
}

fn json_number(code: &str, i: usize) -> Option<usize> {
    let b = code.as_bytes();
    let p = if b[i] == b'-' { i + 1 } else { i };
    decimal(b, p).map(|j| exponent(b, j))
}

/// `-?(?:\d*\.\d+|\d+)(?:%|[a-zA-Z]+)?`.
fn css_number(code: &str, i: usize) -> Option<usize> {
    let b = code.as_bytes();
    let p = if b[i] == b'-' { i + 1 } else { i };
    let d = digits(b, p);
    let end = if b.get(d) == Some(&b'.') && b.get(d + 1).is_some_and(digit) {
        digits(b, d + 1)
    } else if d > p {
        d
    } else {
        return None;
    };
    if b.get(end) == Some(&b'%') {
        return Some(end + 1);
    }
    Some(run(b, end, |c| c.is_ascii_alphabetic()))
}

/// `-?\d[\d_]*(?:\.\d+)?` with an exponent.
fn yaml_number(code: &str, i: usize) -> Option<usize> {
    let b = code.as_bytes();
    let p = if b[i] == b'-' { i + 1 } else { i };
    if !b.get(p).is_some_and(digit) {
        return None;
    }
    let mut j = run(b, p + 1, |c| c.is_ascii_digit() || c == b'_');
    if b.get(j) == Some(&b'.') && b.get(j + 1).is_some_and(digit) {
        j = digits(b, j + 1);
    }
    Some(exponent(b, j))
}

/// `[A-Za-z_$][\w$]*`.
fn js_word(code: &str, i: usize) -> Option<usize> {
    let b = code.as_bytes();
    (word_start(b[i]) || b[i] == b'$').then(|| run(b, i + 1, |c| word(c) || c == b'$'))
}

/// `[A-Za-z_]\w*`.
fn word_at(code: &str, i: usize) -> Option<usize> {
    let b = code.as_bytes();
    word_start(b[i]).then(|| run(b, i + 1, word))
}

/// `@` and a name, after the `@`.
fn prefixed_word(code: &str, i: usize, prefix: u8) -> Option<usize> {
    let b = code.as_bytes();
    (b[i] == prefix && b.get(i + 1).is_some_and(|&c| word_start(c))).then(|| run(b, i + 2, word))
}

fn py_decorator(code: &str, i: usize) -> Option<usize> {
    prefixed_word(code, i, b'@')
}

// --- scanners: JSON and CSS ----------------------------------------------------------------------

/// A closed string followed by `:` (across spaces and lines).
fn json_key(code: &str, i: usize) -> Option<usize> {
    let b = code.as_bytes();
    if b[i] != b'"' {
        return None;
    }
    let end = quoted_body(code, i + 1, b'"');
    if b.get(end) != Some(&b'"') {
        return None;
    }
    (b.get(run_chars(code, end + 1, space)) == Some(&b':')).then_some(end + 1)
}

/// `true`, `false` or `null`, not followed by a word character.
fn json_literal(code: &str, i: usize) -> Option<usize> {
    let n = ["true", "false", "null"].iter().find(|w| code[i..].starts_with(**w))?.len();
    (!code.as_bytes().get(i + n).is_some_and(|&c| word(c))).then_some(i + n)
}

fn css_at_rule(code: &str, i: usize) -> Option<usize> {
    let b = code.as_bytes();
    if b[i] != b'@' {
        return None;
    }
    let end = run(b, i + 1, |c| c.is_ascii_alphabetic() || c == b'-');
    (end > i + 1).then_some(end)
}

/// `#` and 3 to 8 hex digits, no more.
fn css_hex(code: &str, i: usize) -> Option<usize> {
    let b = code.as_bytes();
    if b[i] != b'#' {
        return None;
    }
    let end = run(b, i + 1, hex);
    (3..=8).contains(&(end - i - 1)).then_some(end)
}

/// `-?` then a letter (or, `underscore`, an `_`), then `[\w-]*`.
fn css_name(code: &str, i: usize, underscore: bool) -> Option<usize> {
    let b = code.as_bytes();
    let p = if b[i] == b'-' { i + 1 } else { i };
    let first = *b.get(p)?;
    if !(first.is_ascii_alphabetic() || (underscore && first == b'_')) {
        return None;
    }
    Some(run(b, p + 1, |c| word(c) || c == b'-'))
}

/// A property: a name followed by `:` (across spaces).
fn css_prop(code: &str, i: usize) -> Option<usize> {
    let end = css_name(code, i, false)?;
    (code.as_bytes().get(run_chars(code, end, space)) == Some(&b':')).then_some(end)
}

fn css_ident(code: &str, i: usize) -> Option<usize> {
    css_name(code, i, true)
}

// --- scanners: shell -----------------------------------------------------------------------------

/// `$` + `open`, to `close` on the same line.
fn sh_delimited(code: &str, i: usize, open: u8, close: u8) -> Option<usize> {
    let b = code.as_bytes();
    if b[i] != b'$' || b.get(i + 1) != Some(&open) {
        return None;
    }
    let end = run(b, i + 2, |c| c != close && c != b'\n');
    (b.get(end) == Some(&close)).then_some(end + 1)
}

fn sh_brace(code: &str, i: usize) -> Option<usize> {
    sh_delimited(code, i, b'{', b'}')
}

fn sh_paren(code: &str, i: usize) -> Option<usize> {
    sh_delimited(code, i, b'(', b')')
}

/// `${` failed: no `}` before the line's end, which a later `${` on it would need too.
fn sh_brace_dead(code: &str, i: usize, next: &mut Finder) -> usize {
    if code.as_bytes().get(i + 1) == Some(&b'{') { next.line_end(i) } else { 0 }
}

fn sh_paren_dead(code: &str, i: usize, next: &mut Finder) -> usize {
    if code.as_bytes().get(i + 1) == Some(&b'(') { next.line_end(i) } else { 0 }
}

fn sh_name(code: &str, i: usize) -> Option<usize> {
    prefixed_word(code, i, b'$')
}

/// `$1`, `$#`, `$?`, `$@`, `$!`, `$*`, `$$`, `$-`.
fn sh_special(code: &str, i: usize) -> Option<usize> {
    let b = code.as_bytes();
    let special = b.get(i + 1).is_some_and(|&c| c.is_ascii_digit() || b"#?@!*$-".contains(&c));
    (b[i] == b'$' && special).then_some(i + 2)
}

// --- scanners: YAML and ini ----------------------------------------------------------------------

/// A list's `-`: after a space or at the start, before a space.
fn yaml_list(code: &str, i: usize) -> Option<usize> {
    let marker = code.as_bytes()[i] == b'-' && after_space(code, i);
    (marker && ch(code, i + 1).is_some_and(space)).then_some(i + 1)
}

/// `&anchor` or `*alias`.
fn yaml_anchor(code: &str, i: usize) -> Option<usize> {
    let b = code.as_bytes();
    let sigil = matches!(b[i], b'&' | b'*') && b.get(i + 1).is_some_and(|&c| word_start(c));
    sigil.then(|| run(b, i + 2, |c| word(c) || c == b'-'))
}

/// A key: first on its line (after blanks and `- ` markers), words with blanks between them, and
/// `:` after it (across spaces) followed by a space or the end. Its one possible end is the last
/// word before the `:` (Electron's `YAML_KEY` note), so the scan never goes back.
fn yaml_key(code: &str, i: usize) -> Option<usize> {
    if !word(code.as_bytes()[i]) || !line_lead(code, i, true) {
        return None;
    }
    let body = |c: char| !space(c) && c != ':' && c != '#';
    let mut end = run_chars(code, i + 1, body);
    loop {
        let gap = run_chars(code, end, |c| space(c) && c != '\n');
        let next = run_chars(code, gap, body);
        if gap == end || next == gap {
            break;
        }
        end = next;
    }
    let colon = run_chars(code, end, space);
    let ok = code.as_bytes().get(colon) == Some(&b':') && ch(code, colon + 1).is_none_or(space);
    ok.then_some(end)
}

/// `[section]` or `[[table]]`, first on its line.
fn ini_section(code: &str, i: usize) -> Option<usize> {
    let b = code.as_bytes();
    if b[i] != b'[' || !line_lead(code, i, false) {
        return None;
    }
    let from = if b.get(i + 1) == Some(&b'[') { i + 2 } else { i + 1 };
    let close = run(b, from, |c| c != b']' && c != b'\n');
    if b.get(close) != Some(&b']') {
        return None;
    }
    Some(if b.get(close + 1) == Some(&b']') { close + 2 } else { close + 1 })
}

/// The first word on a line, before `=`, `:` or a blank and a value (`listen 80;`).
fn ini_key(code: &str, i: usize) -> Option<usize> {
    let b = code.as_bytes();
    if !word_start(b[i]) || !line_lead(code, i, false) {
        return None;
    }
    let end = run(b, i + 1, |c| word(c) || c == b'.' || c == b'-');
    let value = run(b, end, |c| c == b' ' || c == b'\t');
    let ok = matches!(b.get(value), Some(b'=' | b':'))
        || (value > end && ch(code, value).is_some_and(|c| !space(c)));
    ok.then_some(end)
}

// --- HTML ----------------------------------------------------------------------------------------

/// Tags and their attributes (`highlightHtml`); text between tags stays uncoloured.
fn html(code: &str, out: &mut Vec<Token>) {
    let b = code.as_bytes();
    let mut i = 0;
    while let Some(lt) = code[i..].find('<').map(|k| i + k) {
        // A comment, or a doctype / processing instruction / CDATA: one token to its end. A
        // comment's `-->` is looked for past its `<!--`.
        let opaque = if code[lt..].starts_with("<!--") {
            Some(("-->", 4, Kind::Comment))
        } else if matches!(b.get(lt + 1), Some(b'!' | b'?')) {
            Some((">", 0, Kind::Meta))
        } else {
            None
        };
        i = match opaque {
            Some((close, from, kind)) => {
                let stop = past(code, lt + from, close);
                out.push(Token { range: lt..stop, kind });
                stop
            }
            None => html_tag(code, lt, out),
        };
    }
}

/// `[^\s=>/"']`: what an attribute's name or bare value is made of.
fn attr_char(c: char) -> bool {
    !space(c) && !matches!(c, '=' | '>' | '/' | '"' | '\'')
}

/// A tag from its `<` through its `>` (or the end): the name, then attribute names and values.
fn html_tag(code: &str, lt: usize, out: &mut Vec<Token>) -> usize {
    let b = code.as_bytes();
    let mut j = lt + 1;
    if b.get(j) == Some(&b'/') {
        j += 1;
    }
    if b.get(j).is_some_and(u8::is_ascii_alphabetic) {
        let end = run(b, j + 1, |c| word(c) || c == b':' || c == b'-');
        out.push(Token { range: j..end, kind: Kind::Tag });
        j = end;
    }
    // Right after `=` comes a value, not another name.
    let mut after_eq = false;
    while let Some(c) = ch(code, j).filter(|&c| c != '>') {
        if c == '"' || c == '\'' {
            let stop = past(code, j + 1, &code[j..j + 1]);
            out.push(Token { range: j..stop, kind: Kind::String });
            j = stop;
            after_eq = false;
        } else if c == '=' {
            j += 1;
            after_eq = true;
        } else if space(c) {
            j += c.len_utf8();
        } else {
            let end = run_chars(code, j, attr_char);
            if end > j {
                let kind = if after_eq { Kind::String } else { Kind::Attr };
                out.push(Token { range: j..end, kind });
                j = end;
            } else {
                j += c.len_utf8();
            }
            after_eq = false;
        }
    }
    if b.get(j) == Some(&b'>') { j + 1 } else { j }
}

// --- Markdown ------------------------------------------------------------------------------------

/// `` `code` `` (kept whole, so no other inline rule looks inside).
fn md_code(code: &str, i: usize) -> Option<usize> {
    let b = code.as_bytes();
    if b[i] != b'`' {
        return None;
    }
    let end = run(b, i + 1, |c| c != b'`' && c != b'\n');
    (b.get(end) == Some(&b'`')).then_some(end + 1)
}

/// `**bold**` or `__bold__`, to the first closing pair on the line.
fn md_bold(code: &str, i: usize) -> Option<usize> {
    let pair = ["**", "__"].into_iter().find(|p| code[i..].starts_with(*p))?;
    let eol = line_end(code, i + 2);
    code[i + 2..eol].find(pair).map(|k| i + 2 + k + 2)
}

/// `*it*` or `_it_`, not empty.
fn md_italic(code: &str, i: usize) -> Option<usize> {
    let b = code.as_bytes();
    let q = b[i];
    if q != b'*' && q != b'_' {
        return None;
    }
    let end = run(b, i + 1, |c| c != q && c != b'\n');
    (end > i + 1 && b.get(end) == Some(&q)).then_some(end + 1)
}

/// `[label](target)` on one line.
fn md_link(code: &str, i: usize) -> Option<usize> {
    let b = code.as_bytes();
    if b[i] != b'[' {
        return None;
    }
    let rb = run(b, i + 1, |c| c != b']' && c != b'\n');
    if b.get(rb) != Some(&b']') || b.get(rb + 1) != Some(&b'(') {
        return None;
    }
    let rp = run(b, rb + 2, |c| c != b')' && c != b'\n');
    (b.get(rp) == Some(&b')')).then_some(rp + 1)
}

/// A link failed at `[` (`mdLinkDead`). Its label ends at the first `]`: with none on the line, no
/// `[` on it can match; one not followed by `(` fails every `[` before it; one followed by `(`
/// failed for want of a `)`, which every later `[` would need from the same empty stretch.
fn md_link_dead(code: &str, i: usize, next: &mut Finder) -> usize {
    let eol = next.line_end(i);
    match next.find(b']', i + 1) {
        Some(rb) if rb < eol && code.as_bytes().get(rb + 1) != Some(&b'(') => rb,
        _ => eol,
    }
}

/// ```` ``` ```` or `~~~` after leading spaces: a fence opens or closes.
fn is_fence(line: &str) -> bool {
    let rest = line.trim_start_matches(space);
    rest.starts_with("```") || rest.starts_with("~~~")
}

/// Line by line (`highlightMarkdown`): fences as tags, the code inside them uncoloured, other
/// lines by [`markdown_line`]. A CRLF's `\r` stays outside every token.
fn markdown(code: &str, out: &mut Vec<Token>) {
    let mut in_fence = false;
    let mut start = 0;
    for raw in code.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if is_fence(line) {
            in_fence = !in_fence;
            out.push(Token { range: start..start + line.len(), kind: Kind::Tag });
        } else if !in_fence {
            markdown_line(line, start, out);
        }
        start += raw.len() + 1;
    }
}

/// A heading (`#` to `######`, a space, its text), a quote (`>`), a list item (`-`, `*`, `+` or
/// `1.`, a space), each only when the rest holds no line break; else inline marks only.
fn markdown_line(line: &str, base: usize, out: &mut Vec<Token>) {
    let b = line.as_bytes();
    let at = |r: Range<usize>, kind| Token { range: base + r.start..base + r.end, kind };
    let hashes = run(b, 0, |c| c == b'#');
    if (1..=6).contains(&hashes) {
        let text = run_chars(line, hashes, space);
        if text > hashes && !line[text..].contains(line_break) {
            out.push(at(0..hashes, Kind::Tag));
            if text < line.len() {
                out.push(at(text..line.len(), Kind::Heading));
            }
            return;
        }
    }
    let lead = run_chars(line, 0, space);
    let quote = run(b, lead, |c| c == b'>');
    if quote > lead && !line[quote..].contains(line_break) {
        out.push(at(lead..quote, Kind::Tag));
        tokenize(&line[quote..], base + quote, MD_INLINE, out);
        return;
    }
    let marker = match b.get(lead) {
        Some(b'-' | b'*' | b'+') => Some(lead + 1),
        Some(c) if c.is_ascii_digit() => {
            let d = digits(b, lead);
            (b.get(d) == Some(&b'.')).then_some(d + 1)
        }
        _ => None,
    };
    if let Some(marker) = marker {
        let text = run_chars(line, marker, space);
        if text > marker && !line[text..].contains(line_break) {
            out.push(at(lead..marker, Kind::Tag));
            tokenize(&line[text..], base + text, MD_INLINE, out);
            return;
        }
    }
    tokenize(line, base, MD_INLINE, out);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_by_file_name() {
        let cases = [
            ("a.js", Lang::Js),
            ("a.MJS", Lang::Js),
            ("src/foo/bar.ts", Lang::Ts),
            ("src\\foo\\bar.TSX", Lang::Ts),
            ("data.json", Lang::Json),
            ("x.PY", Lang::Python),
            ("run.sh", Lang::Shell),
            ("a.scss", Lang::Css),
            ("page.html", Lang::Html),
            ("icon.svg", Lang::Html),
            ("readme.MD", Lang::Markdown),
            ("conf.yaml", Lang::Yaml),
            ("main.go", Lang::Generic),
            ("lib.rs", Lang::Generic),
            ("build.gradle", Lang::Generic),
            ("api.proto", Lang::Generic),
            ("data.jsonl", Lang::Json),
            ("sheet.XSLT", Lang::Html),
            ("deploy.ps1", Lang::Shell),
            ("nginx.conf", Lang::Ini),
            ("/etc/php/php.INI", Lang::Ini),
            ("Cargo.toml", Lang::Ini),
            ("app.properties", Lang::Ini),
            ("manifold.desktop", Lang::Ini),
            (".bashrc", Lang::Shell),
            ("/home/u/.zshrc", Lang::Shell),
            (".profile", Lang::Shell),
            (".zshenv", Lang::Shell),
            (".npmrc", Lang::Ini),
            (".gitconfig", Lang::Ini),
            (".editorconfig", Lang::Ini),
            ("Dockerfile", Lang::Generic),
            ("makefile", Lang::Generic),
            ("CMakeLists.txt", Lang::Generic),
            (".env", Lang::Ini),
            (".env.local", Lang::Ini),
            ("project/.ENV.Production", Lang::Ini),
            (".environment-notes.md", Lang::Markdown),
            ("notes.txt", Lang::Plain),
            ("archive.tar.gz", Lang::Plain),
            ("LICENSE", Lang::Plain),
            (".gitignore", Lang::Plain),
            ("", Lang::Plain),
            ("q.sql", Lang::Plain),
            ("init.lua", Lang::Plain),
            ("run.bat", Lang::Plain),
        ];
        for (path, lang) in cases {
            assert_eq!(Lang::for_path(path), lang, "{path}");
        }
    }

    /// A long line of openers that never close stays linear (#516): the dead zones skip it.
    #[test]
    fn unclosed_openers_on_a_long_line_stay_cheap() {
        let shell = "${A $(B ".repeat(20_000);
        assert!(highlight(&shell, Lang::Shell).is_empty());
        let links = "[".repeat(100_000);
        assert!(highlight(&links, Lang::Markdown).is_empty());
        let labels = "[a] ".repeat(25_000);
        assert!(highlight(&labels, Lang::Markdown).is_empty());
    }
}
