//! The Windows pipe against the Discord desktop app running on this PC: open, handshake, READY,
//! close. No SET_ACTIVITY, so nobody sees a status. `#[ignore]`d because it needs Discord:
//! `cargo test -p manifold_discord --test live_discord -- --ignored`.
#![cfg(windows)]

use std::time::{Duration, Instant};

use manifold_discord::frame::{CLOSE, Decoder, FRAME, HANDSHAKE, encode};
use manifold_discord::service::dial;
use manifold_discord::{CLIENT_ID, ipc_paths};
use serde_json::json;

#[test]
#[ignore = "needs the Discord desktop app: cargo test -p manifold_discord -- --ignored"]
fn the_pipe_reaches_ready() {
    let paths = ipc_paths(manifold_config::repair::Platform::Windows, |k| std::env::var(k).ok());
    let mut conn = paths.iter().find_map(|p| dial(p).ok()).expect("no Discord pipe open");
    conn.send(&encode(HANDSHAKE, &json!({ "v": 1, "client_id": CLIENT_ID }))).unwrap();
    let mut decoder = Decoder::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    let ready = loop {
        assert!(Instant::now() < deadline, "no READY within 10 s");
        let frames = decoder.push(&conn.read_ready().unwrap()).unwrap();
        if let Some(frame) = frames.into_iter().next() {
            break frame;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(ready.op, FRAME, "{:?}", ready.data);
    assert_eq!(ready.data["evt"], "READY", "{:?}", ready.data);
    conn.send(&encode(CLOSE, &json!({}))).unwrap();
}
