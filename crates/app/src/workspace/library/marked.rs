//! The keyboard on the Library's lists: the arrows move a mark over what shows, from the search
//! field, and Enter opens the marked one. While something is searched, that is the first of what
//! was found until an arrow moves it.

use gpui::{Bounds, Context, Pixels, Window, canvas, point, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, Rgba};
use trunkr_core::home::{NavKey, arrow_owned_by_caret};

use super::catalog::{Offer, columns};
use super::installed::{FOUND, first_offers, key_of};
use super::{App, HoverLook, LibraryPage, Mine, Part, hsla};
use crate::workspace::sidebar::hover_on;

/// Something the mark can stand on.
#[derive(Clone)]
enum Stop {
    /// A row of what is installed.
    Mine(Mine),
    /// A card.
    Offer(Box<Offer>),
}

impl Stop {
    /// Its box's name, by which it is drawn marked.
    fn tag(&self) -> String {
        match self {
            Stop::Mine(mine) => row_tag(mine),
            Stop::Offer(offer) => card_tag(offer),
        }
    }
}

pub(super) fn row_tag(mine: &Mine) -> String {
    format!("lib-mine-{}", key_of(mine))
}

pub(super) fn card_tag(offer: &Offer) -> String {
    format!("lib-card-{}", offer.key())
}

impl LibraryPage {
    /// What the page shows, line by line, as many side by side as they stand.
    fn stops(&self, cx: &App) -> Vec<Vec<Stop>> {
        let side = usize::from(columns(self.inner()));
        let lines = |offers: Vec<Offer>| -> Vec<Vec<Stop>> {
            offers
                .chunks(side)
                .map(|line| line.iter().cloned().map(|o| Stop::Offer(Box::new(o))).collect())
                .collect()
        };
        let searching = !self.query(cx).is_empty();
        if self.part != Part::Installed {
            let groups = self.groups(cx).into_iter();
            let mut all: Vec<Vec<Stop>> = groups.flat_map(|(_, offers)| lines(offers)).collect();
            if self.registry_open {
                all.extend(lines(self.registry_offers(cx)));
            }
            return all;
        }
        if !searching && self.installed_count(cx) == 0 {
            return lines(first_offers(cx));
        }
        let mine = self.installed_found(cx).into_iter().map(|mine| vec![Stop::Mine(mine)]);
        let mut all: Vec<Vec<Stop>> = mine.collect();
        if searching {
            all.extend(lines(self.offers(FOUND, cx)));
        }
        all
    }

    /// Where the mark is in `lines`: on what it was moved to, else on the first while something is
    /// searched.
    fn at(&self, lines: &[Vec<Stop>], cx: &App) -> Option<(usize, usize)> {
        let tag = self.marked.as_deref();
        let moved = lines.iter().enumerate().find_map(|(line, stops)| {
            let at = stops.iter().position(|stop| Some(stop.tag().as_str()) == tag)?;
            Some((line, at))
        });
        moved.or_else(|| (!lines.is_empty() && !self.query(cx).is_empty()).then_some((0, 0)))
    }

    /// The box that is drawn marked.
    pub(super) fn mark(&self, cx: &App) -> Option<String> {
        if self.detail.is_some() || self.marked.is_none() && self.query(cx).is_empty() {
            return None;
        }
        let lines = self.stops(cx);
        let (line, at) = self.at(&lines, cx)?;
        Some(lines[line][at].tag())
    }

    pub(super) fn unmark(&mut self) {
        (self.marked, self.moved, self.reveal) = (None, false, false);
    }

    /// Enter in the search: the marked one, as a click on it.
    pub(super) fn take_marked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let lines = self.stops(cx);
        let Some((line, at)) = self.at(&lines, cx).filter(|_| self.detail.is_none()) else {
            return;
        };
        match lines[line][at].clone() {
            Stop::Mine(mine) => self.open(mine, cx),
            Stop::Offer(offer) => self.take(&offer, window, cx),
        }
    }

    /// An arrow in the search: ↑↓ always move the mark, ←→ once one of those did; else the field
    /// moves its caret.
    pub(super) fn arrow(&mut self, key: NavKey, cx: &mut Context<Self>) {
        let caret = arrow_owned_by_caret(key, self.moved);
        if self.detail.is_some() || self.search.read(cx).is_composing(cx) || caret {
            return;
        }
        cx.stop_propagation();
        let lines = self.stops(cx);
        if lines.is_empty() {
            return;
        }
        let next = self.at(&lines, cx).map_or((0, 0), |(line, at)| match key {
            NavKey::Up => (line.saturating_sub(1), at),
            NavKey::Down => ((line + 1).min(lines.len() - 1), at),
            NavKey::Left if at > 0 => (line, at - 1),
            NavKey::Left if line > 0 => (line - 1, usize::MAX),
            NavKey::Right if at + 1 < lines[line].len() => (line, at + 1),
            NavKey::Right if line + 1 < lines.len() => (line + 1, 0),
            NavKey::Left | NavKey::Right => (line, at),
        });
        let line = &lines[next.0];
        self.marked = Some(line[next.1.min(line.len() - 1)].tag());
        (self.moved, self.reveal) = (true, true);
        cx.notify();
    }

    /// Whether `tag` is marked.
    pub(super) fn is_lit(&self, tag: &str) -> bool {
        self.lit.as_deref() == Some(tag)
    }

    /// In the marked box: once it is drawn, the page scrolls to it, where an arrow moved the mark.
    pub(super) fn show_mark(&self, tag: &str, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let page = (self.reveal && self.is_lit(tag)).then(|| cx.weak_entity())?;
        let seen = canvas(
            move |bounds: Bounds<Pixels>, window, cx| {
                window.defer(cx, move |_, cx| {
                    let _ = page.update(cx, |page, cx| page.scroll_to(bounds, cx));
                });
            },
            |_, _, _, _| (),
        );
        Some(seen.absolute().inset_0())
    }

    fn scroll_to(&mut self, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.reveal) {
            return;
        }
        let (view, offset) = (self.scroll.bounds(), self.scroll.offset());
        let above = view.top() + ROOM - bounds.top();
        let below = bounds.bottom() + ROOM - view.bottom();
        let by = if above > px(0.0) { above } else { -below.max(px(0.0)) };
        self.scroll.set_offset(point(offset.x, (offset.y + by).min(px(0.0))));
        cx.notify();
    }
}

/// No line.
const CLEAR: Rgba = Rgba::hexa(0, 0.0);
/// What stays between the marked box and the edge of the page.
const ROOM: Pixels = px(12.0);

/// The look of a row or a card: its ground, its line and what the mouse does to it; `lit`: marked.
pub(super) fn look(lit: bool, t: &ChromeTheme) -> (Rgba, Rgba, HoverLook) {
    // The mark is what the mouse shows, kept, and a line around it.
    let over = hover_on(Some(t.bg_elev), t);
    match lit {
        true => (over, t.active_frame(), HoverLook::default()),
        false => (t.bg_elev, CLEAR, HoverLook::bg(t.bg_elev, over)),
    }
}

/// `el` with the ground and the line of a marked box, or of one that is not.
pub(super) fn drawn<E: Styled>(el: E, lit: bool, t: &ChromeTheme) -> E {
    let (ground, line, _) = look(lit, t);
    el.bg(hsla(ground)).border_1().border_color(hsla(line))
}
