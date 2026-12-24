//! A one-shot answer to a question a program asks in its output (Electron's
//! `watchModelConfirm` in `terminal-pane.ts`): a watch sees the output as text, and the first chunk
//! it says yes to gets the reply typed into the pty, once. Past its deadline it goes without a
//! word, so an idle program never gets a stray keystroke.

use std::time::Instant;

/// Says yes on the chunk that completes the question; fed every chunk in order.
pub type Watch = Box<dyn FnMut(&str) -> bool + Send>;

pub(crate) struct OnceAnswer {
    watch: Watch,
    reply: Vec<u8>,
    until: Instant,
}

/// What one chunk did to an armed answer.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Fed {
    /// The question is not complete yet.
    Waiting,
    /// The deadline passed: the answer goes, unsent.
    Expired,
    /// The question is there: this goes to the program, and the answer with it.
    Answer(Vec<u8>),
}

impl OnceAnswer {
    pub(crate) fn new(watch: Watch, reply: Vec<u8>, until: Instant) -> OnceAnswer {
        OnceAnswer { watch, reply, until }
    }

    pub(crate) fn feed(&mut self, text: &str, now: Instant) -> Fed {
        if now > self.until {
            return Fed::Expired;
        }
        if (self.watch)(text) { Fed::Answer(std::mem::take(&mut self.reply)) } else { Fed::Waiting }
    }
}

#[cfg(test)]
mod tests {
    use super::{Fed, OnceAnswer};
    use std::time::{Duration, Instant};

    fn on(word: &'static str, until: Instant) -> OnceAnswer {
        OnceAnswer::new(Box::new(move |text: &str| text.contains(word)), b"\r".to_vec(), until)
    }

    #[test]
    fn the_reply_goes_on_the_chunk_with_the_question() {
        let now = Instant::now();
        let mut a = on("Switch?", now + Duration::from_secs(10));
        assert_eq!(a.feed("some output", now), Fed::Waiting);
        assert_eq!(a.feed("Switch? 1. Yes", now), Fed::Answer(b"\r".to_vec()));
    }

    #[test]
    fn past_the_deadline_nothing_is_typed() {
        let now = Instant::now();
        let mut a = on("Switch?", now + Duration::from_secs(10));
        assert_eq!(a.feed("Switch?", now + Duration::from_secs(11)), Fed::Expired);
    }
}
