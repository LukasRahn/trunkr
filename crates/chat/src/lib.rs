//! A conversation with a coding agent as the chat view shows it, without a window and without IO:
//! an [`engine::Engine`] reads the agent's lines and writes ours, [`talk::Talk`] keeps the queue
//! around it, [`model::Chat`] is what there is to see, and [`rows`] says which rows it makes.
//!
//! Everything an agent says is data: it is bounded, shown, and never executed. What it leaves out
//! (a duration, a line number) stays out.

pub mod acp;
pub mod changes;
pub mod checked;
pub mod claude;
pub mod codex;
pub mod command;
pub mod document;
pub mod engine;
pub mod families;
pub mod flow;
pub mod history;
pub mod joined;
pub mod model;
pub mod offer;
pub mod page;
pub mod page_notes;
pub mod pages;
pub mod picks;
pub mod picture;
pub mod placed;
pub mod quotes;
pub mod record;
pub mod rows;
pub mod shell;
pub mod status;
pub mod talk;
pub mod text;
pub mod tool;
pub mod trail;
pub mod unsent;
pub mod versions;
pub mod when;
