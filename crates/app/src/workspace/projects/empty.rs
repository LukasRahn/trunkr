//! What stands where the panes do while the chosen checkout has no tab open: what it is, what can
//! be started in it, and its saved tabs. Nothing starts by itself. One on a server says where that is
//! and how it is connected.

use gpui::{AnyElement, Context, FontWeight, SharedString, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::projects::{Trouble, label};
use trunkr_core::sftp::visible_name;
use trunkr_ui::{
    Align, Button, ButtonVariant, MenuFamily, Pressed, Tip, cut_text, hsla, menu_anchor,
    open_dropdown, pressable, stepping_in,
};

use super::{on_disk, shown_folder};
use crate::icons::{self, icon};
use crate::servers::{Link, Servers};
use crate::workspace::{EarlierConversations, Workspace};

/// How wide the list of the saved tabs is, about as the two buttons over it.
const SAVED_W: f32 = 220.0;
/// How wide the last line of what its setup writes gets.
const LAST_W: f32 = 520.0;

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
        let there = self.projects.there(project).cloned();
        let on_server = there.is_some();
        let label_of = match trouble {
            Some(Trouble::NoServer) => "Pick a server\u{2026}",
            _ if on_server => "Change server\u{2026}",
            _ => "Find folder\u{2026}",
        };
        let moved = trouble == Some(Trouble::Moved);
        let follows = id.clone();
        let follow = moved.then(|| {
            Button::new("follow-folder", "Follow").variant(ButtonVariant::Primary).on_press(
                cx.listener(move |ws, _, window, cx| ws.follow_project(&follows, window, cx)),
            )
        });
        let main = if moved { ButtonVariant::Standard } else { ButtonVariant::Primary };
        let find = Button::new("find-folder", label_of).variant(main).on_press(cx.listener(
            move |ws, _, window, cx| match on_server {
                true => ws.pick_project_server(&id, window, cx),
                false => ws.pick_project_folder(&id, window, cx),
            },
        ));
        // What a click on the project does, should it not have worked or have been ended.
        let profile = place.server().map(|at| at.profile);
        let connect = there.as_ref().zip(profile).and_then(|(there, profile)| match there.link {
            Link::On => None,
            Link::Connecting => Some(
                Button::new("empty-cancel-connect", "Cancel")
                    .on_press(cx.listener(move |_, _, _, cx| Servers::disconnect(&profile, cx))),
            ),
            Link::Off | Link::Failed(_) | Link::Held | Link::Retry { .. } => Some(
                Button::new("empty-connect", "Connect")
                    .variant(ButtonVariant::Primary)
                    .on_press(cx.listener(move |_, _, _, cx| Servers::connect(&profile, cx))),
            ),
        });
        let start = {
            let (agent, terminal) = (place.clone(), place);
            let agents = Button::new("empty-new-agent", "New agent")
                .variant(ButtonVariant::Primary)
                .on_press(cx.listener(move |ws, _, window, cx| {
                    let items = ws.agent_items(Some(&agent), cx);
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
        let buttons = div().flex().flex_none().gap(px(tokens::SPACE_SM)).pt(px(tokens::SPACE_SM));
        let setup = self.setup_says(&folder);
        let waits = self.starts_after_setup(&folder);
        let start = match &waits {
            Some(who) => {
                let (now, output) = (folder.clone(), folder.clone());
                let label = format!("Start {who} now");
                let now = Button::new("empty-start-now", label).on_press(
                    cx.listener(move |ws, _, window, cx| ws.skip_setup(&now, window, cx)),
                );
                let output = Button::new("empty-setup-output", "Show output").on_press(
                    cx.listener(move |ws, _, window, cx| ws.show_setup_output(&output, window, cx)),
                );
                [div().child(now), div().child(output)]
            }
            None => start,
        };
        let buttons = match trouble {
            Some(Trouble::Missing | Trouble::Moved | Trouble::NoServer | Trouble::NotThere) => {
                buttons.children(follow).child(find)
            }
            Some(Trouble::Gone) => buttons,
            None | Some(Trouble::Untrusted | Trouble::Unsafe) => match connect {
                Some(connect) => buttons.child(connect),
                None => buttons.children(start),
            },
        };
        // An untrusted repository can be worked in; its row asks for the trust.
        let away = trouble.is_some_and(Trouble::has_no_folder);
        let saved = if away { Vec::new() } else { self.closed_tabs(project, spot.1, true) };
        let saved = saved.into_iter().enumerate().map(|(i, saved)| {
            let id = saved.id.clone();
            let name = visible_name(&saved.name);
            let open = cx.listener(move |ws, _: &Pressed, window, cx| {
                ws.open_or_focus(&id, window, cx);
            });
            let row = div()
                .id(("empty-saved", i))
                .debug_selector(move || format!("empty-saved-{i}"))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .w_full()
                .h(px(tokens::ROW_H))
                .px(px(tokens::SPACE_SM))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                .hover(|s| s.bg(hsla(t.hover)))
                .child(icon(icons::SAVED, 14.0).flex_none().text_color(hsla(t.text_faint)))
                .child(cut_text(("empty-saved-name", i), name));
            pressable(("empty-saved", i), row, tokens::RADIUS_XS, open).into_any_element()
        });
        let saved: Vec<AnyElement> = saved.collect();
        let saved = (!saved.is_empty()).then(|| {
            // Many of them scroll in the room that is left.
            div()
                .id("empty-saved-tabs")
                .min_h(px(0.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .w(px(SAVED_W))
                .max_w_full()
                .pt(px(tokens::SPACE_MD))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text))
                .children(saved)
        });
        let line = match (trouble.filter(|_| away), &there) {
            _ if moved => self.went_says(spot.0).unwrap_or_default(),
            (Some(trouble), _) => trouble.tip(&shown_folder(&folder), false),
            (None, Some(there)) => there.place(&on_disk(&folder).1),
            (None, None) => shown_folder(&folder),
        };
        // How its server is reached, while it is not.
        let link = there.filter(|there| !away && !there.is_on());
        let link = link.map(|there| there.why().unwrap_or(("Connecting\u{2026}".into(), None)));
        let link = link.map(|(says, all)| {
            let line = match all {
                Some(all) => Tip::new("empty-link", all, SharedString::from(says)).truncate(),
                None => cut_text("empty-link", says),
            };
            line.flex_none()
                .max_w_full()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
        });
        // What it waits for, and how far that is.
        let setup = setup.map(|(says, more)| {
            let line = |id: &'static str, text: String| {
                let line = cut_text(id, text).flex_none().max_w_full();
                line.text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_faint))
            };
            let ring = trunkr_ui::motion::spinner("empty-setup-ring", 12.0, hsla(t.text_dim), cx);
            let says = line("empty-setup", says).text_color(hsla(t.text_dim));
            let head =
                div().flex().items_center().gap(px(tokens::SPACE_SM)).child(ring).child(says);
            // Its command is on the line above, and what waits on the button.
            let last = more.get(1).filter(|_| more.len() > 1 + usize::from(waits.is_some()));
            // A line that is not there yet keeps its place: nothing below it jumps.
            let last = div()
                .h(px(tokens::UI_FONT_SM * tokens::LINE_HEIGHT))
                .max_w(px(LAST_W))
                .children(last.map(|last| line("empty-setup-last", last.clone())));
            div()
                .flex()
                .flex_col()
                .items_center()
                .max_w_full()
                .gap(px(tokens::SPACE_XS))
                .pt(px(tokens::SPACE_LG))
                .child(head)
                .child(last)
        });
        // What was talked of here before: not on a server, which keeps that itself.
        let earlier = (!away && !on_server).then(|| {
            let project = project.id.clone();
            let open = cx.listener(move |ws, _: &Pressed, window, cx| {
                let open = EarlierConversations { project: Some(project.clone()), pane: None };
                ws.open_earlier(&open, window, cx)
            });
            let button = Button::new("empty-earlier", "Earlier conversations\u{2026}");
            let button = button.variant(ButtonVariant::Ghost).on_press(open);
            div().flex_none().pt(px(tokens::SPACE_XS)).child(button)
        });
        // One view with one thing to do: Enter begins with the first button, and the arrows go on.
        let view = stepping_in(div(), &self.empty_focus)
            .track_focus(&self.empty_focus)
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
                    .flex_none()
                    .max_w_full()
                    .text_size(px(tokens::UI_FONT_LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(t.text)),
            )
            .child(
                cut_text("empty-folder", line)
                    .flex_none()
                    .max_w_full()
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text_dim)),
            )
            .children(link)
            .children(setup)
            .child(buttons)
            .children(earlier)
            .children(saved);
        Some(view.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use crate::workspace::projects::tests::{change, folders, tab, window};
    use gpui::{Modifiers, TestAppContext};
    use serde_json::json;
    use trunkr_core::projects::Place;

    /// The empty view lists the saved tabs of its checkout; a click opens one, and nothing else is
    /// started.
    #[gpui::test]
    fn the_empty_view_opens_a_saved_tab(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop, notes] = &folders(&root, ["shop", "notes"]);
        let entry = |id: &str, name: &str| {
            json!({"id": id, "name": name, "rootCwd": shop, "startCommand": "echo hi",
                "grid": {"rows": 1, "cols": 1}})
        };
        let entries = json!([entry("shop", "Shop"), entry("server", "Server")]);
        let (view, cx) = window(entries, vec![tab(1, "Notes", notes, None)], cx);
        change(&view, cx, |ws, window, cx| ws.choose(Place::here(shop, shop), window, cx));
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        };
        draw(cx);
        assert!(cx.debug_bounds("empty-checkout").is_some());
        assert!(cx.debug_bounds("empty-saved-0").is_some());
        let server = cx.debug_bounds("empty-saved-1").expect("its saved tab is listed");
        cx.simulate_click(server.center(), Modifiers::none());
        draw(cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.tabs.count(), 2);
            assert!(ws.tabs.tab_of_workspace("server").is_some());
            assert!(!ws.on_empty_place());
        });
        assert!(cx.debug_bounds("empty-checkout").is_none());
    }
    /// It works by key: the keyboard is at its first button, the arrows go on from row to row, and
    /// Enter opens.
    #[gpui::test]
    fn the_empty_view_works_by_key(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop, notes] = &folders(&root, ["shop", "notes"]);
        let entry = json!({"id": "server", "name": "Server", "rootCwd": shop,
            "startCommand": "echo hi", "grid": {"rows": 1, "cols": 1}});
        let (view, cx) = window(json!([entry]), vec![tab(1, "Notes", notes, None)], cx);
        cx.update(|window, _| window.activate_window());
        let draw = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..3 {
                cx.update(|window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                });
                cx.run_until_parked();
            }
        };
        change(&view, cx, |ws, window, cx| ws.choose(Place::here(shop, shop), window, cx));
        draw(cx);
        cx.simulate_keystrokes("up");
        draw(cx);
        cx.simulate_keystrokes("enter");
        draw(cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(
                ws.tabs.tab_of_workspace("server").is_some(),
                "Enter did not open the last row"
            );
        });
    }
}
