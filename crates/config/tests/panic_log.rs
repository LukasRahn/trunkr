//! `log_panics` sets the process-wide panic hook, so it gets a test binary of its own.

use manifold_config::log::{CRASH_REPEAT_MAX, log_panics};
use std::panic::catch_unwind;

#[test]
fn a_panic_lands_in_the_crash_log_and_a_loop_collapses() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("crash.log");
    log_panics(file.clone());
    assert!(catch_unwind(|| panic!("the original")).is_err());
    for _ in 0..20 {
        assert!(catch_unwind(|| panic!("boom {}", 7)).is_err());
    }
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("[panic] panicked at") && text.contains("the original"), "{text}");
    let boom = text.matches(":\nboom 7\n").count();
    assert_eq!(boom, CRASH_REPEAT_MAX as usize, "{text}");
    assert!(text.contains("[panic] repeating identically — further copies suppressed: boom 7"));
}
