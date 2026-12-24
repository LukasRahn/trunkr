//! `manifold_core::tree` against the Electron app's own `layout-tree.ts`: the generator's random
//! trees and operations from `FIXTURE_SEED`, compared as the text the config file would hold
//! with the answers Electron's code gave for them, frozen in `fixtures/layout-tree-electron.json`.

mod common;

use common::{Rng, digest};
use std::path::{Path, PathBuf};

use manifold_config::format::to_pretty;
use manifold_core::tree::{self, Direction, Edge, Ids, Node};
use serde_json::{Map, Value, json};

impl Rng {
    /// A size as a divider drag leaves it: a ragged float, now and then something odd.
    fn size(&mut self) -> Value {
        match self.below(12) {
            0 => json!(0),
            1 => json!(-0.5),
            2 => json!(1),
            3 => json!(f64::MAX),
            4 => json!(null),
            5 => json!("0.5"),
            _ => json!((self.below(1000) as f64 + 1.0) / 997.0),
        }
    }
}

/// Makes a value for one leaf field.
type Make = fn(&mut Rng) -> Value;

const META: [(&str, Make); 9] = [
    ("name", |r| json!(r.pick(&["Anna", "", "Bärbel", "Kunigunde"]))),
    ("color", |r| json!(r.pick(&["#ff0000", "teal", ""]))),
    ("fontSize", |r| json!(10 + r.below(10))),
    ("accountId", |r| json!(r.pick(&["acc-1", "acc-2"]))),
    ("ssh", |r| json!({"kind": "profile", "id": format!("p{}", r.below(3))})),
    ("sshSession", |r| json!(format!("s{}", r.below(9)))),
    ("startCommand", |r| json!(r.pick(&["claude", "npm i\nnpm test", ""]))),
    ("shell", |r| json!(r.pick(&["cmd", "pwsh", "wsl", "tcsh"]))),
    ("browser", |_| json!({"url": "http://localhost:3000", "preview": "mobile"})),
];

/// A leaf with some of the fields Electron's leaves carry, in a random order.
fn random_leaf(r: &mut Rng, id: String) -> Value {
    let mut leaf = Map::new();
    leaf.insert("type".into(), "leaf".into());
    leaf.insert("id".into(), id.into());
    if r.chance(50) {
        leaf.insert("cwd".into(), json!(format!("C:\\work\\p{}", r.below(5))));
    }
    for _ in 0..r.below(4) {
        let (key, value) = META[r.below(META.len())];
        leaf.insert(key.into(), value(r));
    }
    if r.chance(10) {
        leaf.insert("agentSession".into(), json!("3f6c1a2e-9b7d-4c58-a1e0-5d2b8f4c7a69"));
    }
    Value::Object(leaf)
}

/// A raw tree as a config might hold one: nested splits of one direction, legacy ratios, sizes
/// that do not fit, extra keys.
fn random_raw(r: &mut Rng, depth: usize, next: &mut u64) -> Value {
    *next += 1;
    let id = *next;
    if depth == 0 || r.chance(35) {
        return random_leaf(r, format!("pane-{id}"));
    }
    let n = 2 + r.below(3);
    let children: Vec<Value> = (0..n).map(|_| random_raw(r, depth - 1, next)).collect();
    let mut split = Map::new();
    split.insert("type".into(), "split".into());
    split.insert("id".into(), json!(format!("split-{id}")));
    if !r.chance(3) {
        split.insert("direction".into(), json!(r.pick(&["row", "column"])));
    }
    if r.chance(10) {
        split.insert("extra".into(), json!(1));
    }
    split.insert("children".into(), Value::Array(children));
    match r.below(10) {
        0 => {
            split.insert("ratio".into(), json!(r.pick(&[0.3, 0.5, 1.5, -0.25])));
        }
        1 => {}
        2 => {
            split.insert("sizes".into(), json!([0.5]));
        }
        _ => {
            let sizes = (0..n).map(|_| r.size()).collect();
            split.insert("sizes".into(), Value::Array(sizes));
        }
    }
    Value::Object(split)
}

/// A case: a raw tree, normalized first, then operations on ids that are there (mostly).
fn random_case(r: &mut Rng) -> Value {
    let mut next = 0;
    let depth = 1 + r.below(3);
    let tree = random_raw(r, depth, &mut next);
    let mut ops = vec![json!({"op": "normalize"})];
    // The ids each op could aim at; a stale one now and then.
    let ids: Vec<String> = (1..=next).map(|i| format!("pane-{i}")).chain(["nope".into()]).collect();
    let splits: Vec<String> = (1..=next).map(|i| format!("split-{i}")).collect();
    let mut fresh = 100;
    for _ in 0..r.below(8) {
        fresh += 1;
        let id = |r: &mut Rng| ids[r.below(ids.len())].clone();
        let op = match r.below(16) {
            0..=2 => json!({"op": "split", "target": id(r), "dir": r.pick(&["row", "column"]),
                "splitId": format!("split-{fresh}"), "leafId": format!("pane-{fresh}"),
                "cwd": if r.chance(50) { json!("C:\\new") } else { Value::Null }}),
            3 | 4 => json!({"op": "close", "target": id(r)}),
            5 => json!({"op": "swap", "a": id(r), "b": id(r)}),
            6 | 7 => json!({"op": "move", "source": id(r), "target": id(r),
                "edge": r.pick(&["left", "right", "top", "bottom"]), "splitId": format!("split-{fresh}")}),
            8 => json!({"op": "even"}),
            9 => json!({"op": "flip", "leaf": id(r)}),
            10 => json!({"op": "canFlip", "leaf": id(r)}),
            11 => {
                json!({"op": "sizePair", "split": splits.get(r.below(splits.len().max(1))).cloned().unwrap_or_default(),
                "index": r.below(3), "a": 0.25, "b": (r.below(100) as f64) / 137.0})
            }
            12 => {
                let mut patch = Map::new();
                for _ in 0..1 + r.below(3) {
                    let (key, value) = META[r.below(META.len())];
                    patch.insert(key.into(), if r.chance(30) { Value::Null } else { value(r) });
                }
                if r.chance(20) {
                    patch.insert("id".into(), json!("hijack"));
                }
                json!({"op": "meta", "leaf": id(r), "patch": patch})
            }
            13 => json!({"op": "clearFont"}),
            14 => json!({"op": r.pick(&["leafIds", "nodeIds"])}),
            _ => json!({"op": "find", "id": id(r)}),
        };
        ops.push(op);
    }
    // Drop `cwd: null` from splits: the harness passes `op.cwd`, absent means no folder.
    for op in &mut ops {
        if op.get("cwd") == Some(&Value::Null) {
            op.as_object_mut().unwrap().shift_remove("cwd");
        }
    }
    if r.chance(10) {
        ops.push(json!({"op": "remint", "start": r.below(50)}));
    }
    json!({"tree": tree, "ops": ops})
}

/// Cases that start from a grid, and id counters.
fn random_grid_case(r: &mut Rng) -> Value {
    let (rows, cols) = (r.below(4), r.below(4));
    let count = if r.chance(90) { rows * cols } else { rows * cols + 1 };
    let ids: Vec<String> = (0..count).map(|i| format!("pane-{}", i + 1)).collect();
    let cells: Vec<Value> = (0..count)
        .map(|_| {
            if r.chance(30) {
                return Value::Null;
            }
            let mut cell = Map::new();
            for key in ["cwd", "name", "color", "accountId", "ssh", "startCommand", "shell"] {
                if r.chance(40) {
                    let v = match r.below(5) {
                        0 => json!(""),
                        1 => json!(null),
                        2 => json!(0),
                        _ => json!(format!("{key}-v")),
                    };
                    cell.insert(key.into(), v);
                }
            }
            Value::Object(cell)
        })
        .collect();
    let mut ops =
        vec![json!({"op": "grid", "rows": rows, "cols": cols, "leafIds": ids, "cells": cells})];
    ops.push(json!({"op": "flip", "leaf": "pane-1"}));
    ops.push(json!({"op": "ids", "seed": ["pane-3", "split-12", "x-007", "a-b", "pane-"], "next": ["pane", "split"]}));
    json!({"tree": {"type": "leaf", "id": "pane-0"}, "ops": ops})
}

/// Corners the generator rarely reaches (each one a mutation it let through once).
fn fixed_cases() -> Vec<Value> {
    let leaf = |id: &str| json!({"type": "leaf", "id": id});
    vec![
        // `delete` in the middle of a leaf: the keys after it keep their order.
        json!({"tree": {"type": "leaf", "id": "a", "name": "N", "color": "red", "shell": "cmd", "fontSize": 12},
            "ops": [{"op": "meta", "leaf": "a", "patch": {"name": null}}, {"op": "clearFont"}]}),
        json!({"tree": {"type": "leaf", "id": "a", "fontSize": 12, "name": "N", "color": "red", "shell": "cmd"},
            "ops": [{"op": "clearFont"}]}),
        // Splits without a direction: `undefined === undefined`, so they flatten into each other.
        json!({"tree": {"type": "split", "id": "s1", "children": [leaf("a"),
            {"type": "split", "id": "s2", "children": [leaf("b"), leaf("c")], "sizes": [0.5, 0.5]}],
            "sizes": [0.5, 0.5]}, "ops": [{"op": "normalize"}, {"op": "close", "target": "a"}]}),
        // A leaf with a `children` key is a leaf; any other type with children is a split.
        json!({"tree": {"type": "split", "id": "s", "direction": "row", "children": [
            {"type": "leaf", "id": "a", "children": [leaf("ghost")]},
            {"type": "box", "id": "t", "direction": "column", "children": [leaf("b"), leaf("c")]}]},
            "ops": [{"op": "normalize"}, {"op": "leafIds"}, {"op": "split", "target": "a", "dir": "row",
                "splitId": "s9", "leafId": "n"}, {"op": "find", "id": "ghost"}]}),
        // Sizes that sum past the largest float, and whole numbers.
        json!({"tree": {"type": "split", "id": "s", "direction": "row", "children": [leaf("a"), leaf("b")],
            "sizes": [f64::MAX, f64::MAX]}, "ops": [{"op": "normalize"}]}),
        json!({"tree": {"type": "split", "id": "s", "direction": "row", "children": [leaf("a"), leaf("b")],
            "sizes": [1, 3]}, "ops": [{"op": "normalize"}, {"op": "sizePair", "split": "s", "index": 0,
                "a": 0.1, "b": 0.9}, {"op": "sizePair", "split": "s", "index": 3, "a": 0.1, "b": 0.9}]}),
    ]
}

fn cases(seed: u64, count: usize) -> Vec<Value> {
    let mut r = Rng(seed | 1);
    let random = (0..count)
        .map(|i| if i % 10 == 9 { random_grid_case(&mut r) } else { random_case(&mut r) });
    fixed_cases().into_iter().chain(random).collect()
}

fn text(v: &Value) -> String {
    to_pretty(v)
}

fn str_of<'a>(op: &'a Value, key: &str) -> &'a str {
    op[key].as_str().unwrap_or_default()
}

/// One case through `manifold_core::tree`, op by op, as the harness runs it through Electron's.
fn run(case: &Value, ids: &mut Ids) -> Vec<String> {
    let mut tree: Node = case["tree"].clone();
    let mut out = Vec::new();
    for op in case["ops"].as_array().unwrap() {
        let dir =
            |key: &str| if str_of(op, key) == "row" { Direction::Row } else { Direction::Column };
        match str_of(op, "op") {
            "normalize" => match tree::normalize_tree(&tree) {
                Some(next) => {
                    tree = next;
                    out.push(text(&tree));
                }
                None => {
                    out.push("throws".into());
                    break;
                }
            },
            "split" => {
                let cwd = op.get("cwd").and_then(Value::as_str);
                tree = tree::split_leaf(
                    &tree,
                    str_of(op, "target"),
                    dir("dir"),
                    str_of(op, "splitId"),
                    str_of(op, "leafId"),
                    cwd,
                );
                out.push(text(&tree));
            }
            "close" => {
                let next = tree::close_leaf(&tree, str_of(op, "target"));
                out.push(text(next.as_ref().unwrap_or(&Value::Null)));
                if let Some(next) = next {
                    tree = next;
                }
            }
            "swap" => {
                tree = tree::swap_leaves(&tree, str_of(op, "a"), str_of(op, "b"));
                out.push(text(&tree));
            }
            "move" => {
                let edge = match str_of(op, "edge") {
                    "left" => Edge::Left,
                    "right" => Edge::Right,
                    "top" => Edge::Top,
                    _ => Edge::Bottom,
                };
                tree = tree::move_leaf_to_edge(
                    &tree,
                    str_of(op, "source"),
                    str_of(op, "target"),
                    edge,
                    str_of(op, "splitId"),
                );
                out.push(text(&tree));
            }
            "even" => {
                tree = tree::even_out(&tree);
                out.push(text(&tree));
            }
            "flip" => {
                tree = tree::flip_split_at(&tree, str_of(op, "leaf"));
                out.push(text(&tree));
            }
            "canFlip" => out.push(text(&json!(tree::can_flip_split(&tree, str_of(op, "leaf"))))),
            "sizePair" => {
                let index = op["index"].as_u64().unwrap() as usize;
                let (a, b) = (op["a"].as_f64().unwrap(), op["b"].as_f64().unwrap());
                tree = tree::set_split_size_pair(&tree, str_of(op, "split"), index, a, b);
                out.push(text(&tree));
            }
            "meta" => {
                tree = tree::set_leaf_meta(
                    &tree,
                    str_of(op, "leaf"),
                    op["patch"].as_object().unwrap(),
                );
                out.push(text(&tree));
            }
            "clearFont" => {
                tree = tree::clear_all_font_sizes(&tree);
                out.push(text(&tree));
            }
            "remint" => {
                let mut k = op["start"].as_u64().unwrap();
                tree = tree::remint_leaf_ids(&tree, &mut || {
                    k += 1;
                    format!("r-{}", k - 1)
                });
                out.push(text(&tree));
            }
            "leafIds" => out.push(text(&json!(tree::all_leaf_ids(&tree)))),
            "nodeIds" => out.push(text(&json!(tree::all_node_ids(&tree)))),
            "find" => {
                out.push(text(tree::find_leaf(&tree, str_of(op, "id")).unwrap_or(&Value::Null)))
            }
            "grid" => {
                let leaf_ids: Vec<&str> =
                    op["leafIds"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
                let cells: Vec<Option<Map<String, Value>>> = op["cells"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|c| c.as_object().cloned())
                    .collect();
                let mut k = 0;
                let rows = op["rows"].as_u64().unwrap() as usize;
                let cols = op["cols"].as_u64().unwrap() as usize;
                match tree::build_grid(
                    rows,
                    cols,
                    &leaf_ids,
                    &mut || {
                        k += 1;
                        format!("g-{k}")
                    },
                    &cells,
                ) {
                    Some(grid) => {
                        tree = grid;
                        out.push(text(&tree));
                    }
                    None => {
                        out.push("throws".into());
                        break;
                    }
                }
            }
            "ids" => {
                ids.seed(op["seed"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()));
                let made: Vec<String> = op["next"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| ids.next(p.as_str().unwrap()))
                    .collect();
                out.push(text(&json!(made)));
            }
            other => panic!("unknown op {other}"),
        }
    }
    out
}

/// Every case's answers against Electron's (`hashed`: Electron's as [`digest`]s); the first few
/// differences in full when `show` (never for the user's own trees).
fn compare(cases: &[Value], electron: &[Vec<String>], hashed: bool, show: bool) {
    assert_eq!(cases.len(), electron.len());
    let mut ids = Ids::default();
    let mut differ = 0;
    for (i, (case, want)) in cases.iter().zip(electron).enumerate() {
        let text = run(case, &mut ids);
        let got: Vec<String> =
            if hashed { text.iter().map(|t| digest(t)).collect() } else { text.clone() };
        if &got != want {
            differ += 1;
            if differ <= 3 && !show {
                eprintln!("case {i} differs");
            } else if differ <= 3 {
                let at = got
                    .iter()
                    .zip(want)
                    .position(|(g, w)| g != w)
                    .unwrap_or(got.len().min(want.len()));
                eprintln!(
                    "case {i}, op {at}: {}\n--- native:\n{}\n--- electron:\n{}\n",
                    case["ops"][at],
                    text.get(at).map(String::as_str).unwrap_or("(none)"),
                    want.get(at).map(String::as_str).unwrap_or("(none)")
                );
            }
        }
    }
    assert_eq!(differ, 0, "{differ} of {} cases differ from Electron", cases.len());
}

const FIXTURE_SEED: u64 = 0x1370_0010;
const FIXTURE_CASES: usize = 400;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("layout-tree-electron.json")
}

/// Electron's answers to the generator's cases from [`FIXTURE_SEED`], frozen, so this runs
/// without node (and on Linux).
#[test]
fn every_operation_answers_as_electrons() {
    let frozen: Value = serde_json::from_str(&std::fs::read_to_string(fixture()).unwrap()).unwrap();
    let cases = cases(FIXTURE_SEED, FIXTURE_CASES);
    // A changed generator makes other cases: then the fixture has to be made anew.
    assert_eq!(
        frozen["cases"].as_str(),
        Some(digest(&serde_json::to_string(&cases).unwrap()).as_str()),
        "the generator changed: its cases no longer match the frozen answers"
    );
    let answers: Vec<Vec<String>> = serde_json::from_value(frozen["answers"].clone()).unwrap();
    compare(&cases, &answers, true, true);
}
