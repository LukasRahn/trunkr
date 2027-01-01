//! What the user wrote here and the agent has not read, for the next start of the app, and how it
//! gets back into the field and the queue.

use std::sync::Arc;

use base64::Engine as _;
use gpui::{Context, Image as Picture, ImageFormat};
use trunkr_chat::engine::{Image, Message};
use trunkr_chat::unsent::Unsent;
use trunkr_core::clock::epoch_now_ms;

use super::ChatView;
use super::composer::Shot;

impl ChatView {
    /// What stands in the field.
    pub(super) fn in_field(&self, cx: &gpui::App) -> Message {
        Message {
            text: self.composer.read(cx).text(cx).to_string(),
            pasted: self.pasted.iter().map(|pasted| pasted.text.clone()).collect(),
            images: self
                .shots
                .iter()
                .filter_map(|shot| Some(shot.read.as_ref()?.0.clone()))
                .collect(),
        }
    }

    pub(crate) fn unsent(&self, cx: &gpui::App) -> Unsent {
        Unsent {
            draft: self.in_field(cx),
            queue: self.talk.queue().iter().map(|queued| queued.message.clone()).collect(),
            flows: self.talk.goes_out(),
            out: self.talk.unread().map(|(at, message)| (at, message.clone())).collect(),
        }
    }

    /// What an earlier run, or a pane that closed, left at `at`: the draft stands in the field again,
    /// and the messages wait for the user, unless the agent ran on.
    pub(crate) fn takes_back(&mut self, mut left: Unsent, at: u64, cx: &mut Context<Self>) {
        let draft = std::mem::take(&mut left.draft);
        if !draft.is_empty() {
            self.put_in_field(draft, cx);
        }
        if self.stood.take().is_some() {
            self.talk.go_on_with(left, at, epoch_now_ms());
            return self.changed(cx);
        }
        self.talk.restore(left.queue, left.out);
        self.note_face(cx);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn empties(&mut self, cx: &mut Context<Self>) {
        self.shots.clear();
        self.pasted.clear();
        self.composer.update(cx, |area, cx| area.set_text("", cx));
        let all: Vec<u64> = self.talk.queue().iter().map(|queued| queued.id).collect();
        all.into_iter().for_each(|id| _ = self.talk.take(id));
        self.note_face(cx);
    }

    /// `message` into the field, in front of what stands there.
    pub(super) fn put_in_field(&mut self, message: Message, cx: &mut Context<Self>) {
        let was = self.composer.read(cx).text(cx).to_string();
        let words = message.text.trim();
        let gap = if was.trim().is_empty() || words.is_empty() { "" } else { "\n\n" };
        let text = format!("{words}{gap}{was}");
        self.composer.update(cx, |area, cx| area.replace_text(&text, cx));
        for image in message.images {
            self.add_image(image);
        }
        for text in message.pasted {
            self.add_pasted(text, cx);
        }
        self.note_face(cx);
        cx.notify();
    }

    /// Whether nothing stands in the field, and nothing over it.
    pub(super) fn has_no_draft(&self, cx: &gpui::App) -> bool {
        let words = self.composer.read(cx).text(cx);
        words.trim().is_empty() && self.shots.is_empty() && self.pasted.is_empty()
    }

    /// A number for a picture or a text that goes along: none is given twice.
    pub(super) fn next_id(&mut self) -> u64 {
        self.along += 1;
        self.along
    }

    /// `image` goes along with the next message.
    pub(super) fn add_image(&mut self, image: Image) {
        let format = match image.mime.as_str() {
            "image/jpeg" => ImageFormat::Jpeg,
            "image/gif" => ImageFormat::Gif,
            "image/webp" => ImageFormat::Webp,
            _ => ImageFormat::Png,
        };
        let bytes = base64::engine::general_purpose::STANDARD.decode(image.base64.as_bytes());
        let small = Arc::new(Picture::from_bytes(format, bytes.unwrap_or_default()));
        let id = self.next_id();
        self.shots.push(Shot { id, read: Some((image, small)) });
    }
}
