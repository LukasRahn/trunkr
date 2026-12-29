//! The themes as tiles, each a small window in its colours: the tile, which the introduction shows
//! too, and Settings' Theme with its groups. They have one focus between them: the arrows go from
//! tile to tile, Enter takes the one they are at.

use std::ops::Range;

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, KeyDownEvent, SharedString, Stateful, Window, div,
    prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::theme_file::Palette;
use trunkr_ui::{Button, RowKey, Size, cut_text, focus_visible, hsla, list_ring, typeahead_char};

use super::SettingsPanel;
use super::appearance::{ThemePick, ThemeRows, colours, group_of, short, theme_rows, use_theme};
use super::rows::spot;
use crate::icons::{self, icon};

/// The groups, in their order.
const GROUPS: [&str; 3] = ["Dark", "Light", "Your theme files"];
/// The group of the user's own files, and how many of them show before "Show all".
const OWN: usize = 2;
pub(super) const OWN_SHOWN: usize = 10;

/// Where the tile of the theme a search found is drawn.
const FOUND: &str = "set-theme-found";

/// The height of a tile's picture.
const TILE_H: f32 = 58.0;
/// The width Settings' tiles do not go under, and the gap between them.
const TILE_W: f32 = 112.0;
const GAP: f32 = tokens::SPACE_SM;

/// Tile `i` of `id`: a theme's small window over its name, `on` for the one in use.
pub(in crate::workspace) fn theme_tile(
    id: &'static str,
    i: usize,
    name: SharedString,
    palette: &Palette,
    on: bool,
    t: &ChromeTheme,
) -> Stateful<Div> {
    let line = if on { t.ring() } else { t.border };
    div()
        .id((id, i))
        .debug_selector(move || format!("{id}-{i}"))
        .p(px(4.0))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
        .hover(|s| s.bg(hsla(t.hover)))
        .child(
            div()
                .relative()
                .h(px(TILE_H))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
                .overflow_hidden()
                .border_2()
                .border_color(hsla(line))
                .child(little_window(palette))
                .children(on.then(|| {
                    let ink = hsla(palette.chrome.text);
                    let check = icon(icons::CHECK, 14.0).text_color(ink);
                    let check = check.debug_selector(move || format!("{id}-{i}-on"));
                    div().absolute().right(px(6.0)).bottom(px(5.0)).child(check)
                })),
        )
        .child(
            div()
                .mt(px(6.0))
                .px(px(2.0))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(if on { t.text } else { t.text_dim }))
                .child(cut_text((SharedString::from(format!("{id}-name")), i), name)),
        )
}

/// `palette` as a window with a sidebar and a terminal in it.
fn little_window(palette: &Palette) -> Div {
    let (c, term) = (&palette.chrome, &palette.terminal);
    let bar = |w: f32, colour: gpui::Hsla| {
        div().h(px(4.0)).w(px(w)).rounded(trunkr_ui::rpx(2.0)).bg(colour)
    };
    let ink = |colour: trunkr_core::palette::Rgb| hsla(Rgba::hex(colour.to_hex()));
    let side = div()
        .flex_none()
        .w(px(34.0))
        .p(px(6.0))
        .flex()
        .flex_col()
        .gap(px(5.0))
        .rounded(trunkr_ui::rpx(4.0))
        .bg(hsla(c.bg))
        .child(bar(20.0, hsla(c.text)))
        .child(bar(14.0, hsla(c.text_faint)))
        .child(bar(18.0, hsla(c.text_faint)));
    let pane = div()
        .flex_1()
        .p(px(7.0))
        .flex()
        .flex_col()
        .gap(px(5.0))
        .rounded(trunkr_ui::rpx(4.0))
        .bg(ink(term.background))
        .child(
            div()
                .flex()
                .gap(px(4.0))
                .child(bar(12.0, ink(term.ansi[2])))
                .child(bar(26.0, ink(term.foreground))),
        )
        .child(bar(38.0, ink(term.ansi[4])))
        .child(bar(24.0, ink(term.ansi[3])))
        .child(bar(32.0, ink(term.ansi[5])))
        .child(bar(6.0, hsla(c.accent)));
    div()
        .size_full()
        .flex()
        .gap(px(4.0))
        .p(px(5.0))
        // Inside the frame's corners, which cut nothing off.
        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM - 2.0))
        .bg(hsla(c.ground))
        .child(side)
        .child(pane)
}

/// How many tiles stand beside each other in `width`.
fn columns(width: f32) -> usize {
    (((width + GAP) / (TILE_W + GAP)) as usize).max(1)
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

    /// The search found the theme called `name`: its tile is what it leads to.
    pub(super) fn found_theme(&mut self, name: &str, cx: &App) -> Option<&'static str> {
        self.all_themes = true;
        let rows = theme_rows(cx).0;
        let (_, pick) = rows.into_iter().find(|(theme, _)| theme.as_ref() == name)?;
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
        let mut groups = GROUPS.map(|_| Vec::new());
        for (i, (name, pick)) in rows.0[..shown].iter().enumerate() {
            let Some(palette) = colours(pick, cx) else { continue };
            let (group, pick) = (group_of(pick, cx), pick.clone());
            let found = self.theme_found.as_ref() == Some(&pick);
            let press = cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.pick_theme(pick.clone(), cx);
            });
            let tile = theme_tile("set-theme", i, short(name, group), &palette, i == rows.1, t)
                .relative()
                .min_w(px(0.0))
                .cursor_pointer()
                .on_click(press)
                .when(ringed && i == keys, |d| d.child(list_ring(i, tokens::RADIUS_MD, t)));
            groups[group].push(if found { spot(FOUND, tile) } else { tile.into_any_element() });
        }
        let groups = GROUPS.into_iter().zip(groups).filter(|(_, tiles)| !tiles.is_empty());
        let groups = groups.map(|(title, tiles)| {
            let title = div()
                .px(px(4.0))
                .pb(px(tokens::SPACE_XS))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .child(title);
            let tiles = div().grid().grid_cols(columns as u16).gap(px(GAP)).children(tiles);
            div().child(title).child(tiles)
        });
        let tiles = div()
            .track_focus(&self.themes)
            .on_key_down(cx.listener(move |this, e, _, cx| this.theme_keys(e, columns, cx)))
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_MD))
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
        assert_eq!((columns(696.0), columns(366.0), columns(20.0)), (5, 3, 1));
        assert_eq!(columns(3.0 * TILE_W + 2.0 * GAP), 3);
    }
}
