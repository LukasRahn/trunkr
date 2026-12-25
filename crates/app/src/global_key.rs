//! Bring to front (#618): the `bring-to-front` chord, held system-wide. Pressed in any other app it
//! brings Trunkr's windows forward; pressed while one of them is in front it minimizes that one.
//! Windows' `RegisterHotKey` on a thread of its own, whose message loop hears the presses. Only the
//! run that owns the data folder holds it (`init`): a scripted run or the gallery beside the app
//! would take the key from it.
//!
//! shortcut: Windows only ([`SUPPORTED`]; Settings lists the row nowhere else). macOS would add
//! Carbon's `RegisterEventHotKey` and Linux an X11 grab (Wayland has none), when someone asks.

// Elsewhere only the tests reach what Windows runs.
#![cfg_attr(not(windows), allow(dead_code))]

use gpui::{AnyWindowHandle, App, Global};
use trunkr_core::keybindings::Action;
#[cfg(any(windows, test))]
use trunkr_core::keybindings::{chord_tokens, is_well_formed_chord};
use trunkr_pulse::bell::Target;

use crate::workspace::Message;

/// Whether this platform can hold the chord.
pub const SUPPORTED: bool = cfg!(windows);

struct GlobalKey {
    /// The chord Settings had at the last [`apply`], held or not.
    chord: Option<String>,
    /// Lets go of the chord when dropped.
    #[cfg(windows)]
    held: Option<win::Hold>,
    /// Why the system did not give it.
    refused: Option<Refused>,
    pressed: async_channel::Sender<()>,
}

impl Global for GlobalKey {}

/// Why the chord is not held.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refused {
    /// Another app holds it.
    Taken,
    /// Windows has no such system-wide shortcut.
    Impossible,
    Failed,
}

impl Refused {
    /// What its row in Settings says.
    pub fn says(self) -> &'static str {
        match self {
            Refused::Taken => "Taken by another app",
            Refused::Impossible => "Cannot be a system-wide shortcut",
            Refused::Failed => "Could not be held",
        }
    }

    /// The message's line, which names the action.
    fn message(self, chord: &str) -> String {
        let why = match self {
            Refused::Taken => "is taken by another app",
            Refused::Impossible => "cannot be a system-wide shortcut",
            Refused::Failed => "could not be held",
        };
        format!("Bring to front: {chord} {why}.")
    }
}

/// Why this run does not hold the chord Settings has, if it was refused.
pub fn refused(cx: &App) -> Option<Refused> {
    cx.try_global::<GlobalKey>()?.refused
}

/// Lets this run hold the chord from the next [`apply`] on, and act on its presses.
pub fn init(cx: &mut App) {
    if !SUPPORTED {
        return;
    }
    let (pressed, presses) = async_channel::unbounded::<()>();
    cx.set_global(GlobalKey {
        chord: None,
        #[cfg(windows)]
        held: None,
        refused: None,
        pressed,
    });
    cx.spawn(async move |cx| {
        while presses.recv().await.is_ok() {
            cx.update(press);
        }
    })
    .detach();
}

/// Holds the chord Settings has for Bring to front, letting go of the one before. From
/// `bind_all_keys`: at the start and after every rebinding.
pub fn apply(cx: &mut App) {
    if !cx.has_global::<GlobalKey>() {
        return;
    }
    let config = cx.try_global::<crate::config::AppConfig>().map(|c| &c.0.config);
    let bindings = crate::resolved_bindings(config);
    let chosen = bindings.is_override(Action::BringToFront);
    let chord = bindings.chord(Action::BringToFront).map(str::to_owned);
    let state = cx.global_mut::<GlobalKey>();
    if state.chord == chord {
        return;
    }
    state.chord.clone_from(&chord);
    state.refused = None;
    #[cfg(not(windows))]
    let _ = chosen;
    #[cfg(windows)]
    {
        // The old one goes first, so a chord moved away and back is free again when taken.
        state.held = None;
        let Some(chord) = chord else { return };
        match win::hold(&chord, state.pressed.clone()) {
            Ok(held) => state.held = Some(held),
            Err(why) => refuse(why, &chord, chosen, cx),
        }
    }
}

/// `chord` was refused: its row in Settings says so, and a message too for one the user `chosen`
/// themselves. Nobody asked for the default, so that it is taken is no news.
fn refuse(why: Refused, chord: &str, chosen: bool, cx: &mut App) {
    cx.global_mut::<GlobalKey>().refused = Some(why);
    cx.refresh_windows();
    if chosen {
        let text = why.message(chord);
        // At the start no window is open yet: the message waits for the first one.
        cx.spawn(async move |cx| cx.update(|cx| say_refused(cx, text))).detach();
    }
}

/// Mostly at the start, or after a sync brought other keys, with no click before it: a message
/// (#394), which leads to the keys.
fn say_refused(cx: &mut App, text: String) {
    let window = cx.active_window().or_else(|| cx.windows().first().copied());
    if let Some(window) = window {
        let _ = window.update(cx, |_, window, cx| {
            let said = Message::failed("Shortcut", text).at(Target::Page("Keyboard"));
            crate::workspace::say(window, cx, said);
        });
    }
}

/// What a press does.
#[derive(Debug, PartialEq)]
enum Press {
    /// The Trunkr window in front goes down.
    Minimize(AnyWindowHandle),
    /// Every window comes forward in this order: the first one last, so it has the keys.
    Raise(Vec<AnyWindowHandle>),
}

/// `in_front`: whether the system's foreground window is one of this app's. Asked of Windows
/// itself, not only of gpui's active window: a press from another app must never minimize.
fn target(cx: &App, in_front: bool) -> Press {
    match cx.active_window().filter(|_| in_front) {
        Some(window) => Press::Minimize(window),
        None => Press::Raise(cx.windows().into_iter().rev().collect()),
    }
}

fn press(cx: &mut App) {
    #[cfg(windows)]
    let in_front = win::in_front();
    #[cfg(not(windows))]
    let in_front = true;
    match target(cx, in_front) {
        Press::Minimize(window) => {
            let _ = window.update(cx, |_, window, _| window.minimize_window());
        }
        Press::Raise(windows) => {
            cx.activate(true);
            for window in windows {
                let _ = window.update(cx, |_, window, _| window.activate_window());
            }
        }
    }
}

/// Whether the system's foreground window is one of this app's. Behind the lock screen none is,
/// while gpui still calls the window active there (#951).
// shortcut: Linux and macOS read only gpui's active window, so a lock there is not seen; ask the
// session's lock state there once a countdown must wait for it.
#[cfg(all(windows, not(test)))]
pub(crate) fn app_in_front() -> bool {
    win::in_front()
}

#[cfg(all(not(windows), not(test)))]
pub(crate) fn app_in_front() -> bool {
    true
}

#[cfg(test)]
thread_local! {
    /// A test's foreground: in front unless a test of the lock screen says otherwise.
    pub(crate) static IN_FRONT: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

#[cfg(test)]
pub(crate) fn app_in_front() -> bool {
    IN_FRONT.with(std::cell::Cell::get)
}

/// How often [`until_released`] looks, and how many looks it waits at most: a key held longer
/// (or a stuck one) must not keep the press from happening.
const RELEASE_POLL: std::time::Duration = std::time::Duration::from_millis(10);
const RELEASE_LOOKS: u32 = 150;

/// Waits, with `wait` between looks, until `down` says no key of the chord is down any more, or
/// [`RELEASE_LOOKS`] looks have gone by.
fn until_released(mut down: impl FnMut() -> bool, mut wait: impl FnMut()) {
    for _ in 0..RELEASE_LOOKS {
        if !down() {
            return;
        }
        wait();
    }
}

/// `chord` as `RegisterHotKey` takes it: the modifiers (`MOD_ALT` 1, `MOD_CONTROL` 2, `MOD_SHIFT`
/// 4) and the virtual key. `scan` is `VkKeyScanW`: the key that types a character on this layout
/// and the Shift (1), Ctrl (2) and Alt (4) it needs, which join the chord's own. `None` for a chord
/// Windows cannot hold (`Cmd`, a character no key types).
#[cfg(any(windows, test))]
fn hotkey_of(chord: &str, scan: impl Fn(char) -> Option<(u16, u8)>) -> Option<(u32, u32)> {
    if !is_well_formed_chord(chord) {
        return None;
    }
    let tokens = chord_tokens(chord);
    let (&key, held) = tokens.split_last()?;
    let mut mods = 0;
    for m in held {
        mods |= match *m {
            "Alt" => 1,
            "Ctrl" => 2,
            "Shift" => 4,
            _ => return None,
        };
    }
    let named = match key {
        "Backspace" => Some(0x08),
        "Tab" => Some(0x09),
        "Enter" => Some(0x0D),
        "Escape" => Some(0x1B),
        "Space" => Some(0x20),
        "PageUp" => Some(0x21),
        "PageDown" => Some(0x22),
        "End" => Some(0x23),
        "Home" => Some(0x24),
        "Left" => Some(0x25),
        "Up" => Some(0x26),
        "Right" => Some(0x27),
        "Down" => Some(0x28),
        "Insert" => Some(0x2D),
        "Delete" => Some(0x2E),
        // A well-formed chord's longer key is F1 to F24, which are 0x70 on.
        _ if key.len() > 1 => key[1..].parse::<u32>().ok().map(|n| 0x6F + n),
        // The digit row's keys are 0x30 on, on every layout: on AZERTY they type a digit only
        // with Shift, which a digit chord does not mean. Any other key is the layout's.
        _ => key.parse::<u32>().ok().map(|n| 0x30 + n),
    };
    if let Some(vk) = named {
        return Some((mods, vk));
    }
    // A letter names the key that types it, so its lower case: `A` would ask for Shift.
    let (vk, needs) = scan(key.chars().next()?.to_ascii_lowercase())?;
    for (bit, m) in [(1, 4), (2, 2), (4, 1)] {
        if needs & bit != 0 {
            mods |= m;
        }
    }
    Some((mods, u32::from(vk)))
}

#[cfg(windows)]
mod win {
    use super::Refused;
    use windows::Win32::Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, LPARAM, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
        VK_CONTROL, VK_MENU, VK_SHIFT, VkKeyScanW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, MSG, PostThreadMessageW,
        WM_HOTKEY, WM_QUIT,
    };
    use windows::core::HRESULT;

    /// The thread that holds the chord. Dropped, it lets go of it and ends.
    pub struct Hold {
        thread: u32,
        join: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            // SAFETY: a plain Win32 call; the thread made its queue before it reported its id.
            let posted = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
            // Waited for only when told to end: a thread that never hears it would hang the UI.
            if let (Ok(()), Some(join)) = (posted, self.join.take()) {
                let _ = join.join();
            }
        }
    }

    /// Holds `chord` until the [`Hold`] drops, each press into `pressed`.
    pub fn hold(chord: &str, pressed: async_channel::Sender<()>) -> Result<Hold, Refused> {
        let Some((mods, vk)) = super::hotkey_of(chord, scan) else {
            return Err(Refused::Impossible);
        };
        let (said, told) = std::sync::mpsc::channel();
        let join = std::thread::Builder::new()
            .name("bring-to-front".into())
            .spawn(move || {
                // SAFETY: plain Win32 calls on this thread's own queue; `msg` outlives each call.
                unsafe {
                    let held = RegisterHotKey(None, 1, HOT_KEY_MODIFIERS(mods) | MOD_NOREPEAT, vk);
                    let ok = held.is_ok();
                    let _ = said.send(held.map(|()| GetCurrentThreadId()));
                    if !ok {
                        return;
                    }
                    let mut msg = MSG::default();
                    // 0 is the `WM_QUIT` of a dropped `Hold`, -1 an error: either ends the hold.
                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                        if msg.message == WM_HOTKEY {
                            // A press that minimizes waits for the chord's keys to come up while
                            // Trunkr is still in front: their key-ups would reach the app behind
                            // it (#640: Space plays or pauses a video there).
                            if in_front() {
                                super::until_released(
                                    || chord_down(mods, vk),
                                    || std::thread::sleep(super::RELEASE_POLL),
                                );
                            }
                            let _ = pressed.try_send(());
                        }
                    }
                    let _ = UnregisterHotKey(None, 1);
                }
            })
            .map_err(|_| Refused::Failed)?;
        let taken = HRESULT::from_win32(ERROR_HOTKEY_ALREADY_REGISTERED.0);
        match told.recv() {
            Ok(Ok(thread)) => Ok(Hold { thread, join: Some(join) }),
            Ok(Err(e)) if e.code() == taken => Err(Refused::Taken),
            _ => Err(Refused::Failed),
        }
    }

    /// The key that types `c` on this keyboard layout, and the Shift, Ctrl and Alt it needs.
    fn scan(c: char) -> Option<(u16, u8)> {
        let c = u16::try_from(u32::from(c)).ok()?;
        // SAFETY: a plain Win32 call.
        let r = unsafe { VkKeyScanW(c) } as u16;
        (r != 0xFFFF).then_some((r & 0xFF, (r >> 8) as u8))
    }

    /// Whether a key of the chord `RegisterHotKey` holds (`mods`, `vk`) is still down.
    fn chord_down(mods: u32, vk: u32) -> bool {
        let down = |key: u16| {
            // SAFETY: a plain Win32 call; the high bit is set while the key is down.
            let state = unsafe { GetAsyncKeyState(i32::from(key)) };
            state < 0
        };
        let held = [(1, VK_MENU), (2, VK_CONTROL), (4, VK_SHIFT)];
        u16::try_from(vk).is_ok_and(down) || held.iter().any(|&(m, k)| mods & m != 0 && down(k.0))
    }

    /// Whether the system's foreground window is one of this process's.
    pub fn in_front() -> bool {
        let mut pid = 0u32;
        // SAFETY: plain Win32 calls; `pid` outlives the call.
        unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
        pid == std::process::id()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Context, Entity, IntoElement, Render, TestAppContext, VisualTestContext, Window, div,
    };
    use trunkr_ui::OverlayHost;

    /// A US layout's `VkKeyScanW` for the few characters the tests use; German's `@` is AltGr+Q.
    fn us(c: char) -> Option<(u16, u8)> {
        match c {
            'a'..='z' => Some((c.to_ascii_uppercase() as u16, 0)),
            '!' => Some((0x31, 1)),
            '`' => Some((0xC0, 0)),
            '@' => Some((0x51, 6)),
            _ => None,
        }
    }

    #[test]
    fn a_chord_becomes_the_modifiers_and_key_windows_holds() {
        assert_eq!(hotkey_of("Ctrl+Shift+Space", us), Some((2 | 4, 0x20)));
        // #640: the default, the digit row's 1, on any layout: AZERTY types `1` only with Shift.
        let azerty = |c: char| c.is_ascii_digit().then_some((c as u16, 1));
        assert_eq!(hotkey_of("Ctrl+Alt+1", us), Some((2 | 1, 0x31)));
        assert_eq!(hotkey_of("Ctrl+Alt+1", azerty), Some((2 | 1, 0x31)));
        assert_eq!(hotkey_of("Alt+F12", us), Some((1, 0x7B)));
        assert_eq!(hotkey_of("F1", us), Some((0, 0x70)));
        assert_eq!(hotkey_of("Ctrl+Alt+PageDown", us), Some((2 | 1, 0x22)));
        assert_eq!(hotkey_of("Ctrl+Shift+M", us), Some((2 | 4, 0x4D)));
        assert_eq!(hotkey_of("Alt+`", us), Some((1, 0xC0)));
        // gpui folds Shift into `!`, which the recorder spells with Shift: one Shift either way.
        assert_eq!(hotkey_of("Ctrl+Shift+!", us), Some((2 | 4, 0x31)));
        // A character the layout types with AltGr takes its Ctrl and Alt along.
        assert_eq!(hotkey_of("Ctrl+@", us), Some((2 | 1, 0x51)));
    }

    // #640: a press that minimizes waits until the chord's keys are up, so their key-ups reach
    // Trunkr and not the app behind it; a key held on (or stuck) gives up after a while.
    #[test]
    fn a_minimizing_press_waits_until_the_chords_keys_are_up() {
        let (mut looks, mut waits) = (0, 0);
        until_released(
            || {
                looks += 1;
                looks <= 3
            },
            || waits += 1,
        );
        assert_eq!((looks, waits), (4, 3), "waits while a key is down, not a look longer");
        let mut waits = 0;
        until_released(|| true, || waits += 1);
        assert_eq!(waits, RELEASE_LOOKS, "a key held on does not stop the press");
        assert!(RELEASE_POLL * RELEASE_LOOKS <= std::time::Duration::from_secs(2));
    }

    #[test]
    fn a_chord_windows_cannot_hold_is_none() {
        assert_eq!(hotkey_of("Cmd+K", us), None);
        assert_eq!(hotkey_of("Ctrl+§", us), None);
        assert_eq!(hotkey_of("ctrl+k", us), None);
        // A character no key of this layout types.
        assert_eq!(hotkey_of("Ctrl+~", us), None);
    }

    // #620: the message names the action.
    #[cfg(windows)]
    #[test]
    fn a_refusal_names_bring_to_front() {
        let (pressed, _presses) = async_channel::unbounded();
        let refused = win::hold("Cmd+K", pressed).err();
        assert_eq!(refused, Some(Refused::Impossible));
        let text = "Bring to front: Cmd+K cannot be a system-wide shortcut.";
        assert_eq!(Refused::Impossible.message("Cmd+K"), text);
    }

    // Changing the chord drops the old hold: its key must be free again at once, for this app's
    // next hold as for any other.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs a desktop session: the CI runner's service session holds no keys"]
    fn a_held_chord_is_taken_until_its_hold_drops() {
        let (pressed, _presses) = async_channel::unbounded();
        let chord = "Ctrl+Alt+Shift+F24";
        let first = win::hold(chord, pressed.clone()).expect("a free chord is held");
        assert_eq!(win::hold(chord, pressed.clone()).err(), Some(Refused::Taken));
        drop(first);
        assert!(win::hold(chord, pressed).is_ok());
    }

    struct Blank;

    impl Render for Blank {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    struct Root(Entity<OverlayHost>);

    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            trunkr_ui::window_root(div(), &self.0)
        }
    }

    // A chord the user chose and Windows refuses says so in the window, which is not open yet at the
    // start; the default, which nobody chose, only in its row in Settings. Without a workspace in
    // it, as here, the line is a flash.
    #[gpui::test]
    fn only_a_chosen_chord_says_that_it_is_refused(cx: &mut TestAppContext) {
        let window = cx.add_window(|window, cx| Root(OverlayHost::install(window, cx)));
        let (pressed, _presses) = async_channel::unbounded();
        cx.update(|cx| {
            cx.set_global(GlobalKey {
                chord: None,
                #[cfg(windows)]
                held: None,
                refused: None,
                pressed,
            })
        });
        let said = |chosen: bool, cx: &mut TestAppContext| {
            cx.update(|cx| refuse(Refused::Taken, "Ctrl+Alt+1", chosen, cx));
            cx.run_until_parked();
            assert_eq!(cx.update(|cx| refused(cx)), Some(Refused::Taken));
            window.update(cx, |root, _, cx| root.0.read(cx).last_flash()).unwrap()
        };
        assert_eq!(said(false, cx), None, "the default says it unasked");
        let text = "Bring to front: Ctrl+Alt+1 is taken by another app.";
        assert_eq!(said(true, cx).as_deref(), Some(text));
    }

    #[gpui::test]
    fn a_press_minimizes_the_window_in_front_and_raises_them_otherwise(cx: &mut TestAppContext) {
        let first: AnyWindowHandle = cx.add_window(|_, _| Blank).into();
        let second: AnyWindowHandle = cx.add_window(|_, _| Blank).into();
        second.update(cx, |_, window, _| window.activate_window()).unwrap();
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| target(cx, true)), Press::Minimize(second));
        // gpui still has a window active while another app is in front: Windows' word wins.
        assert_eq!(cx.update(|cx| target(cx, false)), Press::Raise(vec![second, first]));
        VisualTestContext::from_window(second, cx).deactivate_window();
        assert_eq!(cx.update(|cx| target(cx, true)), Press::Raise(vec![second, first]));
        cx.update(press);
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.active_window()), Some(first));
    }
}
