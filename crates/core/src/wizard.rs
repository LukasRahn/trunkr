//! The page that makes a saved tab, UI-free: each pane's picks, a group of servers laid over the
//! grid, what the picks turn into, and a saved tab's panes as its commands are edited.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::layout::{Rect, leaves_in};
use crate::ssh::{self, SshRef, Target};
use crate::tree::{Node, id_of};
use crate::window_layout::{is_block_leaf, pane_block};

/// The largest grid per dimension.
pub const MAX_GRID: usize = 12;

/// The grids one click away, `(rows, cols)`: 1, 2, 4 and 6 panes. Any other goes through its rows and
/// columns.
pub const PRESETS: [(usize, usize); 4] = [(1, 1), (1, 2), (2, 2), (2, 3)];

/// The whole tab, in fractions: what [`grid_rects`] and [`saved_panes`] divide.
const TAB: Rect = Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 };

/// One pane's picks while the page is open. Every field unset is "as the tab or the settings say".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PaneMeta {
    pub name: Option<String>,
    /// `None`: Default. `Some(None)`: System. `Some(Some(id))`: that Claude account.
    pub account: Option<Option<String>>,
    /// The target as a leaf stores it (`{kind, …}`), and its name.
    pub ssh: Option<(Value, String)>,
    pub start_command: Option<String>,
}

impl PaneMeta {
    pub fn is_empty(&self) -> bool {
        *self == PaneMeta::default()
    }
}

/// The cells' picks, by cell index (row by row). A cell beyond the grid keeps its picks, so
/// shrinking and growing the grid again brings them back.
pub type Cells = BTreeMap<usize, PaneMeta>;

/// What a rows or cols field holds, as a size: 1 to [`MAX_GRID`], 1 for no number.
pub fn clamp_dim(raw: &str) -> usize {
    // `parseInt`: the leading digits, a sign allowed.
    let t = raw.trim_start();
    let (neg, digits) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    match digits[..end].parse::<usize>() {
        Ok(_) if neg => 1,
        Ok(n) => n.clamp(1, MAX_GRID),
        Err(_) if end > 0 => MAX_GRID,
        Err(_) => 1,
    }
}

/// The grid a group of `n` opens as: exactly `n` panes in the squarest grid that fits, and only
/// when none fits (a prime above [`MAX_GRID`]) a near-square one with spare cells.
pub fn grid_for_panes(n: usize) -> (usize, usize) {
    let count = n.clamp(1, MAX_GRID * MAX_GRID);
    let mut rows = (count as f64).sqrt().floor() as usize;
    while rows >= 1 {
        if count.is_multiple_of(rows) && count / rows <= MAX_GRID {
            return (rows, count / rows);
        }
        rows -= 1;
    }
    let cols = MAX_GRID.min((count as f64).sqrt().ceil() as usize);
    (MAX_GRID.min(count.div_ceil(cols)), cols)
}

/// How many of a group's `n` members get a pane: `n`, capped at the largest grid.
pub fn group_pane_count(n: usize) -> usize {
    let (rows, cols) = grid_for_panes(n);
    n.min(rows * cols)
}

/// A group laid over the cells: target `i` goes to cell `i`, every other pick stays. A cell inside
/// the grid that gets no target loses the one it had, so the window says what it will open.
/// Returns the grid it needs and the cells.
pub fn apply_ssh_group(cells: &Cells, targets: &[(Value, String)]) -> (usize, usize, Cells) {
    let (rows, cols) = grid_for_panes(targets.len());
    let mut next = cells.clone();
    for i in 0..rows * cols {
        let mut meta = next.remove(&i).unwrap_or_default();
        meta.ssh = targets.get(i).cloned();
        if !meta.is_empty() {
            next.insert(i, meta);
        }
    }
    (rows, cols, next)
}

/// The grid's cells as `build_grid` takes them: trimmed names and commands, blank ones dropped, the
/// keys in their order. `None` for a cell without a pick.
pub fn slice_cells(cells: &Cells, rows: usize, cols: usize) -> Vec<Option<Map<String, Value>>> {
    (0..rows * cols)
        .map(|i| {
            let m = cells.get(&i)?;
            let mut out = Map::new();
            if let Some(name) = trimmed(&m.name) {
                out.insert("name".into(), name.into());
            }
            if let Some(account) = &m.account {
                out.insert("accountId".into(), account.clone().map_or(Value::Null, Value::from));
            }
            if let Some((reference, _)) = &m.ssh {
                out.insert("ssh".into(), reference.clone());
            }
            if let Some(cmd) = trimmed(&m.start_command) {
                out.insert("startCommand".into(), cmd.into());
            }
            (!out.is_empty()).then_some(out)
        })
        .collect()
}

/// A text pick trimmed, `None` when blank.
fn trimmed(v: &Option<String>) -> Option<&str> {
    v.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// Where each pane of a `rows` × `cols` grid stands in the tab, row by row, in fractions of it.
pub fn grid_rects(rows: usize, cols: usize) -> Vec<Rect> {
    let (w, h) = (TAB.w / cols as f32, TAB.h / rows as f32);
    let cell = |i: usize| Rect { x: (i % cols) as f32 * w, y: (i / cols) as f32 * h, w, h };
    (0..rows * cols).map(cell).collect()
}

/// A pane of a saved tab.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedPane {
    /// Its leaf's id.
    pub leaf: String,
    /// Where it stands in the tab, in fractions of it.
    pub at: Rect,
    /// What it shows where it is no terminal: no command runs there.
    pub shows: Option<&'static str>,
    pub meta: PaneMeta,
}

/// The panes of a saved `tree`, as they stand in the tab.
pub fn saved_panes(tree: &Node, targets: &[Target]) -> Vec<SavedPane> {
    let pane = |(leaf, at): (&Node, Rect)| {
        let text = |key: &str| {
            leaf.get(key).and_then(Value::as_str).filter(|v| !v.trim().is_empty()).map(String::from)
        };
        let page = leaf.get("browser").is_some_and(|v| !v.is_null());
        let shows = match pane_block(leaf) {
            Some(block) => Some(block.name()),
            None if page => Some("Browser"),
            None => is_block_leaf(leaf).then_some("Panel"),
        };
        let ssh = leaf.get("ssh").filter(|v| !v.is_null()).map(|reference| {
            let read = SshRef::from_json(reference);
            let name = read.map_or_else(|| "ssh".into(), |r| ssh::label(&r, targets));
            (reference.clone(), name)
        });
        let meta = PaneMeta {
            name: text("name"),
            account: text("accountId").map(Some),
            ssh,
            start_command: text("startCommand"),
        };
        SavedPane { leaf: id_of(leaf).to_owned(), at, shows, meta }
    };
    leaves_in(tree, TAB).into_iter().map(pane).collect()
}

/// A target as a leaf's `ssh` stores it.
pub fn ssh_ref_json(reference: &SshRef) -> Value {
    match reference {
        SshRef::Profile { id } => json!({"kind": "profile", "id": id}),
        SshRef::ConfigHost { host } => json!({"kind": "config-host", "host": host}),
        SshRef::Adhoc(d) => {
            let mut v = json!({"kind": "adhoc", "host": d.host});
            if let Some(user) = &d.user {
                v["user"] = user.clone().into();
            }
            if let Some(port) = d.port {
                v["port"] = port.into();
            }
            v
        }
    }
}

/// Where a pane runs, for a line under its name: its server and its account, as far as it has any of
/// its own. A deleted account reads as its id.
pub fn runs_on(meta: &PaneMeta, accounts: &[(String, String)]) -> String {
    let server = meta.ssh.as_ref().map(|(_, label)| label.as_str());
    let account = meta.account.as_ref().map(|account| match account {
        None => crate::own_login::OWN_LOGIN,
        Some(id) => accounts.iter().find(|(a, _)| a == id).map_or(id, |(_, name)| name),
    });
    let parts: Vec<&str> = [server, account].into_iter().flatten().collect();
    parts.join(" \u{b7} ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(f: impl FnOnce(&mut PaneMeta)) -> PaneMeta {
        let mut m = PaneMeta::default();
        f(&mut m);
        m
    }

    fn web() -> (Value, String) {
        (json!({"kind": "profile", "id": "p1"}), "web".into())
    }

    #[test]
    fn dims_clamp_like_parse_int() {
        for (raw, want) in [("0", 1), ("13", 12), ("3", 3), ("abc", 1), ("4x", 4), ("-2", 1)] {
            assert_eq!(clamp_dim(raw), want, "{raw}");
        }
    }

    #[test]
    fn a_group_gets_exactly_its_panes_in_the_squarest_grid() {
        let cases = [(1, (1, 1)), (2, (1, 2)), (3, (1, 3)), (4, (2, 2)), (5, (1, 5)), (6, (2, 3))];
        for (n, want) in cases {
            assert_eq!(grid_for_panes(n), want, "{n}");
        }
        for (n, want) in [(8, (2, 4)), (9, (3, 3)), (11, (1, 11)), (12, (3, 4)), (13, (4, 4))] {
            assert_eq!(grid_for_panes(n), want, "{n}");
        }
        assert_eq!(grid_for_panes(0), (1, 1));
        assert_eq!(group_pane_count(145), 144);
        assert_eq!(group_pane_count(13), 13);
    }

    #[test]
    fn a_group_replaces_targets_inside_the_grid_and_keeps_other_picks() {
        let mut cells = Cells::new();
        cells.insert(0, meta(|m| m.name = Some("api".into())));
        cells.insert(3, meta(|m| m.ssh = Some(web())));
        let db = (json!({"kind": "profile", "id": "p2"}), "db".to_string());
        let (rows, cols, out) = apply_ssh_group(&cells, &[web(), db.clone(), web()]);
        assert_eq!((rows, cols), (1, 3));
        assert_eq!(out[&0], meta(|m| (m.name, m.ssh) = (Some("api".into()), Some(web()))));
        assert_eq!(out[&1].ssh, Some(db));
        // Outside the new grid: kept as it was, for a grid that grows again.
        assert_eq!(out[&3].ssh, Some(web()));
        // 13 profiles open as 4×4: the three spare cells inside it lose their targets.
        let mut spare = Cells::new();
        spare.insert(14, meta(|m| (m.name, m.ssh) = (Some("x".into()), Some(web()))));
        spare.insert(15, meta(|m| m.ssh = Some(web())));
        let (rows, cols, out) = apply_ssh_group(&spare, &vec![web(); 13]);
        assert_eq!((rows, cols), (4, 4));
        assert_eq!(out[&14], meta(|m| m.name = Some("x".into())));
        assert!(!out.contains_key(&15));
    }

    #[test]
    fn slice_cells_trims_drops_blanks_and_keeps_key_order() {
        let mut cells = Cells::new();
        cells.insert(
            1,
            meta(|m| (m.name, m.start_command) = (Some(" ui ".into()), Some("claude".into()))),
        );
        cells.insert(2, meta(|m| m.account = Some(None)));
        cells.insert(3, meta(|m| m.ssh = Some(web())));
        cells.insert(4, meta(|m| m.name = Some("   ".into())));
        let out = slice_cells(&cells, 2, 3);
        assert_eq!(out.len(), 6);
        assert_eq!(out[0], None);
        assert_eq!(
            Value::Object(out[1].clone().unwrap()).to_string(),
            r#"{"name":"ui","startCommand":"claude"}"#
        );
        assert_eq!(Value::Object(out[2].clone().unwrap()), json!({"accountId": null}));
        assert_eq!(Value::Object(out[3].clone().unwrap()), json!({"ssh": web().0}));
        assert_eq!(out[4], None);
    }

    /// The picture of a grid fills the tab, row by row.
    #[test]
    fn a_grid_divides_the_tab_evenly() {
        assert_eq!(grid_rects(1, 1), [TAB]);
        let six = grid_rects(2, 3);
        assert_eq!(six.len(), 6);
        assert_eq!((six[1].x, six[1].y, six[1].w, six[1].h), (1.0 / 3.0, 0.0, 1.0 / 3.0, 0.5));
        assert_eq!((six[3].x, six[3].y), (0.0, 0.5));
    }

    /// A saved tab's panes stand where its splits put them, each with what it has of its own; one
    /// that is no terminal says what it shows.
    #[test]
    fn a_saved_tabs_panes_are_read_from_its_tree() {
        let tree = json!({"type": "split", "id": "s1", "direction": "row", "sizes": [0.25, 0.75],
            "children": [
                {"type": "leaf", "id": "pane-1", "name": "api", "startCommand": "npm run dev"},
                {"type": "split", "id": "s2", "direction": "column", "sizes": [0.5, 0.5], "children": [
                    {"type": "leaf", "id": "pane-2", "ssh": {"kind": "profile", "id": "p1"},
                        "accountId": "a1"},
                    {"type": "leaf", "id": "pane-3", "browser": {"url": "http://localhost:3000"}}]}]});
        let target = Target {
            reference: SshRef::Profile { id: "p1".into() },
            name: "web".into(),
            init_command: None,
        };
        let panes = saved_panes(&tree, &[target]);
        assert_eq!(panes[0].leaf, "pane-1");
        assert_eq!(panes[0].at, Rect { w: 0.25, ..TAB });
        assert_eq!(panes[0].meta.start_command.as_deref(), Some("npm run dev"));
        assert_eq!(panes[1].at, Rect { x: 0.25, y: 0.0, w: 0.75, h: 0.5 });
        assert_eq!(panes[1].meta.ssh, Some(web()));
        assert_eq!((panes[0].shows, panes[1].shows, panes[2].shows), (None, None, Some("Browser")));
        let accounts = [("a1".to_string(), "Work".to_string())];
        assert_eq!(runs_on(&panes[1].meta, &accounts), "web \u{b7} Work");
        assert_eq!(runs_on(&panes[0].meta, &accounts), "");
        assert_eq!(
            runs_on(&meta(|m| m.account = Some(None)), &accounts),
            crate::own_login::OWN_LOGIN
        );
    }

    #[test]
    fn a_typed_destination_is_stored_with_what_it_has() {
        let adhoc = SshRef::Adhoc(crate::ssh::Destination {
            host: "h".into(),
            user: Some("u".into()),
            port: Some(22),
        });
        assert_eq!(
            ssh_ref_json(&adhoc),
            json!({"kind": "adhoc", "host": "h", "user": "u", "port": 22})
        );
    }
}
