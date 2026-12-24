//! Mouse reports for a program that asked for the mouse (vim, tmux, Claude Code), as xterm.js's
//! `CoreMouseService` (6.0.0) builds them: which events the program's mode wants (DECSET 1000
//! clicks, 1002 drags, 1003 every move) and their bytes, the default `ESC [ M` form or SGR
//! (`ESC [ <`, DECSET 1006). xterm.js dropped the UTF-8 (1005) and urxvt (1015) forms, so a
//! program asking for one of those gets the default form, as in Electron.

use alacritty_terminal::term::TermMode;

/// What a program asked to hear from the mouse.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tracking {
    /// Nothing: the mouse selects and scrolls in the terminal itself.
    None,
    /// Presses, releases and the wheel (DECSET 1000, xterm's VT200).
    Click,
    /// … and moves while a button is held (DECSET 1002).
    Drag,
    /// … and every move (DECSET 1003).
    Any,
}

impl Tracking {
    pub fn of(mode: TermMode) -> Tracking {
        if mode.contains(TermMode::MOUSE_MOTION) {
            Tracking::Any
        } else if mode.contains(TermMode::MOUSE_DRAG) {
            Tracking::Drag
        } else if mode.contains(TermMode::MOUSE_REPORT_CLICK) {
            Tracking::Click
        } else {
            Tracking::None
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Button {
    Left,
    Middle,
    Right,
    /// A move with no button held.
    None,
    WheelUp,
    WheelDown,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Down,
    Up,
    Move,
}

/// A mouse event over the grid: `col` and `row` count from 0 in the visible screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MouseEvent {
    pub col: usize,
    pub row: usize,
    pub button: Button,
    pub action: Action,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

impl MouseEvent {
    fn is_wheel(&self) -> bool {
        matches!(self.button, Button::WheelUp | Button::WheelDown)
    }
}

/// Whether `tracking` wants `event` at all (xterm's protocol `restrict`, and the checks of
/// `triggerMouseEvent` before it).
pub fn wanted(tracking: Tracking, event: &MouseEvent) -> bool {
    let wheel = event.is_wheel();
    if wheel && event.action == Action::Move {
        return false;
    }
    if event.button == Button::None && event.action != Action::Move {
        return false;
    }
    match tracking {
        Tracking::None => false,
        Tracking::Click => event.action != Action::Move,
        Tracking::Drag => !(event.action == Action::Move && event.button == Button::None),
        Tracking::Any => true,
    }
}

/// xterm's `eventCode`: the button, the modifiers (Shift 4, Alt 8, Ctrl 16), 32 for a move, 64
/// for the wheel; a release in the default form has no button (3).
fn code(event: &MouseEvent, sgr: bool) -> u32 {
    let mut code = if event.ctrl { 16 } else { 0 }
        | if event.shift { 4 } else { 0 }
        | if event.alt { 8 } else { 0 };
    match event.button {
        Button::WheelUp => code |= 64,
        Button::WheelDown => code |= 64 | 1,
        button => {
            code |= match button {
                Button::Left => 0,
                Button::Middle => 1,
                Button::Right => 2,
                _ => 3,
            };
            if event.action == Action::Move {
                code |= 32;
            } else if event.action == Action::Up && !sgr {
                code |= 3;
            }
        }
    }
    code
}

/// The bytes that report `event` (`col`/`row` 0-based); `None` when the default form cannot
/// carry the position (past column or row 223), where xterm sends nothing.
pub fn encode(event: &MouseEvent, sgr: bool) -> Option<Vec<u8>> {
    let (col, row) = (event.col + 1, event.row + 1);
    if sgr {
        let release = event.action == Action::Up && !event.is_wheel();
        let last = if release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{};{col};{row}{last}", code(event, true)).into_bytes());
    }
    let params = [code(event, false) as usize + 32, col + 32, row + 32];
    if params.iter().any(|&p| p > 255) {
        return None;
    }
    let mut bytes = b"\x1b[M".to_vec();
    bytes.extend(params.map(|p| p as u8));
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::{Action, Button, MouseEvent, Tracking, encode, wanted};
    use alacritty_terminal::term::TermMode;

    fn ev(col: usize, row: usize, button: Button, action: Action) -> MouseEvent {
        MouseEvent { col, row, button, action, shift: false, alt: false, ctrl: false }
    }

    fn sgr(e: MouseEvent) -> String {
        String::from_utf8(encode(&e, true).unwrap()).unwrap()
    }

    #[test]
    fn sgr_reports_press_release_move_and_wheel() {
        assert_eq!(sgr(ev(0, 0, Button::Left, Action::Down)), "\x1b[<0;1;1M");
        // SGR keeps the button on release and ends with `m`.
        assert_eq!(sgr(ev(4, 2, Button::Right, Action::Up)), "\x1b[<2;5;3m");
        assert_eq!(sgr(ev(4, 2, Button::Middle, Action::Down)), "\x1b[<1;5;3M");
        // A drag adds 32; a move without a button is button 3 plus 32.
        assert_eq!(sgr(ev(9, 9, Button::Left, Action::Move)), "\x1b[<32;10;10M");
        assert_eq!(sgr(ev(9, 9, Button::None, Action::Move)), "\x1b[<35;10;10M");
        // The wheel is 64 (up) and 65 (down), always `M`.
        assert_eq!(sgr(ev(0, 0, Button::WheelUp, Action::Down)), "\x1b[<64;1;1M");
        assert_eq!(sgr(ev(0, 0, Button::WheelDown, Action::Up)), "\x1b[<65;1;1M");
    }

    #[test]
    fn modifiers_add_shift_4_alt_8_ctrl_16() {
        let e = MouseEvent {
            shift: true,
            alt: true,
            ctrl: true,
            ..ev(0, 0, Button::Left, Action::Down)
        };
        assert_eq!(sgr(e), "\x1b[<28;1;1M");
        let e = MouseEvent { ctrl: true, ..ev(0, 0, Button::WheelDown, Action::Down) };
        assert_eq!(sgr(e), "\x1b[<81;1;1M");
    }

    #[test]
    fn the_default_form_is_three_bytes_plus_32_and_a_release_has_no_button() {
        assert_eq!(encode(&ev(0, 0, Button::Left, Action::Down), false).unwrap(), b"\x1b[M !!");
        assert_eq!(encode(&ev(4, 2, Button::Right, Action::Up), false).unwrap(), b"\x1b[M#%#");
        // Column 223 is the last the bytes can carry (223 + 1 + 32 = 256 > 255 is not).
        assert_eq!(encode(&ev(222, 0, Button::Left, Action::Down), false).unwrap()[4], 255);
        assert!(encode(&ev(223, 0, Button::Left, Action::Down), false).is_none());
        // SGR has no such limit.
        assert_eq!(sgr(ev(300, 0, Button::Left, Action::Down)), "\x1b[<0;301;1M");
    }

    #[test]
    fn each_mode_hears_what_it_asked_for() {
        let down = ev(0, 0, Button::Left, Action::Down);
        let drag = ev(0, 0, Button::Left, Action::Move);
        let hover = ev(0, 0, Button::None, Action::Move);
        let wheel = ev(0, 0, Button::WheelUp, Action::Down);
        let wants = |t: Tracking| [down, drag, hover, wheel].map(|e| wanted(t, &e));
        assert_eq!(wants(Tracking::None), [false; 4]);
        assert_eq!(wants(Tracking::Click), [true, false, false, true]);
        assert_eq!(wants(Tracking::Drag), [true, true, false, true]);
        assert_eq!(wants(Tracking::Any), [true, true, true, true]);
        // Never: a press of no button, a wheel that moves.
        assert!(!wanted(Tracking::Any, &ev(0, 0, Button::None, Action::Down)));
        assert!(!wanted(Tracking::Any, &ev(0, 0, Button::WheelUp, Action::Move)));
    }

    #[test]
    fn tracking_comes_from_the_programs_mode() {
        assert_eq!(Tracking::of(TermMode::empty()), Tracking::None);
        assert_eq!(Tracking::of(TermMode::MOUSE_REPORT_CLICK), Tracking::Click);
        assert_eq!(Tracking::of(TermMode::MOUSE_DRAG), Tracking::Drag);
        assert_eq!(Tracking::of(TermMode::MOUSE_MOTION | TermMode::SGR_MOUSE), Tracking::Any);
    }
}
