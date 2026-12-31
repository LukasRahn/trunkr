//! What the sidebar has for work without a project: "Just start" in the menu of its ＋ and where no
//! tab is loose, the offer to make a project of a draft that has become one, and the drafts to go on
//! with. A draft that is open is a row of "Other tabs", as any tab of no project.

use trunkr_core::keybindings::Action as KeyAction;
use trunkr_core::projects::{Draft, OTHER_TABS};
use trunkr_core::sftp::visible_name;
use trunkr_ui::{MenuItem, motion, open_dropdown, open_menu};

use super::super::projects::what_starts;
use super::menus::own_folder;
use super::*;
use crate::workspace::projects::{JustStart, shown_folder};
use crate::workspace::{AddProject, AddServerProject, CloneRepository};

/// The drafts listed at first; the others are behind "3 more".
const LISTED: usize = 3;
const OFFER_H: f32 = 26.0;
const NO_MORE: &str = "Don\u{2019}t offer again";

impl Workspace {
    /// "Just start": an agent or a terminal in a new folder of its own.
    fn just_start_items(&self, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let keys = crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config));
        let says = keys.labeled("Just start", KeyAction::JustStart);
        let own = own_folder();
        let mut items = vec![MenuItem::Caption(says.into())];
        items.extend(self.start_agent_items(Some(&own), cx));
        items.push(self.terminal_item(Some(&own), cx));
        items
    }

    /// The menu of the ＋ over the projects: what begins without one, and the ways to add one.
    pub(super) fn begin_items(&self, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let mut items = self.just_start_items(cx);
        items.push(MenuItem::Separator);
        items.push(
            item(
                "Add project\u{2026}",
                Box::new(|ws, w, cx| ws.add_project(&AddProject, w, cx)),
                cx,
            )
            .icon(icons::FOLDER),
        );
        let clone = |ws: &mut Self, w: &mut Window, cx: &mut Context<Self>| {
            ws.clone_repository(&CloneRepository, w, cx);
        };
        items.push(item("Clone a repository\u{2026}", Box::new(clone), cx).icon(icons::BRANCH));
        let there = |ws: &mut Self, w: &mut Window, cx: &mut Context<Self>| {
            ws.add_server_project(&AddServerProject, w, cx);
        };
        items.push(item("Folder on a server\u{2026}", Box::new(there), cx).icon(icons::SERVER));
        items
    }

    /// The ＋ of "Other tabs", under the pointer.
    pub(super) fn others_plus(&self, rail: &Rail, cx: &mut Context<Self>) -> Tip {
        let plus = row_button("others-plus", icons::PLUS, &rail.t)
            .debug_selector(|| "others-plus".into())
            .child(menu_anchor(Align::Left))
            .on_click(cx.listener(|this, e: &ClickEvent, window, cx| {
                cx.stop_propagation();
                let items = this.just_start_items(cx);
                open_dropdown(window, cx, MenuFamily::Floating, e.position(), items);
            }));
        rail.hint("others-plus-tip", "Just start", plus)
    }

    /// Where "Other tabs" would be while there is none: one quiet row that starts something.
    pub(super) fn begin_row(&self, rail: &Rail, cx: &mut Context<Self>) -> AnyElement {
        let t = &rail.t;
        let keys = crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config));
        let inset = Inset { out: (BOX_PAD + 1.0, BOX_PAD + 1.0), ..Inset::PROJECT };
        let row = row_in("just-start", inset, None, rail)
            .debug_selector(|| "just-start".into())
            .mr(px(BOX_PAD + 1.0))
            .h(px(HEAD_H))
            .cursor_pointer()
            .text_color(hsla(t.text_faint))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.just_start(&JustStart::default(), window, cx)
            }))
            .children(self.keyed(RowIs::Begin, None, inset, rail))
            .child(tile(icon(icons::PLUS, 14.0).text_color(hsla(t.text_faint))))
            .child(name("Just start".into(), &Cut::default(), false, t));
        let starts = format!("{} in a new folder of its own", what_starts(cx));
        let says = keys.labeled(&starts, KeyAction::JustStart);
        let row = rail.tip("just-start-tip", vec![Said::always(says)], row);
        div().opacity(self.begin_shows(rail)).child(row).into_any_element()
    }

    /// The field for the name of the project the tab becomes, over that of its row: Enter or the ✓
    /// beside it makes it.
    pub(super) fn named_as_project(&self, first: PaneId, rail: &Rail) -> Option<AnyElement> {
        let field = self.renamed_in_row(Renamed::Project(first))?;
        let input = self.renaming.as_ref()?.field.clone();
        let left = input.clone();
        let make = row_button("make-project", icons::CHECK, &rail.t)
            .debug_selector(|| "make-project".into())
            // The press would take the keyboard from the field, which that ends.
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                window.prevent_default();
                input.update(cx, |field, cx| field.commit(cx));
            });
        let make = rail.hint("make-project-tip", "Make it a project", make);
        let field = div().flex_1().min_w(px(0.0)).child(field);
        let both = div().flex().flex_1().min_w(px(0.0)).items_center().gap(px(tokens::SPACE_XS));
        // A press elsewhere leaves it, also where nothing takes the keyboard.
        let both = both.on_mouse_down_out(move |_, _, cx| left.update(cx, |f, cx| f.cancel(cx)));
        Some(both.child(field).child(make).into_any_element())
    }

    /// Under the row of a draft that has become something: "Make it a project". Closed, it does not
    /// come again.
    pub(super) fn offer_row(
        &self,
        index: usize,
        first: PaneId,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let named = self.renamed_in_row(Renamed::Project(first)).is_some();
        if named || !self.offers_project(index) {
            return None;
        }
        let t = &rail.t;
        let close = row_button("offer-close", icons::CLOSE, t)
            .debug_selector(|| "offer-close".into())
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.decline_offer(first, cx);
            }));
        let close = rail.hint("offer-close-tip", NO_MORE, close);
        let inset = Inset::PANE.past_icon();
        let label = |_| {
            let icon = icon(icons::FOLDER_NEW, 14.0).flex_none().text_color(hsla(t.accent));
            let says = name("Make it a project".into(), &Cut::default(), false, t);
            div().flex().flex_1().items_center().min_w(px(0.0)).gap(px(6.0)).child(icon).child(says)
        };
        let row = row_in(("offer", first), inset, None, rail)
            .debug_selector(move || format!("offer-{first}"))
            .h(px(OFFER_H))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.ask_to_make(first, window, cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let items = this.offer_menu(first, cx);
                    open_menu(window, cx, MenuFamily::Context, e.position, items);
                }),
            )
            .children(self.keyed(RowIs::Offer(first), None, inset, rail))
            .child(body(label, false, None, Some(close), None));
        Some(motion::fade_in(row, ("offer-in", first), cx).into_any_element())
    }

    fn decline_offer(&mut self, first: PaneId, cx: &mut Context<Self>) {
        let index = self.tab_index_of_pane(first);
        let folder = index.and_then(|index| Some(self.draft_of_tab(index)?.folder.clone()));
        if let Some(folder) = folder {
            self.decline_project(&folder, cx);
        }
    }

    /// What the offer under the tab with the first pane `first` can be answered with.
    pub(super) fn offer_menu(&self, first: PaneId, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let no = Box::new(move |ws: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
            ws.decline_offer(first, cx)
        });
        let mut items: Vec<_> = self.make_project_item(first, cx).into_iter().collect();
        items.push(item(NO_MORE, no, cx).icon(icons::CLOSE));
        items
    }

    /// The drafts that were closed with something in them: a click goes on with one.
    pub(super) fn draft_rows(&self, rail: &Rail, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let drafts: Vec<Draft> = self.resting_drafts().into_iter().cloned().collect();
        let all = self.projects.all_shown.contains(OTHER_TABS) || drafts.len() <= LISTED + 1;
        let shown = if all { drafts.len() } else { LISTED };
        let mut rows: Vec<_> =
            drafts[..shown].iter().map(|draft| self.draft_row(draft, rail, cx)).collect();
        if shown < drafts.len() {
            let inset = Inset::PANE.past_icon();
            let more = format!("{} more", drafts.len() - shown);
            let more = row_in("more-drafts", inset, None, rail)
                .debug_selector(|| "more-drafts".into())
                .h(px(PANE_H))
                .cursor_pointer()
                .text_color(hsla(rail.t.text_faint))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.projects.all_shown.insert(OTHER_TABS.into());
                    cx.notify();
                }))
                .children(self.keyed(RowIs::More(OTHER_TABS.into()), None, inset, rail))
                .child(name(more.into(), &Cut::default(), false, &rail.t));
            rows.push(more.into_any_element());
        }
        rows
    }

    fn draft_row(&self, draft: &Draft, rail: &Rail, cx: &mut Context<Self>) -> AnyElement {
        let t = &rail.t;
        let cut = Cut::default();
        let title = SharedString::from(visible_name(&draft.name()));
        let folder = draft.folder.clone();
        let key = SharedString::from(format!("draft-row-{}", draft.name()));
        let id = SharedString::from(format!("draft-row-{folder}"));
        let (lit, of_menu) = (self.has_row_menu(&id, cx), id.clone());
        let mark = match draft.agent.as_deref().and_then(trunkr_core::agents::find) {
            Some(def) => PaneMark::Agent(def.id),
            None => PaneMark::Icon(icons::SHELL),
        };
        let (open, menu, off) = (folder.clone(), folder.clone(), folder.clone());
        let close = row_button(SharedString::from(format!("draft-off-{folder}")), icons::CLOSE, t)
            .debug_selector(|| "draft-off".into())
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.take_draft_off(&off, cx);
            }));
        let close = rail.hint(SharedString::from(format!("{id}-off")), "Remove from list", close);
        let label = |_| name(title.clone(), &cut, false, t);
        let row = row_in(id.clone(), Inset::PANE, None, rail)
            .debug_selector(move || key.to_string())
            .h(px(PANE_H))
            .cursor_pointer()
            .when(lit, |d| d.bg(hsla(hover_on(None, t))))
            .text_color(hsla(t.text_faint))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.go_on_with(&open, window, cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let items = this.draft_menu(&menu, cx);
                    this.open_row_menu(of_menu.clone(), e.position, items, window, cx);
                }),
            )
            .children(self.keyed(RowIs::Draft(folder.clone()), None, Inset::PANE, rail))
            .child(div().flex_none().opacity(0.6).child(mark.draw(tokens::ICON, t.text_faint)))
            .child(body(label, false, None, Some(close), None));
        let tip = vec![
            Said::always(format!("Go on with \u{201c}{title}\u{201d}")),
            Said::always(shown_folder(&folder)),
        ];
        rail.tip(SharedString::from(format!("{id}-tip")), tip, row).into_any_element()
    }

    /// The menu of a closed draft.
    pub(super) fn draft_menu(&self, folder: &str, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let on = |f: fn(&mut Self, &str, &mut Window, &mut Context<Self>)| {
            let folder = folder.to_owned();
            Box::new(move |ws: &mut Self, w: &mut Window, cx: &mut Context<Self>| {
                f(ws, &folder, w, cx)
            })
        };
        let open = |ws: &mut Self, folder: &str, w: &mut Window, cx: &mut Context<Self>| {
            ws.open_in_system(folder.to_owned(), w, cx)
        };
        let off = |ws: &mut Self, folder: &str, _: &mut Window, cx: &mut Context<Self>| {
            ws.take_draft_off(folder, cx)
        };
        vec![
            item("Go on", on(Self::go_on_with), cx).icon(icons::EARLIER),
            item("Make it a project", on(Self::draft_to_project), cx).icon(icons::FOLDER_NEW),
            item("Open folder", on(open), cx).icon(icons::FOLDER),
            MenuItem::Separator,
            item("Remove from list", on(off), cx)
                .icon(icons::CLOSE)
                .tip("Its files stay where they are"),
        ]
    }

    /// The row for "Make it a project…" in the menu of the tab that holds `pane`, of a loose one.
    pub(in crate::workspace) fn make_project_item(
        &self,
        pane: PaneId,
        cx: &Context<Self>,
    ) -> Option<MenuItem> {
        self.folder_to_make(pane)?;
        let act = Box::new(move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            ws.ask_to_make(pane, window, cx)
        });
        Some(item("Make it a project\u{2026}", act, cx).icon(icons::FOLDER_NEW))
    }

    /// The row of the tab whose first pane is `first` is in view, as a name is typed over it.
    pub(in crate::workspace) fn show_row_of_tab(&self, first: PaneId, cx: &mut Context<Self>) {
        if let Some(row) = self.sidebar.keys.place_of(&RowIs::Tab(first)) {
            self.sidebar.bring_into_view(row);
        }
        cx.notify();
    }
}
