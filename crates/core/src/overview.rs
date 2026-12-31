//! The overview: every pane of every project on one wall. Where each one's tile stands, which one
//! the arrows go to, and which are found by what is typed. All of it is in the wall's own measure,
//! from its top left corner.

use crate::layout::{Rect, Toward};

/// Between two tiles, and between two groups in one line.
pub const GAP: f32 = 14.0;
pub const APART: f32 = 34.0;
/// Between two lines of tiles, a heading over the second one or none.
const BELOW: f32 = 26.0;
/// A group's heading over its tiles.
pub const HEAD: f32 = 30.0;
/// A tile's own head, and how high the rest is for its width.
pub const TILE_HEAD: f32 = 30.0;
const SHAPE: f32 = 0.60;
/// How wide a tile is at least and at most, and on a wall that scrolls anyway.
const LEAST: f32 = 188.0;
const MOST: f32 = 600.0;
const ROOMY: f32 = 236.0;
/// The tiles of those that need the user, against the others, and at most.
const LARGE: f32 = 1.5;
const LARGE_MOST: f32 = 680.0;
/// The next width that is tried.
const STEP: f32 = 4.0;

/// Tiles that stand together under one heading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group {
    pub tiles: usize,
    /// Those that need the user: larger, and in lines of their own.
    pub large: bool,
}

/// A group's heading over the tiles of one line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Head {
    pub group: usize,
    pub at: Rect,
    /// The group began in a line before.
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
    let most = MOST.min(room.0);
    let steps = ((most - LEAST) / STEP).floor().max(0.0) as usize;
    let sizes = (0..=steps).map(|step| (most - step as f32 * STEP).floor());
    let fits = sizes.map(|wide| flow(groups, room.0, wide)).find(|(wall, _)| wall.high <= room.1);
    let (mut wall, used) = fits.unwrap_or_else(|| flow(groups, room.0, ROOMY.min(room.0)));
    // A little over the middle: that is where the eye takes the middle to be.
    let right = ((room.0 - used) / 2.0).max(0.0).floor();
    let down = ((room.1 - wall.high) * 0.44).max(0.0).floor();
    for at in wall.tiles.iter_mut().chain(wall.heads.iter_mut().map(|head| &mut head.at)) {
        at.x += right;
        at.y += down;
    }
    wall
}

/// Tiles of one group beside each other in a line.
struct Run {
    group: usize,
    /// Those of the group that stand in lines before.
    before: usize,
    tiles: usize,
    x: f32,
    wide: f32,
}

/// The groups one after the other as words are, in lines of `room` px and tiles of `wide`, and how
/// much of the lines' width is taken. A group that fits in one line is never parted.
fn flow(groups: &[Group], room: f32, wide: f32) -> (Wall, f32) {
    let mut lines: Vec<Vec<Run>> = Vec::new();
    let mut x = 0.0;
    let mut alone = true;
    for (index, group) in groups.iter().enumerate().filter(|(_, group)| group.tiles > 0) {
        let own = if group.large { (wide * LARGE).min(LARGE_MOST).min(room) } else { wide };
        let wide = own.floor();
        let taken = |tiles: usize| tiles as f32 * (wide + GAP) - GAP;
        let in_line = (((room + GAP) / (wide + GAP)).floor() as usize).max(1);
        // Those that need the user stand by themselves.
        let after = if alone || group.large { None } else { Some(x + APART) };
        let after = after.filter(|x| x + taken(group.tiles) <= room);
        let mut before = 0;
        while before < group.tiles {
            let tiles = (group.tiles - before).min(in_line);
            let at = match after {
                Some(at) => at,
                None => {
                    lines.push(Vec::new());
                    0.0
                }
            };
            let Some(line) = lines.last_mut() else { break };
            line.push(Run { group: index, before, tiles, x: at, wide });
            x = at + taken(tiles);
            before += tiles;
        }
        alone = group.large;
    }
    let mut wall = Wall::default();
    let (mut y, mut used) = (0.0, 0.0f32);
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            y += if line[0].before > 0 && line.len() == 1 { GAP } else { BELOW };
        }
        // A line that only goes on with a group needs no heading.
        let headed = line.iter().any(|run| run.before == 0);
        let top = if headed { y + HEAD } else { y };
        let mut high = 0.0f32;
        for run in line {
            let all = run.tiles as f32 * (run.wide + GAP) - GAP;
            if headed {
                let at = Rect { x: run.x, y, w: all, h: HEAD };
                wall.heads.push(Head { group: run.group, at, again: run.before > 0 });
            }
            let tile = tile_high(run.wide);
            wall.tiles.extend((0..run.tiles).map(|n| Rect {
                x: run.x + n as f32 * (run.wide + GAP),
                y: top,
                w: run.wide,
                h: tile,
            }));
            high = high.max(tile);
            used = used.max(run.x + all);
        }
        y = top + high;
    }
    wall.high = y;
    (wall, used)
}

fn middle(at: &Rect) -> (f32, f32) {
    (at.x + at.w / 2.0, at.y + at.h / 2.0)
}

/// The tile an arrow goes to from tile `from`: the next one in the line, and at its end the first
/// of the next line; up and down the one of the nearest line that lies most over or under it.
/// `None`: there is none.
pub fn beside(tiles: &[Rect], from: usize, toward: Toward) -> Option<usize> {
    let here = tiles.get(from)?;
    match toward {
        Toward::Left => return from.checked_sub(1),
        Toward::Right => return Some(from + 1).filter(|next| *next < tiles.len()),
        Toward::Up | Toward::Down => {}
    }
    let down = toward == Toward::Down;
    let away = |at: &Rect| {
        let gap = if down { at.y - (here.y + here.h) } else { here.y - (at.y + at.h) };
        (gap >= 0.0).then_some(gap)
    };
    let nearest = tiles.iter().filter_map(away).fold(f32::INFINITY, f32::min);
    let across = |at: &Rect| (middle(at).0 - middle(here).0).abs();
    // Tiles of one line can be of two sizes: what begins within a head of the nearest is of it.
    let in_line = |at: &Rect| away(at).is_some_and(|gap| gap <= nearest + HEAD);
    let line = tiles.iter().enumerate().filter(|(_, at)| in_line(at));
    line.min_by(|(_, a), (_, b)| across(a).total_cmp(&across(b))).map(|(index, _)| index)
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

    /// WHEN panes need the user THEN they stand in front of all others, larger.
    #[test]
    fn those_that_wait_are_larger_and_in_front() {
        let mut all = groups(&[4, 3]);
        all.insert(0, Group { tiles: 2, large: true });
        let wall = lay_out(&all, ROOM);
        let foot = wall.tiles[1].y + wall.tiles[1].h;
        assert!(wall.tiles[2..].iter().all(|at| at.y > foot && at.w < wall.tiles[0].w));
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
