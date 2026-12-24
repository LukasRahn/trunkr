//! Discord's local RPC wire format: what goes over the `discord-ipc-N` pipe or socket. A frame is
//! an 8-byte header (opcode and payload length in BYTES, both i32 little-endian) followed by that
//! many bytes of UTF-8 JSON. A stream delivers no frame boundaries, so [`Decoder`] buffers: one
//! chunk can hold half a header, or two frames and the start of a third.
//!
//! The length comes from whatever process took the pipe's name first. It is capped before anything
//! waits for it: a hostile 2 GB length costs a dropped connection, never a 2 GB buffer.

use serde_json::Value;

pub const HANDSHAKE: i32 = 0;
pub const FRAME: i32 = 1;
pub const CLOSE: i32 = 2;
pub const PING: i32 = 3;
pub const PONG: i32 = 4;

/// Largest payload [`Decoder`] accepts. An honest Discord frame (READY, an answer) is a few KB.
pub const MAX_FRAME_BYTES: usize = 64 * 1024;
const HEADER: usize = 8;

#[derive(Debug, PartialEq)]
pub struct Frame {
    pub op: i32,
    pub data: Value,
}

/// A frame the connection must not survive: a length out of range, or a body that is not JSON.
/// The answer is to drop the connection, never to try to resync.
#[derive(Debug, PartialEq)]
pub struct BadFrame;

pub fn encode(op: i32, data: &Value) -> Vec<u8> {
    let body = data.to_string();
    let mut out = Vec::with_capacity(HEADER + body.len());
    out.extend_from_slice(&op.to_le_bytes());
    // Bytes, not characters: "·" is two of them.
    out.extend_from_slice(&(body.len() as i32).to_le_bytes());
    out.extend_from_slice(body.as_bytes());
    out
}

/// Reassembles frames from arbitrary chunks.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
}

impl Decoder {
    /// Every frame `chunk` completes; the rest waits for the next chunk.
    ///
    /// Linear in the bytes, however the peer cuts them (#269): a chunk is appended once and the
    /// frames are read at an offset, so the consumed part is dropped once per chunk, not once per
    /// frame. A chunk of thousands of tiny frames would otherwise move the rest of the buffer once
    /// for each of them.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<Frame>, BadFrame> {
        self.buf.extend_from_slice(chunk);
        let mut frames = Vec::new();
        let mut at = 0;
        while self.buf.len() - at >= HEADER {
            let head = &self.buf[at..at + HEADER];
            let len = usize::try_from(int(&head[4..])).map_err(|_| BadFrame)?;
            if len > MAX_FRAME_BYTES {
                return Err(BadFrame);
            }
            let end = at + HEADER + len;
            if self.buf.len() < end {
                break;
            }
            // Read as TextDecoder does: bytes that are not UTF-8 become U+FFFD instead of failing.
            let body = String::from_utf8_lossy(&self.buf[at + HEADER..end]);
            let data = serde_json::from_str(&body).map_err(|_| BadFrame)?;
            frames.push(Frame { op: int(head), data });
            at = end;
        }
        self.buf.drain(..at);
        Ok(frames)
    }
}

fn int(b: &[u8]) -> i32 {
    i32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn header(op: i32, len: i32) -> Vec<u8> {
        [op.to_le_bytes(), len.to_le_bytes()].concat()
    }

    fn frame(op: i32, data: Value) -> Frame {
        Frame { op, data }
    }

    #[test]
    fn encodes_a_little_endian_header_and_the_json_body() {
        let f = encode(HANDSHAKE, &json!({"v": 1, "client_id": "123"}));
        assert_eq!(int(&f[..4]), HANDSHAKE);
        assert_eq!(int(&f[4..8]) as usize, f.len() - 8);
        let body: Value = serde_json::from_slice(&f[8..]).unwrap();
        assert_eq!(body, json!({"v": 1, "client_id": "123"}));
    }

    #[test]
    fn the_length_counts_bytes_not_characters() {
        let data = json!({"details": "1 Tab · 1 Pane"});
        let f = encode(FRAME, &data);
        assert_eq!(int(&f[4..8]) as usize, data.to_string().len());
        assert_eq!(int(&f[4..8]) as usize, f.len() - 8);
    }

    #[test]
    fn the_opcodes_are_the_protocols() {
        assert_eq!([HANDSHAKE, FRAME, CLOSE, PING, PONG], [0, 1, 2, 3, 4]);
    }

    #[test]
    fn decodes_one_whole_frame() {
        let mut d = Decoder::default();
        let out = d.push(&encode(FRAME, &json!({"evt": "READY"}))).unwrap();
        assert_eq!(out, [frame(FRAME, json!({"evt": "READY"}))]);
    }

    #[test]
    fn buffers_a_frame_split_across_chunks_even_inside_the_header() {
        let f = encode(PING, &json!({"n": 1}));
        let mut d = Decoder::default();
        assert_eq!(d.push(&f[..3]), Ok(vec![]));
        assert_eq!(d.push(&f[3..10]), Ok(vec![]));
        assert_eq!(d.push(&f[10..]), Ok(vec![frame(PING, json!({"n": 1}))]));
    }

    #[test]
    fn splits_two_frames_in_one_chunk_and_keeps_a_trailing_part() {
        let c = encode(CLOSE, &json!({"code": 1000}));
        let mut chunk = encode(FRAME, &json!({"evt": "READY"}));
        chunk.extend(encode(PING, &json!({"x": "y"})));
        chunk.extend(&c[..5]);
        let mut d = Decoder::default();
        let first = [frame(FRAME, json!({"evt": "READY"})), frame(PING, json!({"x": "y"}))];
        assert_eq!(d.push(&chunk).unwrap(), first);
        assert_eq!(d.push(&c[5..]), Ok(vec![frame(CLOSE, json!({"code": 1000}))]));
    }

    #[test]
    fn a_chunk_of_many_tiny_frames_keeps_only_the_unfinished_rest() {
        let ping = encode(PING, &json!(0));
        let n = MAX_FRAME_BYTES / ping.len();
        let mut chunk = ping.repeat(n);
        chunk.extend(&ping[..3]);
        let mut d = Decoder::default();
        assert_eq!(d.push(&chunk).unwrap().len(), n);
        assert_eq!(d.buf, &ping[..3]);
        assert_eq!(d.push(&ping[3..]), Ok(vec![frame(PING, json!(0))]));
        assert!(d.buf.is_empty());
    }

    #[test]
    fn a_largest_frame_fed_byte_by_byte_arrives_once_whole() {
        let body = "x".repeat(MAX_FRAME_BYTES - 2);
        let f = encode(FRAME, &json!(body));
        assert_eq!(f.len(), HEADER + MAX_FRAME_BYTES);
        let mut d = Decoder::default();
        let (last, rest) = f.split_last().unwrap();
        for b in rest {
            assert_eq!(d.push(std::slice::from_ref(b)), Ok(vec![]));
        }
        assert_eq!(d.push(&[*last]), Ok(vec![frame(FRAME, json!(body))]));
    }

    #[test]
    fn refuses_a_length_over_the_cap_before_its_body_arrives() {
        let over = header(FRAME, MAX_FRAME_BYTES as i32 + 1);
        assert_eq!(Decoder::default().push(&over), Err(BadFrame));
        // Exactly the cap is still a legal header: the body just has not arrived.
        let cap = header(FRAME, MAX_FRAME_BYTES as i32);
        assert_eq!(Decoder::default().push(&cap), Ok(vec![]));
        assert_eq!(MAX_FRAME_BYTES, 64 * 1024);
    }

    #[test]
    fn refuses_a_negative_length() {
        assert_eq!(Decoder::default().push(&header(FRAME, -1)), Err(BadFrame));
    }

    #[test]
    fn refuses_a_body_that_is_not_json() {
        let mut bad = header(FRAME, 3);
        bad.extend(b"{{{");
        assert_eq!(Decoder::default().push(&bad), Err(BadFrame));
    }
}
