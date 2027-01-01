//! Trunkr's own programs beside the app: the helper that gives the agents their tools, the Library's
//! servers and the stored passwords, and the holder that keeps terminals running. An antivirus may
//! take one away, before or while the app runs. One look at the files says which are gone, for every
//! place that would else say all is well, and one message says it once per start.

use gpui::{App, SharedString};
use trunkr_askpass::service;
use trunkr_core::flags::Flags;
use trunkr_pulse::bell::Target;

use crate::holders;
use crate::workspace::Message;

/// What to do about it: nothing but an antivirus takes a program out of its folder.
pub const FIX: &str =
    "Your antivirus may have removed it. Restore it there, or install Trunkr again.";

/// The programs, by what needs them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Program {
    /// The agent tools and the Library's servers.
    Tools,
    /// Terminals that outlive the app.
    Terminals,
}

/// In a test, what is gone in place of a look at the disk, where the test's program lies alone.
#[cfg(test)]
pub struct Gone(pub Vec<Program>);

#[cfg(test)]
impl gpui::Global for Gone {}

impl Program {
    pub fn file(self) -> &'static str {
        match self {
            Program::Tools => service::HELPER,
            Program::Terminals => holders::BINARY,
        }
    }

    /// Whether its file is gone: the one beside the app, or its copy the kept panes run.
    pub fn is_gone(self, cx: &App) -> bool {
        #[cfg(test)]
        if cfg!(test) {
            return cx.try_global::<Gone>().is_some_and(|gone| gone.0.contains(&self));
        }
        let [holder, helper] = holders::of(cx).map_or([false; 2], |holders| holders.copies_lost());
        match self {
            Program::Tools => helper || service::app_helper().is_none(),
            Program::Terminals => {
                Flags::this_build().keep_terminals && (holder || holders::program().is_none())
            }
        }
    }

    /// The line of a place that needs it, while it is gone, and what to do about it under that.
    pub fn not_working(self, cx: &App) -> Option<SharedString> {
        self.is_gone(cx).then(|| format!("Not working: {}\n{FIX}", missing(self.file())).into())
    }
}

/// `file` is not there.
pub fn missing(file: &str) -> String {
    format!("{file} is missing")
}

/// Whether the message was said in this run.
#[derive(Default)]
struct Told(bool);

impl gpui::Global for Told {}

/// Says what is gone, once per start: when the window is up, and each time it comes to the front
/// until then, for a program taken while the app runs.
pub fn tell(cx: &mut App) {
    if cx.default_global::<Told>().0 {
        return;
    }
    let gone = [Program::Tools, Program::Terminals].map(|program| program.is_gone(cx));
    let (title, why, page) = match gone {
        [false, false] => return,
        [true, false] => ("Agent tools do not work", missing(service::HELPER), "Agent tools"),
        [false, true] => {
            ("Agents and terminals are not kept", missing(holders::BINARY), "Terminal")
        }
        [true, true] => {
            let both = format!("{} and {} are missing", service::HELPER, holders::BINARY);
            ("Agent tools do not work", both, "Agent tools")
        }
    };
    cx.global_mut::<Told>().0 = true;
    let message = Message::failed(title, FIX).why(why).at(Target::Page(page));
    let _ = crate::workspace::say_in_main(cx, message);
}
