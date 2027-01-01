# vendor

## gpui-pre (0.3.9, with Trunkr's patch)

`gpui-pre/` is the crate `gpui-pre` 0.3.9 from crates.io as it is (Apache-2.0, `LICENSE-APACHE`),
plus the change in `gpui-pre.patch`. The workspace's `Cargo.toml` puts it in place of the
registry's copy (`[patch.crates-io]`), so every crate that names `gpui-pre = "=0.3.9"` builds it.

What the patch adds (#1005): a window can keep every line of text it painted, with where it shows,
for the scripted run (`--script`, `crates/app/src/script.rs`) that clicks on a text or waits for
one.

- `Window::record_painted_text(true)` switches it on (off by default: a normal run keeps nothing);
  `Window::painted_text()` gives the last drawn frame's lines as `PaintedText` (the text, its
  bounds, and the part of them its content mask lets show).
- `ShapedLine::paint` and `WrappedLine::paint` note each line before painting it; a frame that
  reuses a view's paint (`reuse_paint`) copies that view's lines too.
- A window test can switch on the accessibility tree (#1201): the test window keeps what gpui
  gives its accessibility adapter, and `VisualTestContext::simulate_a11y_activation` connects a
  client as a screen reader or a dictation app would; `Window::debug_a11y_tree_json` then shows
  the tree.
- A `?` that ends a word (nothing or a blank after it) wraps with that word and never stands alone
  on the next line; inside an address the text may still break before it (`LineWrapper::joins_word`,
  used by `wrap_line`, `truncate_wrapped_line` and the layout of wrapped text).
- A shortcut (`Ctrl+Shift+F`) goes to the next line whole: a `+` joins what stands beside it.
- `KeystrokeEvent::is_held` tells a keystroke interceptor that a key is held down, as the key event
  itself does: a chord that closes something counts once per press.
- `Window::set_focus_fallback` names what keys and actions go to while the focused element is not in
  the drawn frame, or nothing has the focus: gpui gives them to the window's root node, which handles
  none, so a shortcut or a menu entry right after a dialog was lost without a word.
- `Window::is_covered` says, while a frame is painted, whether something that takes the mouse lies
  over a hitbox in it, or nothing of that shows: an agent's question counts only while it lies free.
- `Window::retouch` makes what a window shows from the frame it drew, each time one is shown, and
  `Window::show_again` asks for the drawn one again: a theme's wave of light goes through the window
  while no view is drawn (`crates/app/src/theme_wave.rs`). `Window::drawn_scene` is what it starts
  from. A lost graphics card ends it. An image dropped meanwhile goes when it ends. Until then
  `Window::is_covered` says so of everything, and `Window::is_as_drawn_for` how long it is over: no
  question is answered under the look before. `Window::presses` counts what the user presses, types
  and scrolls: the wave hurries on then.
- Each change in the code is marked with a `Trunkr:` comment.

A path crate has no source, so two checks see it differently: `ci/notices/check.sh` lets
`vendor/*` through as the crates.io crate it copies (the notices name `gpui-pre 0.3.9`), and
cargo-audit, which matches advisories by a crate's source, no longer looks at it. An advisory for
gpui-pre is then for a bump to carry over.

### A gpui bump

1. Copy the new version from the cargo registry into `vendor/gpui-pre/`, without
   `.cargo_vcs_info.json` and `.cargo-ok`.
2. `cd vendor && patch -p0 < gpui-pre.patch`, and carry over by hand what no longer applies.
3. Write the patch again: the registry's copy in a throwaway folder as `gpui-pre`, from there
   `diff -ruN gpui-pre <repo>/vendor/gpui-pre`, every file header shortened to `gpui-pre/<path>`
   as now.
4. Update this file's version, and `cargo build`: `Cargo.lock` loses gpui-pre's checksum, as a
   path crate has none.

## portable-pty (0.9.0, with Trunkr's patch)

`portable-pty/` is the crate `portable-pty` 0.9.0 from crates.io as it is (MIT, `LICENSE.md`; its
files are wezterm's `pty/` at f8921727a11b, the commit its `.cargo_vcs_info.json` names, and the
published `Cargo.toml`), plus the change in `portable-pty.patch`, put in place of the registry's copy
the same way (`[patch.crates-io]`).

What the patch changes (#1152): which `conpty.dll` a pseudoconsole comes from. The crate loaded one
by its bare name, so through the DLL search path: the program's folder, but also the current folder
and every folder on `PATH`. Now it loads none unless the program names one.

- `portable_pty::win::use_conpty_dll(Some(path))`, before the first pseudoconsole, names the DLL by
  its absolute path; `None`, or no call, keeps Windows' own (kernel32's). The first call counts.
- The named DLL is loaded with `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32`,
  so what it loads in turn comes from its own folder or System32 alone.
- A pseudoconsole of the named DLL gets `PSEUDOCONSOLE_GLYPH_WIDTH_WCSWIDTH`: it counts columns per
  character, as alacritty does, not per grapheme.
- `trunkr_term::conpty` names the bundled one only once its bytes are the pinned ones.
- `MasterPty::clear` empties the console's screen but for the cursor's row, by the named DLL's
  `ConptyClearPseudoConsole`; `clears` says whether there is one (Windows' own has none, and a Unix
  pty has no screen).
- Each change in the code is marked with a `Trunkr:` comment.

### A portable-pty bump

1. Copy the new version from the cargo registry into `vendor/portable-pty/`, without
   `.cargo_vcs_info.json` and `.cargo-ok`.
2. `cd vendor && patch -p0 < portable-pty.patch`, and carry over by hand what no longer applies.
3. Write the patch again as for gpui (`portable-pty/<path>` in the file headers), update this
   file's version, and `cargo build`.
