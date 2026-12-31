//! A terminal without a UI: a shell in a pty, alacritty's parser and grid, and the [`Frame`] a
//! pane draws. Nothing here knows about gpui, so `cargo test` covers it with plain bytes.

pub mod answer;
pub mod conpty;
pub mod foreground;
pub mod frame;
mod guard;
pub mod link;
mod marks;
pub mod mouse;
mod network;
mod notes;
pub mod osc;
pub mod paint;
mod pty;
mod sample;
pub mod search;

pub use frame::{Cursor, CursorShape, Frame, Row, Run, Segment, Span, Style};
pub use network::on_network;
pub use pty::{
    Before, Landmarks, Place, Remote, SpawnSpec, Tap, Terminal, Text, is_program, pane_path, which,
};

pub use sample::sample;

/// A pane's size in cells and the size of one cell in pixels.
pub use alacritty_terminal::event::WindowSize;
