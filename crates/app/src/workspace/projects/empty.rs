//! What stands where the panes do while the chosen checkout has no tab open: what it is, and what can
//! be started in it. Nothing starts by itself.

use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::projects::{Trouble, label};
use trunkr_core::sftp::visible_name;
use trunkr_ui::{
    Align, Button, ButtonVariant, MenuFamily, cut_text, hsla, menu_anchor, open_dropdown,
};

use crate::workspace::Workspace;

impl Workspace {
    /// `None` while a tab is in front.
    pub(in crate::workspace) fn render_empty_place(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let spot = self.spot_of_place(self.projects.chosen.as_ref()?)?;
        let place = self.place_at(spot)?;
        let project = &self.projects.built[spot.0];
        let folder = project.checkouts[spot.1].folder.clone();
        let trouble = self.trouble(spot);
        let id = project.id.clone();
        let find = Button::new("find-folder", "Find folder\u{2026}")
            .variant(ButtonVariant::Primary)
            .on_press(cx.listener(move |ws, _, window, cx| {
                ws.pick_project_folder(&id, window, cx);
            }));
        let start = {
            let (agent, terminal) = (place.clone(), place);
            let agents = Button::new("empty-new-agent", "New agent")
                .variant(ButtonVariant::Primary)
                .on_press(cx.listener(move |ws, _, window, cx| {
                    let items = ws.agent_items(&agent, cx);
                    if items.is_empty() {
                        return trunkr_ui::flash_refused(window, cx, "No agents found");
                    }
                    let at = window.mouse_position();
                    open_dropdown(window, cx, MenuFamily::Floating, at, items);
                }));
            let terminal = Button::new("empty-terminal", "Terminal").on_press(cx.listener(
                move |ws, _, window, cx| ws.new_tab_in(Some(terminal.clone()), window, cx),
            ));
            [div().relative().child(menu_anchor(Align::Left)).child(agents), div().child(terminal)]
        };
        let buttons = div().flex().gap(px(tokens::SPACE_SM)).pt(px(tokens::SPACE_SM));
        let buttons = match trouble {
            Some(Trouble::Missing) => buttons.child(find),
            Some(Trouble::Gone) => buttons,
            None | Some(Trouble::Untrusted | Trouble::Unsafe) => buttons.children(start),
        };
        // An untrusted repository can be worked in; its row asks for the trust.
        let away = matches!(trouble, Some(Trouble::Missing | Trouble::Gone));
        let line = match trouble.filter(|_| away) {
            Some(trouble) => trouble.tip(&visible_name(&folder), false),
            None => visible_name(&folder),
        };
        let view = div()
            .debug_selector(|| "empty-checkout".into())
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(tokens::SPACE_XS))
            .p(px(tokens::SPACE_XL))
            .child(
                cut_text("empty-name", label(&self.projects.built, spot))
                    .max_w_full()
                    .text_size(px(tokens::UI_FONT_LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(t.text)),
            )
            .child(
                cut_text("empty-folder", line)
                    .max_w_full()
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text_dim)),
            )
            .child(buttons);
        Some(view.into_any_element())
    }
}
