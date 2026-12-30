//! What the setup of a worktree wrote: a card with its text, which grows while the command runs, and
//! what one does next: end it, run it once more, or change what runs. The text is only ever shown.

use std::time::Duration;

use gpui::{
    ClipboardItem, Context, Div, Entity, FocusHandle, ScrollHandle, SharedString, WeakEntity,
    Window, div, prelude::*, px,
};
use trunkr_core::chrome::tokens;
use trunkr_core::sftp::visible_name;
use trunkr_ui::{
    Button, ButtonVariant, CardHandle, CardOptions, ReadText, ScrollArea, Size, chrome, cut_text,
    flash, hsla, open_card,
};

use super::setup::{State, WORKTREE_SETUP};
use crate::workspace::Workspace;

const WIDTH: f32 = 720.0;
const TEXT_H: f32 = 320.0;
const LINE: f32 = 18.0;
/// How often a running command's text is read.
const LOOK: Duration = Duration::from_millis(300);

struct Output {
    workspace: WeakEntity<Workspace>,
    folder: String,
    focus: FocusHandle,
    text: Entity<ReadText>,
    /// The text as it is drawn, and whether earlier lines are gone.
    shown: (String, bool),
    scroll: ScrollHandle,
    /// How many frames it still goes to its end, where the news is.
    to_end: u8,
    card: Option<CardHandle>,
}

impl Output {
    /// The text once more, where it is another one. While the reader is at its end it stays there.
    fn read(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(ws) = self.workspace.upgrade() else { return false };
        let Some((text, runs)) =
            ws.read(cx).setup_run(&self.folder).map(|run| (run.written.text(), run.runs()))
        else {
            return false;
        };
        if text != self.shown {
            let least = -self.scroll.max_offset().y;
            let at_end = self.scroll.offset().y <= least + px(LINE);
            self.text = cx.new(|cx| ReadText::new(&text.0, cx));
            self.shown = text;
            if at_end {
                self.to_end = 3;
            }
        }
        cx.notify();
        runs
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LOOK).await;
                if !this.update(cx, Output::read).unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(card) = self.card.take() {
            card.close(window, cx);
        }
        let folder = self.folder.clone();
        let _ = self.workspace.update(cx, |ws, cx| ws.setup_was_seen(&folder, cx));
    }

    fn again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.folder.clone();
        let _ = self.workspace.update(cx, |ws, cx| ws.repeat_setup(&folder, window, cx));
        self.read(cx);
        self.follow(cx);
    }

    fn change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
        let folder = self.folder.clone();
        let _ = self.workspace.update(cx, |ws, cx| {
            let id = ws.spot_of_folder(&folder).map(|spot| ws.projects.built[spot.0].id.clone());
            if let Some(id) = id {
                ws.ask_setup(&id, window, cx);
            }
        });
    }
}

impl Render for Output {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let run = self.workspace.upgrade();
        let run = run.as_ref().and_then(|ws| ws.read(cx).setup_run(&self.folder));
        let Some(run) = run else {
            return div().child("The worktree is gone").into_any_element();
        };
        let (stands, runs) = (run.stands(), run.runs());
        let failed = matches!(run.state, State::Failed(..));
        let command = visible_name(&run.command);
        if self.to_end > 0 {
            self.to_end -= 1;
            self.scroll.scroll_to_bottom();
            let view = cx.entity_id();
            window.on_next_frame(move |_, cx| cx.notify(view));
        }
        let head = div()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_MD))
            .text_size(px(tokens::UI_FONT_SM))
            .child(
                cut_text("setup-command", command)
                    .font_family(trunkr_ui::term_font())
                    .text_color(hsla(t.text)),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .debug_selector(|| "setup-stands".into())
                    .text_color(hsla(if failed { t.danger } else { t.text_dim }))
                    .child(SharedString::from(stands)),
            );
        let faint = |text: &'static str| div().text_color(hsla(t.text_faint)).child(text);
        let empty = self.shown.0.is_empty();
        let none = if runs { "Nothing written yet" } else { "It wrote nothing" };
        let lines: Div = div()
            .flex()
            .flex_col()
            .p(px(tokens::SPACE_SM))
            .font_family(trunkr_ui::term_font())
            .text_size(px(tokens::UI_FONT_XS))
            .line_height(px(LINE))
            .text_color(hsla(t.text_dim))
            .children(self.shown.1.then(|| faint("Only the last lines")))
            .children(empty.then(|| faint(none)))
            .children((!empty).then(|| self.text.clone()));
        let text = div()
            .h(px(TEXT_H))
            .mt(px(tokens::SPACE_SM))
            .border_1()
            .border_color(hsla(t.border_soft()))
            .rounded(trunkr_ui::rpx(tokens::CTL_RADIUS))
            .overflow_hidden()
            .child(ScrollArea::new("setup-lines", &self.scroll).child(lines));
        let press =
            |id: &'static str, label: &'static str| Button::new(id, label).size(Size::Regular);
        let copy = press("setup-copy", "Copy").disabled(empty).on_press(cx.listener(
            |this, _, window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(this.shown.0.clone()));
                flash(window, cx, "Copied");
            },
        ));
        let change = press("setup-change", "Change\u{2026}")
            .disabled(runs)
            .on_press(cx.listener(|this, _, window, cx| this.change(window, cx)));
        let act = match runs {
            true => {
                press("setup-cancel", "Cancel setup").on_press(cx.listener(|this, _, _, cx| {
                    let folder = this.folder.clone();
                    let _ = this.workspace.update(cx, |ws, cx| ws.cancel_setup(&folder, cx));
                }))
            }
            false => press("setup-again", "Run again")
                .variant(if failed { ButtonVariant::Primary } else { ButtonVariant::Standard })
                .on_press(cx.listener(|this, _, window, cx| this.again(window, cx))),
        };
        let close = press("setup-close", "Close")
            .on_press(cx.listener(|this, _, window, cx| this.close(window, cx)));
        div()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .child(head)
            .child(text)
            .child(
                div()
                    .flex()
                    .gap(px(tokens::SPACE_SM))
                    .mt(px(tokens::SPACE_MD))
                    .child(copy)
                    .child(change)
                    .child(div().flex_1())
                    .child(close)
                    .child(act),
            )
            .into_any_element()
    }
}

impl Workspace {
    /// What the setup of the worktree in `folder` wrote.
    pub(in crate::workspace) fn show_setup_output(
        &mut self,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.setup_run(folder) else {
            return trunkr_ui::flash_refused(window, cx, "Its output is gone");
        };
        let title = format!("{WORKTREE_SETUP} \u{b7} {}", run.name());
        let (runs, shown) = (run.runs(), run.written.text());
        let (workspace, folder) = (cx.weak_entity(), folder.to_owned());
        let output = cx.new(|cx| Output {
            workspace: workspace.clone(),
            folder: folder.clone(),
            focus: cx.focus_handle(),
            text: cx.new(|cx| ReadText::new(&shown.0, cx)),
            shown,
            scroll: ScrollHandle::new(),
            to_end: 3,
            card: None,
        });
        if runs {
            output.update(cx, |output, cx| output.follow(cx));
        }
        let opts = CardOptions {
            title: title.into(),
            content: output.clone().into(),
            focus: output.read(cx).focus.clone(),
            width: WIDTH,
            form: false,
            can_dismiss: None,
            close_button: true,
        };
        let card = open_card(window, cx, opts, move |_, cx| {
            let _ = workspace.update(cx, |ws, cx| ws.setup_was_seen(&folder, cx));
        });
        output.update(cx, |output, _| output.card = card);
    }
}
