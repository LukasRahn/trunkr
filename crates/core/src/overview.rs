//! The overview: every pane of every project on one wall. Where each one's tile stands, which one
//! the arrows go to, and which are found by what is typed. All of it is in the wall's own measure,
//! from its top left corner.

use std::collections::VecDeque;

use crate::layout::{Rect, Toward};

/// Between two tiles.
pub const GAP: f32 = 16.0;
/// Between two lines of tiles, where the second one has headings.
const BELOW: f32 = 20.0;
/// A group's heading over its tiles.
pub const HEAD: f32 = 32.0;
/// A tile's own head, and how high the rest is for its width.
pub const TILE_HEAD: f32 = 30.0;
const SHAPE: f32 = 0.60;
/// How wide a tile is at least and at most, and beside those that need the user.
const LEAST: f32 = 180.0;
const MOST: f32 = 600.0;
const MOST_BESIDE: f32 = 440.0;
/// The same on a wall that scrolls anyway: at least that, and as wide as its line has room.
const ROOMY: f32 = 236.0;
/// The next width that is tried.
const STEP: f32 = 4.0;

/// Tiles that stand together under one heading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group {
    pub tiles: usize,
    /// Those that need the user, the first group: larger, each on two columns and two lines, with
    /// others beside them where there is room.
    pub large: bool,
}

/// A group's heading over the tiles of one line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Head {
    pub group: usize,
    pub at: Rect,
    /// The group began elsewhere.
    pub again: bool,
}

/// Where everything of the wall stands.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wall {
    /// The tiles, group after group.
    pub tiles: Vec<Rect>,
    pub heads: Vec<Head>,
    /// How high all of it is: more than there is room scrolls.
    pub high: f32,
}

/// How high a tile `wide` px wide is.
pub fn tile_high(wide: f32) -> f32 {
    (TILE_HEAD + wide * SHAPE).round()
}

/// The wall in `room` (width and height): the tiles as large as all of them fit, in the middle.
pub fn lay_out(groups: &[Group], room: (f32, f32)) -> Wall {
    let all: usize = groups.iter().map(|group| group.tiles).sum();
    if all == 0 || room.0 < 1.0 || room.1 < 1.0 {
        return Wall::default();
    }
    let large = groups.iter().filter(|group| group.large).map(|group| group.tiles).sum::<usize>();
    let most = if large > 0 { MOST_BESIDE } else { MOST }.min(room.0);
    let steps = ((most - LEAST) / STEP).floor().max(0.0) as usize;
    let sizes = (0..=steps).map(|step| (most - step as f32 * STEP).floor());
    // A group is parted only where all of it is larger for that.
    let tries = sizes.flat_map(|wide| [false, true].map(|parts| flow(groups, room.0, wide, parts)));
    let fits = tries.into_iter().find(|(wall, _)| wall.high <= room.1);
    let (mut wall, used) = fits.unwrap_or_else(|| {
        let columns = columns_of(room.0, ROOMY);
        // Two large ones beside each other leave no hole.
        let odd = columns > 1 && columns % 2 == 1 && large > 1;
        let columns = if odd { columns + 1 } else { columns } as f32;
        flow(groups, room.0, ((room.0 + GAP) / columns - GAP).floor(), true)
    });
    // A little over the middle: that is where the eye takes the middle to be.
    let right = ((room.0 - used) / 2.0).max(0.0).floor();
    let down = ((room.1 - wall.high) * 0.44).max(0.0).floor();
    for at in wall.tiles.iter_mut().chain(wall.heads.iter_mut().map(|head| &mut head.at)) {
        at.x += right;
        at.y += down;
    }
    wall
}

/// How many tiles `wide` px wide a line of `room` px has.
fn columns_of(room: f32, wide: f32) -> usize {
    (((room + GAP) / (wide + GAP)).floor() as usize).max(1)
}

/// What is left of a group to be placed.
#[derive(Clone, Copy)]
struct Left {
    group: usize,
    /// Those of it that have their place.
    before: usize,
    tiles: usize,
}

/// Tiles of one group beside each other in a line.
struct Run {
    group: usize,
    before: usize,
    tiles: usize,
    column: usize,
    /// It goes on from another part of the wall, and says again whose it is.
    again: bool,
}

/// Takes groups off `left` and places them one after the other as words are, in at most `most`
/// lines from column `first` on, `columns` wide. One that fits in one line is never parted; one
/// that has no room in all of them ends it, or is parted if that is asked for (`parts`).
fn lines_of(
    left: &mut VecDeque<Left>,
    (first, columns): (usize, usize),
    most: usize,
    parts: bool,
) -> Vec<Vec<Run>> {
    let mut lines: Vec<Vec<Run>> = Vec::new();
    // What the last of them has left.
    let mut free = 0;
    let mut again = left.front().is_some_and(|part| part.before > 0);
    while let Some(&Left { group, mut before, mut tiles }) = left.front() {
        let new = most - lines.len();
        let fits = tiles <= free || tiles.div_ceil(columns) <= new;
        if !fits && (!parts || free + new.saturating_mul(columns) == 0) {
            break;
        }
        let mut here = if fits && tiles > free { 0 } else { free };
        while tiles > 0 {
            if here == 0 {
                if lines.len() == most {
                    break;
                }
                lines.push(Vec::new());
                here = columns;
            }
            let run = tiles.min(here);
            let column = first + columns - here;
            if let Some(line) = lines.last_mut() {
                line.push(Run { group, before, tiles: run, column, again });
            }
            (before, tiles, here, again) = (before + run, tiles - run, here - run, false);
        }
        free = here;
        if tiles > 0 {
            left[0] = Left { group, before, tiles };
            break;
        }
        left.pop_front();
    }
    lines
}

/// The wall with tiles of `wide` in lines of `room` px, all of them on the same columns, and how
/// much of that width it takes.
fn flow(groups: &[Group], room: f32, wide: f32, parts: bool) -> (Wall, f32) {
    let columns = columns_of(room, wide);
    let all = groups.iter().enumerate().filter(|(_, group)| group.tiles > 0);
    let (large, small): (Vec<_>, Vec<_>) = all.partition(|(_, group)| group.large);
    let mut left: VecDeque<Left> = small
        .iter()
        .map(|(at, group)| Left { group: *at, before: 0, tiles: group.tiles })
        .collect();
    let mut wall = Wall::default();
    let (mut y, mut used) = (0.0, 0.0f32);
    for (group, Group { tiles, .. }) in large {
        let span = columns.min(2);
        let own = wide * span as f32 + GAP * (span as f32 - 1.0);
        let in_line = columns / span;
        let mut before = 0;
        while before < *tiles {
            let run = (tiles - before).min(in_line);
            let taken = run * span;
            if before == 0 {
                let w = run as f32 * (own + GAP) - GAP;
                wall.heads.push(Head { group, at: Rect { x: 0.0, y, w, h: HEAD }, again: false });
            }
            let top = if before == 0 { y + HEAD } else { y };
            // Beside the last ones the others begin, in two lines as high as those are.
            let last = before + run == *tiles && taken < columns;
            let beside = if last { (taken, columns - taken) } else { (0, 1) };
            let lines = lines_of(&mut left, beside, if last { 2 } else { 0 }, parts);
            let from = wall.tiles.len();
            let at = |n: usize| Rect { x: n as f32 * (own + GAP), y: top, w: own, h: 0.0 };
            wall.tiles.extend((0..run).map(at));
            let foot = place(&mut wall, &lines, wide, y, &mut used);
            let high = if lines.len() == 2 { foot - top } else { tile_high(own) };
            wall.tiles[from..from + run].iter_mut().for_each(|at| at.h = high);
            used = used.max(taken as f32 * (wide + GAP) - GAP);
            y = foot.max(top + high) + GAP;
            before += run;
        }
        y += BELOW - GAP;
    }
    let lines = lines_of(&mut left, (0, columns), usize::MAX, false);
    let below = y;
    y = place(&mut wall, &lines, wide, y, &mut used);
    // Nothing came after the large ones.
    wall.high = if lines.is_empty() { below - BELOW } else { y };
    (wall, used)
}

/// `lines` with their headings from `y` on: where the last of them ends.
fn place(wall: &mut Wall, lines: &[Vec<Run>], wide: f32, mut y: f32, used: &mut f32) -> f32 {
    let mut foot = y;
    for (index, line) in lines.iter().enumerate() {
        // A line that only goes on with a group needs no heading.
        let headed = line.iter().any(|run| run.before == 0 || run.again);
        if index > 0 {
            y = foot + if headed { BELOW } else { GAP };
        }
        let top = if headed { y + HEAD } else { y };
        for run in line {
            let x = run.column as f32 * (wide + GAP);
            let all = run.tiles as f32 * (wide + GAP) - GAP;
            if headed {
                let at = Rect { x, y, w: all, h: HEAD };
                wall.heads.push(Head { group: run.group, at, again: run.before > 0 });
            }
            wall.tiles.extend((0..run.tiles).map(|n| Rect {
                x: x + n as f32 * (wide + GAP),
                y: top,
                w: wide,
                h: tile_high(wide),
            }));
            *used = used.max(x + all);
        }
        foot = top + tile_high(wide);
    }
    foot
}

fn middle(at: &Rect) -> (f32, f32) {
    (at.x + at.w / 2.0, at.y + at.h / 2.0)
}

/// The tile an arrow goes to from tile `from`: the next one there. At a line's end the first of the
/// next one, up and down the one of the nearest line that lies most over or under it. `None`: there
/// is none.
pub fn beside(tiles: &[Rect], from: usize, toward: Toward) -> Option<usize> {
    let here = tiles.get(from)?;
    let away = |at: &Rect| match toward {
        Toward::Left => here.x - (at.x + at.w),
        Toward::Right => at.x - (here.x + here.w),
        Toward::Up => here.y - (at.y + at.h),
        Toward::Down => at.y - (here.y + here.h),
    };
    let sideways = matches!(toward, Toward::Left | Toward::Right);
    let level = |at: &Rect| at.y < here.y + here.h && here.y < at.y + at.h;
    let there = |at: &Rect| away(at) >= 0.0 && (!sideways || level(at));
    let nearest = tiles.iter().filter(|at| there(at)).map(away).fold(f32::INFINITY, f32::min);
    // Tiles of one line can be of two sizes: what begins within a head of the nearest is of it.
    let line = tiles.iter().enumerate().filter(|(_, at)| there(at) && away(at) <= nearest + HEAD);
    let far = |at: &Rect| match sideways {
        true => (at.y - here.y).abs(),
        false => (middle(at).0 - middle(here).0).abs(),
    };
    let next = line.min_by(|(_, a), (_, b)| far(a).total_cmp(&far(b))).map(|(index, _)| index);
    match toward {
        Toward::Left => next.or(from.checked_sub(1)),
        Toward::Right => next.or(Some(from + 1).filter(|next| *next < tiles.len())),
        Toward::Up | Toward::Down => next,
    }
}

/// What a pane is found by.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Words {
    pub name: String,
    /// Its agent, its project and branch, its tab, its page's address and how it stands.
    pub about: Vec<String>,
}

/// How well a pane is found by what was typed; less is better.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Found {
    /// Its name begins with it.
    Name,
    InName,
    About,
    /// What it shows has it: only where nothing is found otherwise.
    Shown,
}

/// Which of `panes` have each word of `typed`, and how well. Nothing typed: `None`, all of them are
/// there. By what they show (`shows`, of the one at that index) only where no name or place has it.
pub fn find(
    panes: &[Words],
    typed: &str,
    shows: impl Fn(usize) -> String,
) -> Option<Vec<Option<Found>>> {
    let typed = typed.trim().to_lowercase();
    if typed.is_empty() {
        return None;
    }
    let words: Vec<&str> = typed.split_whitespace().collect();
    let has = |text: &str| {
        let text = text.to_lowercase();
        words.iter().map(|word| text.contains(word)).collect::<Vec<_>>()
    };
    let named = |pane: &Words| {
        let name = pane.name.to_lowercase();
        if name.starts_with(&typed) {
            return Some(Found::Name);
        }
        let in_name = has(&name);
        if in_name.iter().all(|has| *has) {
            return Some(Found::InName);
        }
        let about: Vec<Vec<bool>> = pane.about.iter().map(|text| has(text)).collect();
        let all = (0..words.len()).all(|n| in_name[n] || about.iter().any(|has| has[n]));
        all.then_some(Found::About)
    };
    let found: Vec<Option<Found>> = panes.iter().map(named).collect();
    if found.iter().any(Option::is_some) {
        return Some(found);
    }
    let shown = |index| shows(index).to_lowercase().contains(&typed).then_some(Found::Shown);
    Some((0..panes.len()).map(shown).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOM: (f32, f32) = (1536.0, 880.0);

    fn groups(tiles: &[usize]) -> Vec<Group> {
        tiles.iter().map(|&tiles| Group { tiles, large: false }).collect()
    }

    fn apart(a: &Rect, b: &Rect) -> bool {
        a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y
    }

    /// WHEN there are 1, 2, 7 or 30 panes, in a large window or a small one, some of them waiting
    /// for the user, THEN each has a tile, none lies on another or beyond the sides, and as long as
    /// they are large enough to read all are in view.
    #[test]
    fn every_pane_has_its_place() {
        let small = (936.0, 580.0);
        for room in [ROOM, small] {
            for (needs, tiles) in
                [(0, vec![1]), (0, vec![2]), (1, vec![3, 1, 2]), (3, vec![9, 1, 6, 4, 2, 5])]
            {
                let mut all = groups(&tiles);
                all.insert(0, Group { tiles: needs, large: true });
                let wall = lay_out(&all, room);
                let count = needs + tiles.iter().sum::<usize>();
                assert_eq!(wall.tiles.len(), count);
                for (index, at) in wall.tiles.iter().enumerate() {
                    assert!(at.x >= 0.0 && at.x + at.w <= room.0 + 0.5, "{at:?}");
                    assert!(at.w >= LEAST, "too small: {at:?}");
                    assert!(wall.tiles[index + 1..].iter().all(|other| apart(at, other)));
                    let heads = wall.heads.iter().all(|head| apart(&head.at, at));
                    assert!(heads, "a heading lies on {at:?}");
                }
                if count <= 7 && room == ROOM {
                    assert!(wall.high <= room.1, "{count} panes do not fit: {}", wall.high);
                }
            }
        }
    }

    /// WHEN there are two panes THEN their tiles are large and stand in the middle.
    #[test]
    fn a_few_are_large_and_in_the_middle() {
        let wall = lay_out(&groups(&[1, 1]), ROOM);
        let [a, b] = wall.tiles[..] else { panic!("{wall:?}") };
        assert_eq!((a.y, a.w), (b.y, b.w));
        assert!(a.w >= 500.0, "{a:?}");
        let (left, right) = (a.x, ROOM.0 - b.x - b.w);
        assert!((left - right).abs() <= 1.0, "{left} and {right}");
        assert_eq!(wall.heads.len(), 2);
    }

    /// WHEN panes need the user THEN they stand in front, twice as large, the others beside them and
    /// under them on the same columns, with no hole beside the large ones.
    #[test]
    fn those_that_wait_are_larger_and_in_front() {
        let within = |needs: usize, rest: &[usize], room| {
            let mut all = groups(rest);
            all.insert(0, Group { tiles: needs, large: true });
            lay_out(&all, room)
        };
        let large = |needs: usize, rest: &[usize]| within(needs, rest, ROOM);
        let wall = large(1, &[4, 2, 1, 1]);
        let (first, rest) = wall.tiles.split_first().unwrap();
        let wide = rest[0].w;
        assert_eq!(first.w, 2.0 * wide + GAP);
        let column = |at: &Rect| (at.x - first.x) / (wide + GAP);
        assert!(rest.iter().all(|at| at.w == wide && column(at).fract() == 0.0), "{wall:?}");
        // What stands beside it ends where it ends.
        let beside: Vec<&Rect> = rest.iter().filter(|at| at.y < first.y + first.h).collect();
        assert_eq!(beside[0].y, first.y);
        assert_eq!(beside.last().unwrap().y + beside[0].h, first.y + first.h);
        // Alone it is large all the same, and one beside it is no reason to grow.
        assert!(large(1, &[]).tiles[0].w > 800.0);
        let two = large(1, &[1]).tiles;
        assert!(two[1].x > two[0].x + two[0].w && two[1].h < two[0].h * 0.6);
        // A group that is parted says again whose it is.
        assert!(!large(1, &[4, 2, 1, 1]).heads.iter().any(|head| head.again));
        let wall = within(1, &[7], (936.0, 578.0));
        assert!(wall.heads.iter().any(|head| head.again), "{wall:?}");
    }

    /// WHEN a group is longer than a line THEN it goes on in the next one, and says once who it is.
    #[test]
    fn a_long_group_goes_on() {
        let wall = lay_out(&groups(&[14]), (1000.0, 700.0));
        let lines: std::collections::BTreeSet<i32> =
            wall.tiles.iter().map(|at| at.y as i32).collect();
        assert!(lines.len() > 1);
        assert_eq!(wall.heads.len(), 1, "{:?}", wall.heads);
        assert!(!wall.heads[0].again);
    }

    /// WHEN an arrow is pressed THEN it goes to what lies there, and at a line's end to the next.
    #[test]
    fn the_arrows_go_where_they_point() {
        let at = |x: f32, y: f32, w: f32| Rect { x, y, w, h: 100.0 };
        // Two large ones, then lines of three and of one.
        let tiles = [
            at(0.0, 0.0, 300.0),
            at(320.0, 0.0, 300.0),
            at(0.0, 140.0, 190.0),
            at(210.0, 140.0, 190.0),
            at(420.0, 140.0, 190.0),
            at(0.0, 280.0, 190.0),
        ];
        assert_eq!(beside(&tiles, 0, Toward::Right), Some(1));
        assert_eq!(beside(&tiles, 1, Toward::Right), Some(2));
        assert_eq!(beside(&tiles, 0, Toward::Left), None);
        assert_eq!(beside(&tiles, 1, Toward::Down), Some(4));
        assert_eq!(beside(&tiles, 0, Toward::Down), Some(2));
        assert_eq!(beside(&tiles, 4, Toward::Up), Some(1));
        assert_eq!(beside(&tiles, 4, Toward::Down), Some(5));
        assert_eq!(beside(&tiles, 5, Toward::Down), None);
        assert_eq!(beside(&tiles, 9, Toward::Up), None);
        // One large, two lines beside it, and one line under them.
        let tiles = [
            Rect { x: 0.0, y: 0.0, w: 300.0, h: 220.0 },
            at(320.0, 0.0, 140.0),
            at(480.0, 0.0, 140.0),
            at(320.0, 120.0, 140.0),
            at(0.0, 250.0, 140.0),
        ];
        assert_eq!(beside(&tiles, 0, Toward::Right), Some(1));
        assert_eq!(beside(&tiles, 3, Toward::Left), Some(0));
        assert_eq!(beside(&tiles, 2, Toward::Right), Some(3));
        assert_eq!(beside(&tiles, 3, Toward::Right), Some(4));
        assert_eq!(beside(&tiles, 0, Toward::Down), Some(4));
        assert_eq!(beside(&tiles, 4, Toward::Up), Some(0));
        assert_eq!(beside(&tiles, 4, Toward::Left), Some(3));
    }

    /// WHEN something is typed THEN names come before places, and what a pane shows counts only
    /// where nothing else has it.
    #[test]
    fn what_is_typed_finds_names_first() {
        let pane = |name: &str, about: &[&str]| Words {
            name: name.into(),
            about: about.iter().map(|s| (*s).to_owned()).collect(),
        };
        let panes = [
            pane("Checkout page", &["Claude Code", "shop · fix/header"]),
            pane("server", &["Terminal", "shop · main"]),
            pane("Fix the checkout", &["Codex", "app · main"]),
        ];
        let shows = |index: usize| ["error in the shop", "Listening on 5173", ""][index].to_owned();
        let found = |typed: &str| find(&panes, typed, shows).expect("nothing typed");
        assert_eq!(find(&panes, "  ", shows), None);
        assert_eq!(found("CHECK"), [Some(Found::Name), None, Some(Found::InName)]);
        assert_eq!(found("shop"), [Some(Found::About), Some(Found::About), None]);
        assert_eq!(found("codex main"), [None, None, Some(Found::About)]);
        assert_eq!(found("server shop"), [None, Some(Found::About), None]);
        assert_eq!(found("5173"), [None, Some(Found::Shown), None]);
        assert_eq!(found("nothing like it"), [None, None, None]);
    }
}
