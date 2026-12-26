//! The start of a pane's program, between the UI and the thread it runs on: the program starts in
//! the size its pane has. A shell told of another width after its prompt goes on drawing that
//! prompt for the old one, so what the user types lands in the middle of it.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use trunkr_term::WindowSize;

/// What a pane's size is while nobody has measured it.
pub const GUESS: WindowSize =
    WindowSize { num_cols: 80, num_lines: 24, cell_width: 8, cell_height: 17 };
/// How long a pane in view has to be drawn: one that is not (a minimized window) starts anyway.
pub const DRAWN_WITHIN: Duration = Duration::from_millis(300);
/// How long a start waits for a window that does not come up.
const WINDOW_WITHIN: Duration = Duration::from_secs(10);

/// One start of a pane's program.
#[derive(Clone, Default)]
pub struct PaneStart(Arc<(Mutex<State>, Condvar)>);

#[derive(Default)]
struct State {
    size: Option<WindowSize>,
    unwanted: bool,
}

impl PaneStart {
    /// One that waits for nothing, for the tests.
    #[cfg(test)]
    pub fn now() -> PaneStart {
        let start = PaneStart::default();
        start.sized(GUESS);
        start
    }

    /// The pane's size, as its first frame measured it or as it will be: the first one counts.
    pub fn sized(&self, size: WindowSize) {
        self.lock().size.get_or_insert(size);
        self.0.1.notify_all();
    }

    /// Nobody waits for the program any more (the pane started again, the app ends): it starts no
    /// more, or its shell is not used.
    pub fn unwanted(&self) {
        self.lock().unwanted = true;
        self.0.1.notify_all();
    }

    pub fn is_unwanted(&self) -> bool {
        self.lock().unwanted
    }

    /// The size to start in, once it is known; `None`: it is not wanted any more. Never on the UI's
    /// thread, which has to draw the pane first.
    pub fn size(&self) -> Option<WindowSize> {
        let open = |state: &mut State| state.size.is_none() && !state.unwanted;
        let wait = self.0.1.wait_timeout_while(self.lock(), WINDOW_WITHIN, open);
        let (state, _) = wait.unwrap_or_else(PoisonError::into_inner);
        (!state.unwanted).then(|| state.size.unwrap_or(GUESS))
    }

    /// Whether `other` is this very start.
    pub fn is(&self, other: &PaneStart) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
