//! Who gets an entry of the Library, as its details and the install dialog ask and its rows say:
//! which agents and which projects. The rules are `trunkr_core::library_scope`'s.

use std::collections::BTreeSet;

use gpui::{App, Context, Div, Entity, ScrollHandle, SharedString, Window, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::library_items::Kind;
use trunkr_core::library_scope::{ForProjects, Scope};
use trunkr_core::mcp_targets::way;
use trunkr_ui::{
    Button, ButtonVariant, Checkbox, Problem, ScrollArea, chrome, cut_text, hsla, segmented,
};

use super::field_label;
use crate::workspace::Workspace;

/// The agents that get servers from Trunkr, in the order of their catalog: id and name.
fn served() -> impl Iterator<Item = (&'static str, &'static str)> {
    let agents = trunkr_core::agents::AGENTS.iter().filter(|def| way(def.id).is_some());
    agents.map(|def| (def.id, def.name))
}

/// How high a dialog's list of projects gets before it scrolls.
const PROJECTS_MAX: f32 = 168.0;

/// A project an entry can be for: its name, and all its entries' ids, by which it is kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Place {
    pub(super) name: String,
    pub(super) ids: Vec<String>,
    /// Its agents run there and get nothing of the Library: it is only named, never chosen.
    pub(super) on_server: bool,
    hidden: bool,
}

impl Place {
    /// The ones to choose from: a hidden one where `scope` names it, so that it can be taken off
    /// again.
    pub(super) fn to_choose(places: Vec<Place>, scope: &Scope) -> Vec<Place> {
        let default = matches!(scope.projects, ForProjects::AllBut(_));
        let named = |p: &Place| scope.in_project(&p.ids) != default;
        places.into_iter().filter(|p| !p.hidden || !p.on_server && named(p)).collect()
    }
}

/// The ones of `places` that can get an entry.
fn local(places: &[Place]) -> impl Iterator<Item = &Place> {
    places.iter().filter(|p| !p.on_server)
}

/// The projects of the window, in the sidebar's order.
pub(super) fn places(workspace: &Workspace) -> Vec<Place> {
    let built = workspace.projects.built.iter();
    let place = |p: &trunkr_core::projects::Project| Place {
        name: p.name.clone(),
        ids: p.entries.clone(),
        on_server: p.server().is_some(),
        hidden: p.hidden,
    };
    built.map(place).collect()
}

/// The agents an entry can be for: the ones installed here, and one it was switched off for.
/// Where the look for them found none, all of them. A skill and a plugin (`kind`) are Claude
/// Code's.
pub(super) fn agents(
    kind: Option<Kind>,
    scope: &Scope,
    cx: &App,
) -> Vec<(&'static str, &'static str)> {
    if kind.is_some() {
        return served().filter(|(id, _)| *id == "claude").collect();
    }
    let any = served().any(|(id, _)| here(id, cx));
    served().filter(|(id, _)| !any || here(id, cx) || !scope.for_agent(id)).collect()
}

/// Whether agent `id` was found on this computer.
pub(super) fn here(id: &str, cx: &App) -> bool {
    crate::agents::found(cx).iter().any(|(def, _)| def.id == id)
}

/// The names of the agents here that read a skill from the shared folder.
pub(super) fn readers(cx: &App) -> Vec<&'static str> {
    let all = trunkr_core::agents::AGENTS.iter();
    let readers = all.filter(|def| crate::shared_skills::READERS.contains(&def.id));
    readers.filter(|def| here(def.id, cx)).map(|def| def.name).collect()
}

/// What of the agents and the projects gets an entry, where that is not everything (`None`).
pub(super) fn narrower(
    kind: Option<Kind>,
    scope: &Scope,
    places: &[Place],
    cx: &App,
) -> Option<String> {
    let project = |id: &str| {
        let place = local(places).find(|p| p.ids.iter().any(|own| own == id))?;
        Some(place.ids.first()?.clone())
    };
    scope.line(&agents(kind, scope, cx), project)
}

/// Whether no project of `places` gets it.
pub(super) fn nowhere(scope: &Scope, places: &[Place]) -> bool {
    matches!(scope.projects, ForProjects::Only(_))
        && !local(places).any(|p| scope.in_project(&p.ids))
}

/// `scope` for some projects only, or for all of them again. Going from all to some, what was
/// unticked before says which: without any, none is ticked yet.
fn with_projects(scope: &Scope, some: bool, places: &[Place]) -> Scope {
    let projects = match (&scope.projects, some) {
        (ForProjects::AllBut(_), true) => {
            let (on, off): (Vec<&Place>, Vec<&Place>) =
                local(places).partition(|p| scope.in_project(&p.ids));
            let ticked = if off.is_empty() { Vec::new() } else { on };
            ForProjects::Only(ticked.iter().flat_map(|p| p.ids.iter().cloned()).collect())
        }
        (ForProjects::Only(_), false) => ForProjects::AllBut(BTreeSet::new()),
        (as_it_is, _) => as_it_is.clone(),
    };
    Scope { projects, ..scope.clone() }
}

/// Which projects: all of them or only some, a tick for each, and what one added later gets.
/// `scroll`: in a dialog, where a long list of them scrolls. `set` gets the scope a click makes.
pub(super) fn project_choice(
    scope: &Scope,
    places: &[Place],
    scroll: Option<&ScrollHandle>,
    t: &ChromeTheme,
    set: impl Fn(Scope, &mut App) + Clone + 'static,
) -> Div {
    let all = matches!(scope.projects, ForProjects::AllBut(_));
    let some_off = local(places).any(|p| !scope.in_project(&p.ids));
    let first = if all && some_off { "All but some" } else { "All projects" };
    let (was, own, act) = (scope.clone(), places.to_vec(), set.clone());
    let options = [(first, all), ("Only some", !all)];
    let which = segmented("lib-scope-projects", &options, t, move |i, _, cx| {
        let next = with_projects(&was, i == 1, &own);
        if next != was {
            act(next, cx);
        }
    });
    let boxes = local(places).enumerate().map(|(at, place)| {
        let (was, ids, act) = (scope.clone(), place.ids.clone(), set.clone());
        let on = scope.in_project(&place.ids);
        let boxed = Checkbox::new(("lib-scope-project", at), on).title(place.name.clone());
        let boxed = boxed.dense().on_toggle(move |on, _, cx| {
            let mut next = was.clone();
            next.set_project(&ids, *on);
            act(next, cx);
        });
        div().debug_selector(move || format!("lib-scope-project-{at}")).child(boxed)
    });
    let away = places.iter().filter(|p| p.on_server).enumerate().map(|(at, place)| {
        let name = format!("{} \u{b7} on a server", place.name);
        div()
            .debug_selector(move || format!("lib-scope-server-{at}"))
            // Under the others' names: there is nothing to tick.
            .pl(px(23.0))
            .child(cut_text(("lib-scope-server", at), name))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_faint))
    });
    let list = div().flex().flex_col().gap(px(6.0)).py(px(2.0)).children(boxes).children(away);
    let list = match scroll {
        Some(scroll) => {
            let list = ScrollArea::new("lib-scope-list", scroll).fit().child(list);
            div().max_h(px(PROJECTS_MAX)).flex().flex_col().child(list)
        }
        None => list,
    };
    let (later, color) = match (all, nowhere(scope, places)) {
        (_, true) => ("No project gets it", t.warning),
        (true, _) => ("New projects get it too", t.text_faint),
        (false, _) => ("New projects do not get it", t.text_faint),
    };
    let later = div()
        .debug_selector(|| "lib-scope-later".into())
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(color))
        .child(later);
    let later = div().flex().flex_col().child(later).children(not_there(places, t));
    let column = div().flex().flex_col().gap(px(tokens::SPACE_SM));
    column.child(div().flex().child(which)).child(list).child(later)
}

/// Where `places` has a project on a server: that it does not get what is installed here.
pub(super) fn not_there(places: &[Place], t: &ChromeTheme) -> Option<Div> {
    places.iter().any(|p| p.on_server).then(|| {
        div()
            .debug_selector(|| "lib-scope-not-there".into())
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .child("Projects on a server do not get it")
    })
}

/// Whether there is a project to choose.
pub(super) fn any_local(places: &[Place]) -> bool {
    local(places).next().is_some()
}

/// The choice in the install dialog: a line that says who gets the entry, and under it, once
/// opened, the two choices.
pub(super) struct ScopePick {
    pub(super) scope: Scope,
    /// A skill or a plugin; `None`: a server.
    kind: Option<Kind>,
    places: Vec<Place>,
    open: bool,
    /// Why it cannot be kept so, until it is changed.
    pub(super) refused: Problem,
    scroll: ScrollHandle,
}

impl ScopePick {
    pub(super) fn new(
        scope: Scope,
        kind: Option<Kind>,
        places: Vec<Place>,
        cx: &mut App,
    ) -> Entity<Self> {
        let places = Place::to_choose(places, &scope);
        let (refused, scroll) = (Problem::default(), ScrollHandle::new());
        cx.new(|_| ScopePick { scope, kind, places, open: false, refused, scroll })
    }

    fn agents(&self, cx: &App) -> Vec<(&'static str, &'static str)> {
        agents(self.kind, &self.scope, cx)
    }

    /// The choice, if somebody gets the entry; else the reason shows under what has to be changed.
    pub(super) fn chosen(&mut self, cx: &mut Context<Self>) -> Option<Scope> {
        let Some(why) = self.problem(cx) else { return Some(self.scope.clone()) };
        self.refused.set(why);
        self.open = true;
        cx.notify();
        None
    }

    fn set(&mut self, scope: Scope, cx: &mut Context<Self>) {
        self.scope = scope;
        self.refused.clear();
        cx.notify();
    }

    /// Why the entry cannot be kept so: nobody would get it.
    fn problem(&self, cx: &App) -> Option<&'static str> {
        let choice = self.kind.is_none();
        if choice && !self.agents(cx).iter().any(|(id, _)| self.scope.for_agent(id)) {
            return Some("Choose at least one agent");
        }
        let nowhere = any_local(&self.places) && nowhere(&self.scope, &self.places);
        nowhere.then_some("Choose at least one project")
    }

    /// "All agents · All projects", or what of them.
    fn line(&self, cx: &App) -> String {
        let agents = self.agents(cx);
        let on = agents.iter().filter(|(id, _)| self.scope.for_agent(id));
        let on: Vec<&str> = on.map(|(_, name)| *name).collect();
        let who = match on.len() {
            0 => "No agent".to_owned(),
            n if n == agents.len() && self.kind.is_none() => "All agents".to_owned(),
            _ => on.join(", "),
        };
        if !any_local(&self.places) {
            return who;
        }
        let projects = Scope { agents_off: Default::default(), ..self.scope.clone() };
        let mut gets = local(&self.places).filter(|p| self.scope.in_project(&p.ids));
        let projects = match (&self.scope.projects, gets.next(), gets.next()) {
            (ForProjects::Only(_), Some(one), None) => Some(format!("Only {}", one.name)),
            _ => narrower(self.kind, &projects, &self.places, cx),
        };
        format!("{who} \u{b7} {}", projects.as_deref().unwrap_or("All projects"))
    }

    fn agent_boxes(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        let agents = self.agents(cx);
        if agents.len() < 2 {
            return None;
        }
        let boxes = agents.into_iter().enumerate().map(|(at, (id, name))| {
            let toggle = cx.listener(move |this, on: &bool, _, cx| {
                let mut next = this.scope.clone();
                next.set_agent(id, *on);
                this.set(next, cx);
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
        if !any_local(&self.places) {
            return None;
        }
        let this = cx.weak_entity();
        let set = move |scope: Scope, cx: &mut App| {
            let _ = this.update(cx, |this, cx| this.set(scope, cx));
        };
        let choice = project_choice(&self.scope, &self.places, Some(&self.scroll), t, set);
        Some(div().child(field_label("Projects", t)).child(choice))
    }
}

impl Render for ScopePick {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let choices = any_local(&self.places) || self.agents(cx).len() > 1;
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
            let head = div().child(field_label("For", &t)).child(head.children(change));
            head.children(not_there(&self.places, &t))
        });
        let open = self.open.then(|| {
            let boxes = div().flex().flex_col().gap(px(tokens::SPACE_MD));
            let agents = self.agent_boxes(&t, cx);
            boxes.children(agents).children(self.project_boxes(&t, cx))
        });
        let refused = self.refused.is_set().then(|| self.refused.line(&t).mb(px(0.0)));
        div()
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_MD))
            .children(head)
            .children(open)
            .children(refused)
    }
}
