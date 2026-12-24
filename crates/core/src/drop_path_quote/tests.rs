//! Electron's `drop-path-quote.test.ts` at 1d9af70f, ported. Every refusal below is one where the
//! alternative (pasting anyway, or escaping on a guess) would make the shell read another argument
//! than the file the user dropped. No raw special character is written here: the awkward ones are
//! built from their code points.

use super::*;

fn cp(n: u32) -> char {
    char::from_u32(n).unwrap()
}

const LSQ: char = '\u{2018}';
const RSQ: char = '\u{2019}';
const LOW9: char = '\u{201a}';
const REV9: char = '\u{201b}';

const ALL_SHELLS: [PasteShell; 6] = [
    PasteShell::PowerShell,
    PasteShell::Cmd,
    PasteShell::Posix,
    PasteShell::Fish,
    PasteShell::Wsl,
    PasteShell::UnixOther,
];

fn ok(path: &str, shell: PasteShell) -> String {
    match quote_path_for(path, shell, None) {
        Ok(text) => text,
        Err(reason) => panic!("expected a quoted path for {path:?}, got the refusal {reason:?}"),
    }
}

fn refusal(path: &str, shell: PasteShell) -> Result<String, PathPasteRefusal> {
    quote_path_for(path, shell, None)
}

// --- refused in every shell: line breaks and control characters ---

#[test]
fn every_c0_del_c1_and_the_separators_are_refused_in_every_shell() {
    let controls = [
        0x00, 0x01, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x1b, 0x1f, 0x7f, 0x80, 0x85, 0x9b,
        0x9f, 0x2028, 0x2029,
    ];
    for shell in ALL_SHELLS {
        for c in controls {
            // The C:\ form so the WSL mapping would otherwise succeed: the refusal must come from
            // the character, not from the mapping.
            let windows = format!("C:\\a{}b", cp(c));
            assert_eq!(
                refusal(&windows, shell),
                Err(PathPasteRefusal::Unsupported),
                "{shell:?} U+{c:x}"
            );
            let unix = format!("/tmp/a{}b", cp(c));
            let unix_shell = if shell == PasteShell::Wsl { PasteShell::Posix } else { shell };
            assert_eq!(
                refusal(&unix, unix_shell),
                Err(PathPasteRefusal::Unsupported),
                "{shell:?} U+{c:x}"
            );
        }
    }
}

#[test]
fn newline_and_cr_are_refused_in_both_path_shapes() {
    // Both shapes, so no OTHER rule of the shell can be what refuses them (the Windows shape alone
    // let unix-other pass without the check: its backslash rule caught it).
    for shell in ALL_SHELLS {
        for p in ["C:\\a\nb", "C:\\a\r\nb", "C:\\a\rb", "/tmp/a\nb", "/tmp/a\r\nb", "/tmp/a\rb"] {
            let shell = if shell == PasteShell::Wsl && p.starts_with('/') {
                PasteShell::Posix
            } else {
                shell
            };
            assert_eq!(refusal(p, shell), Err(PathPasteRefusal::Unsupported), "{shell:?} {p:?}");
        }
    }
}

#[test]
fn an_empty_path_is_refused_in_every_shell() {
    for shell in ALL_SHELLS {
        assert_eq!(refusal("", shell), Err(PathPasteRefusal::Empty), "{shell:?}");
    }
}

#[test]
fn the_characters_just_outside_the_refused_ranges_are_kept() {
    // Space (0x20), tilde (0x7e) and NBSP (0xa0) border the refused ranges: off by one, these would
    // be refused too.
    let nbsp = cp(0xa0);
    assert_eq!(ok(&format!("/a b~c{nbsp}d"), PasteShell::Posix), format!("'/a b~c{nbsp}d'"));
    assert_eq!(
        ok(&format!("C:\\a b~c{nbsp}d"), PasteShell::PowerShell),
        format!("'C:\\a b~c{nbsp}d'")
    );
}

#[test]
fn a_path_longer_than_windows_can_name_is_refused_the_longest_one_is_not() {
    let longest = format!("/{}", "a".repeat(MAX_PASTE_PATH_LENGTH - 1));
    assert_eq!(ok(&longest, PasteShell::Posix).len(), MAX_PASTE_PATH_LENGTH + 2);
    let longer = format!("/{}", "a".repeat(MAX_PASTE_PATH_LENGTH));
    assert_eq!(refusal(&longer, PasteShell::Posix), Err(PathPasteRefusal::Unsupported));
    // The length is JavaScript's, in UTF-16 units: an astral character counts twice, so this is
    // over the limit in UTF-16 while its count of characters is half of it.
    let astral = format!("/{}", "\u{1f600}".repeat(MAX_PASTE_PATH_LENGTH / 2 + 1));
    assert_eq!(refusal(&astral, PasteShell::Posix), Err(PathPasteRefusal::Unsupported));
}

// --- POSIX sh/bash/zsh: single quotes, nothing inside is special ---

#[test]
fn posix_quotes_a_plain_path_and_one_with_spaces() {
    assert_eq!(ok("/Users/me/file.txt", PasteShell::Posix), "'/Users/me/file.txt'");
    assert_eq!(ok("/Users/me/My File.txt", PasteShell::Posix), "'/Users/me/My File.txt'");
}

#[test]
fn posix_closes_escapes_and_reopens_a_single_quote() {
    assert_eq!(ok("/tmp/it's here", PasteShell::Posix), "'/tmp/it'\\''s here'");
    assert_eq!(ok("''", PasteShell::Posix), "''\\'''\\'''");
}

#[test]
fn posix_keeps_everything_a_shell_would_expand_literal() {
    let nasty = "/tmp/$HOME $(rm -rf x) `id` !! *?[a] ~ \\n ; & | < > # { } %";
    assert_eq!(ok(nasty, PasteShell::Posix), format!("'{nasty}'"));
}

// --- fish: single quotes with its two escapes ---

#[test]
fn fish_escapes_backslashes_and_quotes_backslashes_first() {
    assert_eq!(ok("/tmp/a\\b", PasteShell::Fish), "'/tmp/a\\\\b'");
    assert_eq!(ok("/tmp/it's", PasteShell::Fish), "'/tmp/it\\'s'");
    // The order matters: the quote's own escape must not be doubled afterwards.
    assert_eq!(ok("/tmp/a\\'b", PasteShell::Fish), "'/tmp/a\\\\\\'b'");
    assert_eq!(ok("/tmp/ends\\", PasteShell::Fish), "'/tmp/ends\\\\'");
}

#[test]
fn fish_keeps_dollar_parentheses_and_globs_literal() {
    assert_eq!(ok("/tmp/$x (1) *", PasteShell::Fish), "'/tmp/$x (1) *'");
}

// --- PowerShell: single-quoted verbatim string ---

#[test]
fn powershell_quotes_a_windows_path_with_spaces() {
    assert_eq!(
        ok("C:\\Users\\me\\My File.txt", PasteShell::PowerShell),
        "'C:\\Users\\me\\My File.txt'"
    );
}

#[test]
fn powershell_doubles_an_ascii_single_quote() {
    assert_eq!(ok("C:\\it's", PasteShell::PowerShell), "'C:\\it''s'");
}

#[test]
fn powershell_keeps_dollar_backtick_double_quotes_and_brackets_literal() {
    let p = "C:\\proj\\app\\[id]\\$env:X `n $(calc) \"q\" & | ;";
    assert_eq!(ok(p, PasteShell::PowerShell), format!("'{p}'"));
}

#[test]
fn powershell_refuses_all_four_typographic_single_quotes() {
    for q in [LSQ, RSQ, LOW9, REV9] {
        let p = format!("C:\\Lukas{q}s notes.txt");
        assert_eq!(
            refusal(&p, PasteShell::PowerShell),
            Err(PathPasteRefusal::Unsupported),
            "U+{:x}",
            u32::from(q)
        );
    }
}

#[test]
fn powershell_keeps_the_typographic_double_quotes() {
    let (l, r) = (cp(0x201c), cp(0x201d));
    assert_eq!(ok(&format!("C:\\{l}x{r}"), PasteShell::PowerShell), format!("'C:\\{l}x{r}'"));
}

// --- cmd: double quotes, refusing what cmd expands inside them ---

#[test]
fn cmd_quotes_a_plain_path_keeping_the_operators_literal_inside_quotes() {
    assert_eq!(
        ok("C:\\a b\\x & y (1) ^ < > |.txt", PasteShell::Cmd),
        "\"C:\\a b\\x & y (1) ^ < > |.txt\""
    );
}

#[test]
fn cmd_refuses_what_a_shell_expands_inside_double_quotes() {
    // `$` and the backtick: a bash started in the cmd pane would expand them inside "…" (#506).
    for p in
        ["C:\\100%\\x", "C:\\%PATH%", "C:\\wow!.txt", "C:\\a\"b", "C:\\a$(calc).txt", "C:\\`id`"]
    {
        assert_eq!(refusal(p, PasteShell::Cmd), Err(PathPasteRefusal::Unsupported), "{p}");
    }
}

#[test]
fn cmd_doubles_a_trailing_backslash() {
    assert_eq!(ok("C:\\", PasteShell::Cmd), "\"C:\\\\\"");
    assert_eq!(ok("C:\\dir", PasteShell::Cmd), "\"C:\\dir\"");
}

// --- an unknown macOS/Linux shell: POSIX quotes over a safe subset ---

#[test]
fn unix_other_quotes_a_plain_path() {
    assert_eq!(ok("/Users/me/My File.txt", PasteShell::UnixOther), "'/Users/me/My File.txt'");
}

#[test]
fn unix_other_refuses_quote_backslash_and_bang() {
    for p in ["/tmp/it's", "/tmp/a\\b", "/tmp/wow!"] {
        assert_eq!(refusal(p, PasteShell::UnixOther), Err(PathPasteRefusal::Unsupported), "{p}");
    }
}

// --- WSL: a Windows path as the distro sees it ---

fn wsl(path: &str, distro: Option<&str>) -> Option<String> {
    windows_path_to_wsl(path, distro)
}

#[test]
fn a_drive_path_maps_to_mnt_lower_casing_only_the_drive_letter() {
    assert_eq!(
        wsl("C:\\Users\\Me\\My File.txt", None).as_deref(),
        Some("/mnt/c/Users/Me/My File.txt")
    );
    assert_eq!(wsl("D:\\", None).as_deref(), Some("/mnt/d"));
    assert_eq!(wsl("d:", None).as_deref(), Some("/mnt/d"));
    assert_eq!(wsl("E:/a/b", None).as_deref(), Some("/mnt/e/a/b"));
}

#[test]
fn wsl_dollar_and_wsl_localhost_map_only_for_the_panes_own_distro() {
    assert_eq!(
        wsl("\\\\wsl$\\Ubuntu\\home\\x\\f.txt", Some("Ubuntu")).as_deref(),
        Some("/home/x/f.txt")
    );
    assert_eq!(
        wsl("\\\\wsl.localhost\\Ubuntu\\home\\x", Some("ubuntu")).as_deref(),
        Some("/home/x")
    );
    assert_eq!(wsl("\\\\WSL.LOCALHOST\\Ubuntu", Some("Ubuntu")).as_deref(), Some("/"));
    assert_eq!(wsl("\\\\wsl$\\Debian\\home\\x", Some("Ubuntu")), None);
    // Unknown distro (what the app passes today): no distro path is ever guessed.
    assert_eq!(wsl("\\\\wsl$\\Ubuntu\\home\\x", None), None);
}

#[test]
fn every_other_unc_path_and_the_long_path_form_have_no_wsl_name() {
    assert_eq!(wsl("\\\\server\\share\\x", Some("Ubuntu")), None);
    assert_eq!(wsl("\\\\?\\C:\\x", Some("Ubuntu")), None);
    assert_eq!(wsl("relative\\x", Some("Ubuntu")), None);
}

#[test]
fn a_drive_letter_without_a_separator_after_it_has_no_wsl_name() {
    // JavaScript's `^([A-Za-z]):(?:[\\/](.*))?$` wants a separator or the end after the colon, and
    // its `.` takes no line terminator.
    assert_eq!(wsl("C:x", None), None);
    assert_eq!(wsl("1:\\x", None), None);
    assert_eq!(wsl("C:\\a\nb", None), None);
    assert_eq!(wsl("\\\\wsl$\\Ubuntu\\a\u{2028}b", Some("Ubuntu")), None);
}

#[test]
fn wsl_quotes_the_mapped_path_the_posix_way() {
    assert_eq!(ok("C:\\it's here", PasteShell::Wsl), "'/mnt/c/it'\\''s here'");
    assert_eq!(refusal("\\\\server\\share\\x", PasteShell::Wsl), Err(PathPasteRefusal::NoWslPath));
    let own = quote_path_for("\\\\wsl$\\Ubuntu\\srv\\$x", PasteShell::Wsl, Some("Ubuntu"));
    assert_eq!(own.as_deref(), Ok("'/srv/$x'"));
}

#[test]
fn wsl_refuses_a_bang_for_a_csh_login_shell() {
    // tcsh would put the last command in place of `!!`, quotes or not.
    assert_eq!(refusal("C:\\x\\a!!.txt", PasteShell::Wsl), Err(PathPasteRefusal::Unsupported));
    let own = quote_path_for("\\\\wsl$\\Ubuntu\\srv\\a!b", PasteShell::Wsl, Some("Ubuntu"));
    assert_eq!(own, Err(PathPasteRefusal::Unsupported));
}

#[test]
fn the_mapped_path_never_holds_a_backslash() {
    // What keeps the spelling right in fish too.
    assert!(!ok("C:\\a\\b\\c", PasteShell::Wsl).contains('\\'));
}

// --- pasteTargetFor: the shell, from the binary the pty runs ---

fn target(file: &str, windows: bool) -> PasteTarget {
    paste_target_for(file, windows)
}

#[test]
fn the_windows_shells_are_known_by_their_exe_without_case() {
    let ps = PasteTarget::Shell(PasteShell::PowerShell);
    assert_eq!(target("C:\\Program Files\\PowerShell\\7\\pwsh.exe", true), ps);
    assert_eq!(target("C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe", true), ps);
    assert_eq!(target("C:\\Windows\\System32\\CMD.EXE", true), PasteTarget::Shell(PasteShell::Cmd));
    assert_eq!(target("C:\\Windows\\System32\\wsl.exe", true), PasteTarget::Shell(PasteShell::Wsl));
}

#[test]
fn ssh_is_remote_on_every_platform() {
    assert_eq!(target("C:\\Windows\\System32\\OpenSSH\\ssh.exe", true), PasteTarget::Remote);
    assert_eq!(target("/usr/bin/ssh", false), PasteTarget::Remote);
    // The SSH exit relay runs ssh behind the askpass helper (#850).
    assert_eq!(target("C:\\Apps\\Manifold\\manifold-askpass.exe", true), PasteTarget::Remote);
    assert_eq!(target("/opt/manifold/manifold-askpass", false), PasteTarget::Remote);
}

#[test]
fn anything_else_on_windows_is_unknown_never_a_guess_between_git_bash_and_wsl() {
    for file in [
        "C:\\Program Files\\Git\\bin\\bash.exe",
        "C:\\Windows\\System32\\bash.exe",
        "C:\\tools\\nu.exe",
    ] {
        assert_eq!(target(file, true), PasteTarget::Unknown, "{file}");
    }
}

#[test]
fn macos_and_linux_posix_shells_fish_pwsh_and_the_rest() {
    for s in ["/bin/zsh", "/bin/bash", "/bin/sh", "/usr/bin/dash", "/bin/ksh"] {
        assert_eq!(target(s, false), PasteTarget::Shell(PasteShell::Posix), "{s}");
    }
    assert_eq!(target("/opt/homebrew/bin/fish", false), PasteTarget::Shell(PasteShell::Fish));
    assert_eq!(target("/usr/local/bin/pwsh", false), PasteTarget::Shell(PasteShell::PowerShell));
    assert_eq!(target("/bin/tcsh", false), PasteTarget::Shell(PasteShell::UnixOther));
    assert_eq!(target("/usr/bin/nu", false), PasteTarget::Shell(PasteShell::UnixOther));
}

#[test]
fn only_the_name_is_read_so_a_folder_called_ssh_does_not_make_a_shell_remote() {
    assert_eq!(target("/home/me/ssh/bin/zsh", false), PasteTarget::Shell(PasteShell::Posix));
    assert_eq!(target("C:\\ssh\\pwsh.exe", true), PasteTarget::Shell(PasteShell::PowerShell));
    // A backslash is no separator off Windows: the whole thing is one name there.
    assert_eq!(
        target("C:\\Windows\\System32\\OpenSSH\\ssh", false),
        PasteTarget::Shell(PasteShell::UnixOther)
    );
}

// --- pastePathsText: the text a drop types ---

#[test]
fn paths_are_joined_with_one_space_and_end_with_one_space_never_a_line_terminator() {
    let r = paste_paths_text(
        &["C:\\a b.txt", "C:\\c.txt"],
        PasteTarget::Shell(PasteShell::PowerShell),
        None,
    );
    assert_eq!(r.as_deref(), Ok("'C:\\a b.txt' 'C:\\c.txt' "));
    assert!(!r.unwrap().contains(['\r', '\n']));
}

#[test]
fn one_refused_path_refuses_the_whole_drop() {
    let cmd = PasteTarget::Shell(PasteShell::Cmd);
    assert_eq!(
        paste_paths_text(&["C:\\fine.txt", "C:\\100%.txt"], cmd, None),
        Err(PathPasteRefusal::Unsupported)
    );
    let posix = PasteTarget::Shell(PasteShell::Posix);
    assert_eq!(paste_paths_text(&["/ok", ""], posix, None), Err(PathPasteRefusal::Empty));
}

#[test]
fn a_remote_pane_and_an_unknown_shell_are_refused_before_any_path_is_looked_at() {
    assert_eq!(
        paste_paths_text(&["/tmp/x"], PasteTarget::Remote, None),
        Err(PathPasteRefusal::Remote)
    );
    assert_eq!(
        paste_paths_text(&["C:\\x"], PasteTarget::Unknown, None),
        Err(PathPasteRefusal::UnknownShell)
    );
    // …also with paths that would be refused on their own.
    assert_eq!(paste_paths_text(&[""], PasteTarget::Remote, None), Err(PathPasteRefusal::Remote));
}

#[test]
fn no_paths_and_too_many_are_refused() {
    let posix = PasteTarget::Shell(PasteShell::Posix);
    assert_eq!(paste_paths_text(&[], posix, None), Err(PathPasteRefusal::Empty));
    let names: Vec<String> = (0..=MAX_PASTE_PATHS).map(|i| format!("/f{i}")).collect();
    let all: Vec<&str> = names.iter().map(String::as_str).collect();
    assert!(paste_paths_text(&all[..MAX_PASTE_PATHS], posix, None).is_ok());
    assert_eq!(paste_paths_text(&all, posix, None), Err(PathPasteRefusal::TooMany));
}

#[test]
fn the_wsl_distro_is_passed_through_to_the_mapping() {
    let wsl = PasteTarget::Shell(PasteShell::Wsl);
    let own = paste_paths_text(&["\\\\wsl$\\Ubuntu\\home\\x"], wsl, Some("Ubuntu"));
    assert_eq!(own.as_deref(), Ok("'/home/x' "));
    assert_eq!(
        paste_paths_text(&["\\\\wsl$\\Ubuntu\\home\\x"], wsl, None),
        Err(PathPasteRefusal::NoWslPath)
    );
}

#[test]
fn every_refusal_has_a_short_toast() {
    let all = [
        PathPasteRefusal::NoPane,
        PathPasteRefusal::Empty,
        PathPasteRefusal::TooMany,
        PathPasteRefusal::Unsupported,
        PathPasteRefusal::Remote,
        PathPasteRefusal::UnknownShell,
        PathPasteRefusal::NoWslPath,
    ];
    for r in all {
        let text = r.text();
        assert!(!text.is_empty() && text.len() <= 40, "{r:?}: {text}");
    }
}
