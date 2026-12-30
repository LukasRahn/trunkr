//! "Write" in the message's field: Claude writes the message from the ticked changes. Only on a press,
//! and only where a Claude Code is installed and the checkout is on this PC. How it is started, and
//! that it can do nothing but write, is [`trunkr_pulse::commit_message`]'s.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{App, Context, Stateful, Window, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_git::brief::Brief;
use trunkr_git::run::Watch;
use trunkr_git::service::Disk;
use trunkr_pulse::accounts::Vars;
use trunkr_pulse::commit_message;
use trunkr_ui::{Pressed, Tip, hsla, motion, pressable, rpx};

use super::{CANCELLED, GitPanel, Open};
use crate::agents;
use crate::icons::{self, icon};
use crate::workspace::git_on;

/// Writes a message for the changes, or says why there is none.
type Writer = Arc<dyn Fn(&Brief, &Watch) -> Result<String, String> + Send + Sync>;

#[cfg(test)]
struct OtherWriter(Writer);

#[cfg(test)]
impl gpui::Global for OtherWriter {}

/// `write` in place of the Claude Code of this PC, which no test starts.
#[cfg(test)]
pub(crate) fn use_writer(
    write: impl Fn(&Brief, &Watch) -> Result<String, String> + Send + Sync + 'static,
    cx: &mut App,
) {
    cx.set_global(OtherWriter(Arc::new(write)));
}

#[cfg(test)]
fn other_writer(cx: &App) -> Option<Writer> {
    Some(cx.try_global::<OtherWriter>()?.0.clone())
}

#[cfg(not(test))]
fn other_writer(_: &App) -> Option<Writer> {
    None
}

/// A message that is being written, and the checkout it is for.
pub(super) struct Writing {
    pub(super) key: String,
    watch: Watch,
}

/// A Claude Code in a folder of its own, which is empty and goes when it is done.
fn by_claude(program: PathBuf, env: Vars) -> Writer {
    Arc::new(move |brief, watch| {
        let name = format!("trunkr-write-{}-{}", std::process::id(), trunkr_ui::mono_ms());
        let folder = std::env::temp_dir().join(name);
        std::fs::create_dir(&folder).map_err(|_| "No folder to work in")?;
        let written = commit_message::write(&program, &env, &folder, brief, watch);
        let _ = std::fs::remove_dir_all(&folder);
        written
    })
}

impl GitPanel {
    /// Whether there is anybody to write a message here.
    pub(super) fn has_writer(&self, open: &Open, cx: &App) -> bool {
        let there = other_writer(cx).is_some()
            || agents::found(cx).iter().any(|(def, _)| def.id == "claude");
        let plain = open.at.disk == Disk::Here && open.operation.is_none() && !self.is_amending();
        there && plain
    }

    fn is_writing(&self) -> bool {
        let key = self.key();
        self.writing.as_ref().is_some_and(|writing| Some(&writing.key) == key.as_ref())
    }

    /// What is being written for the checkout `key` is no use any more: its message was committed, or
    /// another one takes its place.
    pub(super) fn stop_writing(&mut self, key: &str) {
        if let Some(writing) = self.writing.take_if(|writing| writing.key == key) {
            writing.watch.cancel();
        }
    }

    /// The button: it begins, or ends what it began.
    fn press_write(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.writing.take();
        let was_here =
            before.as_ref().is_some_and(|before| Some(&before.key) == self.key().as_ref());
        if let Some(before) = before {
            before.watch.cancel();
        }
        cx.notify();
        let Some(open) = self.open().filter(|_| !was_here) else { return };
        let (at, ticked) = (open.at.clone(), open.ticked.clone());
        let writer = match (other_writer(cx), self.workspace.upgrade()) {
            (Some(other), _) => Ok(Some(other)),
            (None, Some(ws)) => ws
                .read(cx)
                .claude_alone()
                .map(|found| found.map(|(program, env)| by_claude(program, env))),
            (None, None) => return,
        };
        self.word = None;
        let writer = match writer {
            Ok(Some(writer)) => writer,
            Ok(None) => {
                return self.failed("Write", "Claude Code is gone".into(), true, window, cx);
            }
            Err(why) => return self.failed("Write", why, true, window, cx),
        };
        let watch = Watch::default();
        let key = at.key();
        self.writing = Some(Writing { key: key.clone(), watch: watch.clone() });
        let (git, on, own) = (git_on(&at.disk, cx), at.clone(), watch.clone());
        let written = cx.background_executor().spawn(async move {
            let brief = git.brief(&on, &ticked, &own)?;
            writer(&brief, &own)
        });
        cx.spawn_in(window, async move |this, cx| {
            let written = written.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if watch.cancelled() {
                    return;
                }
                this.writing = None;
                cx.notify();
                let here = this.is_at(&at);
                match written {
                    // Undo brings back what stood there.
                    Ok(text) if here => {
                        this.message.update(cx, |area, cx| area.replace_text(&text, cx))
                    }
                    Ok(text) => {
                        let draft = this.drafts.entry(key).or_default();
                        if draft.text.trim().is_empty() {
                            draft.text = text;
                        }
                    }
                    Err(why) if why == CANCELLED || !here => {}
                    Err(why) => this.failed("Write", why, here, window, cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn render_write(
        &self,
        open: &Open,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Tip> {
        let writes = self.is_writing();
        if !writes && (open.ticked.count() == 0 || !self.has_writer(open, cx)) {
            return None;
        }
        let (says, tip) = match writes {
            true => ("Writing\u{2026}", "Click to stop"),
            false => ("Write", "Claude writes the message from the ticked files"),
        };
        let mark = match writes {
            true => motion::spinner("git-writes", 14.0, hsla(t.text_dim), cx).into_any_element(),
            false => icon(icons::AGENT, 14.0).text_color(hsla(t.text_dim)).into_any_element(),
        };
        let press = cx.listener(|this, _: &Pressed, window, cx| this.press_write(window, cx));
        let button = small(t).child(mark).child(says);
        let button = pressable("git-write", button, tokens::RADIUS_XS, press);
        Some(Tip::new("git-write-tip", tip, button))
    }
}

fn small(t: &ChromeTheme) -> Stateful<gpui::Div> {
    div()
        .id("git-write")
        .debug_selector(|| "git-write".into())
        .flex()
        .items_center()
        .gap(px(6.0))
        .h(px(24.0))
        .px(px(tokens::SPACE_SM))
        .rounded(rpx(tokens::RADIUS_XS))
        .bg(hsla(t.button()))
        .hover(|s| s.bg(hsla(t.button_hover())))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text))
}
