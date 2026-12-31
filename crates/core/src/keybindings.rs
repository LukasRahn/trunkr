//! Custom keybindings: the actions, the chord string, the platform defaults, the overrides the config
//! keeps, what the Settings recorder may store, and the rows the chord HUD shows. All of them read
//! [`resolve_bindings`], so a rebinding shows everywhere.
//!
//! A chord is the modifier tokens in the fixed order `Ctrl`, `Alt`, `Shift`, `Cmd`, then exactly
//! one key token, joined by `+`. Letters are upper case and name what the key types (#855), so a
//! stored `Ctrl+W` is the key labelled W on AZERTY and Dvorak alike. Meta is `Cmd` on macOS and
//! `Win` elsewhere, and `Win` is never a stored token, so a Win+… keydown matches no binding.
//!
//! `mac` is whether the app runs on macOS: no rule here tells Windows from Linux. Spelling a key
//! press as a chord and the HUD read the toolkit's key event and are the app's.

use serde_json::{Map, Value};
use std::collections::HashMap;
use std::collections::hash_map::Entry;

/// What a chord can do. The order is that of [`ACTIONS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    NewTab,
    JustStart,
    CloseTab,
    Home,
    Launcher,
    Prompts,
    Pages,
    Sidebar,
    ProjectList,
    SidePanel,
    PanelKeys,
    Messages,
    Settings,
    Find,
    SearchFiles,
    NextSession,
    PrevSession,
    NewWorktree,
    NextWorktree,
    PrevWorktree,
    NextWaiting,
    Overview,
    Copy,
    Paste,
    BringToFront,
    SplitRow,
    SplitCol,
    ClosePane,
    FocusLeft,
    FocusRight,
    FocusUp,
    FocusDown,
    SwapLeft,
    SwapRight,
    SwapUp,
    SwapDown,
    NextPane,
    PrevPane,
    Maximize,
    Even,
    ReopenTab,
    FlipSplit,
}

impl Action {
    pub fn def(self) -> &'static ActionDef {
        &ACTIONS[self as usize]
    }

    /// The action an id of the config's `settings.keybindings` names.
    pub fn from_id(id: &str) -> Option<Action> {
        ACTIONS.iter().find(|d| d.id == id).map(|d| d.action)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    App,
    Pane,
}

#[derive(Debug)]
pub struct ActionDef {
    pub action: Action,
    /// The key in the config's `settings.keybindings`.
    pub id: &'static str,
    /// The label in the Settings list.
    pub name: &'static str,
    pub group: Group,
    /// The short form the chord HUD shows after the arrow.
    pub hud: &'static str,
}

const N: usize = 42;

const fn def(
    action: Action,
    id: &'static str,
    name: &'static str,
    group: Group,
    hud: &'static str,
) -> ActionDef {
    ActionDef { action, id, name, group, hud }
}

/// Every action, each group in the order Settings lists it. The order also decides
/// between two overrides on one chord.
pub static ACTIONS: [ActionDef; N] = [
    def(Action::NewTab, "new-tab", "New tab", Group::App, "new tab"),
    // An agent in a folder of its own, without a project.
    def(Action::JustStart, "just-start", "Just start", Group::App, "just start"),
    def(Action::CloseTab, "close-tab", "Close tab", Group::App, "close tab"),
    def(Action::Home, "home", "Home", Group::App, "home"),
    def(Action::Launcher, "launcher", "Search", Group::App, "search"),
    // The prompt list (#355).
    def(Action::Prompts, "prompts", "Prompts", Group::App, "prompts"),
    // The pages agents wrote.
    def(Action::Pages, "pages", "Pages", Group::App, "pages"),
    def(Action::Sidebar, "sidebar", "Toggle sidebar", Group::App, "sidebar"),
    // The keyboard goes into the sidebar's list, and into the right one.
    def(Action::ProjectList, "project-list", "Go to projects", Group::App, "projects"),
    def(Action::SidePanel, "side-panel", "Toggle right sidebar", Group::App, "right sidebar"),
    def(Action::PanelKeys, "panel-keys", "Go to right sidebar", Group::App, "to right sidebar"),
    def(Action::Messages, "messages", "Messages", Group::App, "messages"),
    def(Action::Settings, "settings", "Settings", Group::App, "settings"),
    def(Action::Find, "find", "Find", Group::App, "find"),
    def(Action::SearchFiles, "find-in-files", "Search in files", Group::App, "search files"),
    def(Action::NextSession, "next-session", "Next tab", Group::App, "next tab"),
    def(Action::PrevSession, "prev-session", "Previous tab", Group::App, "previous tab"),
    def(Action::NewWorktree, "new-worktree", "New worktree", Group::App, "new worktree"),
    def(Action::NextWorktree, "next-worktree", "Next worktree", Group::App, "next worktree"),
    def(
        Action::PrevWorktree,
        "prev-worktree",
        "Previous worktree",
        Group::App,
        "previous worktree",
    ),
    // The agent that has waited on the user longest, then the next (#753).
    def(Action::NextWaiting, "next-waiting", "Next waiting agent", Group::App, "next waiting"),
    // Every pane of every project, small.
    def(Action::Overview, "overview", "Overview", Group::App, "overview"),
    def(Action::Copy, "copy", "Copy", Group::App, "copy"),
    def(Action::Paste, "paste", "Paste", Group::App, "paste"),
    // A system-wide shortcut (#618): the app's `global_key` holds it, no window's keymap.
    def(Action::BringToFront, "bring-to-front", "Bring to front", Group::App, "bring to front"),
    def(Action::SplitRow, "split-row", "Split right", Group::Pane, "split"),
    def(Action::SplitCol, "split-col", "Split down", Group::Pane, "split"),
    def(Action::ClosePane, "close-pane", "Close pane", Group::Pane, "close"),
    def(Action::FocusLeft, "focus-left", "Focus left", Group::Pane, "focus"),
    def(Action::FocusRight, "focus-right", "Focus right", Group::Pane, "focus"),
    def(Action::FocusUp, "focus-up", "Focus up", Group::Pane, "focus"),
    def(Action::FocusDown, "focus-down", "Focus down", Group::Pane, "focus"),
    def(Action::SwapLeft, "swap-left", "Swap left", Group::Pane, "swap"),
    def(Action::SwapRight, "swap-right", "Swap right", Group::Pane, "swap"),
    def(Action::SwapUp, "swap-up", "Swap up", Group::Pane, "swap"),
    def(Action::SwapDown, "swap-down", "Swap down", Group::Pane, "swap"),
    def(Action::NextPane, "next-pane", "Next pane", Group::Pane, "next pane"),
    def(Action::PrevPane, "prev-pane", "Previous pane", Group::Pane, "previous pane"),
    def(Action::Maximize, "maximize", "Maximize pane", Group::Pane, "maximize"),
    def(Action::Even, "even", "Even out panes", Group::Pane, "even out"),
    def(Action::ReopenTab, "reopen-tab", "Reopen closed tab", Group::Pane, "reopen tab"),
    def(Action::FlipSplit, "flip-split", "Flip split", Group::Pane, "flip split"),
];

/// The actions this platform lists. On macOS copy and paste are the Edit menu's roles (#869) and
/// cannot be bound: a Cmd+C binding would do the work twice. Bring to front only where the app can
/// hold a system-wide shortcut (`global_keys`: Windows, #618).
pub fn actions_for(mac: bool, global_keys: bool) -> impl Iterator<Item = &'static ActionDef> {
    ACTIONS.iter().filter(move |d| match d.action {
        Action::Copy | Action::Paste => !mac,
        Action::BringToFront => global_keys,
        _ => true,
    })
}

/// The pane chords' modifier, the config's `settings.paneModifier`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneModifier {
    /// The default on Windows and Linux.
    Alt,
    /// Its base already holds Shift, so it has no swap chords.
    CtrlShift,
    /// macOS only: elsewhere Cmd is the Windows key, and the chords fall back to Alt.
    Cmd,
}

impl PaneModifier {
    pub fn from_config(value: &str) -> Option<PaneModifier> {
        match value {
            "alt" => Some(PaneModifier::Alt),
            "ctrl-shift" => Some(PaneModifier::CtrlShift),
            "cmd" => Some(PaneModifier::Cmd),
            _ => None,
        }
    }
}

/// The pane modifier when the config names none: Cmd on macOS, where Option plus a letter types a
/// character (`€` is Option+E on a German layout, #570), Alt elsewhere.
pub fn default_pane_modifier(mac: bool) -> PaneModifier {
    if mac { PaneModifier::Cmd } else { PaneModifier::Alt }
}

/// The pane modifiers Settings offers. Cmd only on macOS: elsewhere it is the reserved Windows key.
pub fn pane_modifier_options(mac: bool) -> &'static [PaneModifier] {
    if mac {
        &[PaneModifier::Alt, PaneModifier::Cmd, PaneModifier::CtrlShift]
    } else {
        &[PaneModifier::Alt, PaneModifier::CtrlShift]
    }
}

const MOD_ORDER: [&str; 4] = ["Ctrl", "Alt", "Shift", "Cmd"];

const NAMED_KEYS: [&str; 15] = [
    "Enter",
    "Tab",
    "Space",
    "Backspace",
    "Escape",
    "Left",
    "Right",
    "Up",
    "Down",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "Insert",
    "Delete",
];

/// The modifiers of `chord`, then its key. The key may itself be `+`, so this peels the modifier
/// prefixes in [`MOD_ORDER`], each at most once, rather than splitting on `+`. A modifier out of
/// order or twice stays fused onto the key, which no key token matches.
pub fn chord_tokens(chord: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut rest = chord;
    for m in MOD_ORDER {
        let after = rest.strip_prefix(m).and_then(|r| r.strip_prefix('+'));
        if let Some(after) = after.filter(|r| !r.is_empty()) {
            tokens.push(m);
            rest = after;
        }
    }
    tokens.push(rest);
    tokens
}

/// Whether `chord` is in the one spelling a keydown can produce. Load-bearing: the dispatcher looks
/// the keydown's chord up as a string, so `Cmd+Shift+H` could never fire.
pub fn is_well_formed_chord(chord: &str) -> bool {
    chord_tokens(chord).pop().is_some_and(is_key_token)
}

fn is_key_token(key: &str) -> bool {
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        // Printable ASCII but no lowercase letter: `Ctrl+b` is malformed, not a second `Ctrl+B`.
        return c.is_ascii_graphic() && !c.is_ascii_lowercase();
    }
    is_f_key(key) || NAMED_KEYS.contains(&key)
}

/// `F1` to `F24`.
fn is_f_key(key: &str) -> bool {
    key.strip_prefix('F').is_some_and(|n| {
        !n.starts_with('0')
            && n.bytes().all(|b| b.is_ascii_digit())
            && matches!(n.parse::<u8>(), Ok(1..=24))
    })
}

/// The chord of every action on this platform with this pane modifier, `None` = unbound. Indexed
/// by `Action as usize`. `global_keys` as for [`actions_for`].
pub fn default_bindings(mac: bool, global_keys: bool, pane: PaneModifier) -> [Option<String>; N] {
    let m = if mac { "Cmd" } else { "Ctrl" };
    let pane = if pane == PaneModifier::Cmd && !mac { PaneModifier::Alt } else { pane };
    let mut d = [const { None::<String> }; N];
    let mut put = |action: Action, chord: String| d[action as usize] = Some(chord);
    put(Action::NewTab, format!("{m}+T"));
    put(Action::CloseTab, format!("{m}+W"));
    // The one app chord with Shift before the primary modifier on macOS: Cmd goes last.
    put(Action::Home, (if mac { "Shift+Cmd+H" } else { "Ctrl+Shift+H" }).into());
    put(Action::Launcher, format!("{m}+K"));
    // #355: free in every preset (the pane chords take S, E, W, G, T and the arrows).
    put(Action::Prompts, (if mac { "Shift+Cmd+P" } else { "Ctrl+Shift+P" }).into());
    put(Action::Sidebar, format!("{m}+B"));
    put(Action::SidePanel, format!("{m}+J"));
    // Each with Shift: the keyboard goes where the chord without it shows or hides.
    let shift = if mac { "Shift+Cmd" } else { "Ctrl+Shift" };
    put(Action::JustStart, format!("{shift}+N"));
    put(Action::ProjectList, format!("{shift}+B"));
    put(Action::PanelKeys, format!("{shift}+J"));
    put(Action::Messages, format!("{shift}+M"));
    put(Action::Settings, format!("{m}+,"));
    put(Action::Find, format!("{m}+F"));
    put(Action::SearchFiles, format!("{shift}+F"));
    put(Action::NextSession, "Ctrl+Tab".into());
    put(Action::PrevSession, "Ctrl+Shift+Tab".into());
    // #753: free in every preset, as Prompts' P is.
    put(Action::NextWaiting, (if mac { "Shift+Cmd+A" } else { "Ctrl+Shift+A" }).into());
    put(Action::Overview, (if mac { "Shift+Cmd+O" } else { "Ctrl+Shift+O" }).into());
    if !mac {
        put(Action::Copy, "Ctrl+Shift+C".into());
        put(Action::Paste, "Ctrl+Shift+V".into());
    }
    // #640: free in Windows and here, and AltGr+1 types nothing on a German layout. Space was
    // awkward on the bottom row; Alt+Space is every window's system menu.
    if global_keys {
        put(Action::BringToFront, "Ctrl+Alt+1".into());
    }
    // Beside the tabs' fixed Ctrl+PageDown and Ctrl+PageUp, one level up. No program in a terminal is
    // known to have them. The panes have them with their other modifier, whose keys are free then.
    let worktree = if pane == PaneModifier::CtrlShift { "Alt" } else { "Ctrl+Shift" };
    put(Action::NextWorktree, format!("{worktree}+PageDown"));
    put(Action::PrevWorktree, format!("{worktree}+PageUp"));
    // Flip split and a new worktree have no default: every free candidate collides somewhere, most
    // of them with a program in the terminal.
    let arrows = [
        ("Left", Action::FocusLeft, Action::SwapLeft),
        ("Right", Action::FocusRight, Action::SwapRight),
        ("Up", Action::FocusUp, Action::SwapUp),
        ("Down", Action::FocusDown, Action::SwapDown),
    ];
    if pane == PaneModifier::Cmd {
        put(Action::SplitRow, "Cmd+D".into());
        put(Action::SplitCol, "Shift+Cmd+D".into());
        put(Action::ClosePane, "Shift+Cmd+W".into());
        for (key, focus, swap) in arrows {
            put(focus, format!("Alt+Cmd+{key}"));
            put(swap, format!("Ctrl+Cmd+{key}"));
        }
        put(Action::NextPane, "Cmd+PageDown".into());
        put(Action::PrevPane, "Cmd+PageUp".into());
        put(Action::Maximize, "Cmd+Enter".into());
        put(Action::Even, "Cmd+G".into());
        put(Action::ReopenTab, "Shift+Cmd+T".into());
    } else {
        // Ctrl+Shift gets no swap: the one free alternative, Ctrl+Alt, is AltGr on a German layout.
        let p = if pane == PaneModifier::Alt { "Alt" } else { "Ctrl+Shift" };
        put(Action::SplitRow, format!("{p}+S"));
        put(Action::SplitCol, format!("{p}+E"));
        put(Action::ClosePane, format!("{p}+W"));
        for (key, focus, swap) in arrows {
            put(focus, format!("{p}+{key}"));
            if pane == PaneModifier::Alt {
                put(swap, format!("Alt+Shift+{key}"));
            }
        }
        put(Action::NextPane, format!("{p}+PageDown"));
        put(Action::PrevPane, format!("{p}+PageUp"));
        put(Action::Maximize, format!("{p}+Enter"));
        put(Action::Even, format!("{p}+G"));
        put(Action::ReopenTab, format!("{p}+T"));
    }
    d
}

/// The config's `settings.keybindings` without everything that is not an action id mapped to a
/// well-formed chord or `null` (unbound), so a hand edit, an older build or a foreign value never
/// reaches the dispatcher. `None` when nothing is left: the config never keeps an empty `{}`.
pub fn sanitize_overrides(raw: &Value) -> Option<Map<String, Value>> {
    let kept: Map<String, Value> = raw
        .as_object()?
        .iter()
        .filter(|(id, chord)| {
            Action::from_id(id).is_some()
                && (chord.is_null() || chord.as_str().is_some_and(is_well_formed_chord))
        })
        .map(|(id, chord)| (id.clone(), chord.clone()))
        .collect();
    (!kept.is_empty()).then_some(kept)
}

/// What a fixed chord does ([`fixed_chords`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fixed {
    PrevTab,
    NextTab,
    PaneMenu,
    Copy,
    WayBack,
}

impl Fixed {
    /// What it always does, for the recorder that refuses it.
    pub fn does(self) -> &'static str {
        match self {
            Fixed::PrevTab => "goes to the previous tab",
            Fixed::NextTab => "goes to the next tab",
            Fixed::PaneMenu => "opens the pane's menu",
            Fixed::Copy => "copies in a terminal",
            Fixed::WayBack => "goes back to the Graphite theme",
        }
    }

    /// Its name in Settings, where no action does the same.
    pub fn name(self) -> Option<&'static str> {
        match self {
            Fixed::PaneMenu => Some("Menu of the pane"),
            Fixed::WayBack => Some("Back to the Graphite theme"),
            Fixed::PrevTab | Fixed::NextTab | Fixed::Copy => None,
        }
    }
}

/// The chords no setting moves, and what each does. No action has one: [`record_verdict`] refuses
/// it, and a binding saved on it is dropped.
pub fn fixed_chords(mac: bool) -> Vec<(&'static str, Fixed)> {
    let mut fixed = vec![
        ("Ctrl+PageUp", Fixed::PrevTab),
        ("Ctrl+PageDown", Fixed::NextTab),
        ("Shift+F10", Fixed::PaneMenu),
        (way_back_chord(mac), Fixed::WayBack),
    ];
    if !mac {
        fixed.push(("Ctrl+Insert", Fixed::Copy));
    }
    fixed
}

/// What `chord` always does, if it is a fixed one.
fn fixed(chord: &str, mac: bool) -> Option<Fixed> {
    fixed_chords(mac).into_iter().find(|(fixed, _)| *fixed == chord).map(|(_, does)| does)
}

/// How many tabs of the strip have a number.
pub const TAB_NUMBERS: usize = 9;

/// The chord that goes to tab `number` of the strip, from 1, unless the user has it for an action.
/// Cmd on macOS, where Option and a digit type a character.
pub fn tab_number_chord(mac: bool, number: usize) -> String {
    format!("{}+{number}", if mac { "Cmd" } else { "Alt" })
}

/// The way back to Graphite (#815): fixed, so a theme that cannot be read can always be left.
pub fn way_back_chord(mac: bool) -> &'static str {
    if mac { "Shift+Cmd+R" } else { "Ctrl+Shift+R" }
}

/// The bindings in force: the defaults, the overrides over them, never two actions on one chord.
#[derive(Clone, Debug)]
pub struct ResolvedBindings {
    by_action: [Option<String>; N],
    by_chord: HashMap<String, Action>,
    overridden: [bool; N],
}

impl ResolvedBindings {
    /// The chord that runs `action`, if any.
    pub fn chord(&self, action: Action) -> Option<&str> {
        self.by_action[action as usize].as_deref()
    }

    /// The action `chord` runs, if any.
    pub fn action(&self, chord: &str) -> Option<Action> {
        self.by_chord.get(chord).copied()
    }

    /// Whether the user changed `action` from its default (unbinding counts).
    pub fn is_override(&self, action: Action) -> bool {
        self.overridden[action as usize]
    }

    /// A menu row's or tooltip's text with `action`'s chord, when it has one: "Settings (Ctrl+,)",
    /// or "Settings" while unbound.
    pub fn labeled(&self, text: &str, action: Action) -> String {
        match self.chord(action) {
            Some(chord) => format!("{text} ({chord})"),
            None => text.to_owned(),
        }
    }
}

/// The bindings for this platform and pane modifier with the config's `settings.keybindings`
/// (`None` when absent), cleaned once more with [`sanitize_overrides`].
pub fn resolve_bindings(
    mac: bool,
    global_keys: bool,
    pane: PaneModifier,
    overrides: Option<&Value>,
) -> ResolvedBindings {
    let defaults = default_bindings(mac, global_keys, pane);
    let clean = overrides.and_then(sanitize_overrides).unwrap_or_default();
    let mut by_action = defaults.clone();
    let mut overridden = [false; N];
    for d in &ACTIONS {
        let Some(chord) = clean.get(d.id) else { continue };
        // One saved on a fixed chord (by hand, a sync, or before that was one) is dropped.
        if chord.as_str().is_some_and(|chord| fixed(chord, mac).is_some()) {
            continue;
        }
        let i = d.action as usize;
        by_action[i] = chord.as_str().map(str::to_owned);
        overridden[i] = by_action[i] != defaults[i];
    }
    // Overrides beat defaults, and among equals the first in ACTIONS wins. Never two actions on one
    // chord: the dispatcher would run whichever came last, silently.
    let mut by_chord = HashMap::new();
    for overrides_first in [true, false] {
        for d in ACTIONS.iter().filter(|d| overridden[d.action as usize] == overrides_first) {
            let i = d.action as usize;
            let Some(chord) = by_action[i].clone() else { continue };
            if let Entry::Vacant(slot) = by_chord.entry(chord) {
                slot.insert(d.action);
            } else {
                by_action[i] = None;
            }
        }
    }
    ResolvedBindings { by_action, by_chord, overridden }
}

/// Chords Windows and Linux keep for themselves: the window never sees them.
pub const OS_RESERVED_OTHER: [&str; 6] =
    ["Alt+F4", "Alt+Tab", "Alt+Shift+Tab", "Alt+Escape", "Ctrl+Escape", "Alt+Space"];

/// The same on macOS. Cmd+C and Cmd+V: the Edit menu's copy and paste reach the terminal on their
/// own (#869).
pub const OS_RESERVED_MAC: [&str; 11] = [
    "Cmd+Tab",
    "Shift+Cmd+Tab",
    "Cmd+Space",
    "Cmd+Q",
    "Cmd+H",
    "Alt+Cmd+H",
    "Cmd+M",
    "Alt+Cmd+Escape",
    "Cmd+`",
    "Cmd+C",
    "Cmd+V",
];

/// What recording a chord for an action would mean. Refusals and warnings carry no text: the
/// Settings row words them, short, with the detail in its tooltip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    /// The action already has this chord.
    Same,
    Refuse(Refusal),
    /// Another action holds the chord; taking it over unbinds that one.
    Conflict(Action),
    /// Allowed after asking.
    Warn(Warning),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The Windows key belongs to the system.
    WinKey,
    /// Not a chord the config can store.
    Malformed,
    /// Needs Ctrl, Alt or Cmd, or an F-key.
    NeedsModifier,
    /// [`OS_RESERVED_OTHER`] or [`OS_RESERVED_MAC`]: the window never sees it.
    System,
    /// Zoom cannot be changed.
    Zoom,
    /// It always does this ([`fixed_chords`]).
    Fixed(Fixed),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Warning {
    /// Ctrl+Alt is AltGr on many keyboards, which types characters like `@` and `{`.
    AltGr,
    /// Ctrl+letter is a control code every terminal program reads; the shell never sees it again.
    ControlCode,
}

/// What recording `chord` for `action` would mean. The order is pinned by tests: a refusal
/// (whatever else holds the chord), then same, then a conflict, then a warning.
pub fn record_verdict(
    chord: &str,
    action: Action,
    bindings: &ResolvedBindings,
    mac: bool,
) -> Verdict {
    // Whatever `sanitize_overrides` drops must be refused here, or the binding looks recorded and
    // is gone at the next start. `Win` is no modifier token, so `chord_tokens` leaves it fused onto
    // the key (`Ctrl+Win+X` has the key `Win+X`): only this check sees it.
    if !is_well_formed_chord(chord) {
        let win = chord.starts_with("Win+") || chord.contains("+Win+");
        return Verdict::Refuse(if win { Refusal::WinKey } else { Refusal::Malformed });
    }
    let tokens = chord_tokens(chord);
    let (&key, mods) = tokens.split_last().expect("a chord ends with its key");
    let has = |m: &str| mods.contains(&m);
    if mods.iter().all(|&m| m == "Shift") && !is_f_key(key) {
        return Verdict::Refuse(Refusal::NeedsModifier);
    }
    let reserved: &[&str] = if mac { &OS_RESERVED_MAC } else { &OS_RESERVED_OTHER };
    if reserved.contains(&chord) {
        return Verdict::Refuse(Refusal::System);
    }
    if let Some(does) = fixed(chord, mac) {
        return Verdict::Refuse(Refusal::Fixed(does));
    }
    // Zoom is the platform's primary modifier with one of `zoom_intent`'s keys, Shift ignored as
    // the primary-modifier test ignores it: a US layout's zoom-in arrives as Ctrl+Shift+=. Left
    // recordable for another action, that chord would still pass the text-field guard as zoom.
    let primary = if mac { has("Cmd") && !has("Ctrl") } else { has("Ctrl") && !has("Alt") };
    if primary && ["+", "=", "-", "_", "0"].contains(&key) {
        return Verdict::Refuse(Refusal::Zoom);
    }
    if bindings.chord(action) == Some(chord) {
        return Verdict::Same;
    }
    if let Some(holder) = bindings.action(chord).filter(|&h| h != action) {
        return Verdict::Conflict(holder);
    }
    if !mac && has("Ctrl") && has("Alt") {
        return Verdict::Warn(Warning::AltGr);
    }
    let letter = key.len() == 1 && key.as_bytes()[0].is_ascii_uppercase();
    if letter && has("Ctrl") && !has("Shift") && !has("Alt") && !has("Cmd") {
        return Verdict::Warn(Warning::ControlCode);
    }
    Verdict::Ok
}

/// One display row of the chord HUD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindingRow {
    /// The row's first bound action: a key to pick the row by, not meaningful on its own.
    pub action: Action,
    /// One token list per chord; four arrow chords with the same modifiers are one, `←↑↓→`.
    pub combos: Vec<Vec<String>>,
    /// The HUD label all the row's actions share.
    pub desc: &'static str,
}

const ARROW_GLYPH: &str = "←↑↓→";

/// The rows, one per HUD label, in [`ACTIONS`] order. An unbound action has no combo, and a label
/// without any has no row.
pub fn binding_rows(bindings: &ResolvedBindings) -> Vec<BindingRow> {
    let mut rows: Vec<BindingRow> = Vec::new();
    for d in &ACTIONS {
        let Some(chord) = bindings.chord(d.action) else { continue };
        let combo: Vec<String> = chord_tokens(chord).into_iter().map(str::to_owned).collect();
        match rows.iter_mut().find(|r| r.desc == d.hud) {
            Some(row) => row.combos.push(combo),
            None => rows.push(BindingRow { action: d.action, combos: vec![combo], desc: d.hud }),
        }
    }
    for row in &mut rows {
        let arrows: Vec<&Vec<String>> = row.combos.iter().filter(|c| is_arrow(c)).collect();
        if arrows.len() == 4 && arrows.iter().all(|c| mods_of(c) == mods_of(arrows[0])) {
            let mut glyph = mods_of(arrows[0]).to_vec();
            glyph.push(ARROW_GLYPH.to_owned());
            row.combos.retain(|c| !is_arrow(c));
            row.combos.push(glyph);
        }
    }
    rows
}

fn is_arrow(combo: &[String]) -> bool {
    combo.last().is_some_and(|k| matches!(k.as_str(), "Left" | "Right" | "Up" | "Down"))
}

/// A combo without its key.
fn mods_of(combo: &[String]) -> &[String] {
    &combo[..combo.len() - 1]
}

/// Stores `chord` for `action` in the config's settings, `None` = unbound.
pub fn set_binding(settings: &mut Map<String, Value>, action: Action, chord: Option<&str>) {
    edit_overrides(settings, |o| {
        o.insert(action.def().id.into(), chord.map_or(Value::Null, Value::from));
    });
}

/// Puts `action` back on its default. With no override left the key goes, never leaving `{}`.
pub fn reset_binding(settings: &mut Map<String, Value>, action: Action) {
    edit_overrides(settings, |o| {
        o.shift_remove(action.def().id);
    });
}

/// `{...rest, keybindings}`: the overrides move to the end of the settings, an existing entry
/// keeps its place among them and a new one goes last.
fn edit_overrides(settings: &mut Map<String, Value>, edit: impl FnOnce(&mut Map<String, Value>)) {
    let mut overrides = match settings.shift_remove("keybindings") {
        Some(Value::Object(o)) => o,
        _ => Map::new(),
    };
    edit(&mut overrides);
    if !overrides.is_empty() {
        settings.insert("keybindings".into(), Value::Object(overrides));
    }
}

/// The chord a key press spells: the modifiers in [`MOD_ORDER`], then the key's token; `None` for a
/// key without one (a modifier alone, an unknown key). `key` is the keyboard's name for it,
/// lowercase (`a`, `enter`, `pageup`, `f5`, `,`). The Windows key comes out as `Win`, which
/// [`record_verdict`] refuses.
pub fn chord_from_key(
    key: &str,
    ctrl: bool,
    alt: bool,
    shift: bool,
    meta: bool,
    mac: bool,
) -> Option<String> {
    let token = key_token(key)?;
    let held =
        [(ctrl, "Ctrl"), (alt, "Alt"), (shift, "Shift"), (meta, if mac { "Cmd" } else { "Win" })];
    let mut parts: Vec<&str> = held.iter().filter(|(on, _)| *on).map(|(_, m)| *m).collect();
    parts.push(&token);
    Some(parts.join("+"))
}

/// A key's token in chord spelling: `a` → `A`, `pageup` → `PageUp`, `f5` → `F5`, `,` → `,`.
pub(crate) fn key_token(key: &str) -> Option<String> {
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return c.is_ascii_graphic().then(|| c.to_ascii_uppercase().to_string());
    }
    if let Some(named) = NAMED_KEYS.iter().find(|n| n.eq_ignore_ascii_case(key)) {
        return Some((*named).to_owned());
    }
    let f = key.to_ascii_uppercase();
    is_f_key(&f).then_some(f)
}

/// The chord in gpui's keystroke spelling (`Ctrl+Shift+H` → `ctrl-shift-h`), for the window's
/// key bindings; `None` for one that is not well formed. `shift_folds`: the toolkit folds Shift
/// into the character of a key that is no letter and reports no Shift (gpui on Windows:
/// Ctrl+Shift+1 arrives as Ctrl+!), so `Ctrl+Shift+!` must bind as `ctrl-!`.
pub fn keystroke_of(chord: &str, shift_folds: bool) -> Option<String> {
    if !is_well_formed_chord(chord) {
        return None;
    }
    let tokens = chord_tokens(chord);
    let (key, mods) = tokens.split_last()?;
    let folded = shift_folds && key.len() == 1 && !key.as_bytes()[0].is_ascii_alphabetic();
    let mut out: Vec<String> = mods
        .iter()
        .filter(|m| !(folded && **m == "Shift"))
        .map(|m| match *m {
            "Ctrl" => "ctrl",
            "Alt" => "alt",
            "Shift" => "shift",
            _ => "cmd",
        })
        .map(str::to_owned)
        .collect();
    out.push(key.to_ascii_lowercase());
    Some(out.join("-"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_key_press_spells_the_chord_and_the_chord_its_keystroke() {
        assert_eq!(
            chord_from_key("h", true, false, true, false, WIN).as_deref(),
            Some("Ctrl+Shift+H")
        );
        assert_eq!(
            chord_from_key("pageup", false, true, false, false, WIN).as_deref(),
            Some("Alt+PageUp")
        );
        assert_eq!(chord_from_key("f5", false, false, false, false, WIN).as_deref(), Some("F5"));
        assert_eq!(chord_from_key(",", true, false, false, false, WIN).as_deref(), Some("Ctrl+,"));
        assert_eq!(
            chord_from_key("x", true, false, false, true, WIN).as_deref(),
            Some("Ctrl+Win+X")
        );
        assert_eq!(
            chord_from_key("d", false, false, true, true, MAC).as_deref(),
            Some("Shift+Cmd+D")
        );
        // A modifier alone, or a key with no token, spells nothing yet.
        assert_eq!(chord_from_key("shift", false, false, true, false, WIN), None);
        assert_eq!(chord_from_key("f25", true, false, false, false, WIN), None);
        assert_eq!(keystroke_of("Ctrl+Shift+H", false).as_deref(), Some("ctrl-shift-h"));
        assert_eq!(keystroke_of("Alt+PageUp", false).as_deref(), Some("alt-pageup"));
        assert_eq!(keystroke_of("Shift+Cmd+D", false).as_deref(), Some("shift-cmd-d"));
        assert_eq!(keystroke_of("Ctrl+-", false).as_deref(), Some("ctrl--"));
        assert_eq!(keystroke_of("Ctrl+b", false), None);
        // Where Shift folds into the character, a digit or punctuation chord binds without it;
        // letters, F-keys and named keys keep it.
        assert_eq!(keystroke_of("Ctrl+Shift+!", true).as_deref(), Some("ctrl-!"));
        assert_eq!(keystroke_of("Ctrl+Shift+1", true).as_deref(), Some("ctrl-1"));
        assert_eq!(keystroke_of("Alt+Shift+;", true).as_deref(), Some("alt-;"));
        assert_eq!(keystroke_of("Ctrl+Shift+!", false).as_deref(), Some("ctrl-shift-!"));
        assert_eq!(keystroke_of("Ctrl+Shift+H", true).as_deref(), Some("ctrl-shift-h"));
        assert_eq!(keystroke_of("Ctrl+Shift+F5", true).as_deref(), Some("ctrl-shift-f5"));
        assert_eq!(keystroke_of("Ctrl+Shift+Tab", true).as_deref(), Some("ctrl-shift-tab"));
        // Every default on every platform reads back to itself through a key press.
        for mac in [WIN, MAC] {
            for pane in PANES {
                for chord in default_bindings(mac, !mac, pane).into_iter().flatten() {
                    let stroke = keystroke_of(&chord, false).unwrap();
                    let parts: Vec<&str> = stroke.split('-').collect();
                    let (key, mods) = match stroke.strip_suffix("--") {
                        Some(head) => ("-", head.split('-').collect::<Vec<_>>()),
                        None => (parts[parts.len() - 1], parts[..parts.len() - 1].to_vec()),
                    };
                    let has = |m: &str| mods.contains(&m);
                    let back =
                        chord_from_key(key, has("ctrl"), has("alt"), has("shift"), has("cmd"), mac);
                    assert_eq!(back.as_deref(), Some(chord.as_str()), "{stroke}");
                }
            }
        }
    }

    const WIN: bool = false;
    const MAC: bool = true;
    const PANES: [PaneModifier; 3] =
        [PaneModifier::Alt, PaneModifier::CtrlShift, PaneModifier::Cmd];

    fn table(b: &[Option<String>]) -> Vec<(&'static str, Option<&str>)> {
        ACTIONS.iter().zip(b).map(|(d, c)| (d.id, c.as_deref())).collect()
    }

    fn at(b: &[Option<String>], action: Action) -> Option<&str> {
        b[action as usize].as_deref()
    }

    fn with(mac: bool, pane: PaneModifier, overrides: Value) -> ResolvedBindings {
        resolve_bindings(mac, !mac, pane, Some(&overrides))
    }

    fn win() -> ResolvedBindings {
        resolve_bindings(WIN, true, PaneModifier::Alt, None)
    }

    fn mac() -> ResolvedBindings {
        resolve_bindings(MAC, false, PaneModifier::Cmd, None)
    }

    fn verdict(chord: &str, b: &ResolvedBindings, mac: bool) -> Verdict {
        record_verdict(chord, Action::Sidebar, b, mac)
    }

    /// The combos of the row labelled `desc`, each joined with `+`.
    fn shown(rows: &[BindingRow], desc: &str) -> Vec<String> {
        let row = rows.iter().find(|r| r.desc == desc).expect(desc);
        row.combos.iter().map(|c| c.join("+")).collect()
    }

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().cloned().expect("an object")
    }

    fn text(settings: &Map<String, Value>) -> String {
        Value::Object(settings.clone()).to_string()
    }

    #[test]
    fn ids_are_unique_and_the_table_follows_the_enum() {
        for (i, d) in ACTIONS.iter().enumerate() {
            assert_eq!(d.action as usize, i, "{}", d.id);
            assert_eq!(Action::from_id(d.id), Some(d.action));
            assert_eq!(ACTIONS.iter().filter(|o| o.id == d.id).count(), 1, "{}", d.id);
            assert!(!d.name.is_empty() && !d.hud.is_empty(), "{}", d.id);
        }
        assert_eq!(Action::from_id("bogus"), None);
    }

    #[test]
    fn macos_lists_no_copy_or_paste() {
        let ids = |mac| actions_for(mac, true).map(|d| d.id).collect::<Vec<_>>();
        assert!(!ids(MAC).contains(&"copy") && !ids(MAC).contains(&"paste"));
        assert!(ids(WIN).contains(&"copy") && ids(WIN).contains(&"paste"));
        assert_eq!(ids(WIN).len(), ACTIONS.len());
    }

    // #618: a platform without a system-wide shortcut lists no Bring to front row.
    #[test]
    fn bring_to_front_is_listed_only_where_a_global_key_works() {
        let ids = |global| actions_for(WIN, global).map(|d| d.id).collect::<Vec<_>>();
        assert!(ids(true).contains(&"bring-to-front"));
        assert!(!ids(false).contains(&"bring-to-front"));
        assert_eq!(ids(false).len(), ACTIONS.len() - 1);
        // Among the app actions, so the grid shows no second "App" heading after the panes.
        assert_eq!(Action::BringToFront.def().group, Group::App);
        let first_pane = ACTIONS.iter().position(|d| d.group == Group::Pane).unwrap();
        assert!((Action::BringToFront as usize) < first_pane);
    }

    // #620, #640: Ctrl+Alt+1 where the app can hold it, and on no action anywhere else.
    #[test]
    fn bring_to_front_defaults_to_ctrl_alt_1_only_where_a_global_key_works() {
        for pane in PANES {
            let windows = default_bindings(WIN, true, pane);
            assert_eq!(at(&windows, Action::BringToFront), Some("Ctrl+Alt+1"));
            for elsewhere in
                [default_bindings(WIN, false, pane), default_bindings(MAC, false, pane)]
            {
                assert!(elsewhere.iter().flatten().all(|c| c != "Ctrl+Alt+1"), "{pane:?}");
            }
        }
        assert_eq!(win().action("Ctrl+Alt+1"), Some(Action::BringToFront));
        // Unbound or moved, it no longer holds the default.
        for own in [json!(null), json!("Ctrl+Shift+Space")] {
            let r = with(WIN, PaneModifier::Alt, json!({ "bring-to-front": own }));
            assert_eq!(r.chord(Action::BringToFront), own.as_str());
            assert_eq!(r.action("Ctrl+Alt+1"), None);
            assert!(r.is_override(Action::BringToFront));
        }
        // A chord the user gave another action before keeps it.
        let r = with(WIN, PaneModifier::Alt, json!({"sidebar": "Ctrl+Alt+1"}));
        assert_eq!(r.action("Ctrl+Alt+1"), Some(Action::Sidebar));
        assert_eq!(r.chord(Action::BringToFront), None);
    }

    // #618: recording an in-app action's chord for it asks before taking that chord over.
    #[test]
    fn bring_to_front_asks_before_taking_an_in_app_chord() {
        let r = resolve_bindings(WIN, true, PaneModifier::Alt, None);
        assert_eq!(
            record_verdict("Ctrl+B", Action::BringToFront, &r, WIN),
            Verdict::Conflict(Action::Sidebar)
        );
        let r = with(WIN, PaneModifier::Alt, json!({"bring-to-front": "Ctrl+Shift+Space"}));
        assert_eq!(
            record_verdict("Ctrl+Shift+Space", Action::Sidebar, &r, WIN),
            Verdict::Conflict(Action::BringToFront)
        );
    }

    #[test]
    fn splits_a_chord_into_its_tokens() {
        assert_eq!(chord_tokens("Ctrl+Shift+B"), ["Ctrl", "Shift", "B"]);
        assert_eq!(chord_tokens("Cmd+,"), ["Cmd", ","]);
        assert_eq!(chord_tokens("Alt+Left"), ["Alt", "Left"]);
        assert_eq!(chord_tokens("Ctrl++"), ["Ctrl", "+"]);
        assert_eq!(chord_tokens("Ctrl+"), ["Ctrl+"]);
    }

    #[test]
    fn accepts_every_default_and_rejects_malformed_chords() {
        for mac in [WIN, MAC] {
            for pane in PANES {
                for chord in default_bindings(mac, !mac, pane).iter().flatten() {
                    assert!(is_well_formed_chord(chord), "{chord}");
                }
            }
        }
        for bad in [
            "",
            "Ctrl",
            "Ctrl+",
            "ctrl+b",
            "Shift+Ctrl+B",
            "Ctrl+B+C",
            "Ctrl+b",
            "Win+K",
            "Ctrl+Ctrl+B",
            "Cmd+Shift+H",
            "Cmd+Cmd+X",
            "F0",
            "F25",
            "F01",
            "Ctrl+ß",
            "Ctrl+Space ",
        ] {
            assert!(!is_well_formed_chord(bad), "{bad}");
        }
        for good in ["Shift+Cmd+H", "F1", "F24", "B", "Ctrl++", "Ctrl+`", "Alt+PageDown"] {
            assert!(is_well_formed_chord(good), "{good}");
        }
    }

    #[test]
    fn the_readme_names_the_keys_of_each_system() {
        use Action::*;
        let rows: [(&str, &[Action]); 18] = [
            ("Search projects, files, agents and actions", &[Launcher]),
            ("Search in the files of a project", &[SearchFiles]),
            ("New tab / close tab", &[NewTab, CloseTab]),
            ("Split right / down", &[SplitRow, SplitCol]),
            ("Close pane", &[ClosePane]),
            ("Show / hide the sidebar / the right sidebar", &[Sidebar, SidePanel]),
            ("Keyboard into the projects / the right sidebar", &[ProjectList, PanelKeys]),
            ("Go round the agents that wait for you or are done", &[NextWaiting]),
            ("Overview: all panes of all projects, small", &[Overview]),
            ("Messages", &[Messages]),
            ("Move focus", &[FocusLeft, FocusRight, FocusUp, FocusDown]),
            ("Next / previous pane", &[NextPane, PrevPane]),
            ("Maximize / restore pane", &[Maximize]),
            ("Even out all panes", &[Even]),
            ("Swap pane with its neighbour", &[SwapLeft, SwapRight, SwapUp, SwapDown]),
            ("Next / previous tab", &[NextSession, PrevSession]),
            ("Just start, without a project", &[JustStart]),
            ("Copy / paste", &[Copy, Paste]),
        ];
        let readme = include_str!("../../../README.md");
        for (does, actions) in rows {
            let row = readme.lines().find(|line| line.ends_with(&format!(" | {does} |")));
            let cells: Vec<&str> = row.unwrap_or_else(|| panic!("no {does}")).split('|').collect();
            let [_, others, macs, ..] = cells[..] else { panic!("{cells:?}") };
            let macs = if macs == " the same " { others } else { macs };
            for (mac, cell) in [(WIN, others), (MAC, macs)] {
                let keys = default_bindings(mac, !mac, default_pane_modifier(mac));
                let named: Vec<&str> = cell.trim().split([',', '/']).map(str::trim).collect();
                for &action in actions {
                    // The menu's on a Mac, which no setting moves.
                    let menus = if action == Copy { "Cmd+C" } else { "Cmd+V" };
                    let chord = at(&keys, action).unwrap_or(menus);
                    let mut tokens = chord_tokens(chord);
                    let key = tokens.pop().map(|key| match key {
                        "Left" | "Right" | "Up" | "Down" => "arrows",
                        "PageUp" => "PgUp",
                        "PageDown" => "PgDn",
                        key => key,
                    });
                    tokens.extend(key);
                    let chord = tokens.join("+");
                    assert!(named.contains(&&*chord), "{does}: {chord} is not in {cell}");
                }
            }
        }
    }

    // The literal tables: a default only changes by editing both this test and the module.
    #[test]
    fn windows_alt_preset() {
        assert_eq!(
            table(&default_bindings(WIN, true, PaneModifier::Alt)),
            [
                ("new-tab", Some("Ctrl+T")),
                ("just-start", Some("Ctrl+Shift+N")),
                ("close-tab", Some("Ctrl+W")),
                ("home", Some("Ctrl+Shift+H")),
                ("launcher", Some("Ctrl+K")),
                ("prompts", Some("Ctrl+Shift+P")),
                ("pages", None),
                ("sidebar", Some("Ctrl+B")),
                ("project-list", Some("Ctrl+Shift+B")),
                ("side-panel", Some("Ctrl+J")),
                ("panel-keys", Some("Ctrl+Shift+J")),
                ("messages", Some("Ctrl+Shift+M")),
                ("settings", Some("Ctrl+,")),
                ("find", Some("Ctrl+F")),
                ("find-in-files", Some("Ctrl+Shift+F")),
                ("next-session", Some("Ctrl+Tab")),
                ("prev-session", Some("Ctrl+Shift+Tab")),
                ("new-worktree", None),
                ("next-worktree", Some("Ctrl+Shift+PageDown")),
                ("prev-worktree", Some("Ctrl+Shift+PageUp")),
                ("next-waiting", Some("Ctrl+Shift+A")),
                ("overview", Some("Ctrl+Shift+O")),
                ("copy", Some("Ctrl+Shift+C")),
                ("paste", Some("Ctrl+Shift+V")),
                ("bring-to-front", Some("Ctrl+Alt+1")),
                ("split-row", Some("Alt+S")),
                ("split-col", Some("Alt+E")),
                ("close-pane", Some("Alt+W")),
                ("focus-left", Some("Alt+Left")),
                ("focus-right", Some("Alt+Right")),
                ("focus-up", Some("Alt+Up")),
                ("focus-down", Some("Alt+Down")),
                ("swap-left", Some("Alt+Shift+Left")),
                ("swap-right", Some("Alt+Shift+Right")),
                ("swap-up", Some("Alt+Shift+Up")),
                ("swap-down", Some("Alt+Shift+Down")),
                ("next-pane", Some("Alt+PageDown")),
                ("prev-pane", Some("Alt+PageUp")),
                ("maximize", Some("Alt+Enter")),
                ("even", Some("Alt+G")),
                ("reopen-tab", Some("Alt+T")),
                ("flip-split", None),
            ]
        );
    }

    #[test]
    fn windows_ctrl_shift_preset_has_no_swap_chords() {
        let d = default_bindings(WIN, true, PaneModifier::CtrlShift);
        assert_eq!(at(&d, Action::SplitRow), Some("Ctrl+Shift+S"));
        assert_eq!(at(&d, Action::ClosePane), Some("Ctrl+Shift+W"));
        assert_eq!(at(&d, Action::FocusLeft), Some("Ctrl+Shift+Left"));
        assert_eq!(at(&d, Action::Maximize), Some("Ctrl+Shift+Enter"));
        assert_eq!(at(&d, Action::ReopenTab), Some("Ctrl+Shift+T"));
        assert_eq!(at(&d, Action::SwapLeft), None);
        assert_eq!(at(&d, Action::SwapDown), None);
    }

    #[test]
    fn macos_cmd_preset_leaves_copy_and_paste_unbound() {
        assert_eq!(
            table(&default_bindings(MAC, false, PaneModifier::Cmd)),
            [
                ("new-tab", Some("Cmd+T")),
                ("just-start", Some("Shift+Cmd+N")),
                ("close-tab", Some("Cmd+W")),
                ("home", Some("Shift+Cmd+H")),
                ("launcher", Some("Cmd+K")),
                ("prompts", Some("Shift+Cmd+P")),
                ("pages", None),
                ("sidebar", Some("Cmd+B")),
                ("project-list", Some("Shift+Cmd+B")),
                ("side-panel", Some("Cmd+J")),
                ("panel-keys", Some("Shift+Cmd+J")),
                ("messages", Some("Shift+Cmd+M")),
                ("settings", Some("Cmd+,")),
                ("find", Some("Cmd+F")),
                ("find-in-files", Some("Shift+Cmd+F")),
                ("next-session", Some("Ctrl+Tab")),
                ("prev-session", Some("Ctrl+Shift+Tab")),
                ("new-worktree", None),
                ("next-worktree", Some("Ctrl+Shift+PageDown")),
                ("prev-worktree", Some("Ctrl+Shift+PageUp")),
                ("next-waiting", Some("Shift+Cmd+A")),
                ("overview", Some("Shift+Cmd+O")),
                ("copy", None),
                ("paste", None),
                ("bring-to-front", None),
                ("split-row", Some("Cmd+D")),
                ("split-col", Some("Shift+Cmd+D")),
                ("close-pane", Some("Shift+Cmd+W")),
                ("focus-left", Some("Alt+Cmd+Left")),
                ("focus-right", Some("Alt+Cmd+Right")),
                ("focus-up", Some("Alt+Cmd+Up")),
                ("focus-down", Some("Alt+Cmd+Down")),
                ("swap-left", Some("Ctrl+Cmd+Left")),
                ("swap-right", Some("Ctrl+Cmd+Right")),
                ("swap-up", Some("Ctrl+Cmd+Up")),
                ("swap-down", Some("Ctrl+Cmd+Down")),
                ("next-pane", Some("Cmd+PageDown")),
                ("prev-pane", Some("Cmd+PageUp")),
                ("maximize", Some("Cmd+Enter")),
                ("even", Some("Cmd+G")),
                ("reopen-tab", Some("Shift+Cmd+T")),
                ("flip-split", None),
            ]
        );
    }

    #[test]
    fn macos_alt_preset_keeps_app_chords_on_cmd() {
        let d = default_bindings(MAC, false, PaneModifier::Alt);
        assert_eq!(at(&d, Action::NewTab), Some("Cmd+T"));
        assert_eq!(at(&d, Action::SplitRow), Some("Alt+S"));
        assert_eq!(at(&d, Action::Copy), None);
    }

    #[test]
    fn a_mac_defaults_to_cmd_so_option_letters_type_their_characters() {
        assert_eq!(default_pane_modifier(MAC), PaneModifier::Cmd);
        assert_eq!(default_pane_modifier(WIN), PaneModifier::Alt);
        let d = default_bindings(MAC, false, default_pane_modifier(MAC));
        assert_eq!(at(&d, Action::SplitRow), Some("Cmd+D"));
        assert_eq!(at(&d, Action::ClosePane), Some("Shift+Cmd+W"));
        // Option with nothing but Shift is a typed character (Option+E is `€`, #570).
        for chord in d.iter().flatten() {
            let mods: Vec<&str> = chord.split('+').rev().skip(1).collect();
            assert!(
                !mods.contains(&"Alt") || mods.contains(&"Cmd") || mods.contains(&"Ctrl"),
                "{chord}"
            );
        }
    }

    #[test]
    fn no_preset_puts_two_actions_on_one_chord() {
        for mac in [WIN, MAC] {
            for pane in PANES {
                let defaults = default_bindings(mac, !mac, pane);
                let chords: Vec<&String> = defaults.iter().flatten().collect();
                for chord in &chords {
                    assert_eq!(
                        chords.iter().filter(|c| *c == chord).count(),
                        1,
                        "{pane:?} {chord}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_cmd_preset_elsewhere_falls_back_to_alt() {
        assert_eq!(
            default_bindings(WIN, true, PaneModifier::Cmd),
            default_bindings(WIN, true, PaneModifier::Alt)
        );
    }

    #[test]
    fn the_config_names_the_pane_modifiers() {
        assert_eq!(PaneModifier::from_config("alt"), Some(PaneModifier::Alt));
        assert_eq!(PaneModifier::from_config("ctrl-shift"), Some(PaneModifier::CtrlShift));
        assert_eq!(PaneModifier::from_config("cmd"), Some(PaneModifier::Cmd));
        assert_eq!(PaneModifier::from_config("meta"), None);
    }

    #[test]
    fn no_overrides_resolves_to_the_defaults() {
        let r = win();
        assert_eq!(table(&r.by_action), table(&default_bindings(WIN, true, PaneModifier::Alt)));
        assert_eq!(r.action("Ctrl+B"), Some(Action::Sidebar));
        assert_eq!(r.action("Alt+Shift+Left"), Some(Action::SwapLeft));
        assert_eq!(r.action("Ctrl+Shift+Left"), None);
        assert!(ACTIONS.iter().all(|d| !r.is_override(d.action)));
    }

    #[test]
    fn an_override_replaces_the_default() {
        let r = with(WIN, PaneModifier::Alt, json!({"sidebar": "Ctrl+Shift+B"}));
        assert_eq!(r.chord(Action::Sidebar), Some("Ctrl+Shift+B"));
        assert_eq!(r.action("Ctrl+Shift+B"), Some(Action::Sidebar));
        assert_eq!(r.action("Ctrl+B"), None);
        assert!(r.is_override(Action::Sidebar));
    }

    #[test]
    fn null_unbinds_and_the_default_itself_is_no_override() {
        let r = with(WIN, PaneModifier::Alt, json!({"sidebar": null, "new-tab": "Ctrl+T"}));
        assert_eq!(r.chord(Action::Sidebar), None);
        assert_eq!(r.action("Ctrl+B"), None);
        assert!(r.is_override(Action::Sidebar));
        assert!(!r.is_override(Action::NewTab));
        // An unbound default unbound again is no override either.
        let r = with(WIN, PaneModifier::Alt, json!({"flip-split": null}));
        assert!(!r.is_override(Action::FlipSplit));
    }

    #[test]
    fn a_label_carries_the_chord_in_force_or_none() {
        let r = with(WIN, PaneModifier::Alt, json!({"sidebar": null, "new-tab": "Ctrl+Shift+N"}));
        assert_eq!(r.labeled("New tab", Action::NewTab), "New tab (Ctrl+Shift+N)");
        assert_eq!(r.labeled("Sidebar", Action::Sidebar), "Sidebar");
    }

    #[test]
    fn a_malformed_or_win_override_is_ignored() {
        let r = with(WIN, PaneModifier::Alt, json!({"sidebar": "ctrl+b", "new-tab": "Win+T"}));
        assert_eq!(r.chord(Action::Sidebar), Some("Ctrl+B"));
        assert_eq!(r.chord(Action::NewTab), Some("Ctrl+T"));
    }

    #[test]
    fn two_overrides_on_one_chord_the_first_in_order_wins() {
        let r = with(WIN, PaneModifier::Alt, json!({"side-panel": "F9", "sidebar": "F9"}));
        assert_eq!(r.action("F9"), Some(Action::Sidebar));
        assert_eq!(r.chord(Action::SidePanel), None);
    }

    #[test]
    fn an_override_on_another_actions_default_takes_it_away() {
        // The sidebar moved onto Ctrl+T without unbinding new-tab first: never both.
        let r = with(WIN, PaneModifier::Alt, json!({"sidebar": "Ctrl+T"}));
        assert_eq!(r.action("Ctrl+T"), Some(Action::Sidebar));
        assert_eq!(r.chord(Action::NewTab), None);
    }

    #[test]
    fn sanitize_keeps_valid_entries_in_their_order() {
        let raw = json!({"find": null, "bogus": "Ctrl+X", "sidebar": "Ctrl+Shift+B",
            "settings": "nope", "new-tab": 3});
        let kept = sanitize_overrides(&raw).map(|m| Value::Object(m).to_string());
        assert_eq!(kept.as_deref(), Some(r#"{"find":null,"sidebar":"Ctrl+Shift+B"}"#));
        for raw in [json!({"bogus": "Ctrl+X"}), json!("x"), Value::Null, json!([]), json!({})] {
            assert_eq!(sanitize_overrides(&raw), None, "{raw}");
        }
    }

    #[test]
    fn verdict_same_and_ok() {
        assert_eq!(verdict("Ctrl+B", &win(), WIN), Verdict::Same);
        assert_eq!(verdict("Ctrl+Shift+U", &win(), WIN), Verdict::Ok);
        assert_eq!(verdict("F5", &win(), WIN), Verdict::Ok);
    }

    #[test]
    fn no_modifier_is_refused_unless_an_f_key() {
        let needs = Verdict::Refuse(Refusal::NeedsModifier);
        assert_eq!(verdict("B", &win(), WIN), needs);
        assert_eq!(verdict("Enter", &win(), WIN), needs);
        // Shift alone types a capital.
        assert_eq!(verdict("Shift+B", &win(), WIN), needs);
        assert_eq!(verdict("F12", &win(), WIN), Verdict::Ok);
    }

    #[test]
    fn the_win_key_is_refused_and_cmd_is_fine_on_macos() {
        assert_eq!(verdict("Win+B", &win(), WIN), Verdict::Refuse(Refusal::WinKey));
        assert_eq!(verdict("Shift+Cmd+U", &mac(), MAC), Verdict::Ok);
    }

    #[test]
    fn refuses_every_chord_sanitize_would_drop() {
        let win_key = Verdict::Refuse(Refusal::WinKey);
        // Win fused onto the key would otherwise look recordable and vanish on save.
        assert_eq!(verdict("Ctrl+Win+X", &win(), WIN), win_key);
        assert_eq!(verdict("Win+X", &win(), WIN), win_key);
        // Out of order it could never match a keydown.
        assert_eq!(verdict("Cmd+Shift+B", &mac(), MAC), Verdict::Refuse(Refusal::Malformed));
        for c in ["Ctrl+Win+X", "Win+X", "Cmd+Shift+B"] {
            assert!(!is_well_formed_chord(c), "{c}");
        }
    }

    #[test]
    fn the_zoom_chords_are_refused_with_or_without_shift() {
        let zoom = Verdict::Refuse(Refusal::Zoom);
        for c in ["Ctrl++", "Ctrl+-", "Ctrl+0", "Ctrl+="] {
            assert_eq!(verdict(c, &win(), WIN), zoom, "{c}");
        }
        for c in ["Cmd++", "Cmd+-", "Cmd+0", "Cmd+="] {
            assert_eq!(verdict(c, &mac(), MAC), zoom, "{c}");
        }
        // A US layout's zoom-in arrives as Ctrl+Shift+= or Ctrl+Shift++.
        for c in ["Ctrl+Shift++", "Ctrl+Shift+=", "Ctrl+Shift+0", "Ctrl+Shift+-", "Ctrl+Shift+_"] {
            assert_eq!(verdict(c, &win(), WIN), zoom, "{c}");
        }
        assert_eq!(verdict("Shift+Cmd+0", &mac(), MAC), zoom);
    }

    /// #815: no preset puts an action on a fixed chord, no row can record one, and a binding saved
    /// on it is dropped when the bindings are read.
    #[test]
    fn a_fixed_chord_is_free_in_every_preset_and_cannot_be_taken() {
        for (mac, chord, does) in [false, true]
            .into_iter()
            .flat_map(|mac| fixed_chords(mac).into_iter().map(move |(c, d)| (mac, c, d)))
        {
            for pane in [PaneModifier::Alt, PaneModifier::CtrlShift, PaneModifier::Cmd] {
                for global in [false, true] {
                    let taken = default_bindings(mac, global, pane);
                    assert!(!taken.iter().flatten().any(|c| c == chord), "{mac} {pane:?} {chord}");
                }
            }
            let pane = default_pane_modifier(mac);
            let fresh = resolve_bindings(mac, true, pane, None);
            let refused = Verdict::Refuse(Refusal::Fixed(does));
            assert_eq!(record_verdict(chord, Action::Find, &fresh, mac), refused, "{chord}");
            let saved = json!({"find": chord});
            let read = resolve_bindings(mac, true, pane, Some(&saved));
            assert_eq!(read.action(chord), None, "{chord}");
            assert_eq!(read.chord(Action::Find), fresh.chord(Action::Find), "the default stays");
            assert!(!read.is_override(Action::Find));
        }
        assert!(fixed_chords(false).iter().any(|(chord, _)| *chord == way_back_chord(false)));
    }

    #[test]
    fn alt_takes_a_zoom_key_out_of_zoom() {
        // Alt breaks the primary modifier on Windows: Ctrl+Alt+0 warns for AltGr instead.
        assert_eq!(verdict("Ctrl+Alt+0", &win(), WIN), Verdict::Warn(Warning::AltGr));
        assert_eq!(verdict("Alt+0", &win(), WIN), Verdict::Ok);
    }

    #[test]
    fn os_chords_are_refused_before_a_conflict_could_offer_a_takeover() {
        let system = Verdict::Refuse(Refusal::System);
        for c in OS_RESERVED_OTHER {
            assert_eq!(verdict(c, &win(), WIN), system, "{c}");
        }
        for c in OS_RESERVED_MAC {
            assert_eq!(verdict(c, &mac(), MAC), system, "{c}");
        }
        // Word for word: the loops above pass for any list.
        let pinned_other =
            ["Alt+F4", "Alt+Tab", "Alt+Shift+Tab", "Alt+Escape", "Ctrl+Escape", "Alt+Space"];
        assert_eq!(OS_RESERVED_OTHER, pinned_other);
        let pinned_mac = [
            "Cmd+Tab",
            "Shift+Cmd+Tab",
            "Cmd+Space",
            "Cmd+Q",
            "Cmd+H",
            "Alt+Cmd+H",
            "Cmd+M",
            "Alt+Cmd+Escape",
            "Cmd+`",
            "Cmd+C",
            "Cmd+V",
        ];
        assert_eq!(OS_RESERVED_MAC, pinned_mac);
        // resolve_bindings does not check the OS list (only the recorder does), so Alt+F4 does
        // land on find here; recording it for another action is still refused, not a conflict.
        let taken = with(WIN, PaneModifier::Alt, json!({"find": "Alt+F4"}));
        assert_eq!(taken.action("Alt+F4"), Some(Action::Find));
        assert_eq!(verdict("Alt+F4", &taken, WIN), system);
    }

    #[test]
    fn a_chord_another_action_holds_is_a_conflict_naming_it() {
        assert_eq!(verdict("Ctrl+T", &win(), WIN), Verdict::Conflict(Action::NewTab));
        assert_eq!(verdict("Alt+S", &win(), WIN), Verdict::Conflict(Action::SplitRow));
    }

    #[test]
    fn ctrl_letter_alone_warns_as_a_control_code() {
        assert_eq!(verdict("Ctrl+X", &win(), WIN), Verdict::Warn(Warning::ControlCode));
        assert_eq!(verdict("Ctrl+Shift+X", &win(), WIN), Verdict::Ok);
        assert_eq!(verdict("Ctrl+Alt+Shift+X", &win(), WIN), Verdict::Warn(Warning::AltGr));
        assert_eq!(verdict("Alt+X", &win(), WIN), Verdict::Ok);
        assert_eq!(verdict("Ctrl+Left", &win(), WIN), Verdict::Ok);
    }

    #[test]
    fn ctrl_alt_warns_for_altgr_except_on_macos() {
        assert_eq!(verdict("Ctrl+Alt+X", &win(), WIN), Verdict::Warn(Warning::AltGr));
        assert_eq!(verdict("Ctrl+Alt+X", &mac(), MAC), Verdict::Ok);
    }

    #[test]
    fn verdict_order_same_before_conflict_before_warn() {
        let r = with(WIN, PaneModifier::Alt, json!({"find": "Ctrl+X"}));
        assert_eq!(record_verdict("Ctrl+X", Action::Find, &r, WIN), Verdict::Same);
        assert_eq!(verdict("Ctrl+X", &r, WIN), Verdict::Conflict(Action::Find));
    }

    #[test]
    fn rows_collapse_the_four_arrows_and_keep_split_as_two_combos() {
        let rows = binding_rows(&win());
        assert_eq!(shown(&rows, "focus"), ["Alt+←↑↓→"]);
        assert_eq!(shown(&rows, "swap"), ["Alt+Shift+←↑↓→"]);
        assert_eq!(shown(&rows, "split"), ["Alt+S", "Alt+E"]);
        // Unbound: no row.
        assert!(rows.iter().all(|r| r.desc != "flip split"));
    }

    #[test]
    fn a_rebinding_shows_and_arrows_with_other_modifiers_stay_apart() {
        let r = with(WIN, PaneModifier::Alt, json!({"focus-left": "Ctrl+Alt+Left"}));
        let rows = binding_rows(&r);
        assert_eq!(shown(&rows, "focus"), ["Ctrl+Alt+Left", "Alt+Right", "Alt+Up", "Alt+Down"]);
    }

    #[test]
    fn app_rows_carry_the_whole_chord() {
        let rows = binding_rows(&mac());
        assert_eq!(rows.iter().find(|r| r.desc == "search").unwrap().combos, [["Cmd", "K"]]);
        assert!(rows.iter().all(|r| r.desc != "copy"));
    }

    #[test]
    fn settings_offers_cmd_only_on_macos() {
        assert_eq!(
            pane_modifier_options(MAC),
            [PaneModifier::Alt, PaneModifier::Cmd, PaneModifier::CtrlShift]
        );
        assert_eq!(pane_modifier_options(WIN), [PaneModifier::Alt, PaneModifier::CtrlShift]);
    }

    #[test]
    fn the_editor_writes_the_overrides_last_in_the_settings() {
        let mut s = obj(json!({"keybindings": {"find": null}, "theme": "nord"}));
        set_binding(&mut s, Action::Sidebar, Some("F2"));
        assert_eq!(text(&s), r#"{"theme":"nord","keybindings":{"find":null,"sidebar":"F2"}}"#);
        // An existing entry keeps its place; unbinding stores null.
        set_binding(&mut s, Action::Find, Some("F3"));
        set_binding(&mut s, Action::NewTab, None);
        assert_eq!(
            text(&s),
            r#"{"theme":"nord","keybindings":{"find":"F3","sidebar":"F2","new-tab":null}}"#
        );
        reset_binding(&mut s, Action::Find);
        assert_eq!(text(&s), r#"{"theme":"nord","keybindings":{"sidebar":"F2","new-tab":null}}"#);
        reset_binding(&mut s, Action::Sidebar);
        reset_binding(&mut s, Action::NewTab);
        assert_eq!(text(&s), r#"{"theme":"nord"}"#);
        // Resetting with nothing stored adds nothing.
        reset_binding(&mut s, Action::Find);
        assert_eq!(text(&s), r#"{"theme":"nord"}"#);
    }
}
