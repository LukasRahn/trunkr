//! "Change server…" and "Pick a server…" of a project on a server: another server, or another folder
//! there. The same fields as in "Add project".

use gpui::{Context, Entity, Subscription, WeakEntity, Window, div, prelude::*, px};
use trunkr_core::chrome::tokens;
use trunkr_core::projects::Place;
use trunkr_core::server_place::ServerPlace;
use trunkr_core::sftp::visible_name;
use trunkr_ui::{
    Button, ButtonVariant, CardHandle, CardOptions, Problem, Size, chrome, flash_refused, open_card,
};

use super::manage::REMOVED;
use crate::workspace::Workspace;
use crate::workspace::server_folder::{FolderEvent, Found, ServerFolder};

const WIDTH: f32 = 560.0;

struct ChangeServer {
    workspace: WeakEntity<Workspace>,
    /// The project's leading entry.
    id: String,
    there: Entity<ServerFolder>,
    problem: Problem,
    card: Option<CardHandle>,
    _events: Subscription,
}

/// Asks where project `id`, on the server folder `at` now, is to be.
pub(super) fn open(id: &str, at: &ServerPlace, window: &mut Window, cx: &mut Context<Workspace>) {
    let workspace = cx.weak_entity();
    let view = cx.new(|cx| {
        let there = cx.new(|cx| ServerFolder::of_project(workspace.clone(), at, window, cx));
        let events =
            cx.subscribe_in(&there, window, |this: &mut ChangeServer, _, event, window, cx| {
                match event {
                    FolderEvent::Moved => {
                        this.problem.clear();
                        cx.notify();
                    }
                    FolderEvent::Take(found) => this.take(found, window, cx),
                }
            });
        cx.observe(&there, |_, _, cx| cx.notify()).detach();
        ChangeServer {
            workspace,
            id: id.to_owned(),
            there,
            problem: Problem::default(),
            card: None,
            _events: events,
        }
    });
    let focus = view.read(cx).there.read(cx).focus(cx);
    let opts = CardOptions {
        title: "Change server".into(),
        content: view.clone().into(),
        focus,
        width: WIDTH,
        form: true,
        can_dismiss: None,
        close_button: true,
    };
    let card = open_card(window, cx, opts, |_, _| {});
    view.update(cx, |view, _| view.card = card);
}

impl ChangeServer {
    fn take(&mut self, found: &Found, window: &mut Window, cx: &mut Context<Self>) {
        let (id, to) = (self.id.clone(), found.place.text());
        let taken = self.workspace.update(cx, |ws, _| {
            let holds = |p: &&trunkr_core::projects::Project| {
                p.id != id && p.checkouts.iter().any(|checkout| checkout.folder == to)
            };
            ws.projects.built.iter().find(holds).map(|p| visible_name(&p.name))
        });
        if let Ok(Some(name)) = taken {
            self.problem.set(format!("That folder is in \u{201c}{name}\u{201d} already"));
            return cx.notify();
        }
        self.close(window, cx);
        let _ = self.workspace.update(cx, |ws, cx| ws.change_server(&id, found, window, cx));
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(card) = self.card.take() {
            card.close(window, cx);
        }
    }
}

impl Workspace {
    fn change_server(
        &mut self,
        id: &str,
        found: &Found,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project_of_entry(id).is_none() {
            return flash_refused(window, cx, REMOVED);
        }
        self.put_project_there(id, &found.place, window, cx);
        // In front, so that its server stays connected.
        if let Some(project) = self.project_of_entry(id) {
            let place = Place::here(&project.folder, &project.folder);
            self.go_to_place(place, window, cx);
        }
        if found.untrusted {
            self.ask_trust_of(id, true, window, cx);
        }
    }
}

impl Render for ChangeServer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let button =
            |id: &'static str, label: &'static str| Button::new(id, label).size(Size::Regular);
        let cancel = button("change-server-cancel", "Cancel")
            .on_press(cx.listener(|this, _, window, cx| this.close(window, cx)));
        let there = self.there.read(cx);
        let change = button("change-server-change", there.yes().unwrap_or("Change"))
            .variant(ButtonVariant::Primary)
            .disabled(!there.can_take())
            .on_press(cx.listener(|this, _, window, cx| {
                this.there.update(cx, |there, cx| there.take(window, cx));
            }));
        div()
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_SM))
            .child(self.there.clone())
            .child(self.problem.line(&t).mb(px(0.0)))
            .child(
                div()
                    .flex()
                    .gap(px(tokens::SPACE_SM))
                    .child(div().flex_1())
                    .child(cancel)
                    .child(change),
            )
    }
}
