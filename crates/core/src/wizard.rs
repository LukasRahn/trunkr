//! The new-workspace wizard's state, UI-free (Electron's `src/renderer/workspace-wizard-state.ts`
//! at 1d9af70f): each grid cell's picks, an SSH group laid over the grid, and what the picks turn
//! into for the grid and the review line.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::shell::start_command_lines;
use crate::ssh::SshRef;

/// The largest grid per dimension.
pub const MAX_GRID: usize = 12;

/// The grid presets of the layout step, `(rows, cols)`. Bigger grids go through rows × cols.
pub const PRESETS: [(usize, usize); 6] = [(1, 1), (1, 2), (2, 2), (2, 3), (3, 3), (4, 3)];

/// One cell's picks while the wizard is open. Every field unset is "as the workspace or the
/// settings say".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PaneMeta {
    pub name: Option<String>,
    /// A session colour, `#rrggbb`.
    pub color: Option<String>,
    /// `None`: Default. `Some(None)`: System. `Some(Some(id))`: that Claude account.
    pub account: Option<Option<String>>,
    /// The target as a leaf stores it (`{kind, …}`), and its name.
    pub ssh: Option<(Value, String)>,
    pub start_command: Option<String>,
    pub shell: Option<String>,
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

/// The grid's cells as `build_grid` takes them: trimmed names and commands, blank ones dropped,
/// in Electron's key order. `None` for a cell without a pick.
pub fn slice_cells(cells: &Cells, rows: usize, cols: usize) -> Vec<Option<Map<String, Value>>> {
    (0..rows * cols)
        .map(|i| {
            let m = cells.get(&i)?;
            let mut out = Map::new();
            if let Some(name) = trimmed(&m.name) {
                out.insert("name".into(), name.into());
            }
            if let Some(color) = m.color.as_deref().filter(|c| !c.is_empty()) {
                out.insert("color".into(), color.into());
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
            if let Some(shell) = m.shell.as_deref().filter(|s| !s.is_empty()) {
                out.insert("shell".into(), shell.into());
            }
            (!out.is_empty()).then_some(out)
        })
        .collect()
}

/// A text pick trimmed, `None` when blank.
fn trimmed(v: &Option<String>) -> Option<&str> {
    v.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// The review line of the last step: `2×2 · 1 named · 1× SSH · 2× account · own commands: 1`.
pub fn summary_line(rows: usize, cols: usize, cells: &[Option<Map<String, Value>>]) -> String {
    let count = |key: &str| cells.iter().flatten().filter(|c| c.contains_key(key)).count();
    let mut parts = vec![format!("{rows}×{cols}")];
    let named = count("name");
    if named > 0 {
        parts.push(format!("{named} named"));
    }
    for (n, text) in [(count("ssh"), "× SSH"), (count("accountId"), "× account")] {
        if n > 0 {
            parts.push(format!("{n}{text}"));
        }
    }
    let commands = count("startCommand");
    if commands > 0 {
        parts.push(format!("own commands: {commands}"));
    }
    parts.join(" · ")
}

/// An SSH pane of the grid as the last step lists it: who, and what it runs after login (its own
/// command, else its profile's "On connect, run").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshPane {
    pub who: String,
    pub cmd: Option<String>,
}

/// The grid's SSH panes. The workspace's command is never typed into one: it is written for the
/// local folder.
pub fn ssh_panes(
    cells: &Cells,
    rows: usize,
    cols: usize,
    init_command_of: impl Fn(&Value) -> Option<String>,
) -> Vec<SshPane> {
    let mut out = Vec::new();
    for i in 0..rows * cols {
        let Some(m) = cells.get(&i) else { continue };
        let Some((reference, label)) = &m.ssh else { continue };
        let own = start_command_lines(m.start_command.as_deref());
        let cmd = if own.is_empty() { init_command_of(reference) } else { Some(own.join(" ⏎ ")) };
        let name = m.name.as_deref().map(str::trim).filter(|n| !n.is_empty());
        let name = name.map_or_else(|| format!("Pane {}", i + 1), Into::into);
        out.push(SshPane { who: format!("{name} (⇅ {label})"), cmd });
    }
    out
}

/// A target as a leaf's `ssh` stores it (Electron's `SshRef`).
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

/// The Target chip's value, and whether it is set: `Local terminal` or `⇅ <name>`.
pub fn target_value(meta: &PaneMeta) -> (String, bool) {
    match &meta.ssh {
        Some((_, label)) => (format!("⇅ {label}"), true),
        None => ("Local terminal".into(), false),
    }
}

/// The Account chip's value, and whether it is set. A deleted account reads as its id.
pub fn account_value(
    meta: &PaneMeta,
    accounts: &[(String, String)],
    default: &str,
) -> (String, bool) {
    match &meta.account {
        None => (format!("Default ({default})"), false),
        Some(None) => ("System".into(), true),
        Some(Some(id)) => {
            let name = accounts.iter().find(|(a, _)| a == id).map_or(id, |(_, n)| n);
            (name.clone(), true)
        }
    }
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
        cells.insert(5, meta(|m| m.color = Some("#5fa3a3".into())));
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
        let line = summary_line(2, 3, &out);
        assert_eq!(line, "2×3 · 1 named · 1× SSH · 1× account · own commands: 1");
        assert_eq!(summary_line(2, 2, &[None, None, None, None]), "2×2");
    }

    #[test]
    fn ssh_panes_say_what_each_runs_after_login() {
        let mut cells = Cells::new();
        cells.insert(0, meta(|m| (m.name, m.ssh) = (Some("api".into()), Some(web()))));
        let box_ = (json!({"kind": "config-host", "host": "box"}), "box".to_string());
        cells.insert(2, meta(|m| m.ssh = Some(box_.clone())));
        cells.insert(
            3,
            meta(|m| (m.ssh, m.start_command) = (Some(box_), Some("cd logs\n htop".into()))),
        );
        let init = |r: &Value| (r["kind"] == "profile").then(|| "cd /srv".to_string());
        let got = ssh_panes(&cells, 2, 2, init);
        let want = [
            SshPane { who: "api (⇅ web)".into(), cmd: Some("cd /srv".into()) },
            SshPane { who: "Pane 3 (⇅ box)".into(), cmd: None },
            SshPane { who: "Pane 4 (⇅ box)".into(), cmd: Some("cd logs ⏎ htop".into()) },
        ];
        assert_eq!(got, want);
    }

    #[test]
    fn chips_name_their_value() {
        assert_eq!(target_value(&PaneMeta::default()), ("Local terminal".into(), false));
        assert_eq!(target_value(&meta(|m| m.ssh = Some(web()))), ("⇅ web".into(), true));
        let accounts = [("a1".to_string(), "work".to_string())];
        let account = |a: Option<Option<&str>>| {
            account_value(&meta(|m| m.account = a.map(|a| a.map(Into::into))), &accounts, "Work")
        };
        assert_eq!(account(None), ("Default (Work)".into(), false));
        assert_eq!(account(Some(None)), ("System".into(), true));
        assert_eq!(account(Some(Some("a1"))), ("work".into(), true));
        assert_eq!(account(Some(Some("gone"))), ("gone".into(), true));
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
