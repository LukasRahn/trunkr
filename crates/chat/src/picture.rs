//! The pictures of a conversation: the user's own and those a tool shows the agent. Kept as the
//! file they are, never decoded here; past a sum the oldest are let go and only their place stays.

use std::sync::Arc;

use base64::Engine as _;
use serde_json::Value;

use crate::engine::Image;
use crate::tool::text;

/// A larger one is not kept.
const MAX_ONE: usize = 12 * 1024 * 1024;
/// At most this many bytes of pictures in one transcript.
pub const MAX_ALL: usize = 96 * 1024 * 1024;
/// At most this many of one message or tool call.
pub const MAX_OF_ONE: usize = 20;
/// What the view can draw. An SVG is a document, not a picture.
const KINDS: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

#[derive(Clone, PartialEq, Eq)]
pub enum Data {
    Bytes(Arc<[u8]>),
    /// A file on this disk that the user gave.
    File(String),
    /// Too large, unreadable, or let go.
    Gone,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    pub mime: String,
    pub data: Data,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.data {
            Data::Bytes(bytes) => write!(f, "{} of {} bytes", self.mime, bytes.len()),
            Data::File(path) => write!(f, "{} at {path}", self.mime),
            Data::Gone => write!(f, "no picture"),
        }
    }
}

impl Picture {
    fn gone() -> Picture {
        Picture { mime: String::new(), data: Data::Gone }
    }

    pub fn new(mime: &str, base64: &str) -> Picture {
        if !KINDS.contains(&mime) || base64.len() > MAX_ONE / 3 * 4 {
            return Picture::gone();
        }
        match base64::engine::general_purpose::STANDARD.decode(base64) {
            Ok(bytes) => Picture { mime: mime.to_owned(), data: Data::Bytes(bytes.into()) },
            Err(_) => Picture::gone(),
        }
    }

    pub fn size(&self) -> usize {
        match &self.data {
            Data::Bytes(bytes) => bytes.len(),
            _ => 0,
        }
    }

    pub fn let_go(&mut self) {
        if matches!(self.data, Data::Bytes(_)) {
            *self = Picture::gone();
        }
    }
}

impl From<&Image> for Picture {
    fn from(image: &Image) -> Picture {
        Picture::new(&image.mime, &image.base64)
    }
}

/// The picture a content block holds, as any of the agents writes one; `None`: it is none.
pub fn of_block(b: &Value) -> Option<Picture> {
    match text(b, "type")? {
        "image" => Some(if let Some(source) = b.get("source") {
            let field = |key| text(source, key).unwrap_or_default();
            Picture::new(field("media_type"), field("data"))
        } else if let Some(data) = text(b, "data") {
            Picture::new(text(b, "mimeType").unwrap_or_default(), data)
        } else {
            // Its other form is an address, which nothing here asks for.
            let url = text(b, "url").and_then(|url| url.strip_prefix("data:"));
            let parts = url.and_then(|url| url.split_once(";base64,"));
            parts.map_or_else(Picture::gone, |(mime, data)| Picture::new(mime, data))
        }),
        "localImage" => Some(text(b, "path").and_then(file).unwrap_or_else(Picture::gone)),
        _ => None,
    }
}

/// The one in the file `path`; it is read only once it shows.
pub fn file(path: &str) -> Option<Picture> {
    let fits = !path.is_empty() && path.len() <= crate::model::MAX_LINE;
    fits.then(|| Picture { mime: String::new(), data: Data::File(path.to_owned()) })
}

/// Those of a message's or a result's blocks.
pub fn of_blocks(content: Option<&Value>) -> Vec<Picture> {
    let blocks = content.and_then(Value::as_array).into_iter().flatten();
    blocks.filter_map(of_block).take(MAX_OF_ONE).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_agents_picture_is_read_and_nothing_else_is() {
        let data = "aGVsbG8=";
        let hello = Picture { mime: "image/png".into(), data: Data::Bytes(b"hello"[..].into()) };
        let content = json!([
            {"type": "text", "text": "a"},
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": data}},
            {"type": "image", "mimeType": "image/png", "data": data},
            {"type": "image", "url": format!("data:image/png;base64,{data}")},
            {"type": "localImage", "path": "a.png"},
            {"type": "image", "url": "https://example.test/a.png"},
            {"type": "image", "mimeType": "image/svg+xml", "data": data},
            {"type": "image", "mimeType": "image/png", "data": "%%"},
        ]);
        let got = of_blocks(Some(&content));
        assert_eq!(got.len(), 7);
        assert!(got[..3].iter().all(|p| *p == hello));
        assert_eq!(got[3], file("a.png").unwrap());
        assert!(got[4..].iter().all(|p| p.data == Data::Gone));
    }
}
