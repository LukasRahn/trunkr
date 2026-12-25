//! Who gets an entry of the Library, as its dialogs ask and its rows say: which agents and which
//! projects. The rules are `trunkr_core::library_scope`'s.

use gpui::{App, Context, Div, Entity, ScrollHandle, SharedString, Window, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::library_items::Kind;
use trunkr_core::library_scope::{ForProjects, Scope};
use trunkr_ui::{Button, ButtonVariant, Checkbox, ScrollArea, chrome, hsla, segmented};

use super::field_label;
use crate::workspace::Workspace;

/// The agents that get servers from Trunkr, as their catalog has them.
const AGENTS: [(&str, &str); 3] =
    [("claude", "Claude Code"), ("codex", "Codex"), ("opencode", "OpenCode")];
/// How high a dialog's list of projects gets before it scrolls.
const PROJECTS_MAX: f32 = 168.0;

/// A project an entry can be for: its name, and all its entries' ids, by which it is kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Place {
    pub(super) name: String,
    pub(super) ids: Vec<String>,
    hidden: bool,
}

/// The projects of the window, in the sidebar's order.
pub(super) fn places(workspace: &Workspace) -> Vec<Place> {
    let built = workspace.projects.built.iter();
    let place = |p: &trunkr_core::projects::Project| Place {
        name: p.name.clone(),
        ids: p.entries.clone(),
        hidden: p.hidden,
    };
    built.map(place).collect()
}

/// The agents an entry can be for: the ones installed here, and one it was switched off for.
/// Where the look for them found none, all of them.
fn agents(scope: &Scope, cx: &App) -> Vec<(&'static str, &'static str)> {
    let found = crate::agents::found(cx);
    let here = |id: &str| found.iter().any(|(def, _)| def.id == id);
    let any = AGENTS.iter().any(|(id, _)| here(id));
    AGENTS.into_iter().filter(|(id, _)| !any || here(id) || !scope.for_agent(id)).collect()
}

/// What of the agents and the projects gets an entry, where that is not everything (`None`).
pub(super) fn narrower(scope: &Scope, places: &[Place], cx: &App) -> Option<String> {
    let project = |id: &str| {
        let place = places.iter().find(|p| p.ids.iter().any(|own| own == id))?;
        Some(place.ids.first()?.clone())
    };
    scope.line(&agents(scope, cx), project)
}

/// The choice itself, in the install dialog and in the one that changes it: a line that says who
/// gets the entry, and under it, once opened, the two choices.
pub(super) struct ScopePick {
    pub(super) scope: Scope,
    /// Whether the agents can be chosen: a skill and a plugin are Claude Code's.
    agents: bool,
    /// Whether the projects can: the skills are in one folder, which every project gets.
    projects: bool,
    places: Vec<Place>,
    open: bool,
    scroll: ScrollHandle,
}

impl ScopePick {
    /// `kind`: a skill or a plugin; `None`: a server. `open`: the choices show from the start.
    pub(super) fn new(
        scope: Scope,
        kind: Option<Kind>,
        places: Vec<Place>,
        open: bool,
        cx: &mut App,
    ) -> Entity<Self> {
        let named = |p: &Place| {
            let default = matches!(scope.projects, ForProjects::AllBut(_));
            scope.in_project(&p.ids) != default
        };
        // A hidden one shows where the entry names it, so that it can be taken off again.
        let places: Vec<Place> = places.into_iter().filter(|p| !p.hidden || named(p)).collect();
        let (agents, projects) = (kind.is_none(), kind != Some(Kind::Skill) && !places.is_empty());
        cx.new(|_| ScopePick { scope, agents, projects, places, open, scroll: ScrollHandle::new() })
    }

    /// Why the entry cannot be kept so: nobody would get it.
    pub(super) fn problem(&self, cx: &App) -> Option<&'static str> {
        if self.agents && !agents(&self.scope, cx).iter().any(|(id, _)| self.scope.for_agent(id)) {
            return Some("Choose at least one agent.");
        }
        let nowhere = matches!(&self.scope.projects, ForProjects::Only(only) if only.is_empty());
        nowhere.then_some("Choose at least one project.")
    }

    /// "All agents · All projects", or what of them.
    fn line(&self, cx: &App) -> String {
        let agents = agents(&self.scope, cx);
        let on = agents.iter().filter(|(id, _)| self.scope.for_agent(id));
        let on: Vec<&str> = on.map(|(_, name)| *name).collect();
        let who = match (self.agents, on.len()) {
            (false, _) => "Claude Code".to_owned(),
            (true, 0) => "No agent".to_owned(),
            (true, n) if n == agents.len() => "All agents".to_owned(),
            (true, _) => on.join(", "),
        };
        if self.places.is_empty() {
            return who;
        }
        let projects = Scope { agents_off: Default::default(), ..self.scope.clone() };
        let projects = narrower(&projects, &self.places, cx);
        format!("{who} \u{b7} {}", projects.as_deref().unwrap_or("All projects"))
    }

    fn agent_boxes(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        let agents = agents(&self.scope, cx);
        if !self.agents || agents.len() < 2 {
            return None;
        }
        let boxes = agents.into_iter().enumerate().map(|(at, (id, name))| {
            let toggle = cx.listener(move |this, on: &bool, _, cx| {
                this.scope.set_agent(id, *on);
                cx.notify();
            });
            let on = self.scope.for_agent(id);
            let boxed = Checkbox::new(("lib-scope-agent", at), on).title(name).dense();
            let boxed = boxed.on_toggle(move |on, window, cx| toggle(on, window, cx));
            div().debug_selector(move || format!("lib-scope-agent-{id}")).child(boxed)
        });
        let boxes = div().flex().flex_wrap().gap_x(px(tokens::SPACE_LG)).children(boxes);
        Some(div().child(field_label("Agents", t)).child(boxes))
    }

    fn project_boxes(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        if !self.projects {
            return None;
        }
        let all = matches!(self.scope.projects, ForProjects::AllBut(_));
        let pick = cx.listener(|this, only: &bool, _, cx| {
            let none = Default::default();
            let was_all = matches!(this.scope.projects, ForProjects::AllBut(_));
            if was_all == *only {
                this.scope.projects = match only {
                    true => ForProjects::Only(none),
                    false => ForProjects::AllBut(none),
                };
                cx.notify();
            }
        });
        let which = segmented(
            "lib-scope-projects",
            &[("All projects", all), ("Only some", !all)],
            t,
            move |i, window, cx| pick(&(i == 1), window, cx),
        );
        let boxes = self.places.iter().enumerate().map(|(at, place)| {
            let toggle = cx.listener(move |this, on: &bool, _, cx| {
                let ids = this.places[at].ids.clone();
                this.scope.set_project(&ids, *on);
                cx.notify();
            });
            let on = self.scope.in_project(&place.ids);
            let boxed = Checkbox::new(("lib-scope-project", at), on).title(place.name.clone());
            let boxed = boxed.dense().on_toggle(move |on, window, cx| toggle(on, window, cx));
            div().debug_selector(move || format!("lib-scope-project-{at}")).child(boxed)
        });
        let list = div().flex().flex_col().gap(px(6.0)).py(px(2.0)).children(boxes);
        let list = ScrollArea::new("lib-scope-list", &self.scroll).fit().child(list);
        let list = div().max_h(px(PROJECTS_MAX)).flex().flex_col().child(list);
        let later = match all {
            true => "New projects get it too",
            false => "New projects do not get it",
        };
        let faint = div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint));
        let column = div().flex().flex_col().gap(px(tokens::SPACE_SM));
        let column = column.child(div().flex().child(which)).child(list).child(faint.child(later));
        Some(div().child(field_label("Projects", t)).child(column))
    }
}

impl Render for ScopePick {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let choices = self.projects || self.agents && agents(&self.scope, cx).len() > 1;
        let change = (choices && !self.open).then(|| {
            let open = cx.listener(|this, _: &trunkr_ui::Pressed, _, cx| {
                this.open = true;
                cx.notify();
            });
            let change = Button::new("lib-scope-change", "Change\u{2026}");
            let change = change.variant(ButtonVariant::Text).on_press(open);
            div().flex_none().debug_selector(|| "lib-scope-change".into()).child(change)
        });
        let line = div()
            .debug_selector(|| "lib-scope".into())
            .min_w(px(0.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text))
            .child(SharedString::from(self.line(cx)));
        // The ticks say it themselves.
        let head = (!self.open).then(|| {
            let head = div().flex().items_center().gap(px(tokens::SPACE_XS)).child(line);
            div().child(field_label("For", &t)).child(head.children(change))
        });
        let open = self.open.then(|| {
            let boxes = div().flex().flex_col().gap(px(tokens::SPACE_MD));
            let agents = self.agent_boxes(&t, cx);
            boxes.children(agents).children(self.project_boxes(&t, cx))
        });
        div().flex().flex_col().gap(px(tokens::SPACE_MD)).children(head).children(open)
    }
}
