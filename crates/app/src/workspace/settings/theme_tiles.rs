//! The themes as tiles, each a small window of its own (`theme_window`): the tile, which the
//! introduction shows too, and Settings' Theme with its groups. A theme's day and night side stand
//! beside each other as one tile, each half its own to pick. They have one focus between them: the
//! arrows go from half to half and from tile to tile, Enter takes the one they are at.

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, Context, Corners, Div, KeyDownEvent, Pixels, SharedString,
    Stateful, Window, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::theme_ours::{DARK, DUOS, LIGHT};
use trunkr_ui::{
    Button, RowKey, Size, Tip, chrome, cut_text, focus_visible, hsla, list_ring, typeahead_char,
};

use super::SettingsPanel;
use super::appearance::{ThemePick, ThemeRows, group_of, other_side, short, theme_rows, use_theme};
use super::rows::spot;
use super::theme_lift::{Lift, Side, light_of};
use super::theme_window::{LittleWindow, Look, look_of};
use crate::icons::{self, icon};
use crate::{theme_system, theme_wave};

/// The groups, in their order.
const GROUPS: [&str; 4] = ["Day and night", "Dark", "Light", "Your theme files"];
/// The group of the user's own files, and how many of them show before "Show all".
pub(super) const OWN: usize = 3;
pub(super) const OWN_SHOWN: usize = 10;

/// Where the tile of the theme a search found is drawn.
const FOUND: &str = "set-theme-found";

/// The height of a tile's picture.
const TILE_H: f32 = 68.0;
/// The width Settings' tiles do not go under, and the gap between them.
const TILE_W: f32 = 96.0;
const GAP: f32 = tokens::SPACE_SM;

/// What stands under one name: a theme, or its day and its night side beside each other, which are
/// two rows of the list.
pub(super) struct Unit {
    pub(super) title: SharedString,
    /// What a shipped one is of.
    tip: Option<&'static str>,
    /// Its colours, for the search.
    pub(super) words: &'static str,
    /// The rows it is of.
    pub(super) rows: Range<usize>,
}

/// `rows` as they stand under their names.
pub(super) fn units(rows: &[(SharedString, ThemePick)], cx: &App) -> Vec<Unit> {
    let mut units = Vec::new();
    let mut at = 0;
    while let Some((name, pick)) = rows.get(at) {
        let night =
            rows.get(at + 1).filter(|(_, next)| other_side(pick, cx).as_ref() == Some(next));
        let (duo, words) = match pick {
            ThemePick::File(id) => (DUOS.iter().find(|duo| duo.day.0 == id), ""),
            ThemePick::Builtin(theme) => {
                let known = DARK.iter().chain(&LIGHT).find(|(id, _)| id == theme);
                (None, known.map_or("", |(_, words)| *words))
            }
        };
        let title = match (duo, night) {
            (Some(duo), _) => duo.name.into(),
            (None, Some((night, _))) => shared_name(name, night),
            (None, None) => short(name, group_of(pick, cx)),
        };
        let end = at + 1 + usize::from(night.is_some());
        let words = duo.map_or(words, |duo| duo.colours);
        units.push(Unit { title, tip: duo.map(|duo| duo.tip), words, rows: at..end });
        at = end;
    }
    units
}

/// One name for a day and a night of the user's own: what both begin with, else both.
fn shared_name(day: &str, night: &str) -> SharedString {
    let same = day.split_whitespace().zip(night.split_whitespace()).take_while(|(a, b)| a == b);
    let same: Vec<&str> = same.map(|(word, _)| word).collect();
    let name = if same.is_empty() { format!("{day} / {night}") } else { same.join(" ") };
    name.into()
}

/// The corners a picture of a tile has: all of them, or those at the outer side of a pair.
fn rounded(left: bool, right: bool) -> Corners<Pixels> {
    let round = |here: bool| if here { trunkr_ui::rpx(tokens::RADIUS_SM) } else { px(0.0) };
    Corners {
        top_left: round(left),
        bottom_left: round(left),
        top_right: round(right),
        bottom_right: round(right),
    }
}

pub(super) fn with_corners<E: Styled>(el: E, c: Corners<Pixels>) -> E {
    el.rounded_tl(c.top_left)
        .rounded_tr(c.top_right)
        .rounded_bl(c.bottom_left)
        .rounded_br(c.bottom_right)
}

/// Takes a theme that was clicked.
pub(in crate::workspace) type Take = Rc<dyn Fn(ThemePick, &mut App)>;

/// Themes to pick from, and how they stand.
pub(in crate::workspace) struct Shelf<'a> {
    pub(in crate::workspace) id: &'static str,
    pub(in crate::workspace) rows: &'a ThemeRows,
    /// How many of the rows show.
    pub(in crate::workspace) shown: usize,
    /// How many tiles beside each other.
    pub(in crate::workspace) columns: usize,
    /// For a click on a tile's name.
    pub(in crate::workspace) take: Take,
}

/// The themes of `shelf` as tiles under their groups' titles. `dress` makes the small window of a row
/// pressable.
pub(in crate::workspace) fn theme_groups(
    shelf: &Shelf,
    dress: impl Fn(usize, Stateful<Div>) -> AnyElement,
    t: &ChromeTheme,
    cx: &mut App,
) -> Vec<Div> {
    let mut groups = GROUPS.map(|_| Vec::new());
    let rows = &shelf.rows.0;
    let follow = theme_system::follow(cx);
    let next = follow.and_then(|f| rows.iter().position(|(_, pick)| pick == f.next()));
    for unit in units(&rows[..shelf.shown], cx) {
        let group = group_of(&rows[unit.rows.start].1, cx);
        groups[group].push(theme_tile(shelf, &unit, next, &dress, t, cx));
    }
    let groups = GROUPS.into_iter().zip(groups).filter(|(_, tiles)| !tiles.is_empty());
    let groups = groups.map(|(title, tiles)| {
        let title = div()
            .pb(px(tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
            .child(title);
        let tiles = div()
            .grid()
            .grid_cols(shelf.columns as u16)
            .gap_x(px(GAP))
            .gap_y(px(tokens::SPACE_MD))
            .children(tiles);
        div().child(title).child(tiles)
    });
    groups.collect()
}

/// The side of `unit` that is like what the window shows, the day or the night; its one row.
fn like_window(unit: &Unit, cx: &App) -> usize {
    unit.rows.start + usize::from(unit.rows.len() > 1 && !chrome(cx).is_light())
}

/// The tile of `unit`, one or two columns wide: the small window of each of its themes over their
/// name, which takes the side that is like the window. Row `next` comes when the system turns.
fn theme_tile(
    shelf: &Shelf,
    unit: &Unit,
    next: Option<usize>,
    dress: &impl Fn(usize, Stateful<Div>) -> AnyElement,
    t: &ChromeTheme,
    cx: &mut App,
) -> Div {
    let (id, (rows, now)) = (shelf.id, shelf.rows);
    let sides = unit
        .rows
        .clone()
        .filter_map(|i| {
            let (name, pick) = &rows[i];
            let look = look_of(pick, cx)?;
            let corners = rounded(i == unit.rows.start, i + 1 == unit.rows.end);
            let light = light_of(&look.palette.chrome, t);
            let turns = (next == Some(i)).then(|| match look.palette.chrome.is_light() {
                true => (icons::SUN, "Shows when your computer turns light"),
                false => (icons::MOON, "Shows when your computer turns dark"),
            });
            let lines = [Some(name.as_ref()), unit.tip, turns.map(|(_, says)| says)];
            let says =
                SharedString::from(lines.into_iter().flatten().collect::<Vec<_>>().join("\n"));
            let mark =
                if i == *now { Some(Mark::On) } else { turns.map(|(sign, _)| Mark::Next(sign)) };
            let picture = dress(i, picture(id, i, look, corners, mark, t));
            let tip = Tip::new((SharedString::from(format!("{id}-tip")), i), says, picture);
            Some(Side { window: tip.into_any_element(), light, corners })
        })
        .collect();
    let lift = Lift { id: format!("{id}-lift-{}", unit.rows.start).into(), sides };
    let on = unit.rows.contains(now);
    let at = unit.rows.start;
    let (take, named) = (shelf.take.clone(), rows[like_window(unit, cx)].1.clone());
    div().min_w(px(0.0)).when(unit.rows.len() > 1, |d| d.col_span(2)).child(lift).child(
        div()
            .id((SharedString::from(format!("{id}-named")), at))
            .debug_selector(move || format!("{id}-named-{at}"))
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                theme_wave::is_pressed(window, cx);
                take(named.clone(), cx);
            })
            .pt(px(6.0))
            .px(px(2.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(if on { t.text } else { t.text_dim }))
            .child(cut_text((SharedString::from(format!("{id}-name")), at), unit.title.clone())),
    )
}

/// What a tile's small window is marked with.
enum Mark {
    /// The theme in use.
    On,
    /// The one that comes when the system turns, with its sign: a sun or a moon.
    Next(&'static [u8]),
}

/// The small window of a theme.
fn picture(
    id: &'static str,
    i: usize,
    look: Rc<Look>,
    corners: Corners<Pixels>,
    mark: Option<Mark>,
    t: &ChromeTheme,
) -> Stateful<Div> {
    let group = SharedString::from(format!("{id}-{i}"));
    let lit = hsla(t.text.with_alpha(0.5));
    let around = || with_corners(div().absolute().inset_0(), corners);
    let edge = around().border_1().border_color(hsla(t.border));
    let c = look.palette.chrome;
    let sign = |name: &'static str, sign: &'static [u8], bg: Rgba, ink: Rgba| {
        div()
            .debug_selector(move || format!("{id}-{i}-{name}"))
            .absolute()
            .right(px(6.0))
            .bottom(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .size(px(16.0))
            .rounded_full()
            .bg(hsla(bg))
            .child(icon(sign, 11.0).text_color(hsla(ink)))
    };
    let mark = mark.map(|mark| match mark {
        Mark::On => {
            // Two lines, so it shows on a light and on a dark one.
            let ring = around().border_2().border_color(hsla(t.text));
            let ring = ring.child(div().absolute().inset_0().border_1().border_color(hsla(t.bg)));
            around().child(ring).child(sign("on", icons::CHECK, c.accent, c.accent_contrast))
        }
        Mark::Next(of) => around().child(sign("next", of, c.bg_elev, c.text)),
    });
    div()
        .id((id, i))
        .debug_selector(move || format!("{id}-{i}"))
        .group(group.clone())
        .relative()
        .w_full()
        .h(px(TILE_H))
        .cursor_pointer()
        .child(LittleWindow {
            id: (SharedString::from(format!("{id}-window")), i).into(),
            look,
            corners,
        })
        .child(edge.group_hover(group, move |s| s.border_color(lit)))
        .children(mark)
}

/// How many tiles stand beside each other in `width`: as many as go in pairs.
pub(in crate::workspace) fn columns(width: f32) -> usize {
    (((width + GAP) / (TILE_W + GAP)) as usize / 2 * 2).max(2)
}

/// The tiles line by line: each of the groups begins a new one.
fn lines(groups: &[usize], columns: usize) -> Vec<Range<usize>> {
    let mut lines: Vec<Range<usize>> = Vec::new();
    for (i, group) in groups.iter().enumerate() {
        match lines.last_mut().filter(|l| l.len() < columns && groups[l.start] == *group) {
            Some(line) => line.end = i + 1,
            None => lines.push(i..i + 1),
        }
    }
    lines
}

/// The tile `key` goes to from tile `at`; at an edge it stays. `None` for a key that goes to none.
fn step(key: RowKey, at: usize, lines: &[Range<usize>]) -> Option<usize> {
    let last = lines.last()?.end - 1;
    let line = lines.iter().position(|line| line.contains(&at))?;
    let into = |to: &Range<usize>| (to.start + at - lines[line].start).min(to.end - 1);
    Some(match key {
        RowKey::Out => at.saturating_sub(1),
        RowKey::In => (at + 1).min(last),
        RowKey::Up => line.checked_sub(1).map_or(at, |up| into(&lines[up])),
        RowKey::Down => lines.get(line + 1).map_or(at, into),
        RowKey::First => 0,
        RowKey::Last => last,
        _ => return None,
    })
}

/// The first of the user's own files among `rows`.
fn first_own(rows: &ThemeRows, cx: &App) -> usize {
    rows.0.iter().position(|(_, pick)| group_of(pick, cx) == OWN).unwrap_or(rows.0.len())
}

impl SettingsPanel {
    /// How many of `rows` show: of many files of the user's own only the first, unless the one in
    /// use is further down or all were asked for.
    fn themes_shown(&self, rows: &ThemeRows, cx: &App) -> usize {
        let few = first_own(rows, cx) + OWN_SHOWN;
        if self.all_themes || rows.1 >= few { rows.0.len() } else { few.min(rows.0.len()) }
    }

    /// The tile the keys are at: the one in use until they went elsewhere, of the first `shown`.
    fn theme_at(&self, rows: &ThemeRows, shown: usize) -> usize {
        let at = self.theme_key.as_ref();
        at.and_then(|at| rows.0[..shown].iter().position(|(_, pick)| pick == at)).unwrap_or(rows.1)
    }

    /// The search found the theme called `name`: its tile is what it leads to, of a day and a night
    /// the side that is like what the window shows.
    pub(super) fn found_theme(&mut self, name: &str, cx: &App) -> Option<&'static str> {
        self.all_themes = true;
        let rows = theme_rows(cx).0;
        let unit = units(&rows, cx).into_iter().find(|unit| unit.title.as_ref() == name)?;
        let pick = rows[like_window(&unit, cx)].1.clone();
        self.theme_key = Some(pick.clone());
        self.theme_found = Some(pick);
        Some(FOUND)
    }

    pub(super) fn pick_theme(&mut self, pick: ThemePick, cx: &mut Context<Self>) {
        // What shows now stays, also once the one in use is no longer far down.
        let rows = theme_rows(cx);
        self.all_themes |= self.themes_shown(&rows, cx) == rows.0.len();
        self.theme_key = None;
        use_theme(pick, &self.workspace, cx);
        cx.notify();
    }

    /// Every file of the user's own shows, and the keys go on at the first that was not there.
    pub(super) fn show_all_themes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = theme_rows(cx);
        let next = rows.0.get(self.themes_shown(&rows, cx));
        self.theme_key = next.map(|(_, pick)| pick.clone());
        self.all_themes = true;
        window.focus(&self.themes, cx);
        cx.notify();
    }

    fn theme_keys(&mut self, e: &KeyDownEvent, columns: usize, cx: &mut Context<Self>) {
        let rows = theme_rows(cx);
        let shown = self.themes_shown(&rows, cx);
        let at = self.theme_at(&rows, shown);
        let Some(key) = RowKey::of(&e.keystroke) else {
            // A letter goes to the next theme that begins with it, one that is folded away too.
            let Some(letter) = typeahead_char(&e.keystroke) else { return };
            cx.stop_propagation();
            let names: Vec<&str> = rows.0.iter().map(|(name, _)| name.as_ref()).collect();
            let now = trunkr_ui::mono_ms();
            if let Some(to) = self.theme_typed.key(letter, now, &names, Some(at)) {
                self.all_themes |= to >= shown;
                self.theme_key = Some(rows.0[to].1.clone());
                cx.notify();
            }
            return;
        };
        if key == RowKey::Open {
            cx.stop_propagation();
            theme_wave::comes_from(theme_wave::Origin::Middle, cx);
            return self.pick_theme(rows.0[at].1.clone(), cx);
        }
        let groups: Vec<usize> =
            rows.0[..shown].iter().map(|(_, pick)| group_of(pick, cx)).collect();
        if let Some(to) = step(key, at, &lines(&groups, columns)) {
            cx.stop_propagation();
            self.theme_key = Some(rows.0[to].1.clone());
            cx.notify();
        }
    }

    /// Every theme in its group. `width` is the card's.
    pub(super) fn render_themes(
        &self,
        width: f32,
        window: &Window,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = theme_rows(cx);
        let columns = columns(width - 2.0 * tokens::SPACE_MD);
        let shown = self.themes_shown(&rows, cx);
        let keys = self.theme_at(&rows, shown);
        let ringed = focus_visible(&self.themes, window);
        let me = cx.weak_entity();
        let take: Take = Rc::new(move |pick, cx| {
            let _ = me.update(cx, |this, cx| this.pick_theme(pick, cx));
        });
        let dress = |i: usize, picture: Stateful<Div>| {
            let (pick, take) = (rows.0[i].1.clone(), take.clone());
            let found = self.theme_found.as_ref() == Some(&pick);
            let press = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                theme_wave::is_pressed(window, cx);
                take(pick.clone(), cx);
            };
            let picture = picture
                .on_click(press)
                .when(ringed && i == keys, |d| d.child(list_ring(i, tokens::RADIUS_SM, t)));
            if found { spot(FOUND, picture) } else { picture.into_any_element() }
        };
        let shelf = Shelf { id: "set-theme", rows: &rows, shown, columns, take: take.clone() };
        let groups = theme_groups(&shelf, dress, t, cx);
        let tiles = div()
            .track_focus(&self.themes)
            .on_key_down(cx.listener(move |this, e, _, cx| this.theme_keys(e, columns, cx)))
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_LG))
            .p(px(tokens::SPACE_MD))
            .children(groups);
        let all = (shown < rows.0.len()).then(|| {
            let own = rows.0.len() - first_own(&rows, cx);
            let all = Button::new("set-theme-all", format!("Show all {own}"))
                .size(Size::Compact)
                .on_press(cx.listener(|this, _, window, cx| this.show_all_themes(window, cx)));
            div().flex().px(px(tokens::SPACE_LG)).pb(px(tokens::SPACE_MD)).child(all)
        });
        spot("set-theme", div().child(tiles).children(all))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arrows_go_by_line_and_column() {
        // Five dark ones, two light ones, one own, three beside each other.
        let lines = lines(&[0, 0, 0, 0, 0, 1, 1, 2], 3);
        assert_eq!(lines, [0..3, 3..5, 5..7, 7..8]);
        let to = |key, at| step(key, at, &lines);
        assert_eq!((to(RowKey::Down, 1), to(RowKey::Down, 2)), (Some(4), Some(4)));
        assert_eq!((to(RowKey::Down, 6), to(RowKey::Up, 6)), (Some(7), Some(4)));
        assert_eq!((to(RowKey::In, 4), to(RowKey::Out, 5)), (Some(5), Some(4)));
        // At the edges they stay.
        assert_eq!((to(RowKey::Up, 1), to(RowKey::Down, 7)), (Some(1), Some(7)));
        assert_eq!((to(RowKey::Out, 0), to(RowKey::In, 7)), (Some(0), Some(7)));
        assert_eq!((to(RowKey::First, 4), to(RowKey::Last, 4)), (Some(0), Some(7)));
        assert_eq!((to(RowKey::PageDown, 0), to(RowKey::Leave, 0)), (None, None));
    }

    #[test]
    fn as_many_columns_as_fit() {
        // Always pairs: a day never stands in one line and its night in the next.
        assert_eq!((columns(696.0), columns(366.0), columns(20.0)), (6, 2, 2));
        assert_eq!(columns(4.0 * TILE_W + 3.0 * GAP), 4);
    }

    #[test]
    fn a_pair_of_the_users_own_has_one_name() {
        assert_eq!(shared_name("Harbour Day", "Harbour Night"), "Harbour");
        assert_eq!(shared_name("Old Town light", "Old Town dark"), "Old Town");
        assert_eq!(shared_name("Dawn", "Dusk"), "Dawn / Dusk");
    }
}
