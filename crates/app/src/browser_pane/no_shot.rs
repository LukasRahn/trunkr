//! A build without a page takes no picture of one.

use std::path::PathBuf;

use trunkr_chat::page::wrong::{Around, Wrong};

pub const TAKES: bool = false;

pub struct Turn;

pub struct Shot {
    pub png: Vec<u8>,
    pub high: f32,
    pub around: Around,
}

pub async fn turn(_: &mut gpui::AsyncWindowContext) -> Option<Turn> {
    Some(Turn)
}

pub async fn take(
    _: Turn,
    _: PathBuf,
    _: f32,
    _: f32,
    _: &mut gpui::AsyncWindowContext,
) -> Result<Shot, Wrong> {
    Err(Wrong::NoPicture)
}
